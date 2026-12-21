// SPDX-License-Identifier: GPL-3.0-or-later

//! The polkit agent against a stand-in for polkit's authority (a bare
//! python-dbusmock object) and a stand-in for its helper (a shell script).

mod common;

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use common::{Follower, MockBus, TIMEOUT};
use futures_lite::future::block_on;
use gniri_services::bus::{PATIENCE, within};
use gniri_services::polkit::backend::{self, Options, PATH};
use gniri_services::polkit::helper::Helper;
use gniri_services::polkit::{self, Command, Notice, try_again};
use gniri_services::user::User;
use zbus::Variant;

const AUTHORITY_NAME: &str = "org.freedesktop.PolicyKit1";
const AUTHORITY_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const AUTHORITY: &str = "org.freedesktop.PolicyKit1.Authority";
const AGENT: &str = "org.freedesktop.PolicyKit1.AuthenticationAgent";
const MOCK: &str = "org.freedesktop.DBus.Mock";

/// What polkit's helper does, as far as the agent can tell: it reads the
/// cookie, asks for a password and says whether it was "sesame". A password
/// of "slow" is never answered.
const HELPER: &str = r#"#!/bin/sh
read cookie
echo "$1 $cookie" >> "$0.log"
echo "PAM_PROMPT_ECHO_OFF Password: "
read answer
case "$answer" in
    sesame) echo SUCCESS ;;
    slow) sleep 60 ;;
    *) echo FAILURE ;;
esac
"#;

/// polkit, as far as an agent registers with it.
struct Authority {
    registered: Sender<String>,
    answer: Answer,
}

#[derive(Clone, Copy, PartialEq)]
enum Answer {
    Takes,
    Refuses,
    Never,
}

#[zbus::interface(name = "org.freedesktop.PolicyKit1.Authority")]
impl Authority {
    async fn register_authentication_agent(
        &self,
        _subject: (String, HashMap<String, zbus::OwnedVariant>),
        _locale: String,
        path: String,
    ) -> zbus::fdo::Result<()> {
        let _ = self.registered.send(path).await;
        match self.answer {
            Answer::Takes => Ok(()),
            Answer::Refuses => {
                let reason = "An authentication agent already exists for the given subject";
                Err(zbus::fdo::Error::Failed(reason.to_owned()))
            }
            Answer::Never => std::future::pending().await,
        }
    }
}

/// A connection that is polkit, and the agents that register with it.
fn authority(bus: &MockBus, answer: Answer) -> (zbus::Connection, Receiver<String>) {
    let (registered, agents) = async_channel::unbounded();
    let connection = bus.connection();
    let authority = Authority { registered, answer };
    block_on(async {
        let server = connection.object_server();
        server.at(AUTHORITY_PATH, authority).await.unwrap();
        connection.request_name(AUTHORITY_NAME).await.unwrap();
    });
    (connection, agents)
}

fn options(helper: &std::path::Path) -> Options {
    Options {
        session_id: Some("c1".to_owned()),
        user: User::current().name,
        locale: "en_US.UTF-8".to_owned(),
        helper: Helper {
            socket: None,
            program: helper.to_owned(),
        },
    }
}

struct Setup {
    bus: MockBus,
    agent: Follower<polkit::State>,
    /// The bus name of the agent's connection.
    agent_name: String,
    helper: PathBuf,
    user: String,
}

fn setup(test: &str) -> Option<Setup> {
    let mut bus = MockBus::start()?;
    bus.object(AUTHORITY_NAME, AUTHORITY_PATH, AUTHORITY);
    bus.call(
        AUTHORITY_NAME,
        AUTHORITY_PATH,
        MOCK,
        "AddMethod",
        &(
            AUTHORITY,
            "RegisterAuthenticationAgent",
            "(sa{sv})ss",
            "",
            "",
        ),
    );

    let helper = std::env::temp_dir().join(format!("gniri-polkit-{test}-{}", std::process::id()));
    std::fs::write(&helper, HELPER).unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let _ = std::fs::remove_file(log_of(&helper));

    let options = options(&helper);
    let user = options.user.clone();
    // The agent's own connection, so the test knows where to call it.
    let connection = bus.connection();
    let agent_name = connection.unique_name().expect("a unique name").to_string();
    let (link, events, commands) = gniri_services::Link::new();
    std::thread::spawn(move || {
        if let Err(error) = block_on(backend::run(connection, events, commands, options)) {
            eprintln!("the agent stopped: {error}");
        }
    });

    let setup = Setup {
        bus,
        agent: Follower::new(link),
        agent_name,
        helper,
        user,
    };
    setup.wait_for_registration();
    Some(setup)
}

fn log_of(helper: &std::path::Path) -> PathBuf {
    PathBuf::from(format!("{}.log", helper.display()))
}

type Call = std::thread::JoinHandle<zbus::Result<zbus::Message>>;

