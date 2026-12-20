// SPDX-License-Identifier: GPL-3.0-or-later

//! The menu of an application's icon in the overview: its open windows,
//! what it can be started to do, pinning it to the dash, and quitting it.
//! Port of `AppMenu` in `js/ui/appMenu.js`, and of the parts of
//! `shell-app.c` its entries rely on.
//!
//! Widget tree, with the actors it stands for:
//!
//! ```text
//! GniriFrosted.popup-menu-content.app-menu    AppMenu's box pointer and bin
//!   clamp                                       `.app-menu { max-width }`
//!     box.app-menu-items                        PopupMenu.box
//!       box.popup-separator-menu-item             "Open Windows"
//!       button.popup-menu-item                    a window, an action
//!       box.popup-separator-menu-item
//!       ...
//! ```
//!
//! What the menu holds is worked out when it opens ([`Subject::rows`]) and
//! stays as it is while the menu shows. GNOME keeps one menu for each icon
//! and updates it; here a menu lives as long as it is open, and nothing
//! under it can be used meanwhile.
//!
//! The stage shows the menu and places it (`surfaces/stage.rs`); the
//! overview opens it from an icon (`surfaces/overview.rs`).

use std::rc::Rc;

use adw::prelude::*;
use gniri_core::tr;
use gniri_services::app_actions::{self, NEW_WINDOW, QUIT, Remote};
use gniri_services::apps::App;

use crate::services::Services;
use crate::style::pixels;
use crate::widgets::boxpointer::Side;
use crate::widgets::frosted::Frosted;
use crate::widgets::popup_menu;

/// `.app-menu { max-width: 27.25em }` at the theme's 11pt, in points: the
/// most the whole menu takes, whatever the names in it.
const MAX_WIDTH: f64 = 27.25 * 11.0;
/// `.popup-menu-content`'s padding and border on both sides, which the
/// width counts in: 14px, in points.
const CONTENT_FRAME: f64 = 14.0 * 0.75;
/// `.popup-menu-boxpointer { -arrow-rise }`, which the width counts in
/// too where the menu is beside its icon: 6px, in points.
const RISE: f64 = 6.0 * 0.75;

/// One row of the menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    /// A line with a text before it.
    Heading(String),
    Separator,
    Item {
        label: String,
        action: Action,
    },
}

/// What choosing an item does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Go to this window.
    Window(u64),
    NewWindow,
    /// One of the desktop entry's `Actions`.
    Desktop(String),
    Pin,
    Unpin,
    /// Show the application in GNOME Software.
    Details,
    Quit,
}

/// One of the application's windows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Window {
    pub id: u64,
    pub title: Option<String>,
}

/// The application a menu is of, as it is when the menu opens.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Subject {
    /// Its desktop entry's id, or the application id of its windows where
    /// they have no entry.
    pub id: String,
    /// Its desktop entry, if it has one.
    pub app: Option<App>,
    /// Its open windows, the one used last first.
    pub windows: Vec<Window>,
    /// Whether it is in the dash to stay.
    pub favorite: bool,
    /// The name it has on the session bus and what it exports there, if
    /// it is there under its application id.
    pub remote: Option<(String, Remote)>,
    /// Whether GNOME Software is installed.
    pub software: bool,
}

/// A desktop entry id as a list of favourites may write it.
fn bare_id(id: &str) -> &str {
    id.strip_suffix(".desktop").unwrap_or(id)
}

impl Subject {
    /// The application called `id` as the services have it now.
    pub fn of(services: &Services, id: &str) -> Self {
        let favorites = services.favorites();
        let app = services.apps.state.with(|apps| apps.app(id).cloned());
        // Its windows, and the application ids they go by.
        let (windows, window_apps) = services.niri.with(|niri| {
            let dash = services
                .apps
                .state
                .with(|apps| apps.dash(&favorites, &niri.windows));
            let ids = dash
                .favorites
                .into_iter()
                .chain(dash.running)
                .find(|item| item.id == bare_id(id))
                .map(|item| item.windows)
                .unwrap_or_default();
            let mut windows = Vec::new();
            let mut window_apps: Vec<String> = Vec::new();
            for id in ids {
                let Some(window) = niri.windows.iter().find(|window| window.id == id) else {
                    continue;
                };
                windows.push(Window {
                    id,
                    title: window.title.clone(),
                });
                if let Some(app_id) = &window.app_id
                    && !window_apps.contains(app_id)
                {
                    window_apps.push(app_id.clone());
                }
            }
            (windows, window_apps)
        });
        let remote = services.app_actions.state.with(|state| {
            window_apps.iter().find_map(|app_id| {
                state
                    .remote
                    .get(app_id)
                    .map(|remote| (app_id.clone(), remote.clone()))
            })
        });
        Self {
            id: app
                .as_ref()
                .map_or_else(|| bare_id(id).to_owned(), |app| app.id.clone()),
            favorite: favorites
                .iter()
                .any(|favorite| bare_id(favorite) == bare_id(id)),
            software: services.has_software(),
            app,
            windows,
            remote,
        }
    }

