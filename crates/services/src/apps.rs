// SPDX-License-Identifier: GPL-3.0-or-later

//! Installed applications: what the dash, the app grid and the search
//! show. Port of the parts of `ShellAppSystem`, `ShellWindowTracker` and
//! GIO's desktop file index that the overview uses.
//!
//! The list comes from the desktop entries ([`crate::desktop_entry`]).
//! Which applications run is not kept here: the compositor says which
//! windows are open, and [`State::dash`] puts the two together.

pub mod backend;
mod choices;
mod layout;
mod search;
mod usage;

use std::sync::Arc;

use serde::Deserialize;

pub use self::choices::Choices;
pub use self::layout::{Entry, Folder, GridItem, Layout, ShownFolder};
pub use self::search::{Habits, terms};
pub use self::usage::Usage;
use crate::desktop_entry::{DesktopEntry, bare_id};
use crate::model::Model;
use crate::niri::Window;

pub type App = DesktopEntry;

/// An item of the dash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DashItem {
    /// The application's id, or for windows of an application that is not
    /// installed, their application id.
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    /// Its open windows, the one used last first.
    pub windows: Vec<u64>,
    /// Whether one of its windows has the keyboard focus.
    pub focused: bool,
}

impl DashItem {
    pub fn running(&self) -> bool {
        !self.windows.is_empty()
    }
}

/// What the dash shows: the favourites, then the other running
/// applications (`Dash._redisplay`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dash {
    pub favorites: Vec<DashItem>,
    pub running: Vec<DashItem>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct State {
    /// Every application that is to be shown, by name.
    pub installed: Arc<Vec<App>>,
    /// How they are arranged: GNOME's own arrangement until the user has
    /// dragged something. A scene that says nothing has them in name
    /// order, as its captures were taken.
    #[serde(default = "Layout::none")]
    pub layout: Layout,
}

#[derive(Debug)]
pub enum Event {
    /// The applications that are installed now.
    Installed(Vec<App>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Look again: something may have been installed or removed.
    Refresh,
    /// Arrange the applications like this. No backend hears it: the
    /// arrangement is the shell's own to keep.
    Arrange(Layout),
}

impl Model for State {
    type Event = Event;
    type Command = Command;

    fn apply(&mut self, event: Event) {
        match event {
            Event::Installed(mut installed) => {
                sort_by_name(&mut installed);
                self.installed = Arc::new(installed);
            }
        }
    }

    fn predict(&mut self, command: &Command) {
        match command {
            Command::Refresh => {}
            Command::Arrange(layout) => self.layout = layout.clone(),
        }
    }
}

/// Orders applications as GNOME's app grid does before anyone has moved an
/// icon: by name, whatever the case.
fn sort_by_name(apps: &mut [App]) {
    apps.sort_by(|a, b| (a.name.to_lowercase(), &a.id).cmp(&(b.name.to_lowercase(), &b.id)));
}

impl State {
    pub fn app(&self, id: &str) -> Option<&App> {
        let id = bare_id(id);
        self.installed.iter().find(|app| app.id == id)
    }

    /// The application a window with this Wayland application id belongs
    /// to (`ShellWindowTracker`'s `get_app_from_window_wmclass` and
    /// `get_app_from_id`): the entry of that name, else the entry that
    /// names it as its window class, else either of those in another case.
    pub fn app_for_window(&self, app_id: &str) -> Option<&App> {
        let app_id = bare_id(app_id);
        let by_id = |app: &&App| app.id == app_id;
        let by_class = |app: &&App| app.startup_wm_class.as_deref() == Some(app_id);
        let lower = app_id.to_lowercase();
        let by_id_folded = |app: &&App| app.id.to_lowercase() == lower;
        let by_class_folded = |app: &&App| {
            app.startup_wm_class
                .as_ref()
                .is_some_and(|class| class.to_lowercase() == lower)
        };
        let apps = &self.installed;
        apps.iter()
            .find(by_id)
            .or_else(|| apps.iter().find(by_class))
            .or_else(|| apps.iter().find(by_id_folded))
            .or_else(|| apps.iter().find(by_class_folded))
    }

    /// The application `window` belongs to: by its application id, else
    /// by the Flatpak it runs in (`ShellWindowTracker.get_app_for_window`).
    pub fn app_of_window(&self, window: &Window) -> Option<&App> {
        window
            .app_id
            .as_deref()
            .and_then(|app_id| self.app_for_window(app_id))
            .or_else(|| self.app(window.sandbox.as_deref()?))
    }

