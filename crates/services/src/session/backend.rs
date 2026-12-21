// SPDX-License-Identifier: GPL-3.0-or-later

use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use futures_lite::future::or;
use futures_lite::{Stream, StreamExt};
use zbus::OwnedFd;

use super::locker::{Exit, Locker, Report};
use super::{Command, Event};
use crate::bus::{self, PATIENCE, Wakes, merge};
use crate::logind::{self, ManagerProxy, SessionProxy};

type Session = SessionProxy<'static>;

/// A locker that keeps crashing is started again this often, then given
/// up on.
const MAX_FAILURES: u32 = 5;
const RETRY_DELAY: Duration = Duration::from_millis(500);

pub struct Options {
    /// This session's id (`XDG_SESSION_ID`), if known.
    pub session_id: Option<String>,
    pub lock_on_suspend: bool,
}

enum Wake {
    Command(Command),
    /// logind's `Lock` signal: someone asked for this session to be locked.
    LockRequested,
    /// logind's `PrepareForSleep`: true before sleeping, false after.
    Sleep(bool),
    Locker(Report),
    Retry,
    /// logind has found this session.
    Session(Session),
}

struct Lock<'a> {
    locker: Box<dyn Locker>,
    reports: Sender<Report>,
    retry_at: Option<Instant>,
    events: Sender<Event>,
    manager: ManagerProxy<'a>,
    session: Option<Session>,
    lock_on_suspend: bool,
    /// A locker process exists.
    running: bool,
    /// It has covered the screen.
    locked: bool,
    /// Crashes in a row.
    failures: u32,
    /// Holds logind back from sleeping while it is there.
    inhibitor: Option<OwnedFd>,
    /// logind has said that the machine is about to sleep, and not yet that
    /// it has woken.
    sleeping: bool,
}

impl Lock<'_> {
    fn start(&mut self) {
        if self.running {
            return;
        }
        self.running = true;
        self.locker.start(self.reports.clone());
    }

    /// Takes the inhibitor that makes logind wait before sleeping.
    async fn hold_sleep(&mut self) {
        if !self.lock_on_suspend || self.inhibitor.is_some() {
            return;
        }
        let reason = "gniri needs to lock the screen";
        let inhibitor = self.manager.inhibit("sleep", "gniri", reason, "delay");
        match bus::limited(PATIENCE, inhibitor).await {
            Ok(inhibitor) => self.inhibitor = Some(inhibitor),
            Err(error) => {
                eprintln!("gniri: session: cannot delay sleep to lock the screen first: {error}");
            }
        }
    }

    /// Lets a sleep that waits for the lock go ahead, by closing the
    /// inhibitor's descriptor. With none waiting the inhibitor stays, for
    /// the next one: the screen may be unlocked again by then.
    fn let_sleep(&mut self) {
        if self.sleeping {
            self.inhibitor = None;
        }
    }

    async fn set_locked(&mut self, locked: bool) -> bool {
        self.locked = locked;
        let told = self.events.send(Event::Locked(locked)).await.is_ok();
        self.hint().await;
        told
    }

    /// Other programs read the hint (`loginctl show-session`).
    async fn hint(&self) {
        if let Some(session) = &self.session
            && let Err(error) = bus::limited(PATIENCE, session.set_locked_hint(self.locked)).await
        {
            eprintln!("gniri: session: cannot set the locked hint: {error}");
        }
    }

    /// Returns false once the shell has gone away.
    async fn handle(&mut self, report: Report) -> bool {
        match report {
            Report::Locked => {
                self.failures = 0;
                self.let_sleep();
                self.set_locked(true).await
            }
            Report::Gone(exit) => {
                self.running = false;
                if exit == Exit::Failed && self.failures < MAX_FAILURES {
                    // A locker that dies after locking leaves the compositor
                    // showing nothing until another takes over; one that
                    // dies before was still asked for.
                    eprintln!("gniri: session: the screen locker failed; starting it again");
                    self.failures += 1;
                    self.retry_at = Some(Instant::now() + RETRY_DELAY);
                    return true;
                }
                self.failures = 0;
                match exit {
                    Exit::Unlocked => {}
                    Exit::Refused => {
                        eprintln!(
                            "gniri: session: the compositor would not lock the screen for gniri \
                             (another screen locker has it, or it has no session lock)"
                        );
                        self.let_sleep();
                    }
                    Exit::Failed => {
                        eprintln!(
                            "gniri: session: the screen locker keeps failing; giving up. If the \
                             screen stays locked, run `gniri lock` from another terminal."
                        );
                        self.let_sleep();
                    }
                }
                self.set_locked(false).await
            }
        }
    }
}

/// logind answers "yes", "challenge" (after authentication), "no" or "na".
/// GNOME offers the action for "challenge" too: logind then asks itself.
fn allowed(answer: zbus::Result<String>) -> bool {
    matches!(answer.as_deref(), Ok("yes" | "challenge"))
}

/// What logind lets the user do, which it may first ask polkit about.
async fn abilities(manager: &ManagerProxy<'_>) -> Event {
    Event::Abilities {
        suspend: allowed(manager.can_suspend().await),
        restart: allowed(manager.can_reboot().await),
        power_off: allowed(manager.can_power_off().await),
    }
}

