// SPDX-License-Identifier: GPL-3.0-or-later

//! The session backend against python-dbusmock's logind, with a stand-in
//! for the screen locker.

mod common;

use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use common::{Follower, MockBus, TIMEOUT};
use futures_lite::future::block_on;
use gniri_services::bus::{PATIENCE, within};
use gniri_services::session::backend::{self, Options};
use gniri_services::session::locker::{Exit, Locker, Report};
use gniri_services::session::{self, Command};
use zbus::Variant;

const LOGIND: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION_PATH: &str = "/org/freedesktop/login1/session/c1";
const SESSION: &str = "org.freedesktop.login1.Session";
const MOCK: &str = "org.freedesktop.DBus.Mock";

/// A locker the test plays: each start hands the test the channel a real
/// locker would report on.
struct StandIn {
    starts: Sender<Sender<Report>>,
}

impl Locker for StandIn {
    fn start(&self, reports: Sender<Report>) {
        let _ = self.starts.send_blocking(reports);
    }
}

struct Setup {
    bus: MockBus,
    session: Follower<session::State>,
    starts: Receiver<Sender<Report>>,
}

/// The backend on `bus`, with the test for a locker.
fn start(bus: MockBus, lock_on_suspend: bool) -> Setup {
    let (starts_sender, starts) = async_channel::unbounded();
    let link = bus.run(move |connection, events, commands| {
        backend::run(
            connection,
            events,
            commands,
            Box::new(StandIn {
                starts: starts_sender,
            }),
            Options {
                session_id: Some("c1".to_owned()),
                lock_on_suspend,
            },
        )
    });
    Setup {
        bus,
        session: Follower::new(link),
        starts,
    }
}

fn setup(lock_on_suspend: bool) -> Option<Setup> {
    let mut bus = MockBus::start()?;
    bus.template(
        "logind",
        LOGIND,
        r#"{"CanReboot": "challenge", "CanPowerOff": "no"}"#,
    );
    bus.call(LOGIND, MANAGER_PATH, MOCK, "AddSeat", &("seat0"));
    bus.call(
        LOGIND,
        MANAGER_PATH,
        MOCK,
        "AddUser",
        &(1000u32, "ada", true),
    );
    bus.call(
        LOGIND,
        MANAGER_PATH,
        MOCK,
        "AddSession",
        &("c1", "seat0", 1000u32, "ada", true),
    );

    Some(start(bus, lock_on_suspend))
}

impl Setup {
    /// Waits for the backend to start a locker.
    fn started(&self) -> Sender<Report> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Ok(reports) = self.starts.try_recv() {
                return reports;
            }
            assert!(Instant::now() < deadline, "no locker was started");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn not_started(&self) {
        std::thread::sleep(Duration::from_millis(300));
        assert!(self.starts.try_recv().is_err(), "a locker was started");
    }

    /// Whether gniri holds logind back from sleeping.
    fn delays_sleep(&self) -> bool {
        let inhibitors: Vec<(String, String, String, String, u32, u32)> = self
            .bus
            .call(LOGIND, MANAGER_PATH, MANAGER, "ListInhibitors", &())
            .body()
            .deserialize()
            .expect("the inhibitors");
        inhibitors
            .iter()
            .any(|(what, who, _, mode, _, _)| what == "sleep" && who == "gniri" && mode == "delay")
    }