    /// The dash for these favourites and open windows.
    ///
    /// A favourite that is not installed is left out. The other running
    /// applications follow in the order their first windows opened; GNOME
    /// orders them by when they were started, which comes to the same
    /// until one is restarted.
    pub fn dash(&self, favorites: &[String], windows: &[Window]) -> Dash {
        // Windows by application, most recently focused first.
        let mut running: Vec<(String, Vec<&Window>)> = Vec::new();
        for window in windows {
            let Some(key) = self
                .app_of_window(window)
                .map(|app| app.id.as_str())
                .or(window.app_id.as_deref())
            else {
                continue;
            };
            match running.iter_mut().find(|(id, _)| id == key) {
                Some((_, windows)) => windows.push(window),
                None => running.push((key.to_owned(), vec![window])),
            }
        }
        for (_, windows) in &mut running {
            windows.sort_by_key(|window| std::cmp::Reverse((window.focused, window.focus_time)));
        }

        let item = |id: &str, name: &str, icon: Option<&String>, windows: Option<&Vec<&Window>>| {
            DashItem {
                id: id.to_owned(),
                name: name.to_owned(),
                icon: icon.cloned(),
                windows: windows
                    .map(|windows| windows.iter().map(|window| window.id).collect())
                    .unwrap_or_default(),
                focused: windows.is_some_and(|windows| windows.iter().any(|window| window.focused)),
            }
        };
        let windows_of = |id: &str| {
            running
                .iter()
                .find(|(running_id, _)| running_id == id)
                .map(|(_, windows)| windows)
        };

        let mut dash = Dash::default();
        for favorite in favorites {
            let Some(app) = self.app(favorite) else {
                continue;
            };
            if dash.favorites.iter().any(|item| item.id == app.id) {
                continue;
            }
            dash.favorites.push(item(
                &app.id,
                &app.name,
                app.icon.as_ref(),
                windows_of(&app.id),
            ));
        }
        for (id, windows) in &running {
            if dash.favorites.iter().any(|item| &item.id == id) {
                continue;
            }
            dash.running.push(match self.app(id) {
                Some(app) => item(&app.id, &app.name, app.icon.as_ref(), Some(windows)),
                // No entry: the window's own title is the best name there
                // is, as in GNOME's window-backed applications.
                None => {
                    let title = windows
                        .first()
                        .and_then(|window| window.title.as_deref())
                        .filter(|title| !title.is_empty())
                        .unwrap_or(id);
                    item(id, title, None, Some(windows))
                }
            });
        }
        dash
    }

    /// What the app grid shows: every application but the favourites, which
    /// are in the dash already (`AppDisplay._loadApps`).
    pub fn grid(&self, favorites: &[String]) -> Vec<&App> {
        self.installed
            .iter()
            .filter(|app| !favorites.iter().any(|favorite| bare_id(favorite) == app.id))
            .collect()
    }

