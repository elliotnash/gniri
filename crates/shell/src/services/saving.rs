// SPDX-License-Identifier: GPL-3.0-or-later

//! The state file, kept in step with what the services hold.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use gniri_services::{apps, state};

use super::Services;

impl Services {
    /// Writes the state file whenever something in it changes. Under a
    /// fixture nothing is written: a scene's state is the scene's.
    pub(super) fn keep_saving(self: &Rc<Self>, path: PathBuf) {
        let changes = state::keep(path);
        let save = {
            let services = Rc::downgrade(self);
            move || {
                let Some(services) = services.upgrade() else {
                    return;
                };
                let layout = services.apps.state.with(|apps| apps.layout.clone());
                let night_light = services
                    .night_light
                    .state
                    .with(|state| state.available.then_some(state.on));
                let now = state::Saved {
                    do_not_disturb: services.do_not_disturb.state.with(|state| state.on),
                    night_light: night_light.unwrap_or_default(),
                    caffeine: services
                        .caffeine
                        .state
                        .with(|state| state.on)
                        .filter(|_| services.config.with(|config| config.caffeine.restore)),
                    apps: (layout != apps::Layout::default()).then_some(layout),
                    search_hidden: services.search_hidden.get(),
                    usage: services.usage.get(),
                    choices: services.choices.get(),
                    tray: services.tray_arrangement.get(),
                };
                let _ = changes.send(Box::new(move |saved| {
                    *saved = state::Saved {
                        // While it is not available nothing says whether it
                        // was on.
                        night_light: night_light.unwrap_or(saved.night_light),
                        ..now
                    };
                }));
            }
        };
        // `select` calls back at once with the present value; that is no
        // change to write down.
        let after_first = |save: Rc<dyn Fn()>| {
            let first = Cell::new(true);
            move || {
                if !first.replace(false) {
                    save();
                }
            }
        };
        let save: Rc<dyn Fn()> = Rc::new(save);
        let subscriptions = vec![
            self.apps.state.select(|apps| apps.layout.clone(), {
                let save = after_first(Rc::clone(&save));
                move |_| save()
            }),
            self.do_not_disturb.state.select(|state| state.on, {
                let save = after_first(Rc::clone(&save));
                move |_| save()
            }),
            self.caffeine.state.select(|state| state.on, {
                let save = after_first(Rc::clone(&save));
                move |_| save()
            }),
            self.config.select(|config| config.caffeine.restore, {
                let save = after_first(Rc::clone(&save));
                move |_| save()
            }),
            self.search_hidden.select(Clone::clone, {
                let save = after_first(Rc::clone(&save));
                move |_| save()
            }),
            self.usage.select(Clone::clone, {
                let save = after_first(Rc::clone(&save));
                move |_| save()
            }),
            self.choices.select(Clone::clone, {
                let save = after_first(Rc::clone(&save));
                move |_| save()
            }),
            self.tray_arrangement.select(Clone::clone, {
                let save = after_first(Rc::clone(&save));
                move |_| save()
            }),
            self.night_light
                .state
                .select(|state| state.available.then_some(state.on), {
                    let save = after_first(Rc::clone(&save));
                    move |_| save()
                }),
        ];
        self._saving.replace(subscriptions);
    }
}
