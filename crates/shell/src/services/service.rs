// SPDX-License-Identifier: GPL-3.0-or-later

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use gniri_core::{Scheduler, Store};
use gniri_services::{Link, Model};
use gtk::glib;

/// Runs store notifications from the GLib main loop.
///
/// Default priority, which is ahead of GTK's layout and drawing: a state
/// change reaches the widgets before the frame that would show it.
struct GlibScheduler;

impl Scheduler for GlibScheduler {
    fn schedule(&self, task: Box<dyn FnOnce()>) {
        glib::idle_add_local_full(glib::Priority::DEFAULT, {
            let mut task = Some(task);
            move || {
                if let Some(task) = task.take() {
                    task();
                }
                glib::ControlFlow::Break
            }
        });
    }
}

/// The scheduler every store of this process shares.
pub fn scheduler() -> Rc<dyn Scheduler> {
    Rc::new(GlibScheduler)
}

/// The last commands the shell sent, in order, as text, with when they
/// were sent. Under a fixture nothing else happens to a command, so a test
/// can assert on what a click asked for (`gniri msg debug commands`).
#[derive(Clone, Default)]
pub struct CommandLog(Rc<RefCell<VecDeque<(i64, String)>>>);

impl CommandLog {
    /// About a working day of what a shell sends while nobody touches it,
    /// in about a megabyte.
    const KEPT: usize = 10_000;

    pub fn push(&self, service: &str, command: &dyn std::fmt::Debug) {
        let mut entries = self.0.borrow_mut();
        if entries.len() == Self::KEPT {
            entries.pop_front();
        }
        entries.push_back((glib::real_time(), format!("{service}: {command:?}")));
    }

    /// `{"at", "command"}` for each, oldest first; `at` is local time in
    /// ISO 8601.
    pub fn entries(&self) -> Vec<serde_json::Value> {
        self.0
            .borrow()
            .iter()
            .map(|(at, command)| {
                let micros = glib::TimeSpan::from_microseconds(at.rem_euclid(1_000_000));
                let at = glib::DateTime::from_unix_local(at.div_euclid(1_000_000))
                    .and_then(|at| at.add(micros))
                    .and_then(|at| at.format_iso8601())
                    .map(String::from)
                    .unwrap_or_default();
                serde_json::json!({ "at": at, "command": command })
            })
            .collect()
    }
}

/// One service as widgets see it: state to subscribe to and a way to ask
/// for changes.
pub struct Service<M: Model> {
    pub state: Store<M>,
    send: Box<dyn Fn(M::Command)>,
}

impl<M: Model> Service<M> {
    /// A service with no system behind it: a command only changes the state
    /// the way [`Model::predict`] says, and is logged.
    pub fn fake(
        name: &'static str,
        state: M,
        scheduler: &Rc<dyn Scheduler>,
        log: &CommandLog,
    ) -> Self {
        let state = Store::new(state, Rc::clone(scheduler));
        let send = {
            let (state, log) = (state.clone(), log.clone());
            move |command: M::Command| {
                log.push(name, &command);
                state.update(|current| current.predict(&command));
            }
        };
        Self {
            state,
            send: Box::new(send),
        }
    }

    /// A service fed by a running backend. Commands are predicted at once,
    /// so widgets respond without waiting for the system, and whatever the
    /// backend reports afterwards is the truth. Once the backend has
    /// stopped, commands are dropped instead, and the first one says so.
    pub fn live(
        name: &'static str,
        link: Link<M>,
        scheduler: &Rc<dyn Scheduler>,
        log: &CommandLog,
    ) -> Self
    where
        M: Default,
    {
        Self::live_then(name, link, scheduler, log, || {})
    }

    /// The same, running `ended` once the backend has stopped: its end of
    /// the events is closed.
    pub fn live_then(
        name: &'static str,
        link: Link<M>,
        scheduler: &Rc<dyn Scheduler>,
        log: &CommandLog,
        ended: impl FnOnce() + 'static,
    ) -> Self
    where
        M: Default,
    {
        let state = Store::new(M::default(), Rc::clone(scheduler));
        let Link { events, commands } = link;
        glib::spawn_future_local({
            let state = state.clone();
            async move {
                while let Ok(event) = events.recv().await {
                    state.update(|current| current.apply(event));
                }
                ended();
            }
        });
        let send = {
            let (state, log) = (state.clone(), log.clone());
            let told = Cell::new(false);
            move |command: M::Command| {
                log.push(name, &command);
                // The channel is unbounded: this only fails once the
                // backend has stopped. Then nothing will happen, so the
                // state keeps what the system last said instead of a
                // prediction no event will ever correct.
                if commands.try_send(command.clone()).is_ok() {
                    state.update(|current| current.predict(&command));
                } else if !told.replace(true) {
                    eprintln!(
                        "gniri: {name}: the backend has stopped; dropping {command:?} and every \
                         command after it"
                    );
                }
            }
        };
        Self {
            state,
            send: Box::new(send),
        }
    }

    pub fn send(&self, command: M::Command) {
        (self.send)(command);
    }

    /// Folds in an event as if the backend had reported it. For the debug
    /// interface, which has no system behind it to make things happen.
    pub fn inject(&self, event: M::Event) {
        self.state.update(|current| current.apply(event));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_log_keeps_the_latest_commands_with_when_they_were_sent() {
        let log = CommandLog::default();
        for number in 0..=CommandLog::KEPT {
            log.push("test", &number);
        }
        let entries = log.entries();
        assert_eq!(entries.len(), CommandLog::KEPT);
        assert_eq!(entries[0]["command"], "test: 1");
        assert_eq!(
            entries[CommandLog::KEPT - 1]["command"],
            format!("test: {}", CommandLog::KEPT)
        );
        let at = entries[0]["at"].as_str().unwrap();
        assert!(glib::DateTime::from_iso8601(at, None).is_ok(), "{at}");
    }
}
