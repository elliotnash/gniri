// SPDX-License-Identifier: GPL-3.0-or-later

//! What running applications let the shell ask of them over the session
//! bus: their own actions, of which the menu of an application's icon uses
//! "new-window" and "quit". Port of what `ShellApp` keeps in its
//! `GtkActionMuxer` (the "app." actions of `shell-app.c`).
//!
//! GNOME Shell learns an application's bus name and object path from its
//! windows, over a Wayland protocol of GTK's that niri does not speak. A
//! `GApplication` that is the only instance of itself owns the bus name
//! that is its application id, which is also the application id of its
//! windows, and exports its actions at the path that id makes
//! ([`object_path`]). So the shell says which application ids have windows
//! ([`Command::Track`]), and the backend keeps what each of them exports.
//!
//! The other things a menu asks over the bus go through here as well: a
//! desktop action of an entry that has no command for it, and the
//! application's page in GNOME Software.

pub mod backend;

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::model::Model;

/// `app.new-window`: opens another window.
pub const NEW_WINDOW: &str = "new-window";
/// `app.quit`: closes the application.
pub const QUIT: &str = "quit";

/// An application that is on the bus under its id.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Remote {
    /// Its actions that take no parameter, by name and in name order.
    pub actions: Vec<String>,
}

impl Remote {
    pub fn has(&self, action: &str) -> bool {
        self.actions.iter().any(|other| other == action)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct State {
    /// The applications with windows that own their application id on the
    /// bus and export actions under it, by that id: what `shell-app.c`
    /// calls a unique `GtkApplication`.
    pub remote: BTreeMap<String, Remote>,
}

#[derive(Debug)]
pub enum Event {
    /// What the application with this id exports, or `None` once it is not
    /// on the bus.
    Remote { app: String, remote: Option<Remote> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// These application ids have windows now, and no others.
    Track(Vec<String>),
    /// Run an action the application exports. An activation token lets
    /// the window it presents take the focus, or, without the serial of an
    /// input event, marks that window as asking for attention.
    Activate {
        app: String,
        action: String,
        parameter: Option<Parameter>,
        token: Option<String>,
    },
    /// Run one of a desktop entry's `Actions` over the bus
    /// (`org.freedesktop.Application.ActivateAction`), which starts the
    /// application if it is not running. For an entry that is
    /// `DBusActivatable` and gives the action no command.
    ActivateDesktopAction { app: String, action: String },
    /// Show the application with this desktop entry in GNOME Software.
    ShowDetails { app: String },
}

/// What an action may be given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Parameter {
    /// `t`, such as the surface Ghostty's `present-surface` presents.
    U64(u64),
}

impl Model for State {
    type Event = Event;
    type Command = Command;

    fn apply(&mut self, event: Event) {
        match event {
            Event::Remote {
                app,
                remote: Some(remote),
            } => {
                self.remote.insert(app, remote);
            }
            Event::Remote { app, remote: None } => {
                self.remote.remove(&app);
            }
        }
    }

    /// Nothing here is the shell's to guess: what an application exports
    /// is the application's to say.
    fn predict(&mut self, _command: &Command) {}
}

/// Where a `GApplication` with this id exports its actions
/// (`g_application_impl`'s path: a slash for every dot, an underscore for
/// every dash), or `None` if the id cannot be a bus name.
pub fn object_path(app: &str) -> Option<String> {
    let elements: Vec<&str> = app.split('.').collect();
    let valid = |element: &&str| {
        !element.is_empty()
            && !element.starts_with(|first: char| first.is_ascii_digit())
            && element
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || "_-".contains(character))
    };
    if elements.len() < 2 || app.len() > 255 || !elements.iter().all(valid) {
        return None;
    }
    Some(format!("/{}", app.replace('.', "/").replace('-', "_")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_application_id_makes_its_object_path() {
        assert_eq!(
            object_path("org.gnome.Nautilus").as_deref(),
            Some("/org/gnome/Nautilus")
        );
        assert_eq!(
            object_path("org.gnome.font-viewer").as_deref(),
            Some("/org/gnome/font_viewer")
        );
        // Not bus names: one element, an empty one, one that starts with
        // a digit, a character no name may have.
        assert_eq!(object_path("firefox"), None);
        assert_eq!(object_path("org..Example"), None);
        assert_eq!(object_path("org.7zip.Manager"), None);
        assert_eq!(object_path("org.example.My App"), None);
        assert_eq!(object_path(""), None);
    }

    #[test]
    fn what_an_application_exports_comes_and_goes() {
        let mut state = State::default();
        let remote = Remote {
            actions: vec![NEW_WINDOW.to_owned(), QUIT.to_owned()],
        };
        state.apply(Event::Remote {
            app: "org.gnome.Nautilus".to_owned(),
            remote: Some(remote.clone()),
        });
        assert!(state.remote["org.gnome.Nautilus"].has(QUIT));
        assert!(!state.remote["org.gnome.Nautilus"].has("preferences"));
        // A command changes nothing by itself.
        let before = state.clone();
        state.predict(&Command::Track(Vec::new()));
        state.predict(&Command::Activate {
            app: "org.gnome.Nautilus".to_owned(),
            action: QUIT.to_owned(),
            parameter: None,
            token: None,
        });
        assert_eq!(state, before);
        state.apply(Event::Remote {
            app: "org.gnome.Nautilus".to_owned(),
            remote: None,
        });
        assert_eq!(state, State::default());
    }
}
