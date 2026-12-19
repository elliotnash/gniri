// SPDX-License-Identifier: GPL-3.0-or-later

//! Which window shows a session, and going there.
//!
//! Ghostty runs all its windows in one process, so the process tree names
//! no window. Claude Code titles its terminal "<status> <session name>",
//! which names the window whose front tab the session is in. Where titles
//! do not tell, Ghostty is asked to present the session's surface with an
//! activation token that carries no input event: niri marks the window
//! that presents itself as urgent instead of focusing it, which names it.
//! Each surface found is kept until its window closes.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::time::Duration;

use gniri_services::app_actions::{self, Parameter};
use gniri_services::claude::{Attention, Session};
use gniri_services::niri;
use gtk::{gio, glib};

use crate::services::Services;

/// Windows by the Ghostty surface found in them.
pub type Learned = BTreeMap<u64, u64>;

pub const GHOSTTY: &str = "com.mitchellh.ghostty";
const PRESENT_SURFACE: &str = "present-surface";
/// How long Ghostty gets to present a surface.
const PATIENCE: Duration = Duration::from_millis(1500);

/// A window title without the status Claude Code puts before the name.
pub fn titled(title: &str) -> &str {
    match title.split_once(' ') {
        Some((status, name)) if status.chars().all(|c| !c.is_alphanumeric()) => name,
        _ => title,
    }
}

/// The window that shows `session`, as far as can be told without asking.
pub fn find(session: &Session, niri: &niri::State, learned: &Learned) -> Option<u64> {
    if let Some(window) = session.surface.and_then(|surface| learned.get(&surface))
        && niri.windows.iter().any(|other| other.id == *window)
    {
        return Some(*window);
    }
    let candidates: Vec<&niri::Window> = niri
        .windows
        .iter()
        .filter(|window| session.terminal.is_none() || window.pid == session.terminal)
        .collect();
    if let [window] = named(&candidates, &session.name)[..] {
        return Some(window.id);
    }
    // A terminal that has a process for each window.
    match (session.terminal, &candidates[..]) {
        (Some(_), [window]) => Some(window.id),
        _ => None,
    }
}

/// Whether `session` is in the front tab of `window`.
pub fn in_front(session: &Session, window: &niri::Window) -> bool {
    window
        .title
        .as_deref()
        .is_some_and(|title| titled(title) == session.name)
}

/// What the sessions on each workspace want of the user, by workspace id.
pub fn attention_by_workspace(
    state: &gniri_services::claude::State,
    niri: &niri::State,
    learned: &Learned,
) -> HashMap<u64, Attention> {
    let mut found = HashMap::new();
    for session in &state.sessions {
        let attention = session.attention();
        if attention == Attention::None {
            continue;
        }
        let workspace = find(session, niri, learned).and_then(|id| {
            niri.windows
                .iter()
                .find(|window| window.id == id)
                .and_then(|window| window.workspace_id)
        });
        if let Some(workspace) = workspace {
            let most = found.entry(workspace).or_insert(attention);
            *most = (*most).max(attention);
        }
    }
    found
}

/// Whether the user is in `window`: it has the focus, or would have it but
/// for a layer surface that has the keyboard, during which niri reports no
/// focused window.
pub fn in_use(window: &niri::Window, niri: &niri::State) -> bool {
    if niri.windows.iter().any(|other| other.focused) {
        return window.focused;
    }
    let last = niri.windows.iter().map(|other| other.focus_time).max();
    window.focus_time.is_some()
        && last == Some(window.focus_time)
        && niri.workspaces.iter().any(|workspace| {
            Some(workspace.id) == window.workspace_id
                && workspace.active
                && workspace.output == niri.focused_output
        })
}

/// Whether the session is in front in the window that has the focus.
pub fn has_focus(services: &Services, session: &Session) -> bool {
    let learned = services.claude_windows.get();
    services.niri.with(|niri| {
        let Some(focused) = niri.windows.iter().find(|window| window.focused) else {
            return false;
        };
        find(session, niri, &learned) == Some(focused.id)
            && (focused.app_id.as_deref() != Some(GHOSTTY) || in_front(session, focused))
    })
}

fn named<'a>(windows: &[&'a niri::Window], name: &str) -> Vec<&'a niri::Window> {
    windows
        .iter()
        .copied()
        .filter(|window| window.title.as_deref().map(titled) == Some(name))
        .collect()
}