impl Setup {
    fn wait_for_registration(&self) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let calls: Vec<(u64, Vec<zbus::OwnedVariant>)> = self
                .bus
                .call(
                    AUTHORITY_NAME,
                    AUTHORITY_PATH,
                    MOCK,
                    "GetMethodCalls",
                    &("RegisterAuthenticationAgent"),
                )
                .body()
                .deserialize()
                .expect("the calls so far");
            if let Some((_, arguments)) = calls.first() {
                let subject: (String, HashMap<String, zbus::OwnedVariant>) = arguments[0]
                    .try_clone()
                    .unwrap()
                    .try_into()
                    .expect("a subject");
                assert_eq!(subject.0, "unix-session");
                let session: String = subject.1["session-id"]
                    .try_clone()
                    .unwrap()
                    .try_into()
                    .unwrap();
                assert_eq!(session, "c1");
                let path: String = arguments[2].try_clone().unwrap().try_into().unwrap();
                assert_eq!(path, PATH);
                return;
            }
            assert!(Instant::now() < deadline, "the agent never registered");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Calls `BeginAuthentication` as polkit would, on a thread: the call
    /// only returns when the request is over.
    fn begin(&self, cookie: &str, users: &[u32]) -> Call {
        let connection = self.bus.connection();
        let agent = self.agent_name.clone();
        let cookie = cookie.to_owned();
        let identities: Vec<(String, HashMap<String, zbus::OwnedVariant>)> = users
            .iter()
            .map(|uid| {
                let details =
                    HashMap::from([("uid".to_owned(), Variant::U32(*uid).try_to_owned().unwrap())]);
                ("unix-user".to_owned(), details)
            })
            .collect();
        std::thread::spawn(move || {
            block_on(connection.call_method(
                Some(agent.as_str()),
                PATH,
                Some(AGENT),
                "BeginAuthentication",
                &(
                    "org.example.act",
                    "Authentication is needed to act",
                    "",
                    HashMap::<String, String>::new(),
                    cookie,
                    identities,
                ),
            ))
        })
    }

    fn cancel(&self, cookie: &str) {
        self.bus.call(
            &self.agent_name,
            PATH,
            AGENT,
            "CancelAuthentication",
            &(cookie),
        );
    }

    fn wait_for_prompt(&mut self) {
        self.agent.wait("the prompt", |state| {
            state
                .request
                .as_ref()
                .is_some_and(|request| request.prompt.is_some())
        });
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.helper);
        let _ = std::fs::remove_file(log_of(&self.helper));
    }
}

fn own_uid() -> u32 {
    std::os::unix::fs::MetadataExt::uid(&std::fs::metadata("/proc/self").unwrap())
}

fn error_name(result: zbus::Result<zbus::Message>) -> String {
    match result {
        Err(zbus::Error::MethodError(name, _, _)) => name.to_string(),
        other => panic!("expected an error reply, got {other:?}"),
    }
}

#[test]
fn a_wrong_answer_asks_again_and_the_right_one_ends_the_call() {
    let Some(mut setup) = setup("retry") else {
        return;
    };
    let call = setup.begin("cookie-1", &[0, own_uid()]);
    setup.wait_for_prompt();
    let request = setup.agent.state.request.clone().unwrap();
    assert_eq!(request.message, "Authentication is needed to act");
    assert_eq!(request.user, setup.user, "the user before root");
    assert_eq!(request.prompt.unwrap().hint(), "Password");

    setup.agent.send(Command::Respond("wrong".to_owned()));
    setup.agent.wait("the refusal", |state| {
        state
            .request
            .as_ref()
            .is_some_and(|request| request.failures == 1)
    });
    assert_eq!(
        setup.agent.state.request.as_ref().unwrap().notice,
        Notice::Error(try_again())
    );
    assert!(!call.is_finished(), "polkit is still waiting");

    // A new helper has started and asks again.
    setup.wait_for_prompt();
    setup.agent.send(Command::Respond("sesame".to_owned()));
    setup.agent.wait("the end", |state| state.request.is_none());
    call.join()
        .unwrap()
        .expect("the call returns without error");

    // Each helper was given the user and the cookie.
    let log = std::fs::read_to_string(log_of(&setup.helper)).unwrap();
    let expected = format!("{} cookie-1\n", setup.user);
    assert_eq!(log, expected.repeat(2));
}

#[test]
fn dismissing_and_withdrawing_end_the_call_with_an_error() {
    let Some(mut setup) = setup("cancel") else {
        return;
    };
    // The user gives up.
    let call = setup.begin("cookie-1", &[own_uid()]);
    setup.wait_for_prompt();
    setup.agent.send(Command::Cancel);
    assert_eq!(
        error_name(call.join().unwrap()),
        "org.freedesktop.PolicyKit1.Error.Cancelled"
    );
    setup.agent.wait("the end", |state| state.request.is_none());

    // polkit gives up, while the helper is busy with an answer.
    let call = setup.begin("cookie-2", &[own_uid()]);
    setup.wait_for_prompt();
    setup.agent.send(Command::Respond("slow".to_owned()));
    setup.cancel("cookie-2");
    assert_eq!(
        error_name(call.join().unwrap()),
        "org.freedesktop.PolicyKit1.Error.Cancelled"
    );
    setup.agent.wait("the end", |state| state.request.is_none());
}