    fn wait_for_sleep_delay(&self, held: bool) {
        let deadline = Instant::now() + TIMEOUT;
        while self.delays_sleep() != held {
            assert!(
                Instant::now() < deadline,
                "the sleep inhibitor never became {held}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// logind announcing that the machine is about to sleep, or has woken.
    fn prepare_for_sleep(&self, start: bool) {
        self.bus.call(
            LOGIND,
            MANAGER_PATH,
            MOCK,
            "EmitSignal",
            &(MANAGER, "PrepareForSleep", "b", vec![Variant::Bool(start)]),
        );
    }

    /// Waits for logind's `LockedHint` to be `locked`: the backend sets it
    /// after it tells the shell.
    fn wait_for_locked_hint(&self, locked: bool) {
        let deadline = Instant::now() + TIMEOUT;
        while self
            .bus
            .property::<bool>(LOGIND, SESSION_PATH, SESSION, "LockedHint")
            != locked
        {
            assert!(
                Instant::now() < deadline,
                "the locked hint never became {locked}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn a_lock_request_starts_the_locker_and_its_reports_become_state() {
    let Some(mut setup) = setup(true) else {
        return;
    };
    setup
        .session
        .wait("what logind allows", |state| state.can_suspend);
    assert!(setup.session.state.can_restart, "challenge counts as yes");
    assert!(!setup.session.state.can_power_off);
    assert!(!setup.session.state.locked);

    // The command only asks logind; the locker starts on logind's signal,
    // as it would for `loginctl lock-session`.
    setup.session.send(Command::Lock);
    let locker = setup.started();
    assert!(!setup.session.state.locked, "not until the locker says so");
    locker.send_blocking(Report::Locked).unwrap();
    setup.session.wait("the lock", |state| state.locked);
    setup.wait_for_locked_hint(true);

    // A second request while one locker runs starts no second one.
    setup.session.send(Command::Lock);
    setup.not_started();

    locker.send_blocking(Report::Gone(Exit::Unlocked)).unwrap();
    setup.session.wait("the unlock", |state| !state.locked);
    setup.wait_for_locked_hint(false);
}

#[test]
fn sleep_waits_for_the_lock() {
    let Some(mut setup) = setup(true) else {
        return;
    };
    setup.session.wait("logind", |state| state.can_suspend);
    setup.wait_for_sleep_delay(true);

    // Going to sleep unlocked: the locker starts, and logind is held back
    // until the screen is covered.
    setup.prepare_for_sleep(true);
    let locker = setup.started();
    std::thread::sleep(Duration::from_millis(200));
    assert!(setup.delays_sleep(), "sleep must wait for the lock");
    locker.send_blocking(Report::Locked).unwrap();
    setup.session.wait("the lock", |state| state.locked);
    setup.wait_for_sleep_delay(false);

    // Awake again: ready to delay the next sleep.
    setup.prepare_for_sleep(false);
    setup.wait_for_sleep_delay(true);

    // Sleeping while already locked needs no waiting.
    setup.prepare_for_sleep(true);
    setup.wait_for_sleep_delay(false);
    setup.not_started();
}

#[test]
fn sleep_still_waits_after_the_screen_was_locked_and_unlocked() {
    let Some(mut setup) = setup(true) else {
        return;
    };
    setup.session.wait("logind", |state| state.can_suspend);
    setup.wait_for_sleep_delay(true);

    // Locked and unlocked again, with no sleep in between.
    setup.session.send(Command::Lock);
    let locker = setup.started();
    locker.send_blocking(Report::Locked).unwrap();
    setup.session.wait("the lock", |state| state.locked);
    locker.send_blocking(Report::Gone(Exit::Unlocked)).unwrap();
    setup.session.wait("the unlock", |state| !state.locked);
    assert!(setup.delays_sleep(), "the next sleep must wait for a lock");

    // A locker the compositor turned away changes nothing either.
    setup.session.send(Command::Lock);
    let refused = setup.started();
    refused.send_blocking(Report::Gone(Exit::Refused)).unwrap();
    setup.not_started();
    assert!(setup.delays_sleep(), "the next sleep must wait for a lock");

    // And the next sleep does wait.
    setup.prepare_for_sleep(true);
    let locker = setup.started();
    std::thread::sleep(Duration::from_millis(200));
    assert!(setup.delays_sleep(), "sleep must wait for the lock");
    locker.send_blocking(Report::Locked).unwrap();
    setup.wait_for_sleep_delay(false);
}

#[test]
fn a_locker_turned_away_does_not_hold_up_sleep() {
    let Some(mut setup) = setup(true) else {
        return;
    };
    setup.session.wait("logind", |state| state.can_suspend);
    setup.wait_for_sleep_delay(true);

    setup.prepare_for_sleep(true);
    let refused = setup.started();
    assert!(setup.delays_sleep());
    refused.send_blocking(Report::Gone(Exit::Refused)).unwrap();
    setup.wait_for_sleep_delay(false);

    setup.prepare_for_sleep(false);
    setup.wait_for_sleep_delay(true);
}

#[test]
fn without_lock_on_suspend_sleep_is_left_alone() {
    let Some(mut setup) = setup(false) else {
        return;
    };
    setup.session.wait("logind", |state| state.can_suspend);
    assert!(!setup.delays_sleep());
    setup.prepare_for_sleep(true);
    setup.not_started();
}

#[test]
fn a_locker_that_dies_is_started_again_and_one_refused_is_not() {
    let Some(mut setup) = setup(true) else {
        return;
    };
    setup.session.wait("logind", |state| state.can_suspend);

    setup.session.send(Command::Lock);
    let locker = setup.started();
    locker.send_blocking(Report::Locked).unwrap();
    setup.session.wait("the lock", |state| state.locked);

    // It crashes. The compositor keeps the screen locked, so the state
    // does too, and a new locker takes over.
    locker.send_blocking(Report::Gone(Exit::Failed)).unwrap();
    let second = setup.started();
    assert!(setup.session.state.locked);
    second.send_blocking(Report::Locked).unwrap();
    second.send_blocking(Report::Gone(Exit::Unlocked)).unwrap();
    setup.session.wait("the unlock", |state| !state.locked);

    // The compositor turning a locker away is final.
    setup.session.send(Command::Lock);
    let refused = setup.started();
    refused.send_blocking(Report::Gone(Exit::Refused)).unwrap();
    setup.not_started();
    assert!(!setup.session.state.locked);
}

#[test]
fn a_locker_given_up_on_gets_as_many_tries_the_next_time() {
    let Some(mut setup) = setup(true) else {
        return;
    };
    setup.session.wait("logind", |state| state.can_suspend);

    setup.session.send(Command::Lock);
    for _ in 0..6 {
        let locker = setup.started();
        locker.send_blocking(Report::Gone(Exit::Failed)).unwrap();
    }
    std::thread::sleep(Duration::from_millis(500));
    setup.not_started();

    setup.session.send(Command::Lock);
    let locker = setup.started();
    locker.send_blocking(Report::Gone(Exit::Failed)).unwrap();
    setup.started();
}

/// A logind that waits for the user to authenticate, and knows no session.
struct Authenticating {
    asked: Sender<()>,
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Authenticating {
    async fn power_off(&self, _interactive: bool) {
        let _ = self.asked.send(()).await;
        std::future::pending().await
    }
}

#[test]
fn the_screen_locks_while_logind_waits_for_a_password() {
    let Some(bus) = MockBus::start_empty() else {
        return;
    };
    let (asked, asks) = async_channel::unbounded();
    let logind = bus.connection();
    block_on(async {
        let server = logind.object_server();
        let manager = Authenticating { asked };
        server.at(MANAGER_PATH, manager).await.unwrap();
        logind.request_name(LOGIND).await.unwrap();
    });
    let setup = start(bus, true);
    setup.session.send(Command::PowerOff);
    let asked = block_on(within(TIMEOUT, asks.recv()));
    asked.expect("logind is asked in time").unwrap();
    setup.session.send(Command::Lock);
    setup.started();
}

/// A logind that never answers what the lock asks of it.
struct Silent;

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Silent {
    fn get_session(&self, _id: &str) -> zbus::OwnedObjectPath {
        SESSION_PATH.try_into().unwrap()
    }

    fn can_suspend(&self) -> String {
        "yes".to_owned()
    }

    async fn inhibit(&self, _what: &str, _who: &str, _why: &str, _mode: &str) -> zbus::OwnedFd {
        std::future::pending().await
    }
}

struct SilentSession;

#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl SilentSession {
    async fn lock(&self) {
        std::future::pending().await
    }

    async fn set_locked_hint(&self, _locked: bool) {
        std::future::pending().await
    }
}

#[test]
fn the_screen_locks_while_logind_does_not_answer() {
    let Some(bus) = MockBus::start_empty() else {
        return;
    };
    let logind = bus.connection();
    block_on(async {
        let server = logind.object_server();
        server.at(MANAGER_PATH, Silent).await.unwrap();
        server.at(SESSION_PATH, SilentSession).await.unwrap();
        logind.request_name(LOGIND).await.unwrap();
    });
    let mut setup = start(bus, true);
    // Asked once the session is found.
    setup.session.wait("logind", |state| state.can_suspend);
    setup.session.send(Command::Lock);
    let locker = setup.started();
    locker.send_blocking(Report::Locked).unwrap();
    let reported = Instant::now();
    setup.session.wait("the lock", |state| state.locked);
    assert!(
        reported.elapsed() < PATIENCE / 2,
        "the shell is told of the lock before logind is"
    );
}

/// A logind that answers what gniri asks it at login only once `answer`
/// is sent.
struct Slow {
    answer: Receiver<()>,
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Slow {
    async fn get_session(&self, _id: &str) -> zbus::OwnedObjectPath {
        let _ = self.answer.recv().await;
        zbus::OwnedObjectPath::try_from(SESSION_PATH).unwrap()
    }

    async fn can_suspend(&self) -> String {
        std::future::pending().await
    }
}

/// The session of [`Slow`], which reports each hint.
struct Hinted {
    hints: Sender<bool>,
}

#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl Hinted {
    async fn set_locked_hint(&self, locked: bool) {
        let _ = self.hints.send(locked).await;
    }
}

struct SlowLogind {
    _connection: zbus::Connection,
    /// Lets it answer.
    answer: Sender<()>,
    hinted: Receiver<bool>,
}

/// The backend with a [`Slow`] logind.
fn slow() -> Option<(Setup, SlowLogind)> {
    let bus = MockBus::start_empty()?;
    let (answer, answering) = async_channel::unbounded();
    let (hints, hinted) = async_channel::unbounded();
    let logind = bus.connection();
    block_on(async {
        let objects = logind.object_server();
        let slow = Slow { answer: answering };
        objects.at(MANAGER_PATH, slow).await.unwrap();
        objects.at(SESSION_PATH, Hinted { hints }).await.unwrap();
        logind.request_name(LOGIND).await.unwrap();
    });
    let logind = SlowLogind {
        _connection: logind,
        answer,
        hinted,
    };
    Some((start(bus, true), logind))
}

#[test]
fn the_screen_locks_while_logind_is_still_asked_about_the_session() {
    let Some((setup, _logind)) = slow() else {
        return;
    };
    setup.session.send(Command::Lock);
    setup.started();
}

#[test]
fn a_session_found_while_locked_is_hinted_locked() {
    let Some((mut setup, logind)) = slow() else {
        return;
    };
    setup.session.send(Command::Lock);
    let locker = setup.started();
    locker.send_blocking(Report::Locked).unwrap();
    setup.session.wait("the lock", |state| state.locked);
    logind.answer.send_blocking(()).unwrap();
    let hint = block_on(within(TIMEOUT, logind.hinted.recv()));
    assert_eq!(hint, Some(Ok(true)), "logind is told of the lock");
}
