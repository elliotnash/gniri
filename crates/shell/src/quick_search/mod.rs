// SPDX-License-Identifier: GPL-3.0-or-later

//! The quick search: a card over the desktop that searches what the
//! overview's search does, and some more, without opening the overview
//! (`gniri msg search`, Super+Space).
//!
//! GNOME Shell has no such thing; it follows GNOME's design for its search
//! (`os-mockups/search/shell-search.svg`), with filters and the recent
//! applications from its sketches of a command search. The surface it is
//! drawn on is `surfaces::quick_search`.

pub mod actions;
pub mod menu;
pub mod path;
pub mod results;
pub mod selection;

use std::rc::Rc;

use gniri_core::tr;
use gniri_services::search;

use crate::services::Services;
use actions::Action;
use path::{Lookup, Place};
use results::Target;

/// A kind of result the quick search can be filtered to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Section {
    Apps,
    Windows,
    /// Claude Code's sessions.
    Claude,
    /// A search provider's results, by its desktop entry id.
    Provider(String),
}

/// What the quick search shows. One for all outputs: it is open on one at
/// a time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuickSearch {
    /// The output it is open on, while it is open.
    pub output: Option<String>,
    /// What is typed.
    pub query: String,
    /// What the keys have moved to. It stays chosen as results come and go.
    pub selected: Option<Target>,
    /// The kind of result it shows alone, with all there is of it.
    pub filter: Option<Section>,
    /// What the path that is typed leads to, if it is one.
    pub lookup: Lookup,
}

impl QuickSearch {
    pub fn is_open(&self) -> bool {
        self.output.is_some()
    }

    /// Opens it on `output` with `query` typed, or moves it there.
    pub fn open(&mut self, output: &str, query: &str) {
        *self = Self {
            output: Some(output.to_owned()),
            query: query.to_owned(),
            lookup: Lookup::of(query),
            ..Self::default()
        };
    }

    /// Closes it; it opens empty the next time.
    pub fn close(&mut self) {
        *self = Self::default();
    }

    /// The terms of the search, as the overview splits them.
    pub fn terms(&self) -> Vec<String> {
        self.query.split_whitespace().map(str::to_owned).collect()
    }

    /// What is typed changed: what was chosen is forgotten, the filter
    /// stays.
    pub fn set_query(&mut self, query: &str) {
        if self.query != query {
            query.clone_into(&mut self.query);
            self.selected = None;
            self.lookup = Lookup::of(query);
        }
    }

    /// The path that is to be looked up.
    pub fn path_to_find(&self) -> Option<String> {
        (self.lookup == Lookup::Pending).then(|| self.query.clone())
    }

    /// What `query` leads to was found, or that it leads nowhere.
    pub fn found(&mut self, query: &str, place: Option<Place>) {
        if self.query == query && self.lookup == Lookup::Pending {
            self.lookup = Lookup::Done(place);
        }
    }

    pub fn set_filter(&mut self, filter: Option<Section>) {
        if self.filter != filter {
            self.filter = filter;
            self.selected = None;
        }
    }

    /// What Escape does: lets go of the filter, or else clears what is
    /// typed. False if there was neither, which is when Escape closes it.
    pub fn back(&mut self) -> bool {
        if self.filter.is_some() {
            self.set_filter(None);
            true
        } else if !self.query.is_empty() {
            self.set_query("");
            true
        } else {
            false
        }
    }

    /// The provider the search backend should send all the results of:
    /// the one the filter shows.
    pub fn expanded(&self) -> Option<String> {
        match &self.filter {
            Some(Section::Provider(id)) => Some(id.clone()),
            _ => None,
        }
    }
}

/// What a filter and a section's header call a section.
pub fn section_name(services: &Services, section: &Section) -> String {
    match section {
        Section::Apps => tr("Apps"),
        Section::Windows => tr("Windows"),
        Section::Claude => "Claude Code".to_owned(),
        Section::Provider(id) => services.search.state.with(|search| {
            search
                .providers
                .iter()
                .find(|provider| provider.id == *id)
                .map(|provider| provider.name.clone())
                .unwrap_or_else(|| {
                    // It has a path that was typed even if it is not asked.
                    if id == results::FILES {
                        "Files".to_owned()
                    } else {
                        id.clone()
                    }
                })
        }),
    }
}

/// Closes the quick search, and its menu if one is open.
pub fn close(services: &Services) {
    services.quick_search.update(QuickSearch::close);
    services.menus.update(|menus| {
        if menus.search().is_some() {
            menus.close();
        }
    });
}

