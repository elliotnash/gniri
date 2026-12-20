// SPDX-License-Identifier: GPL-3.0-or-later

//! Tools for tests and for looking inside the running shell.

pub mod dump;
pub mod frames;
pub mod window;

use std::rc::Rc;
use std::time::{Duration, Instant};

use gniri_services::notifications::{Action, Event, Image, Incoming, Notification, Sound, Urgency};

use crate::ipc;
use crate::services::Services;

/// Delivers a notification as if an application had sent it over the bus,
/// and returns its id. This is how scenes and checks make notifications
/// under a fixture, where no notification server runs.
pub fn notify(services: &Rc<Services>, notify: ipc::Notify) -> u32 {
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
pub fn media(
    services: &Rc<Services>,
    status: Option<ipc::MediaStatus>,
    at: Option<f64>,
) -> Result<serde_json::Value, String> {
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
    Ok(serde_json::Value::Null)
}
