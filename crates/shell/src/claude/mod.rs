// SPDX-License-Identifier: GPL-3.0-or-later

//! Claude Code's sessions in the shell. The service
//! (`gniri_services::claude`) reads what they are doing when told that
//! something changed; this tells it, and says when the user has seen a
//! session.

pub mod card;
pub mod menu;
pub mod peek;
pub mod window;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gniri_core::Subscription;
use gniri_services::claude::{self, Attention, Command, Part};
use gtk::gio::prelude::*;
use gtk::{gio, glib};

use crate::services::Services;

/// How long a burst of changes to the session records takes to settle.
const SETTLE: Duration = Duration::from_millis(100);
/// A process that ends or stops changes no file.
const LIVENESS: Duration = Duration::from_secs(5);
const HISTORY: Duration = Duration::from_secs(60);

/// Keeps the service told while it lives.
pub struct Watch {
    _monitors: Vec<gio::FileMonitor>,
    _ticks: Vec<TimeoutGuard>,
    _subscriptions: Vec<Subscription>,
}

struct TimeoutGuard(Option<glib::SourceId>);

impl Drop for TimeoutGuard {
    fn drop(&mut self) {
        if let Some(source) = self.0.take() {
            source.remove();
        }
    }
}

pub fn start(services: &Rc<Services>) -> Watch {
    let mut subscriptions = follow_focus(services);
    subscriptions.extend(mark_unseen(services));
    subscriptions.push(forget_closed(services));
    if services.sandboxed {
        return Watch {
            _monitors: Vec::new(),
            _ticks: Vec::new(),
            _subscriptions: subscriptions,
        };
    }
    let mut monitors = Vec::new();
    if let Some(dir) = claude::claude_dir() {
        monitors.extend(watch(services, &dir.join("sessions"), Part::Sessions));
    }
    if let Some(dir) = claude::computer_use::dir() {
        monitors.extend(watch(services, &dir, Part::ComputerUse));
    }
    let ticks = [(LIVENESS, Part::Sessions), (HISTORY, Part::History)]
        .into_iter()
        .map(|(every, part)| {
            let services = Rc::downgrade(services);
            TimeoutGuard(Some(glib::timeout_add_local(
                every,
                move || match services.upgrade() {
                    Some(services) => {
                        services.claude.send(Command::Refresh(part));
                        glib::ControlFlow::Continue
                    }
                    None => glib::ControlFlow::Break,
                },
            )))
        })
        .collect();
    Watch {
        _monitors: monitors,
        _ticks: ticks,
        _subscriptions: subscriptions,
    }
}

/// Has `part` read again after `dir` changes, once the changes settle.
fn watch(services: &Rc<Services>, dir: &Path, part: Part) -> Option<gio::FileMonitor> {
    let monitor = gio::File::for_path(dir)
        .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        .inspect_err(|error| eprintln!("gniri: cannot watch {}: {error}", dir.display()))
        .ok()?;
    let pending: Rc<Cell<u64>> = Rc::default();
    let services = Rc::downgrade(services);
    monitor.connect_changed(move |_, _, _, _| {
        let number = pending.get() + 1;
        pending.set(number);
        let (services, pending) = (services.clone(), Rc::clone(&pending));
        glib::timeout_add_local_once(SETTLE, move || {
            if pending.get() == number
                && let Some(services) = services.upgrade()
            {
                services.claude.send(Command::Refresh(part));
            }
        });
    });
    Some(monitor)
}

/// A session in the front tab of the focused window is seen: its finished
/// turn is read, and its surface is in that window.
fn follow_focus(services: &Rc<Services>) -> Vec<Subscription> {
    let check = {
        let services = Rc::downgrade(services);
        move || {
            let Some(services) = services.upgrade() else {
                return;
            };
            let Some(focused) = services
                .niri
                .with(|niri| niri.windows.iter().find(|window| window.focused).cloned())
            else {
                return;
            };
            let sessions = services.claude.state.with(|state| {
                state
                    .sessions
                    .iter()
                    .filter(|session| window::in_front(session, &focused))
                    .map(|session| (session.id.clone(), session.unread, session.surface))
                    .collect::<Vec<_>>()
            });
            for (id, unread, surface) in sessions {
                if unread {
                    services.claude.send(Command::Seen(id));
                }
                if let Some(surface) = surface
                    && focused.app_id.as_deref() == Some(window::GHOSTTY)
                {
                    window::learn(&services, surface, focused.id);
                }
            }
        }
    };
    let on_niri = services.niri.select(
        |niri| {
            niri.windows
                .iter()
                .find(|window| window.focused)
                .map(|window| (window.id, window.title.clone()))
        },
        {
            let check = check.clone();
            move |_| check()
        },
    );
    let on_sessions = services.claude.state.subscribe(move |_| check());
    vec![on_niri, on_sessions]
}

/// The window of a session that finished a turn while the user was
/// elsewhere is urgent in niri, which clears that as the window takes the
/// focus. A turn marks its window once.
fn mark_unseen(services: &Rc<Services>) -> Vec<Subscription> {
    let marked: Rc<RefCell<HashMap<String, u64>>> = Rc::default();
    let check = {
        let services = Rc::downgrade(services);
        move || {
            let Some(services) = services.upgrade() else {
                return;
            };
            let learned = services.claude_windows.get();
            services.niri.with(|niri| {
                let unseen: HashMap<String, Option<u64>> = services.claude.state.with(|state| {
                    state
                        .sessions
                        .iter()
                        .filter(|session| session.attention() == Attention::Finished)
                        .map(|session| (session.id.clone(), window::find(session, niri, &learned)))
                        .collect()
                });
                let window = |id: u64| niri.windows.iter().find(|window| window.id == id);
                let mut marked = marked.borrow_mut();
                marked.retain(|session, id| {
                    let keep = unseen.contains_key(session) && window(*id).is_some();
                    if !keep && window(*id).is_some_and(|window| window.urgent) {
                        services.set_window_urgent(*id, false);
                    }
                    keep
                });
                for (session, id) in unseen {
                    if let Some(id) = id
                        && !marked.contains_key(&session)
                        && window(id).is_some_and(|window| !window.focused)
                    {
                        services.set_window_urgent(id, true);
                        marked.insert(session, id);
                    }
                }
            });
        }
    };
    let on_niri = services.niri.select(
        |niri| {
            niri.windows
                .iter()
                .map(|window| (window.id, window.title.clone(), window.focused))
                .collect::<Vec<_>>()
        },
        {
            let check = check.clone();
            move |_| check()
        },
    );
    let on_sessions = services.claude.state.subscribe(move |_| check());
    vec![on_niri, on_sessions]
}

/// What was learned of a window goes with it.
fn forget_closed(services: &Rc<Services>) -> Subscription {
    let learned = services.claude_windows.clone();
    services.niri.select(
        |niri| {
            niri.windows
                .iter()
                .map(|window| window.id)
                .collect::<Vec<_>>()
        },
        move |windows| {
            let stale = learned.with(|learned| learned.values().any(|id| !windows.contains(id)));
            if stale {
                learned.update(|learned| learned.retain(|_, id| windows.contains(id)));
            }
        },
    )
}
