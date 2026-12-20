// SPDX-License-Identifier: GPL-3.0-or-later

//! Where the sessions that want the user are, as seen from one screen: on
//! one of its workspaces, on another screen, or nowhere gniri can tell.

use std::collections::HashMap;
use std::rc::Rc;

use gniri_core::Subscription;
use gniri_services::claude::{Attention, State};
use gniri_services::niri::{self, Screen};

use super::window::{self, Learned};
use crate::services::Services;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    /// The way niri's `focus-monitor-left` and its like lead from one
    /// screen to the other: sideways between screens that share a height,
    /// up or down between those that share a width.
    pub fn between(from: &Screen, to: &Screen) -> Self {
        let overlap = |from: i32, from_size: i32, to: i32, to_size: i32| {
            from < to + to_size && to < from + from_size
        };
        let dx = (2 * to.x + to.width) - (2 * from.x + from.width);
        let dy = (2 * to.y + to.height) - (2 * from.y + from.height);
        let beside = overlap(from.y, from.height, to.y, to.height);
        let stacked = overlap(from.x, from.width, to.x, to.width);
        let sideways = if beside == stacked {
            dx.abs() >= dy.abs()
        } else {
            beside
        };
        match (sideways, dx < 0, dy < 0) {
            (true, true, _) => Self::Left,
            (true, false, _) => Self::Right,
            (false, _, true) => Self::Up,
            (false, _, false) => Self::Down,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Place {
    /// On this screen, on the workspace with this id.
    Workspace(u64),
    Screen(Direction),
    Unknown,
}

/// The session to go to in a place: the one that has waited longest of
/// those that want the user most.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Want {
    pub attention: Attention,
    pub session: String,
}

pub type Wants = HashMap<Place, Want>;

fn wants(
    state: &State,
    niri: &niri::State,
    learned: &Learned,
    screens: &[Screen],
    output: Option<&str>,
) -> Wants {
    let screen = |name: &str| screens.iter().find(|screen| screen.name == name);
    let place = |workspace: &niri::Workspace| {
        let there = workspace.output.as_deref();
        if output.is_none() || output == there {
            return Place::Workspace(workspace.id);
        }
        match (output.and_then(screen), there.and_then(screen)) {
            (Some(here), Some(there)) => Place::Screen(Direction::between(here, there)),
            _ => Place::Unknown,
        }
    };
    let mut found = Wants::new();
    for session in state.queue() {
        let place = window::find(session, niri, learned)
            .and_then(|id| niri.windows.iter().find(|window| window.id == id))
            .and_then(|window| {
                niri.workspaces
                    .iter()
                    .find(|workspace| Some(workspace.id) == window.workspace_id)
            })
            .map_or(Place::Unknown, place);
        found.entry(place).or_insert_with(|| Want {
            attention: session.attention(),
            session: session.id.clone(),
        });
    }
    found
}

/// Calls `changed` with what is wanted as seen from `output`, now and
/// whenever that changes.
pub fn follow(
    services: &Rc<Services>,
    output: Option<&str>,
    changed: impl Fn(&Wants) + 'static,
) -> Vec<Subscription> {
    let look = Rc::new({
        let (services, output) = (Rc::downgrade(services), output.map(str::to_owned));
        let last = std::cell::RefCell::new(None::<Wants>);
        move || {
            let Some(services) = services.upgrade() else {
                return;
            };
            let now = if services.config.with(|config| config.claude.enabled) {
                let (learned, screens) = (services.claude_windows.get(), services.screens.get());
                services.claude.state.with(|state| {
                    services
                        .niri
                        .with(|niri| wants(state, niri, &learned, &screens, output.as_deref()))
                })
            } else {
                Wants::new()
            };
            if last.borrow().as_ref() != Some(&now) {
                changed(&now);
                last.replace(Some(now));
            }
        }
    });
    look();
    vec![
        services.claude.state.subscribe({
            let look = Rc::clone(&look);
            move |_| look()
        }),
        services.claude_windows.subscribe({
            let look = Rc::clone(&look);
            move |_| look()
        }),
        services.screens.subscribe({
            let look = Rc::clone(&look);
            move |_| look()
        }),
        services.config.select(|config| config.claude.enabled, {
            let look = Rc::clone(&look);
            move |_| look()
        }),
        services.niri.select(
            |niri| {
                let windows: Vec<_> = niri
                    .windows
                    .iter()
                    .map(|window| (window.id, window.workspace_id, window::name(window)))
                    .collect();
                let workspaces: Vec<_> = niri
                    .workspaces
                    .iter()
                    .map(|workspace| (workspace.id, workspace.output.clone()))
                    .collect();
                (windows, workspaces)
            },
            move |_| look(),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use gniri_services::claude::{Session, Status};

    use super::*;

    fn screen(name: &str, x: i32, y: i32, width: i32, height: i32) -> Screen {
        Screen {
            name: name.to_owned(),
            x,
            y,
            width,
            height,
        }
    }

    /// An ultrawide to the left of a laptop with two screens, one above
    /// the other.
    fn screens() -> Vec<Screen> {
        vec![
            screen("wide", -3440, 0, 3440, 1440),
            screen("upper", 0, 0, 1920, 1200),
            screen("lower", 0, 1200, 1920, 1200),
        ]
    }

    #[test]
    fn screens_are_where_niris_binds_go() {
        let screens = screens();
        let [wide, upper, lower] = &screens[..] else {
            unreachable!()
        };
        assert_eq!(Direction::between(wide, upper), Direction::Right);
        assert_eq!(Direction::between(wide, lower), Direction::Right);
        assert_eq!(Direction::between(upper, wide), Direction::Left);
        assert_eq!(Direction::between(lower, wide), Direction::Left);
        assert_eq!(Direction::between(upper, lower), Direction::Down);
        assert_eq!(Direction::between(lower, upper), Direction::Up);
    }

    #[test]
    fn a_screen_at_a_corner_is_the_way_it_is_further() {
        let here = screen("here", 0, 0, 1000, 1000);
        let towards = |x, y| Direction::between(&here, &screen("there", x, y, 1000, 1000));
        assert_eq!(towards(3000, 1000), Direction::Right);
        assert_eq!(towards(-3000, -1000), Direction::Left);
        assert_eq!(towards(1000, 3000), Direction::Down);
        assert_eq!(towards(-1000, -3000), Direction::Up);
    }

    #[test]
    fn each_session_is_wanted_in_one_place_the_most_pressing_first() {
        let session = |name: &str, status, unread, since| Session {
            id: name.to_owned(),
            name: name.to_owned(),
            status,
            unread,
            since,
            ..Session::default()
        };
        let state = State {
            sessions: vec![
                session("finished", Status::Idle, true, 1),
                session("waits", Status::Waiting, false, 3),
                session("waits longer", Status::Waiting, false, 2),
                session("below", Status::Idle, true, 4),
                session("works", Status::Working, false, 5),
                session("nowhere", Status::Idle, true, 6),
            ],
            ..State::default()
        };
        let window = |id, workspace, title: &str| niri::Window {
            id,
            workspace_id: Some(workspace),
            title: Some(format!("✳ {title}")),
            ..niri::Window::default()
        };
        let workspace = |id, output: &str| niri::Workspace {
            id,
            output: Some(output.to_owned()),
            ..niri::Workspace::default()
        };
        let niri = niri::State {
            windows: vec![
                window(1, 10, "finished"),
                window(2, 10, "waits"),
                window(3, 10, "waits longer"),
                window(4, 30, "below"),
                window(5, 20, "works"),
            ],
            workspaces: vec![
                workspace(10, "wide"),
                workspace(20, "upper"),
                workspace(30, "lower"),
            ],
            ..niri::State::default()
        };
        let seen_from = |output: Option<&str>, screens: &[Screen]| {
            wants(&state, &niri, &Learned::new(), screens, output)
        };
        let want = |attention, session: &str| Want {
            attention,
            session: session.to_owned(),
        };
        let longest = want(Attention::Waiting, "waits longer");
        let below = want(Attention::Finished, "below");
        let nowhere = want(Attention::Finished, "nowhere");
        assert_eq!(
            seen_from(Some("upper"), &screens()),
            HashMap::from([
                (Place::Screen(Direction::Left), longest.clone()),
                (Place::Screen(Direction::Down), below.clone()),
                (Place::Unknown, nowhere.clone()),
            ])
        );
        assert_eq!(
            seen_from(Some("wide"), &screens()),
            HashMap::from([
                (Place::Workspace(10), longest.clone()),
                (Place::Screen(Direction::Right), below.clone()),
                (Place::Unknown, nowhere.clone()),
            ])
        );
        // A bar that does not know its screen has every workspace's dot.
        assert_eq!(
            seen_from(None, &[]),
            HashMap::from([
                (Place::Workspace(10), longest.clone()),
                (Place::Workspace(30), below),
                (Place::Unknown, nowhere),
            ])
        );
        // A screen nobody knows the place of.
        assert_eq!(
            seen_from(Some("lower"), &[])[&Place::Unknown],
            longest,
            "what waits comes before what finished"
        );
    }
}