/// This session in logind, handed to the loop, and logind's requests to
/// lock it.
async fn find_session(
    connection: &zbus::Connection,
    id: Option<&str>,
    found: &Sender<Session>,
) -> Option<impl Stream<Item = ()> + use<>> {
    // Without a session (logind missing, or gniri started outside of one)
    // suspending and locking on request still work.
    let session = match logind::session(connection, id).await {
        Ok(session) => session,
        Err(error) => {
            eprintln!("gniri: session: cannot find this session in logind: {error}");
            return None;
        }
    };
    let requests = session.receive_lock_requested().await;
    found.send(session).await.ok()?;
    match requests {
        Ok(requests) => Some(requests.map(drop)),
        Err(error) => {
            eprintln!("gniri: session: not listening for logind's Lock: {error}");
            None
        }
    }
}

/// Calls the `methods` of logind that may first have the user authenticate,
/// which takes as long as they like: the lock must not wait for that.
async fn call_interactive(manager: &ManagerProxy<'_>, methods: Receiver<&str>) {
    while let Ok(method) = methods.recv().await {
        if let Err(error) = manager.inner().call_method(method, &true).await {
            eprintln!("gniri: session: {method} failed: {error}");
        }
    }
}

pub async fn run(
    connection: zbus::Connection,
    events: Sender<Event>,
    commands: Receiver<Command>,
    locker: Box<dyn Locker>,
    options: Options,
) -> zbus::Result<()> {
    let manager = ManagerProxy::new(&connection).await?;
    let (reports, locker_reports) = async_channel::unbounded();
    let (found, sessions) = async_channel::unbounded();
    let (lock_requests, requested) = async_channel::unbounded();
    let mut wakes = merge(vec![
        Box::pin(commands.map(Wake::Command)) as Wakes<Wake>,
        Box::pin(locker_reports.map(Wake::Locker)),
        Box::pin(
            manager
                .receive_prepare_for_sleep()
                .await?
                .filter_map(|signal| signal.args().ok().map(|args| Wake::Sleep(args.start))),
        ),
        Box::pin(sessions.map(Wake::Session)),
        Box::pin(requested.map(|()| Wake::LockRequested)),
    ]);
    // Beside the loop: a logind slow to answer at login must not hold up a
    // lock.
    let told = events.clone();
    let ask_logind = async {
        let requests = find_session(&connection, options.session_id.as_deref(), &found).await;
        let _ = told.send(abilities(&manager).await).await;
        if let Some(mut requests) = requests {
            while requests.next().await.is_some() {
                let _ = lock_requests.send(()).await;
            }
        }
        std::future::pending::<()>().await;
    };

    let mut lock = Lock {
        locker,
        reports,
        retry_at: None,
        events,
        manager: manager.clone(),
        session: None,
        lock_on_suspend: options.lock_on_suspend,
        running: false,
        locked: false,
        failures: 0,
        inhibitor: None,
        sleeping: false,
    };
    lock.hold_sleep().await;

    let (calls, called) = async_channel::unbounded();
    let call = |method| {
        let _ = calls.try_send(method);
    };
    let follow = async {
        loop {
            let retry = async {
                bus::until(lock.retry_at).await;
                Some(Wake::Retry)
            };
            let Some(wake) = or(retry, wakes.next()).await else {
                break;
            };
            match wake {
                Wake::Command(Command::Suspend) => call("Suspend"),
                Wake::Command(Command::Restart) => call("Reboot"),
                Wake::Command(Command::PowerOff) => call("PowerOff"),
                Wake::Command(Command::Lock) => match &lock.session {
                    Some(session) => {
                        if let Err(error) = bus::limited(PATIENCE, session.lock()).await {
                            eprintln!("gniri: session: Lock failed: {error}");
                            // Without logind's signal, lock all the same.
                            lock.start();
                        }
                    }
                    None => lock.start(),
                },
                Wake::Command(Command::SetLockOnSuspend(wanted)) => {
                    lock.lock_on_suspend = wanted;
                    if wanted {
                        lock.hold_sleep().await;
                    } else {
                        lock.inhibitor = None;
                    }
                }
                Wake::LockRequested => lock.start(),
                Wake::Retry => {
                    lock.retry_at = None;
                    lock.start();
                }
                Wake::Sleep(true) => {
                    lock.sleeping = true;
                    if lock.lock_on_suspend && !lock.locked {
                        // The inhibitor goes once the locker says "locked".
                        lock.start();
                    } else {
                        lock.let_sleep();
                    }
                }
                Wake::Sleep(false) => {
                    lock.sleeping = false;
                    lock.hold_sleep().await;
                }
                Wake::Locker(report) => {
                    if !lock.handle(report).await {
                        break; // The shell went away.
                    }
                }
                Wake::Session(session) => {
                    lock.session = Some(session);
                    if lock.locked {
                        lock.hint().await;
                    }
                }
            }
        }
    };
    or(follow, or(call_interactive(&manager, called), ask_logind)).await;
    Ok(())
}
