// SPDX-License-Identifier: GPL-3.0-or-later

//! polkit calls `BeginAuthentication` and waits for it to return, with an
//! error if the user gave up. Requests are answered one at a time, in the
//! order they came.

use std::collections::{HashMap, VecDeque};

use async_channel::{Receiver, Sender};
use futures_lite::StreamExt;
use zbus::{OwnedVariant, Variant};

use super::helper::{Helper, Line, Session};
use super::{Command, Event, Request, choose_identity};
use crate::bus::{self, PATIENCE, Wakes, merge};
use crate::logind;
use crate::user;

const POLKIT: &str = "org.freedesktop.PolicyKit1";
/// Where GNOME Shell serves its agent too.
pub const PATH: &str = "/org/freedesktop/PolicyKit1/AuthenticationAgent";

pub struct Options {
    /// This session's id (`XDG_SESSION_ID`); asked of logind if unset.
    pub session_id: Option<String>,
    pub user: String,
    /// The language polkit words its messages in, such as `en_US.UTF-8`.
    pub locale: String,
    pub helper: Helper,
}

impl Options {
    pub fn system() -> Self {
        let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
            .unwrap_or_else(|| "C".to_owned());
        Self {
            session_id: logind::session_id_from_env(),
            user: user::User::current().name,
            locale,
            helper: Helper::system(),
        }
    }
}