#[test]
fn requests_wait_their_turn() {
    let Some(mut setup) = setup("queue") else {
        return;
    };
    let first = setup.begin("cookie-1", &[own_uid()]);
    setup.wait_for_prompt();
    let second = setup.begin("cookie-2", &[own_uid()]);
    let third = setup.begin("cookie-3", &[own_uid()]);
    std::thread::sleep(Duration::from_millis(300));

    // The third is withdrawn before its turn.
    setup.cancel("cookie-3");
    assert_eq!(
        error_name(third.join().unwrap()),
        "org.freedesktop.PolicyKit1.Error.Cancelled"
    );

    setup.agent.send(Command::Respond("sesame".to_owned()));
    first.join().unwrap().expect("the first is granted");
    // The dialog closes and opens again for the second.
    setup
        .agent
        .wait("the first to end", |state| state.request.is_none());
    setup.wait_for_prompt();
    setup.agent.send(Command::Respond("sesame".to_owned()));
    second.join().unwrap().expect("the second is granted");
    setup.agent.wait("the end", |state| state.request.is_none());

    let log = std::fs::read_to_string(log_of(&setup.helper)).unwrap();
    assert!(
        log.contains("cookie-1") && log.contains("cookie-2"),
        "{log}"
    );
    assert!(!log.contains("cookie-3"), "{log}");
}

#[test]
fn a_request_nobody_can_answer_fails_at_once() {
    let Some(setup) = setup("nobody") else {
        return;
    };
    // A user id that has no account.
    let call = setup.begin("cookie-1", &[4_000_000_000]);
    assert_eq!(
        error_name(call.join().unwrap()),
        "org.freedesktop.PolicyKit1.Error.Failed"
    );
}

#[test]
fn a_polkit_that_restarts_hears_of_the_agent_again() {
    let Some(mut setup) = setup("restart") else {
        return;
    };
    let call = setup.begin("cookie-1", &[own_uid()]);
    setup.wait_for_prompt();
    setup.bus.stop_templates();
    setup.agent.wait("the request to go with polkit", |state| {
        state.request.is_none()
    });
    assert_eq!(
        error_name(call.join().unwrap()),
        "org.freedesktop.PolicyKit1.Error.Failed"
    );

    let (_polkit, agents) = authority(&setup.bus, Answer::Takes);
    let agent = block_on(within(TIMEOUT, agents.recv()));
    assert_eq!(agent.expect("the agent registers in time").unwrap(), PATH);
}

#[test]
fn a_polkit_that_restarts_slowly_is_answered_meanwhile() {
    let Some(mut setup) = setup("slow-restart") else {
        return;
    };
    setup.bus.stop_templates();
    let (_polkit, agents) = authority(&setup.bus, Answer::Never);
    let agent = block_on(within(TIMEOUT, agents.recv()));
    assert_eq!(agent.expect("the agent registers in time").unwrap(), PATH);
    let asked = Instant::now();
    let _call = setup.begin("cookie-1", &[own_uid()]);
    setup.wait_for_prompt();
    assert!(
        asked.elapsed() < PATIENCE / 2,
        "the request waited for the registration"
    );
}

#[test]
fn an_agent_that_polkit_refuses_ends() {
    let Some(bus) = MockBus::start_empty() else {
        return;
    };
    let _polkit = authority(&bus, Answer::Refuses);
    let link = bus.run::<polkit::State, _, _>(|connection, events, commands| {
        backend::run(connection, events, commands, options("no-helper".as_ref()))
    });
    let event = block_on(within(TIMEOUT, link.events.recv()));
    assert!(event.expect("the agent ends in time").is_err());
}

#[test]
fn an_agent_goes_on_while_polkit_does_not_answer_its_registration() {
    let Some(bus) = MockBus::start_empty() else {
        return;
    };
    let _polkit = authority(&bus, Answer::Never);
    let connection = bus.connection();
    let agent_name = connection.unique_name().expect("a unique name").to_string();
    let (link, events, commands) = gniri_services::Link::new();
    std::thread::spawn(move || {
        let options = options("no-helper".as_ref());
        let _ = block_on(backend::run(connection, events, commands, options));
    });
    let setup = Setup {
        bus,
        agent: Follower::new(link),
        agent_name,
        helper: PathBuf::from("no-helper"),
        user: User::current().name,
    };
    let _call = setup.begin("cookie-1", &[own_uid()]);
    let event = block_on(within(TIMEOUT, setup.agent.link.events.recv()));
    assert!(
        matches!(event, Some(Ok(polkit::Event::Begin(_)))),
        "{event:?}"
    );
}
