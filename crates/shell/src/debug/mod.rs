// SPDX-License-Identifier: GPL-3.0-or-later

//! `gniri msg debug`: tools for tests and for looking inside the running
//! shell.

pub mod dump;
mod frames;
pub mod window;

use std::rc::Rc;
use std::time::{Duration, Instant};

use gniri_services::notifications::{Action, Event, Image, Incoming, Notification, Sound, Urgency};
use gniri_services::{bluetooth, idle, network, session};
use serde::Serialize;
use serde_json::Value;

use crate::ipc::{self, DebugRequest, Pending, Reply, Request};
use crate::menus::Menus;
use crate::outputs::Outputs;
use crate::overview::Overview;
use crate::services::Services;
use crate::surfaces::osd;
use crate::{monitors, panel, ready, requests};

const DONE: Reply = Ok(Value::Null);

fn json(value: impl Serialize) -> Reply {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

/// What the lock screen and the polkit agent answer, and only in a scene.
pub fn inspect(app: &adw::Application, request: &Request) -> Pending {
    let reply = match request {
        Request::Debug {
            request: DebugRequest::Sync,
        } => return Box::pin(ready::sync(app.clone())),
        Request::Debug {
            request: DebugRequest::DumpTree,
        } => json(dump::dump(app)),
        _ => Err("this process only answers dump-tree and sync".to_owned()),
    };
    Box::pin(std::future::ready(reply))
}

pub fn answer(
    app: &adw::Application,
    services: &Rc<Services>,
    outputs: &Rc<Outputs>,
    request: DebugRequest,
) -> Pending {
    let reply = match request {
        DebugRequest::Sync => return Box::pin(ready::sync(app.clone())),
        DebugRequest::DumpTree => json(dump::dump(app)),
        DebugRequest::Commands => Ok(Value::Array(services.commands.entries())),
        DebugRequest::Frames => json(frames::take(app)),
        DebugRequest::OpenMenu { menu, output } => {
            let output = output.or_else(|| outputs.default_output());
            services
                .menus
                .update(|menus| menus.open(menu, output.as_deref()));
            DONE
        }
        DebugRequest::OpenSubmenu { submenu } => {
            if services.menus.with(|menus| menus.open.is_some()) {
                services
                    .menus
                    .update(|menus| menus.set_submenu(Some(submenu)));
                DONE
            } else {
                Err("no menu is open".to_owned())
            }
        }
        DebugRequest::OpenGroup { source } => {
            if services.menus.with(Menus::date_menu) {
                services.menus.update(|menus| menus.set_group(Some(source)));
                DONE
            } else {
                Err("the date menu is not open".to_owned())
            }
        }
        DebugRequest::OpenTrayMenu { item, output } => {
            let output = output.or_else(|| outputs.default_output());
            panel::open_tray_menu(output.as_deref(), item.as_deref()).map(|()| Value::Null)
        }
        DebugRequest::CloseMenu => {
            services.menus.update(Menus::close);
            DONE
        }
        DebugRequest::Osd { icon, label, level } => {
            outputs.show_osd(&osd::Content {
                icon,
                label,
                level: level.map(|level| (level, level.max(1.0))),
            });
            DONE
        }
        DebugRequest::Notify(notification) => json(notify(services, notification)),
        DebugRequest::CloseDialog => {
            services.end_session.set(None);
            // The agents' dialogs go as when their request is withdrawn.
            services.network_agent.inject(network::agent::Event::End);
            services
                .bluetooth_agent
                .inject(bluetooth::agent::Event::End);
            DONE
        }
        DebugRequest::ShowApps { off } => {
            services.overview.update(|overview| overview.set_apps(!off));
            DONE
        }
        DebugRequest::Search { text, quiet } => {
            services.overview.update(|overview| {
                overview.set_query(&text);
                overview.quiet = quiet;
            });
            DONE
        }
        DebugRequest::Page { page } => {
            services.overview.update(|overview| overview.page = page);
            DONE
        }
        DebugRequest::QuickSearch { text, output } => {
            requests::open_quick_search(services, outputs, output, &text)
        }
        DebugRequest::OpenFolder { folder } => {
            services
                .overview
                .update(|overview| overview.open_folder(&folder));
            DONE
        }
        DebugRequest::CloseFolder => {
            services.overview.update(Overview::close_folder);
            DONE
        }
        DebugRequest::Pairing(pairing) => {
            let question = bluetooth::agent::Event::Begin(pairing.request());
            services.bluetooth_agent.inject(question);
            DONE
        }
        DebugRequest::Unplug { back } => {
            monitors::set_unplugged(!back);
            DONE
        }
        DebugRequest::Locked { off } => {
            services.session.inject(session::Event::Locked(!off));
            DONE
        }
        DebugRequest::Idle { timer, resumed } => {
            let event = if resumed {
                idle::Event::Resumed
            } else {
                idle::Event::Idle
            };
            services.idle.inject(event(timer.timer()));
            DONE
        }
        DebugRequest::ClaudeTurn { session, answer } => claude_turn(services, &session, answer),
        DebugRequest::Media { status, at } => media(services, status, at),
    };
    Box::pin(std::future::ready(reply))
}

/// Has a session work and finish a turn.
fn claude_turn(services: &Services, session: &str, answer: Option<String>) -> Reply {
    use gniri_services::claude::{Event, Status};
    let mut sessions = services.claude.state.with(|state| state.sessions.clone());
    let Some(index) = sessions.iter().position(|other| other.id == session) else {
        return Err(format!("there is no session {session}"));
    };
    sessions[index].status = Status::Working;
    sessions[index].unread = false;
    services.claude.inject(Event::Sessions(sessions.clone()));
    let turn = &mut sessions[index];
    turn.status = Status::Idle;
    turn.unread = true;
    turn.since = services.unix_now() * 1000;
    if answer.is_some() {
        turn.answer = answer;
    }
    services.claude.inject(Event::Sessions(sessions));
    DONE
}

/// Delivers a notification as if an application had sent it over the bus,
/// and returns its id. This is how scenes and checks make notifications
/// under a fixture, where no notification server runs.
fn notify(services: &Rc<Services>, notify: ipc::Notify) -> u32 {
    let id = notify.replaces.unwrap_or_else(|| {
        services
            .notifications
            .state
            .with(|state| state.ids().into_iter().max().unwrap_or(0) + 1)
    });
    let mut actions = Vec::new();
    let mut default_action = false;
    for action in &notify.actions {
        let (key, label) = action.split_once('=').unwrap_or((action, action));
        if key == "default" {
            default_action = true;
        } else {
            actions.push(Action {
                key: key.to_owned(),
                label: label.to_owned(),
            });
        }
    }
    let incoming = Incoming {
        notification: Notification {
            id,
            title: notify.summary,
            body: notify.body,
            image: notify.image.as_deref().and_then(Image::from_hint),
            urgency: match notify.urgency {
                ipc::Urgency::Low => Urgency::Low,
                ipc::Urgency::Normal => Urgency::Normal,
                ipc::Urgency::Critical => Urgency::Critical,
            },
            actions,
            default_action,
            resident: notify.resident,
            transient: notify.transient,
            acknowledged: false,
            sound: notify.sound.map(Sound::Name),
            system: notify.system,
            time: services.time.get(),
        },
        source_key: format!("debug:{}", notify.app),
        source_title: notify.app,
        source_icon: notify.icon.as_deref().and_then(Image::from_hint),
        source_app: None,
    };
    services
        .notifications
        .inject(Event::Notify(Box::new(incoming)));
    id
}

/// Has the first media player do something, as if it had said so.
fn media(services: &Rc<Services>, status: Option<ipc::MediaStatus>, at: Option<f64>) -> Reply {
    use gniri_services::mpris::{Event, Position, Status};
    let mut player = services
        .mpris
        .state
        .with(|state| state.players.first().cloned())
        .ok_or("there is no media player")?;
    if let Some(status) = status {
        player.status = match status {
            ipc::MediaStatus::Playing => Status::Playing,
            ipc::MediaStatus::Paused => Status::Paused,
            ipc::MediaStatus::Stopped => Status::Stopped,
        };
    }
    let now = Instant::now();
    let at = match at {
        Some(at) => Duration::try_from_secs_f64(at).map_err(|error| error.to_string())?,
        None => player.position.at(now),
    };
    player.position = if player.status == Status::Playing {
        Position::running(at, now, 1.0)
    } else {
        Position::resting(at)
    };
    services.mpris.inject(Event::Player(Box::new(player)));
    DONE
}
