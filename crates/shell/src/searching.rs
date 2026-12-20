// SPDX-License-Identifier: GPL-3.0-or-later

//! Has what is typed in the overview and the quick search looked for.

use std::rc::Rc;

use gniri_core::Subscription;
use gniri_services::search::Command;

use crate::overview::Overview;
use crate::quick_search::{QuickSearch, path};
use crate::services::{Services, search_options};

pub fn start(services: &Rc<Services>) -> [Subscription; 6] {
    let ask = {
        let services = Rc::clone(services);
        move || ask(&services)
    };
    let expand = {
        let services = Rc::clone(services);
        move |expanded: &Option<String>| {
            let search = &services.search;
            if search.state.with(|state| state.expanded != *expanded) {
                search.send(Command::Expand(expanded.clone()));
            }
        }
    };
    let look_up = {
        let services = Rc::clone(services);
        move |path: &Option<String>| {
            if let Some(path) = path {
                path::look_up(&services, path);
            }
        }
    };
    let configure = {
        let services = Rc::clone(services);
        move |hidden: &Vec<String>| {
            let options = services
                .config
                .with(|config| search_options(config, hidden));
            services.search.send(Command::Configure(options));
        }
    };
    let forget = {
        let services = Rc::clone(services);
        move |learn: &bool| {
            if !learn {
                services.choices.set(Default::default());
            }
        }
    };
    [
        services.overview.select(Overview::terms, {
            let ask = ask.clone();
            move |_| ask()
        }),
        services
            .quick_search
            .select(|state| (state.is_open(), state.terms()), move |_| ask()),
        services.quick_search.select(QuickSearch::expanded, expand),
        services
            .quick_search
            .select(QuickSearch::path_to_find, look_up),
        services.search_hidden.subscribe(configure),
        // Now as well: the config file may have changed while gniri was not
        // running.
        services.config.select(|config| config.search.learn, forget),
    ]
}

/// Asks the search providers for what is typed: in the quick search while it
/// is open, else in the overview.
fn ask(services: &Services) {
    let terms = services
        .quick_search
        .with(|state| state.is_open().then(|| state.terms()))
        .unwrap_or_else(|| services.overview.with(Overview::terms));
    if services.search.state.with(|state| state.terms != terms) {
        services.search.send(Command::Search(terms));
    }
}