    /// The `count` installed applications used most lately, most first.
    pub fn recent(&self, usage: &Usage, now: i64, count: usize) -> Vec<&App> {
        usage
            .ranked(now)
            .into_iter()
            .filter_map(|id| self.app(id))
            .take(count)
            .collect()
    }
}

/// The command a terminal application's own command is put after: the
/// first terminal emulator found, `xdg-terminal-exec` (which knows the
/// user's choice) before any other. `has` says whether a program exists.
pub fn terminal_prefix(has: impl Fn(&str) -> bool) -> Option<Vec<String>> {
    const TERMINALS: [&[&str]; 10] = [
        &["xdg-terminal-exec"],
        &["ptyxis", "--"],
        &["kgx", "-e"],
        &["gnome-terminal", "--"],
        &["ghostty", "-e"],
        &["foot"],
        &["alacritty", "-e"],
        &["kitty"],
        &["wezterm", "start", "--"],
        &["xterm", "-e"],
    ];
    TERMINALS
        .iter()
        .find(|terminal| has(terminal[0]))
        .map(|terminal| terminal.iter().map(|&word| word.to_owned()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, name: &str) -> App {
        App {
            id: id.to_owned(),
            name: name.to_owned(),
            ..App::default()
        }
    }

    fn state(apps: Vec<App>) -> State {
        let mut state = State::default();
        state.apply(Event::Installed(apps));
        state
    }

    fn window(id: u64, app_id: &str) -> Window {
        Window {
            id,
            app_id: Some(app_id.to_owned()),
            ..Window::default()
        }
    }

    pub(super) fn sample() -> State {
        state(vec![
            App {
                exec: Some("nautilus --new-window %U".to_owned()),
                keywords: vec!["folder".to_owned(), "manager".to_owned()],
                comment: Some("Access and organize files".to_owned()),
                ..app("org.gnome.Nautilus", "Files")
            },
            App {
                exec: Some("gnome-calculator".to_owned()),
                generic_name: Some("Calculator".to_owned()),
                keywords: vec!["calculation".to_owned(), "arithmetic".to_owned()],
                ..app("org.gnome.Calculator", "Calculator")
            },
            App {
                exec: Some("env LANG=C /usr/bin/pcbcalculator".to_owned()),
                ..app("org.kicad.pcbcalculator", "KiCad PCB Calculator")
            },
            App {
                exec: Some("gnome-text-editor %U".to_owned()),
                comment: Some("Edit text files, a calculator it is not".to_owned()),
                ..app("org.gnome.TextEditor", "Text Editor")
            },
            App {
                exec: Some("zen".to_owned()),
                startup_wm_class: Some("zen".to_owned()),
                ..app("app.zen_browser.zen", "Zen Browser")
            },
        ])
    }

    pub(super) fn names(apps: Vec<&App>) -> Vec<&str> {
        apps.into_iter().map(|app| app.name.as_str()).collect()
    }

    #[test]
    fn applications_are_kept_in_name_order_whatever_the_case() {
        let state = state(vec![app("b", "beta"), app("c", "Gamma"), app("a", "Alpha")]);
        assert_eq!(
            names(state.installed.iter().collect()),
            ["Alpha", "beta", "Gamma"]
        );
    }

    #[test]
    fn a_window_finds_its_application() {
        let state = sample();
        let found = |app_id: &str| state.app_for_window(app_id).map(|app| app.id.as_str());
        assert_eq!(found("org.gnome.Nautilus"), Some("org.gnome.Nautilus"));
        assert_eq!(
            found("org.gnome.Nautilus.desktop"),
            Some("org.gnome.Nautilus")
        );
        assert_eq!(found("zen"), Some("app.zen_browser.zen"));
        assert_eq!(found("org.gnome.nautilus"), Some("org.gnome.Nautilus"));
        assert_eq!(found("Zen"), Some("app.zen_browser.zen"));
        assert_eq!(found("com.example.Unknown"), None);

        let sandboxed = Window {
            app_id: Some("browser".to_owned()),
            sandbox: Some("app.zen_browser.zen".to_owned()),
            ..Window::default()
        };
        assert_eq!(
            state.app_of_window(&sandboxed).map(|app| app.id.as_str()),
            Some("app.zen_browser.zen")
        );
        let by_class = Window {
            app_id: Some("org.gnome.Nautilus".to_owned()),
            sandbox: Some("app.zen_browser.zen".to_owned()),
            ..Window::default()
        };
        assert_eq!(
            state.app_of_window(&by_class).map(|app| app.id.as_str()),
            Some("org.gnome.Nautilus"),
            "the window's own id comes first, as in GNOME"
        );
    }

    #[test]
    fn the_dash_has_the_favourites_then_whatever_else_runs() {
        let state = sample();
        let favorites = [
            "app.zen_browser.zen.desktop".to_owned(),
            "org.gnome.Nautilus".to_owned(),
            "org.example.NotInstalled.desktop".to_owned(),
            "org.gnome.Nautilus.desktop".to_owned(),
        ];
        let windows = [
            window(1, "com.mitchellh.ghostty"),
            Window {
                title: Some("A terminal".to_owned()),
                focus_time: Some((10, 0)),
                ..window(2, "com.mitchellh.ghostty")
            },
            Window {
                focused: true,
                ..window(3, "zen")
            },
            window(4, "org.gnome.Calculator"),
            Window {
                app_id: None,
                ..window(5, "")
            },
        ];
        let dash = state.dash(&favorites, &windows);
        let ids = |items: &[DashItem]| -> Vec<(String, bool)> {
            items
                .iter()
                .map(|item| (item.id.clone(), item.running()))
                .collect()
        };
        assert_eq!(
            ids(&dash.favorites),
            [
                ("app.zen_browser.zen".to_owned(), true),
                ("org.gnome.Nautilus".to_owned(), false),
            ]
        );
        assert!(dash.favorites[0].focused);
        assert_eq!(
            ids(&dash.running),
            [
                ("com.mitchellh.ghostty".to_owned(), true),
                ("org.gnome.Calculator".to_owned(), true),
            ]
        );
        // No entry: named after the window, the one used last first.
        assert_eq!(dash.running[0].name, "A terminal");
        assert_eq!(dash.running[0].windows, [2, 1]);
        assert_eq!(dash.running[1].name, "Calculator");
    }

    #[test]
    fn the_grid_leaves_the_favourites_to_the_dash() {
        let state = sample();
        let favorites = ["org.gnome.Nautilus.desktop".to_owned()];
        assert_eq!(
            names(state.grid(&favorites)),
            [
                "Calculator",
                "KiCad PCB Calculator",
                "Text Editor",
                "Zen Browser"
            ]
        );
    }

    #[test]
    fn a_terminal_application_runs_in_the_first_terminal_there_is() {
        assert_eq!(terminal_prefix(|_| false), None);
        assert_eq!(
            terminal_prefix(|program| program == "kgx" || program == "xterm").unwrap(),
            ["kgx", "-e"]
        );
        assert_eq!(terminal_prefix(|_| true).unwrap(), ["xdg-terminal-exec"]);
    }
}
