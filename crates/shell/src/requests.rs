// SPDX-License-Identifier: GPL-3.0-or-later

//! Does what `gniri msg` asks of the shell.

use std::rc::Rc;

use gniri_services::session;
use serde_json::Value;

use crate::dialogs::{ModalGrab, Modals, end_session};
use crate::ipc::{ClaudeRequest, Pending, Reply, Request, Step, VolumeKey};
use crate::menus::ClaudeMenu;
use crate::outputs::Outputs;
use crate::quick_search::{self, QuickSearch};
use crate::services::Services;
use crate::{caffeine, claude, debug, keys, lock};

const DONE: Reply = Ok(Value::Null);

pub fn answer(
    app: &adw::Application,
    services: &Rc<Services>,
    outputs: &Rc<Outputs>,
    request: Request,
) -> Pending {
    let ask_to_end = |kind| {
        services.end_session.set(Some(kind));
        DONE
    };
    let reply = match request {
        Request::Volume { key } => change_volume(services, outputs, key),
        Request::Brightness { step } => change_brightness(services, outputs, step),
        Request::Caffeine { switch, minutes } => {
            // Only `gniri msg` holds the minutes to its range.
            let length = minutes.map(|minutes| minutes.saturating_mul(60));
            caffeine::request(services, switch, length).map(|()| Value::Null)
        }
        Request::Lock => {
            services.session.send(session::Command::Lock);
            DONE
        }
        Request::LogOut => ask_to_end(end_session::Kind::LogOut),
        Request::Restart => ask_to_end(end_session::Kind::Restart),
        Request::PowerOff => ask_to_end(end_session::Kind::PowerOff),
        Request::Apps => {
            toggle_apps(services);
            DONE
        }
        Request::Search => toggle_quick_search(services, outputs),
        Request::Claude { request } => ask_claude(services, outputs, request),
        Request::Debug { request } => return debug::answer(app, services, outputs, request),
        Request::LockNotifications(known) => {
            return Box::pin(lock::notifications::answer(Rc::clone(services), known));
        }
        Request::Modal => {
            // Until `serve` drops this, when the dialog's process closes the
            // connection.
            let grab = ModalGrab::push(&services.modals);
            return Box::pin(async move {
                let _grab = grab;
                std::future::pending().await
            });
        }
    };
    Box::pin(std::future::ready(reply))
}

fn change_volume(services: &Services, outputs: &Outputs, key: VolumeKey) -> Reply {
    let audio = &services.audio;
    let commands = audio.state.with(|state| match key {
        VolumeKey::Up => state.raise_output(),
        VolumeKey::Down => state.lower_output(),
        VolumeKey::Mute => state.toggle_output_mute(),
    });
    for command in commands.ok_or("there is no sound output")? {
        audio.send(command);
    }
    // The state holds the predicted result by now.
    if let Some(content) = audio.state.with(keys::volume_osd) {
        outputs.show_osd(&content);
    }
    DONE
}

fn change_brightness(services: &Services, outputs: &Outputs, step: Step) -> Reply {
    let steps = match step {
        Step::Up => 1,
        Step::Down => -1,
    };
    let brightness = &services.brightness;
    let command = brightness.state.with(|state| state.step(steps));
    brightness.send(command.ok_or("this screen's brightness cannot be set")?);
    if let Some(content) = brightness.state.with(keys::brightness_osd) {
        outputs.show_osd(&content);
    }
    DONE
}

fn toggle_apps(services: &Services) {
    let showing = services.niri.with(|niri| niri.overview_open)
        && services
            .overview
            .with(|overview| overview.apps && !overview.searching());
    if showing {
        services.close_overview();
    } else {
        services.overview.update(|overview| overview.set_apps(true));
        services.niri_action(niri_ipc::Action::OpenOverview {});
    }
}

fn toggle_quick_search(services: &Services, outputs: &Outputs) -> Reply {
    if services.quick_search.with(QuickSearch::is_open) {
        quick_search::close(services);
        return DONE;
    }
    // What was typed in the overview carries over; the overview closes, as
    // the quick search is not drawn over it.
    let query = if services.niri.with(|niri| niri.overview_open) {
        services.close_overview();
        services.overview.with(|overview| overview.query.clone())
    } else {
        String::new()
    };
    open_quick_search(services, outputs, None, &query)
}

/// Opens the quick search on `output`, or the output with niri's focused
/// workspace, with `query` typed. Open already, it stays where it is and
/// `query` is typed into it.
pub fn open_quick_search(
    services: &Services,
    outputs: &Outputs,
    output: Option<String>,
    query: &str,
) -> Reply {
    let output = output
        .or_else(|| services.quick_search.with(|state| state.output.clone()))
        .or_else(|| outputs.focused_output())
        .ok_or("there is no output")?;
    if services.session.state.with(|session| session.locked) {
        return Err("the screen is locked".to_owned());
    }
    // It would be drawn over the dialog without the keyboard, which stays
    // with the dialog.
    if services.modals.with(Modals::any) && !services.quick_search.with(QuickSearch::is_open) {
        return Err("a dialog is open".to_owned());
    }
    services.quick_search.update(|state| {
        if state.output.as_deref() == Some(output.as_str()) {
            state.set_query(query);
        } else {
            state.open(&output, query);
        }
    });
    DONE
}

fn ask_claude(services: &Rc<Services>, outputs: &Outputs, request: ClaudeRequest) -> Reply {
    match request {
        ClaudeRequest::Jump => {
            if !claude::card::engage(services) {
                claude::window::jump_next(services);
            }
        }
        ClaudeRequest::Menu => {
            if let Some(spot) = outputs.claude_indicator() {
                let menu = ClaudeMenu {
                    source: spot.indicator,
                    keyboard: true,
                    unfold: None,
                };
                services
                    .menus
                    .update(|menus| menus.toggle_claude(menu, spot.output.as_deref()));
            }
        }
        ClaudeRequest::List => {
            return services
                .claude
                .state
                .with(|state| serde_json::to_value(&state.sessions))
                .map_err(|error| error.to_string());
        }
        ClaudeRequest::Usage => {
            let now = services.unix_now();
            return services
                .claude
                .state
                .with(|state| serde_json::to_value(state.usage_at(now)))
                .map_err(|error| error.to_string());
        }
    }
    DONE
}