    fn running(&self) -> bool {
        !self.windows.is_empty()
    }

    /// Whether the application exports `action` on the bus.
    fn exports(&self, action: &str) -> bool {
        self.remote
            .as_ref()
            .is_some_and(|(_, remote)| remote.has(action))
    }

    /// Whether the desktop entry has a "new-window" action.
    fn has_new_window_action(&self) -> bool {
        self.app
            .as_ref()
            .is_some_and(|app| app.actions.iter().any(|action| action.id == NEW_WINDOW))
    }

    /// Whether asking for a new window would open one, and not just show
    /// the window there is (`shell_app_can_open_new_window`).
    fn can_open_new_window(&self) -> bool {
        // Starting it opens its first, if there is anything to start.
        if !self.running() {
            return self.app.is_some();
        }
        if self.exports(NEW_WINDOW) {
            return true;
        }
        let Some(app) = &self.app else {
            return false;
        };
        if let Some(single) = app.single_main_window {
            return !single;
        }
        if self.has_new_window_action() {
            return true;
        }
        // The one instance of itself, and it offers no new window: then
        // starting it again would only show the window it has. Anything
        // else is given the benefit of the doubt.
        self.remote.is_none()
    }

    /// What the menu holds, top to bottom.
    ///
    /// GNOME's menu has a line between every two of its parts, and hides
    /// one that has nothing on one side of it or another line beside it
    /// (`PopupMenuBase._updateSeparatorVisibility`): what is left is one
    /// line between any two parts that have something in them.
    pub fn rows(&self) -> Vec<Row> {
        let item = |label: String, action: Action| Row::Item { label, action };
        let name = self.app.as_ref().map_or(self.id.as_str(), |app| &app.name);

        // An icon's menu lists even a single window (`showSingleWindows`).
        let windows: Vec<Row> = self
            .windows
            .iter()
            .map(|window| {
                let title = window.title.as_deref().filter(|title| !title.is_empty());
                item(title.unwrap_or(name).to_owned(), Action::Window(window.id))
            })
            .collect();

        let mut launch = Vec::new();
        // The entry's own action stands in for the shell's.
        if self.can_open_new_window() && !self.has_new_window_action() {
            launch.push(item(tr("New Window"), Action::NewWindow));
        }
        if let Some(app) = &self.app {
            launch.extend(
                app.actions
                    .iter()
                    .map(|action| item(action.name.clone(), Action::Desktop(action.id.clone()))),
            );
        }

        // Only an installed application can be in the dash, or in
        // Software.
        let mut favorite = Vec::new();
        let mut details = Vec::new();
        if self.app.is_some() {
            favorite.push(if self.favorite {
                item(tr("Unpin"), Action::Unpin)
            } else {
                item(tr("Pin to Dash"), Action::Pin)
            });
            if self.software {
                details.push(item(tr("App Details"), Action::Details));
            }
        }

        let mut quit = Vec::new();
        if self.running() {
            quit.push(item(tr("Quit"), Action::Quit));
        }

        let mut rows = Vec::new();
        for (index, part) in [windows, launch, favorite, details, quit]
            .into_iter()
            .enumerate()
        {
            if part.is_empty() {
                continue;
            }
            if index == 0 {
                rows.push(Row::Heading(tr("Open Windows")));
            } else if !rows.is_empty() {
                rows.push(Row::Separator);
            }
            rows.extend(part);
        }
        rows
    }
}