/// Shows the terminal `session` runs in, focused.
pub fn jump(services: &Rc<Services>, session: &Session) {
    services
        .claude
        .send(gniri_services::claude::Command::Seen(session.id.clone()));
    if session.background {
        services.run_in_terminal(&session.cwd, &["claude", "attach", session.short_id()]);
        return;
    }
    let learned = services.claude_windows.get();
    let found = services.niri.with(|niri| {
        let window = find(session, niri, &learned)?;
        niri.windows
            .iter()
            .find(|other| other.id == window)
            .cloned()
    });
    match (found, session.surface) {
        (Some(window), surface) => {
            services.focus_window(window.id);
            if let Some(surface) = surface
                && window.app_id.as_deref() == Some(GHOSTTY)
            {
                learn(services, surface, window.id);
                if !in_front(session, &window) {
                    present(services, surface, None);
                }
            }
        }
        (None, Some(surface)) => seek(services, surface),
        (None, None) => {}
    }
}

fn present(services: &Services, surface: u64, token: Option<String>) {
    services.app_actions.send(app_actions::Command::Activate {
        app: GHOSTTY.to_owned(),
        action: PRESENT_SURFACE.to_owned(),
        parameter: Some(Parameter::U64(surface)),
        token,
    });
}

pub fn learn(services: &Services, surface: u64, window: u64) {
    if services
        .claude_windows
        .with(|learned| learned.get(&surface).copied())
        != Some(window)
    {
        services
            .claude_windows
            .update(|learned| _ = learned.insert(surface, window));
    }
}

/// Has Ghostty present `surface` so that niri says which window it is in,
/// then focuses that window.
fn seek(services: &Rc<Services>, surface: u64) {
    if services.sandboxed {
        present(services, surface, None);
        return;
    }
    let services = Rc::clone(services);
    glib::spawn_future_local(async move {
        let token = gio::spawn_blocking(gniri_services::activation::urgent_token)
            .await
            .ok()
            .flatten();
        let Some(token) = token else {
            eprintln!("gniri: claude: no activation token to find a terminal with");
            return;
        };
        let urgent_before = urgent_terminals(&services.niri.get());
        let found: Rc<std::cell::RefCell<Option<gniri_core::Subscription>>> = Rc::default();
        let subscription = services.niri.subscribe({
            let (services, found) = (Rc::downgrade(&services), Rc::clone(&found));
            move |niri| {
                let Some(window) = urgent_terminals(niri)
                    .into_iter()
                    .find(|window| !urgent_before.contains(window))
                else {
                    return;
                };
                if let Some(services) = services.upgrade() {
                    learn(&services, surface, window);
                    services.focus_window(window);
                }
                found.borrow_mut().take();
            }
        });
        *found.borrow_mut() = Some(subscription);
        present(&services, surface, Some(token));
        glib::timeout_add_local_once(PATIENCE, move || drop(found.borrow_mut().take()));
    });
}

fn urgent_terminals(niri: &niri::State) -> Vec<u64> {
    niri.windows
        .iter()
        .filter(|window| window.urgent && window.app_id.as_deref() == Some(GHOSTTY))
        .map(|window| window.id)
        .collect()
}