/// Does what Enter does on `target`, with Ctrl held if `second`: opens
/// what was found, or runs what was asked for, and closes the quick
/// search. A header shows all of its section, or all sections again.
pub fn activate(services: &Rc<Services>, target: &Target, second: bool) {
    let (query, terms) = services
        .quick_search
        .with(|state| (state.query.clone(), state.terms()));
    match target {
        Target::Header(section) => {
            services.quick_search.update(|state| {
                let filter = (state.filter.as_ref() != Some(section)).then(|| section.clone());
                state.set_filter(filter);
            });
            return;
        }
        Target::App(id) => {
            services.note_chosen(&query, id);
            if second {
                services.note_used(id);
                services.launch_app(id);
            } else {
                crate::overview::open_app(services, id);
            }
        }
        Target::Calculation { provider, .. } if second => {
            services.search.send(search::Command::LaunchSearch {
                provider: provider.clone(),
                terms,
            });
        }
        Target::Result { provider, result }
            if second && provider == results::FILES && result.starts_with("file://") =>
        {
            path::show_in_files(services, result);
        }
        Target::Calculation { provider, result } | Target::Result { provider, result } => {
            crate::overview::activate_result(services, provider, result, &terms);
        }
        Target::Place(place) => place.open(services, second),
        Target::Action(action) => run(services, *action),
        Target::Window(id) => services.focus_window(*id),
        Target::Session(id) => {
            let session = services
                .claude
                .state
                .with(|state| state.session(id).cloned());
            if let Some(session) = session {
                crate::claude::window::jump(services, &session);
            }
        }
        Target::Resume(id) => {
            let cwd = services.claude.state.with(|state| {
                state
                    .history
                    .iter()
                    .find(|past| past.id == *id)
                    .map(|past| past.cwd.clone())
            });
            if let Some(cwd) = cwd {
                services.run_in_terminal(&cwd, &["claude", "--resume", id]);
            }
        }
        Target::NewSession { project, prompt } => {
            services.run_in_terminal(project, &["claude", prompt]);
        }
        Target::Web => {
            let url = services
                .config
                .with(|config| config.quick_search.web_search_url(&query));
            if let Some(url) = url {
                services.launch(&["xdg-open", &url]);
            }
        }
    }
    close(services);
}

/// Runs one of the system's actions (`SystemActions.activateAction`).
fn run(services: &Services, action: Action) {
    use crate::dialogs::end_session::Kind;
    use gniri_services::session::Command;
    match action {
        Action::LockScreen => services.session.send(Command::Lock),
        Action::Suspend => services.session.send(Command::Suspend),
        // These ask first, as their menu entries do.
        Action::PowerOff => services
            .end_session
            .update(|open| *open = Some(Kind::PowerOff)),
        Action::Restart => services
            .end_session
            .update(|open| *open = Some(Kind::Restart)),
        Action::LogOut => services
            .end_session
            .update(|open| *open = Some(Kind::LogOut)),
        Action::Screenshot => services.niri_action(niri_ipc::Action::Screenshot {
            show_pointer: true,
            path: None,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_lets_go_of_the_filter_then_the_text_then_gives_up() {
        let mut state = QuickSearch::default();
        state.open("eDP-1", "calc");
        state.set_filter(Some(Section::Windows));
        state.selected = Some(Target::Web);
        assert!(state.back());
        assert_eq!(state.filter, None);
        assert_eq!((state.query.as_str(), &state.selected), ("calc", &None));
        assert!(state.back());
        assert!(state.query.is_empty() && state.is_open());
        assert!(!state.back());
        state.close();
        assert_eq!(state, QuickSearch::default());
    }

    #[test]
    fn typing_keeps_the_filter_and_forgets_the_selection() {
        let mut state = QuickSearch::default();
        state.open("eDP-1", "");
        let files = Section::Provider("org.gnome.Nautilus".to_owned());
        state.set_filter(Some(files.clone()));
        assert_eq!(state.expanded().as_deref(), Some("org.gnome.Nautilus"));
        state.selected = Some(Target::Web);
        state.set_query("notes");
        assert_eq!(
            (state.filter.as_ref(), &state.selected),
            (Some(&files), &None)
        );
        assert_eq!(state.terms(), ["notes"]);
        state.set_filter(Some(Section::Apps));
        assert_eq!(state.expanded(), None);
    }

    #[test]
    fn a_path_is_looked_up_until_something_else_is_typed() {
        let place = |path: &str| Place {
            path: path.into(),
            missing: None,
            icon: None,
            opens: true,
        };
        let mut state = QuickSearch::default();
        state.open("eDP-1", "/srv");
        assert_eq!(state.path_to_find().as_deref(), Some("/srv"));
        state.set_query("/srv/www");
        state.found("/srv", Some(place("/srv")));
        assert_eq!(state.path_to_find().as_deref(), Some("/srv/www"));
        state.found("/srv/www", Some(place("/srv/www")));
        assert_eq!(state.lookup, Lookup::Done(Some(place("/srv/www"))));
        assert_eq!(state.path_to_find(), None);
        state.open("HDMI-A-1", "/srv/www");
        assert_eq!(state.path_to_find().as_deref(), Some("/srv/www"));
        state.set_query("www");
        assert_eq!(state.lookup, Lookup::NotAPath);
    }

    #[test]
    fn opening_again_starts_afresh_with_what_was_carried_over() {
        let mut state = QuickSearch::default();
        state.open("eDP-1", "old");
        state.set_filter(Some(Section::Apps));
        state.open("HDMI-A-1", "text");
        assert_eq!(state.output.as_deref(), Some("HDMI-A-1"));
        assert_eq!(
            (state.query.as_str(), state.filter.as_ref()),
            ("text", None)
        );
    }
}