/// Does what choosing an item of `subject`'s menu does, and closes the
/// menu (`PopupMenuBase.itemActivated`).
pub fn activate(services: &Rc<Services>, subject: &Subject, action: &Action) {
    services.menus.update(|menus| menus.close());
    let id = subject.id.as_str();
    let ask = |action: &str| {
        if let Some((bus_name, _)) = &subject.remote {
            services.app_actions.send(app_actions::Command::Activate {
                app: bus_name.clone(),
                action: action.to_owned(),
                parameter: None,
                token: None,
            });
        }
    };
    match action {
        Action::Window(window) => {
            services.focus_window(*window);
            services.close_overview();
        }
        // `shell_app_open_new_window`: the entry's action, else the
        // application's own, else starting it once more, which gives most
        // applications another window.
        Action::NewWindow => {
            if subject.has_new_window_action() {
                services.launch_app_action(id, NEW_WINDOW);
            } else if subject.exports(NEW_WINDOW) {
                ask(NEW_WINDOW);
            } else {
                services.launch_app(id);
            }
            services.close_overview();
        }
        Action::Desktop(action) => {
            services.launch_app_action(id, action);
            services.close_overview();
        }
        // `AppFavorites.addFavorite`: after the others.
        Action::Pin | Action::Unpin => {
            let config = services.config.with(|config| config.dash.favorites.clone());
            let layout = services.apps.state.with(|apps| {
                if *action == Action::Pin {
                    apps.pin(id, usize::MAX, &config)
                } else {
                    apps.unpin(id, None, &config)
                }
            });
            services.arrange(layout);
        }
        Action::Details => {
            services
                .app_actions
                .send(app_actions::Command::ShowDetails { app: id.to_owned() });
            services.close_overview();
        }
        // `shell_app_request_quit`: the application's own way out, else
        // every window is asked to close.
        Action::Quit => {
            if subject.exports(QUIT) {
                ask(QUIT);
            } else {
                for window in &subject.windows {
                    services.close_window(window.id);
                }
            }
        }
    }
}

/// Builds the menu of the application called `id`, to open with its icon
/// on its `side`. `None` if there would be nothing in it
/// (`AppMenu.isEmpty`).
pub fn build(services: &Rc<Services>, id: &str, side: Side) -> Option<Frosted> {
    let subject = Rc::new(Subject::of(services, id));
    let rows = subject.rows();
    if rows.is_empty() {
        return None;
    }
    let items = gtk::Box::builder()
        .css_classes(["app-menu-items"])
        .orientation(gtk::Orientation::Vertical)
        .build();
    for row in rows {
        match row {
            Row::Heading(heading) => items.append(&popup_menu::separator(Some(&heading))),
            Row::Separator => items.append(&popup_menu::separator(None)),
            Row::Item { label, action } => {
                let button = popup_menu::text_item(&label);
                button.connect_clicked({
                    let (services, subject) = (Rc::clone(services), Rc::clone(&subject));
                    move |_| activate(&services, &subject, &action)
                });
                items.append(&button);
            }
        }
    }
    // The pointer's rise is part of the menu's width where the menu is
    // beside its icon (`BoxPointer.vfunc_get_preferred_width`).
    let rise = if side.vertical() { 0.0 } else { RISE };
    let limit = MAX_WIDTH - CONTENT_FRAME - rise;
    let clamp = adw::Clamp::builder()
        .unit(adw::LengthUnit::Pt)
        .maximum_size(limit.floor() as i32)
        .tightening_threshold(limit.floor() as i32)
        .child(&items)
        .build();
    let menu = Frosted::new(
        &["popup-menu-content", "app-menu", side.class()],
        pixels("popup-menu-radius"),
    );
    menu.append(&clamp);
    Some(menu)
}

/// Whether the application called `id` would have anything in its menu.
pub fn has_rows(services: &Services, id: &str) -> bool {
    !Subject::of(services, id).rows().is_empty()
}

#[cfg(test)]
mod tests {
    use gniri_services::desktop_entry;

    use super::*;

    fn app(id: &str, name: &str) -> App {
        App {
            id: id.to_owned(),
            name: name.to_owned(),
            ..App::default()
        }
    }

    fn action(id: &str, name: &str) -> desktop_entry::Action {
        desktop_entry::Action {
            id: id.to_owned(),
            name: name.to_owned(),
            exec: Some(format!("files --{id}")),
        }
    }

    fn window(id: u64, title: &str) -> Window {
        Window {
            id,
            title: Some(title.to_owned()),
        }
    }

    fn remote(actions: &[&str]) -> Option<(String, Remote)> {
        Some((
            "org.gnome.Nautilus".to_owned(),
            Remote {
                actions: actions.iter().map(|&action| action.to_owned()).collect(),
            },
        ))
    }

    fn files() -> Subject {
        Subject {
            id: "org.gnome.Nautilus".to_owned(),
            app: Some(app("org.gnome.Nautilus", "Files")),
            software: true,
            ..Subject::default()
        }
    }