#[zbus::proxy(
    interface = "org.freedesktop.PolicyKit1.Authority",
    default_service = "org.freedesktop.PolicyKit1",
    default_path = "/org/freedesktop/PolicyKit1/Authority"
)]
trait Authority {
    /// `subject` is a kind and its details: `("unix-session",
    /// {"session-id": id})`.
    fn register_authentication_agent(
        &self,
        subject: &(&str, HashMap<&str, Variant<'_>>),
        locale: &str,
        object_path: &str,
    ) -> zbus::Result<()>;
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.PolicyKit1.Error")]
enum AgentError {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// The user dismissed the dialog.
    Cancelled(String),
    Failed(String),
}

fn failed(reason: &str) -> Result<(), AgentError> {
    Err(AgentError::Failed(reason.to_owned()))
}

fn cancelled(reason: &str) -> Result<(), AgentError> {
    Err(AgentError::Cancelled(reason.to_owned()))
}

/// One `BeginAuthentication` call.
struct Begin {
    action_id: String,
    message: String,
    cookie: String,
    /// Login names of the users polkit would accept.
    identities: Vec<String>,
    /// Answered when the request is over.
    reply: Sender<Result<(), AgentError>>,
}

enum Call {
    Begin(Begin),
    /// polkit withdrew the request with this cookie.
    Cancel(String),
}

struct Agent {
    calls: Sender<Call>,
}

/// The login names among polkit's identities: `("unix-user", {"uid": n})`.
/// Groups are not something a password can be asked for.
fn user_names(identities: &[(String, HashMap<String, OwnedVariant>)]) -> Vec<String> {
    identities
        .iter()
        .filter(|(kind, _)| kind == "unix-user")
        .filter_map(|(_, details)| u32::try_from(details.get("uid")?).ok())
        .filter_map(user::login_name)
        .collect()
}

#[zbus::interface(name = "org.freedesktop.PolicyKit1.AuthenticationAgent")]
impl Agent {
    async fn begin_authentication(
        &self,
        action_id: String,
        message: String,
        _icon_name: String,
        _details: HashMap<String, String>,
        cookie: String,
        identities: Vec<(String, HashMap<String, OwnedVariant>)>,
    ) -> Result<(), AgentError> {
        let gone = || AgentError::Failed("the agent is shutting down".to_owned());
        let (reply, result) = async_channel::bounded(1);
        let begin = Begin {
            action_id,
            message,
            cookie,
            identities: user_names(&identities),
            reply,
        };
        self.calls
            .send(Call::Begin(begin))
            .await
            .map_err(|_| gone())?;
        result.recv().await.map_err(|_| gone())?
    }

    async fn cancel_authentication(&self, cookie: String) {
        let _ = self.calls.send(Call::Cancel(cookie)).await;
    }
}

enum Wake {
    Call(Call),
    Command(Command),
    /// polkit came back (true) or went.
    Polkit(bool),
    /// From the helper with this number.
    Helper(u64, Line),
}

/// The request being answered.
struct Active {
    begin: Begin,
    user: String,
    /// `None` between a helper ending and the next starting.
    session: Option<Session>,
}

struct Runner {
    options: Options,
    events: Sender<Event>,
    lines: Sender<(u64, Line)>,
    active: Option<Active>,
    waiting: VecDeque<Begin>,
    /// Numbers the helpers, so that a line from one that was replaced is
    /// not taken for its successor's.
    helper: u64,
}

impl Runner {
    async fn tell(&self, event: Event) {
        let _ = self.events.send(event).await;
    }

    /// Starts a helper for the active request, which ends if none will start.
    async fn start_helper(&mut self) {
        let Some(active) = &mut self.active else {
            return;
        };
        self.helper += 1;
        // The old one first: two helpers must never hold the same cookie.
        active.session = None;
        let started = self.options.helper.start(
            &active.user,
            &active.begin.cookie,
            self.lines.clone(),
            self.helper,
        );
        match started {
            Ok(session) => active.session = Some(session),
            Err(error) => {
                eprintln!("gniri: polkit: cannot start polkit's helper: {error}");
                self.end(failed("polkit's helper did not start")).await;
            }
        }
    }

    async fn begin(&mut self, begin: Begin) {
        let Some(user) = choose_identity(&self.options.user, &begin.identities) else {
            let _ = begin.reply.send(failed("no user to authenticate as")).await;
            return;
        };
        let user = user.to_owned();
        self.tell(Event::Begin(Request {
            action_id: begin.action_id.clone(),
            message: begin.message.clone(),
            user: user.clone(),
            ..Request::default()
        }))
        .await;
        self.active = Some(Active {
            begin,
            user,
            session: None,
        });
        self.start_helper().await;
    }

    async fn end(&mut self, result: Result<(), AgentError>) {
        // Dropping its session stops a helper that is still waiting.
        if let Some(active) = self.active.take() {
            let _ = active.begin.reply.send(result).await;
            self.tell(Event::End).await;
        }
    }

    async fn handle(&mut self, wake: Wake) {
        match wake {
            Wake::Call(Call::Begin(begin)) => self.waiting.push_back(begin),
            Wake::Call(Call::Cancel(cookie)) => {
                let withdrawn = cancelled("polkit withdrew the request");
                if self
                    .active
                    .as_ref()
                    .is_some_and(|active| active.begin.cookie == cookie)
                {
                    self.end(withdrawn).await;
                } else if let Some(index) =
                    self.waiting.iter().position(|begin| begin.cookie == cookie)
                    && let Some(begin) = self.waiting.remove(index)
                {
                    let _ = begin.reply.send(withdrawn).await;
                }
            }
            // Its requests went with it, the waiting ones too.
            Wake::Polkit(_) => {
                self.waiting.clear();
                self.end(failed("polkit went away")).await;
            }
            Wake::Command(Command::Cancel) => {
                self.end(cancelled("the user dismissed the dialog")).await;
            }
            Wake::Command(Command::Respond(answer)) => {
                let sent = self
                    .active
                    .as_mut()
                    .and_then(|active| active.session.as_mut())
                    .map(|session| session.respond(&answer));
                if let Some(Err(error)) = sent {
                    eprintln!("gniri: polkit: cannot answer polkit's helper: {error}");
                }
            }
            Wake::Helper(number, line) if number == self.helper && self.active.is_some() => {
                match line {
                    Line::Prompt(prompt) => self.tell(Event::Prompt(prompt)).await,
                    Line::Info(text) => self.tell(Event::Info(text)).await,
                    Line::Error(text) => self.tell(Event::Error(text)).await,
                    // The helper has told polkit itself.
                    Line::Success => self.end(Ok(())).await,
                    Line::Failure => {
                        self.tell(Event::Denied).await;
                        self.start_helper().await;
                    }
                    // It went away without a verdict; another would too.
                    Line::Closed => {
                        self.end(failed("polkit's helper stopped without an answer"))
                            .await;
                    }
                }
            }
            Wake::Helper(..) => {}
        }
        while self.active.is_none()
            && let Some(next) = self.waiting.pop_front()
        {
            self.begin(next).await;
        }
    }
}

pub async fn run(
    connection: zbus::Connection,
    events: Sender<Event>,
    commands: Receiver<Command>,
    options: Options,
) -> zbus::Result<()> {
    let locale = options.locale.clone();
    let (calls, incoming) = async_channel::unbounded();
    connection.object_server().at(PATH, Agent { calls }).await?;

    let session_id = match &options.session_id {
        Some(id) => id.clone(),
        None => logind::session(&connection, None).await?.id().await?,
    };
    let authority = AuthorityProxy::new(&connection).await?;
    let register = async || {
        let subject = (
            "unix-session",
            HashMap::from([("session-id", Variant::from(session_id.as_str()))]),
        );
        let registered = authority.register_authentication_agent(&subject, &locale, PATH);
        bus::limited(PATIENCE, registered).await
    };
    if let Err(error) = bus::start(&connection, POLKIT).await {
        eprintln!("gniri: polkit: {error}");
    }
    let mut owners = Box::pin(bus::follow_owner(&connection, POLKIT).await?);
    if owners.next().await.flatten().is_some() {
        match register().await {
            // polkit may still take it.
            Err(error) if bus::timed_out(&error) => eprintln!("gniri: polkit: {error}"),
            registered => registered?,
        }
    }

    let (lines, helper_lines) = async_channel::unbounded();
    let mut wakes = merge(vec![
        Box::pin(incoming.map(Wake::Call)) as Wakes<Wake>,
        Box::pin(owners.map(|owner| Wake::Polkit(owner.is_some()))),
        Box::pin(commands.map(Wake::Command)),
        Box::pin(helper_lines.map(|(number, line)| Wake::Helper(number, line))),
    ]);
    let mut runner = Runner {
        options,
        events,
        lines,
        active: None,
        waiting: VecDeque::new(),
        helper: 0,
    };
    let (restarted, restarts) = async_channel::unbounded();
    let follow = async {
        while let Some(wake) = wakes.next().await {
            // The dialog closing its end means the agent is shutting down.
            if runner.events.is_closed() {
                break;
            }
            if let Wake::Polkit(true) = wake {
                let _ = restarted.send(()).await;
            }
            runner.handle(wake).await;
        }
    };
    // Beside the loop, as polkit may be slow to answer while it starts.
    let register_again = async {
        while restarts.recv().await.is_ok() {
            if let Err(error) = register().await {
                eprintln!("gniri: polkit: cannot register again: {error}");
            }
        }
    };
    futures_lite::future::or(follow, register_again).await;
    Ok(())
}