/// Jumps to the session that has waited longest for the user, or, from
/// one of them, to the next. False when none waits.
pub fn jump_next(services: &Rc<Services>) -> bool {
    let state = services.claude.state.get();
    let queue = state.queue();
    if queue.is_empty() {
        return false;
    }
    let learned = services.claude_windows.get();
    let next = services.niri.with(|niri| {
        let focused = niri.windows.iter().find(|window| window.focused)?;
        let current = queue
            .iter()
            .position(|session| find(session, niri, &learned) == Some(focused.id))?;
        Some((current + 1) % queue.len())
    });
    jump(services, queue[next.unwrap_or(0)]);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: u64, pid: u32, title: &str) -> niri::Window {
        niri::Window {
            id,
            pid: Some(pid),
            app_id: Some(GHOSTTY.to_owned()),
            title: Some(title.to_owned()),
            ..niri::Window::default()
        }
    }

    fn session(name: &str, terminal: u32, surface: u64) -> Session {
        Session {
            name: name.to_owned(),
            terminal: Some(terminal),
            surface: Some(surface),
            ..Session::default()
        }
    }

    #[test]
    fn a_workspace_wants_what_its_most_pressing_session_wants() {
        use gniri_services::claude::{State, Status};

        let on = |id, workspace, title| niri::Window {
            workspace_id: Some(workspace),
            ..window(id, 50, title)
        };
        let niri = niri::State {
            windows: vec![
                on(1, 10, "✳ Waits"),
                on(2, 10, "✳ Finished"),
                on(3, 20, "✳ Finished too"),
                on(4, 30, "✳ Works"),
            ],
            ..niri::State::default()
        };
        let state = State {
            sessions: vec![
                Session {
                    status: Status::Waiting,
                    ..session("Waits", 50, 1)
                },
                Session {
                    unread: true,
                    ..session("Finished", 50, 2)
                },
                Session {
                    unread: true,
                    ..session("Finished too", 50, 3)
                },
                Session {
                    status: Status::Working,
                    ..session("Works", 50, 4)
                },
                Session {
                    status: Status::Waiting,
                    ..session("Nowhere", 50, 5)
                },
            ],
            ..State::default()
        };
        assert_eq!(
            attention_by_workspace(&state, &niri, &Learned::new()),
            HashMap::from([(10, Attention::Waiting), (20, Attention::Finished)])
        );
    }

    #[test]
    fn a_window_is_in_use_while_a_layer_surface_has_its_keyboard() {
        let workspace = |id, active| niri::Workspace {
            id,
            active,
            output: Some("eDP-1".to_owned()),
            ..niri::Workspace::default()
        };
        let used = |id, workspace, time| niri::Window {
            workspace_id: Some(workspace),
            focus_time: Some((time, 0)),
            ..window(id, 50, "")
        };
        let mut niri = niri::State {
            windows: vec![used(1, 10, 5), used(2, 10, 9), window(3, 50, "")],
            workspaces: vec![workspace(10, true), workspace(20, false)],
            focused_output: Some("eDP-1".to_owned()),
            ..niri::State::default()
        };
        let in_use = |niri: &niri::State| -> Vec<u64> {
            niri.windows
                .iter()
                .filter(|window| super::in_use(window, niri))
                .map(|window| window.id)
                .collect()
        };
        assert_eq!(in_use(&niri), [2]);
        niri.windows[0].focused = true;
        assert_eq!(in_use(&niri), [1]);
        // Gone to an empty workspace.
        niri.windows[0].focused = false;
        niri.workspaces[0].active = false;
        niri.workspaces[1].active = true;
        assert_eq!(in_use(&niri), [0; 0]);
    }

    #[test]
    fn the_status_before_a_name_is_not_part_of_it() {
        assert_eq!(titled("✳ Fix the tray"), "Fix the tray");
        assert_eq!(titled("◑ Fix the tray"), "Fix the tray");
        assert_eq!(titled("Fix the tray"), "Fix the tray");
        assert_eq!(titled("~/Code: fish"), "~/Code: fish");
    }

    #[test]
    fn a_session_is_found_by_what_was_learned_then_its_title_then_its_terminal() {
        let niri = niri::State {
            windows: vec![
                window(1, 50, "✳ Fix the tray"),
                window(2, 50, "◐ Write docs"),
                window(3, 50, "◐ Write docs"),
                window(4, 60, "foot"),
            ],
            ..niri::State::default()
        };
        let mut learned = Learned::new();
        assert_eq!(
            find(&session("Fix the tray", 50, 7), &niri, &learned),
            Some(1)
        );
        // Two windows of that name: only what was learned tells.
        assert_eq!(find(&session("Write docs", 50, 8), &niri, &learned), None);
        learned.insert(8, 3);
        assert_eq!(
            find(&session("Write docs", 50, 8), &niri, &learned),
            Some(3)
        );
        // A tab behind another, in a window whose title is the other's.
        assert_eq!(find(&session("Behind", 50, 9), &niri, &learned), None);
        // A terminal with a process for each window.
        assert_eq!(find(&session("Anything", 60, 1), &niri, &learned), Some(4));
        // What was learned of a window that closed does not count.
        learned.insert(9, 99);
        assert_eq!(find(&session("Behind", 50, 9), &niri, &learned), None);
    }
}
