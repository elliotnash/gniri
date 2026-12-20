// SPDX-License-Identifier: GPL-3.0-or-later

//! Keeps the state file in step with what the services hold.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gniri_core::{Store, Subscription};
use gniri_services::apps;
use gniri_services::state::{self, Saved};

use super::Services;

#[derive(Clone, PartialEq)]
struct Snapshot {
    /// All but Night Light.
    saved: Saved,
    /// `None` while it is not available and nothing says whether it is on.
    night_light: Option<bool>,
}

impl Snapshot {
    fn take(services: &Services) -> Self {
        let layout = services.apps.state.with(|apps| apps.layout.clone());
        let restore = services.config.with(|config| config.caffeine.restore);
        Self {
            saved: Saved {
                do_not_disturb: services.do_not_disturb.state.with(|state| state.on),
                night_light: false,
                caffeine: services
                    .caffeine
                    .state
                    .with(|state| state.on)
                    .filter(|_| restore),
                apps: (layout != apps::Layout::default()).then_some(layout),
                search_hidden: services.search_hidden.get(),
                usage: services.usage.get(),
                choices: services.choices.get(),
                tray: services.tray_arrangement.get(),
            },
            night_light: services
                .night_light
                .state
                .with(|state| state.available.then_some(state.on)),
        }
    }
}

/// Writes the state file whenever something in it changes.
pub fn keep(services: &Rc<Services>, path: PathBuf) -> Vec<Subscription> {
    let changes = state::keep(path);
    let last = RefCell::new(Snapshot::take(services));
    let save: Rc<dyn Fn()> = Rc::new({
        let services = Rc::downgrade(services);
        move || {
            let Some(services) = services.upgrade() else {
                return;
            };
            let now = Snapshot::take(&services);
            if last.replace(now.clone()) == now {
                return;
            }
            let _ = changes.send(Box::new(move |saved| {
                *saved = Saved {
                    night_light: now.night_light.unwrap_or(saved.night_light),
                    ..now.saved
                };
            }));
        }
    });
    vec![
        after_change(&services.apps.state, &save),
        after_change(&services.do_not_disturb.state, &save),
        after_change(&services.night_light.state, &save),
        after_change(&services.caffeine.state, &save),
        after_change(&services.config, &save),
        after_change(&services.search_hidden, &save),
        after_change(&services.usage, &save),
        after_change(&services.choices, &save),
        after_change(&services.tray_arrangement, &save),
    ]
}

fn after_change<T: Clone + PartialEq + 'static>(
    store: &Store<T>,
    then: &Rc<dyn Fn()>,
) -> Subscription {
    let then = Rc::clone(then);
    store.subscribe(move |_| then())
}