    /// The rows as a menu reads: a heading in brackets, a line as dashes.
    fn labels(subject: &Subject) -> Vec<String> {
        subject
            .rows()
            .into_iter()
            .map(|row| match row {
                Row::Heading(heading) => format!("[{heading}]"),
                Row::Separator => "---".to_owned(),
                Row::Item { label, .. } => label,
            })
            .collect()
    }

    #[test]
    fn an_application_that_is_not_running_can_be_started_and_pinned() {
        assert_eq!(
            labels(&files()),
            ["New Window", "---", "Pin to Dash", "---", "App Details"]
        );
        let pinned = Subject {
            favorite: true,
            software: false,
            ..files()
        };
        assert_eq!(labels(&pinned), ["New Window", "---", "Unpin"]);
    }

    #[test]
    fn a_running_application_lists_its_windows_and_can_be_quit() {
        let subject = Subject {
            windows: vec![
                window(7, "Documents"),
                // One without a title goes by the application's name.
                Window {
                    id: 3,
                    title: Some(String::new()),
                },
            ],
            favorite: true,
            ..files()
        };
        assert_eq!(
            labels(&subject),
            [
                "[Open Windows]",
                "Documents",
                "Files",
                "---",
                "New Window",
                "---",
                "Unpin",
                "---",
                "App Details",
                "---",
                "Quit"
            ]
        );
        assert_eq!(
            subject.rows()[1],
            Row::Item {
                label: "Documents".to_owned(),
                action: Action::Window(7),
            }
        );
    }

    #[test]
    fn the_entrys_actions_follow_and_its_own_new_window_stands_in() {
        let mut entry = app("org.gnome.Nautilus", "Files");
        entry.actions = vec![
            action("new-window", "New Window"),
            action("search", "Search"),
        ];
        let subject = Subject {
            app: Some(entry),
            software: false,
            ..files()
        };
        assert_eq!(
            labels(&subject),
            ["New Window", "Search", "---", "Pin to Dash"]
        );
        // The first is the entry's, not the shell's.
        assert_eq!(
            subject.rows()[0],
            Row::Item {
                label: "New Window".to_owned(),
                action: Action::Desktop("new-window".to_owned()),
            }
        );
    }

    #[test]
    fn a_running_application_says_whether_it_opens_more_windows() {
        let running = Subject {
            windows: vec![window(1, "Home")],
            ..files()
        };
        let offered = |subject: &Subject| labels(subject).contains(&"New Window".to_owned());
        // Nothing known of it: given the benefit of the doubt.
        assert!(offered(&running));
        // It exports the action: yes.
        assert!(offered(&Subject {
            remote: remote(&["new-window", "quit"]),
            ..running.clone()
        }));
        // The one instance of itself, and it exports none: no.
        assert!(!offered(&Subject {
            remote: remote(&["quit"]),
            ..running.clone()
        }));
        // Unless its entry has the action, which is then the item.
        let mut entry = app("org.gnome.Nautilus", "Files");
        entry.actions = vec![action("new-window", "New Window")];
        let with_action = Subject {
            app: Some(entry.clone()),
            remote: remote(&["quit"]),
            ..running.clone()
        };
        assert_eq!(
            with_action.rows()[3],
            Row::Item {
                label: "New Window".to_owned(),
                action: Action::Desktop("new-window".to_owned()),
            }
        );
        // What the entry says of itself outweighs its action and the
        // doubt, but not what the application exports.
        entry.single_main_window = Some(true);
        let single = Subject {
            app: Some(entry),
            ..running.clone()
        };
        assert!(!single.can_open_new_window());
        assert!(
            Subject {
                remote: remote(&["new-window"]),
                ..single.clone()
            }
            .can_open_new_window()
        );
        // Not running, it can always be started.
        assert!(
            Subject {
                windows: Vec::new(),
                ..single
            }
            .can_open_new_window()
        );
        let mut entry = app("org.gnome.Nautilus", "Files");
        entry.single_main_window = Some(false);
        assert!(
            Subject {
                app: Some(entry),
                remote: remote(&["quit"]),
                ..running
            }
            .can_open_new_window()
        );
    }

    #[test]
    fn windows_without_an_entry_can_only_be_gone_to_and_closed() {
        let subject = Subject {
            id: "com.example.Unknown".to_owned(),
            windows: vec![window(4, "A window")],
            software: true,
            ..Subject::default()
        };
        assert_eq!(
            labels(&subject),
            ["[Open Windows]", "A window", "---", "Quit"]
        );
        // Nothing at all: no menu.
        assert!(Subject::default().rows().is_empty());
    }
}
