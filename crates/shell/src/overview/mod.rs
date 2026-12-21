// SPDX-License-Identifier: GPL-3.0-or-later

//! What gniri adds to niri's overview: the search entry, the dash, the app
//! grid and the search results. Port of `ControlsManager`
//! (overviewControls.js) and `SearchController` (searchController.js).
//!
//! niri owns the overview: it zooms the workspaces out, and says when it
//! has done so. This module only keeps what is shown on top of that.

pub mod app_grid;
pub mod behind;
pub mod controls;
pub mod dash;
pub mod drag;
pub mod folder;
pub mod icon;
pub mod layout;
pub mod search_entry;
pub mod search_results;

use std::rc::Rc;

use gniri_services::apps::{App, DashItem};
use gniri_services::search;
use gtk::graphene;
use gtk::prelude::*;

use crate::services::Services;

/// What the overview shows beside the dash and the search entry. One piece
/// of state for every output: niri opens its overview on all of them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Overview {
    /// The app grid shows in place of the windows.
    pub apps: bool,
    /// What is typed in the search entry.
    pub query: String,
    /// The page of the app grid that shows.
    pub page: usize,
    /// The folder whose dialog is open over the app grid.
    pub folder: Option<String>,
    /// The page of its applications that shows.
    pub folder_page: usize,
    /// The icon the arrow keys have moved to in the app grid or the open
    /// folder.
    pub selected: Option<usize>,
    /// What the arrow keys have moved to among what a search found. It stays
    /// chosen as answers come in and move it.
    pub selected_result: Option<Found>,
    /// The search was set by a script and nobody is typing: the entry looks
    /// as it does without the keyboard focus and no result is highlighted,
    /// which is how GNOME Shell shows a search that its own scripting
    /// interface started. The reference captures were taken that way.
    pub quiet: bool,
}

impl Overview {
    /// The terms of the search, as `getTermsForSearchString` splits them.
    pub fn terms(&self) -> Vec<String> {
        self.query.split_whitespace().map(str::to_owned).collect()
    }

    /// Whether the search results show.
    pub fn searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    /// Whether something covers the windows.
    pub fn covered(&self) -> bool {
        self.apps || self.searching()
    }

    pub fn set_query(&mut self, query: &str) {
        if self.query != query {
            query.clone_into(&mut self.query);
            self.selected = None;
            self.selected_result = None;
            self.quiet = false;
        }
    }

    /// What the dash's last button does: shows the app grid, or the windows
    /// again. A search that was running ends.
    pub fn toggle_apps(&mut self) {
        self.set_apps(!self.apps || self.searching());
    }

    pub fn set_apps(&mut self, apps: bool) {
        self.query.clear();
        self.quiet = false;
        self.selected = None;
        self.selected_result = None;
        self.close_folder();
        if self.apps != apps {
            self.apps = apps;
            self.page = 0;
        }
    }

    /// Opens a folder's dialog (`FolderIcon.open`), on its first page.
    pub fn open_folder(&mut self, id: &str) {
        self.folder = Some(id.to_owned());
        self.folder_page = 0;
        self.selected = None;
    }

    pub fn close_folder(&mut self) {
        if self.folder.take().is_some() {
            self.folder_page = 0;
            self.selected = None;
        }
    }

    /// What Escape does (`SearchController._onStageKeyPress`): closes a
    /// folder, or ends the search, or else leaves the app grid. False if
    /// there was none of them, which is when Escape closes the overview.
    pub fn back(&mut self) -> bool {
        if self.folder.is_some() {
            self.close_folder();
            true
        } else if self.searching() || !self.query.is_empty() {
            self.set_query("");
            true
        } else if self.apps {
            self.set_apps(false);
            true
        } else {
            false
        }
    }
}

/// One thing a search found, in the order the arrow keys go through them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    App(String),
    Result { provider: String, result: String },
}

/// Which arrow key was pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// Whether `(x, y)` of `relative_to` is on `widget`, its edges included.
pub fn over(
    widget: &impl IsA<gtk::Widget>,
    relative_to: &impl IsA<gtk::Widget>,
    (x, y): (f64, f64),
) -> bool {
    let widget = widget.as_ref();
    relative_to
        .as_ref()
        .compute_point(widget, &graphene::Point::new(x as f32, y as f32))
        .is_some_and(|point| {
            point.x() >= 0.0
                && point.y() >= 0.0
                && point.x() <= widget.width() as f32
                && point.y() <= widget.height() as f32
        })
}

/// What Enter takes among `found`: `selected` while it is there, else the
/// first.
pub fn chosen(found: &[Found], selected: Option<&Found>) -> Option<usize> {
    found
        .iter()
        .position(|found| Some(found) == selected)
        .or_else(|| (!found.is_empty()).then_some(0))
}

/// Where an arrow key takes the selection among what a search found. The
/// applications are one row; under it the other results are one column.
pub fn move_among_results(
    found: &[Found],
    selected: Option<&Found>,
    direction: Direction,
) -> Option<usize> {
    let current = chosen(found, selected)?;
    let apps = found
        .iter()
        .take_while(|found| matches!(found, Found::App(_)))
        .count();
    let last = found.len() - 1;
    Some(match direction {
        Direction::Left if current < apps => current.saturating_sub(1),
        Direction::Right if current < apps => (current + 1).min(apps.saturating_sub(1)),
        Direction::Left | Direction::Right => current,
        // Down from the row of applications: the first of the others.
        Direction::Down if current < apps => apps.min(last),
        Direction::Down => (current + 1).min(last),
        // Up from the first of the others: back to the row.
        Direction::Up if current <= apps => 0,
        Direction::Up => current - 1,
    })
}

/// Where an arrow key takes the selection in an app grid of `count` icons
/// in pages of `columns` by `rows`.
pub fn move_in_grid(
    count: usize,
    (columns, rows): (usize, usize),
    selected: Option<usize>,
    direction: Direction,
) -> Option<usize> {
    if count == 0 || columns == 0 || rows == 0 {
        return None;
    }
    let Some(current) = selected else {
        return Some(0);
    };
    let current = current.min(count - 1);
    let per_page = columns * rows;
    let (page, position) = (current / per_page, current % per_page);
    let (row, column) = (position / columns, position % columns);
    let target = match direction {
        // Off the edge of a page: the same row of the page beside it.
        Direction::Left if column == 0 => {
            if page == 0 {
                return Some(current);
            }
            (page - 1) * per_page + row * columns + columns - 1
        }
        Direction::Left => current - 1,
        Direction::Right if column == columns - 1 => (page + 1) * per_page + row * columns,
        Direction::Right => current + 1,
        Direction::Up if row == 0 => return Some(current),
        Direction::Up => current - columns,
        Direction::Down if row == rows - 1 => return Some(current),
        Direction::Down => current + columns,
    };
    Some(if target < count { target } else { current })
}

/// Opens the application's window that was used last, or starts it, and
/// leaves the overview (`AppIcon.activate`).
pub fn activate_dash_item(services: &Rc<Services>, item: &DashItem) {
    services.note_used(&item.id);
    match item.windows.first() {
        Some(&window) => services.focus_window(window),
        None => {
            services.launch_app(&item.id);
        }
    }
    services.close_overview();
}

/// Starts an application, or shows it if it is running, and leaves the
/// overview.
pub fn activate_app(services: &Rc<Services>, app: &App) {
    open_app(services, &app.id);
    services.close_overview();
}

/// Shows the application's window that was used last, or starts it if it
/// has none, and counts the use.
pub fn open_app(services: &Services, id: &str) {
    services.note_used(id);
    let favorites = &services.favorites();
    let window = services.niri.with(|niri| {
        let dash = services
            .apps
            .state
            .with(|apps| apps.dash(favorites, &niri.windows));
        dash.favorites
            .iter()
            .chain(&dash.running)
            .find(|item| item.id == id)
            .and_then(|item| item.windows.first().copied())
    });
    match window {
        Some(window) => services.focus_window(window),
        None => {
            services.launch_app(id);
        }
    }
}

/// Opens a provider's result (`SearchResult.activate`): the provider is
/// told, and what the result says to copy goes to the clipboard.
pub fn activate_result(services: &Services, provider: &str, result: &str, terms: &[String]) {
    services.search.send(search::Command::Activate {
        provider: provider.to_owned(),
        result: result.to_owned(),
        terms: terms.to_vec(),
    });
    let copied = services.search.state.with(|search| {
        search
            .providers
            .iter()
            .find(|other| other.id == provider)?
            .results
            .iter()
            .find(|other| other.id == result)?
            .clipboard_text
            .clone()
    });
    if let Some(text) = copied {
        services.copy(&text);
    }
}

/// Does what a click on `found` does: something a search for `terms` found.
pub fn activate_found(services: &Rc<Services>, found: &Found, terms: &[String]) {
    match found {
        Found::App(id) => {
            let app = services.apps.state.with(|apps| apps.app(id).cloned());
            if let Some(app) = app {
                services.note_chosen(&terms.join(" "), id);
                activate_app(services, &app);
            }
        }
        Found::Result { provider, result } => {
            activate_result(services, provider, result, terms);
            services.close_overview();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_ends_the_search_then_leaves_the_grid_then_gives_up() {
        let mut overview = Overview::default();
        overview.toggle_apps();
        overview.set_query("calc");
        assert!(overview.searching() && overview.apps);
        assert!(overview.back());
        assert!(!overview.searching() && overview.apps, "the grid is back");
        assert!(overview.back());
        assert_eq!(overview, Overview::default());
        assert!(!overview.back());
    }

    #[test]
    fn escape_closes_a_folder_before_anything_else() {
        let mut overview = Overview::default();
        overview.set_apps(true);
        overview.page = 1;
        overview.open_folder("Utilities");
        overview.folder_page = 1;
        overview.selected = Some(2);
        assert!(overview.back());
        assert_eq!(overview.folder, None);
        assert_eq!((overview.folder_page, overview.selected), (0, None));
        assert!(overview.apps && overview.page == 1, "the grid is as it was");
        // Leaving the grid closes it too.
        overview.open_folder("System");
        overview.set_apps(false);
        assert_eq!(overview.folder, None);
    }

    #[test]
    fn spaces_alone_search_for_nothing_but_escape_still_clears_them() {
        let mut overview = Overview::default();
        overview.set_query("  ");
        assert!(!overview.searching() && !overview.covered());
        assert!(overview.terms().is_empty());
        assert!(overview.back());
        assert!(overview.query.is_empty());
        overview.set_query(" text   editor ");
        assert_eq!(overview.terms(), ["text", "editor"]);
    }

    #[test]
    fn the_apps_button_ends_a_search_and_shows_the_grid() {
        let mut overview = Overview::default();
        overview.set_query("calc");
        overview.toggle_apps();
        assert!(overview.apps && !overview.searching());
        overview.page = 2;
        overview.toggle_apps();
        assert_eq!(overview, Overview::default());
    }

    #[test]
    fn typing_forgets_the_selection_and_the_script() {
        let mut overview = Overview {
            query: "cal".to_owned(),
            selected: Some(3),
            selected_result: Some(Found::App("a".to_owned())),
            quiet: true,
            ..Overview::default()
        };
        overview.set_query("cal");
        assert!(overview.quiet, "nothing changed");
        overview.set_query("calc");
        assert_eq!(
            (overview.selected, overview.selected_result, overview.quiet),
            (None, None, false)
        );
    }

    fn sample() -> Vec<Found> {
        let app = |id: &str| Found::App(id.to_owned());
        let result = |id: &str| Found::Result {
            provider: "files".to_owned(),
            result: id.to_owned(),
        };
        vec![app("a"), app("b"), app("c"), result("x"), result("y")]
    }

    #[test]
    fn arrows_go_along_the_applications_and_down_the_list() {
        let found = sample();
        let step = |selected: Option<usize>, direction| {
            move_among_results(&found, selected.map(|index| &found[index]), direction)
        };
        assert_eq!(step(None, Direction::Right), Some(1));
        assert_eq!(step(Some(2), Direction::Right), Some(2), "end of the row");
        assert_eq!(step(Some(0), Direction::Left), Some(0));
        assert_eq!(step(Some(1), Direction::Down), Some(3));
        assert_eq!(step(Some(3), Direction::Down), Some(4));
        assert_eq!(step(Some(4), Direction::Down), Some(4));
        assert_eq!(step(Some(4), Direction::Up), Some(3));
        assert_eq!(step(Some(3), Direction::Up), Some(0));
        assert_eq!(step(Some(3), Direction::Right), Some(3));
        assert_eq!(move_among_results(&[], None, Direction::Down), None);
        // Only a list: down from nothing chosen is its second entry.
        assert_eq!(
            move_among_results(&found[3..], None, Direction::Down),
            Some(1)
        );
    }

    #[test]
    fn what_the_keys_chose_stays_chosen_wherever_it_moves() {
        let mut found = sample();
        let chose = found[4].clone();
        assert_eq!(chosen(&found, Some(&chose)), Some(4));
        found.insert(3, Found::App("d".to_owned()));
        assert_eq!(chosen(&found, Some(&chose)), Some(5));
        assert_eq!(
            move_among_results(&found, Some(&chose), Direction::Up),
            Some(4)
        );
        found.retain(|found| *found != chose);
        assert_eq!(chosen(&found, Some(&chose)), Some(0), "then the first");
        assert_eq!(chosen(&found, None), Some(0));
        assert_eq!(chosen(&[], Some(&chose)), None);
    }

    #[test]
    fn arrows_move_through_the_grid_and_across_its_pages() {
        // 30 icons in pages of 8 by 3: a full page and six more.
        let step = |selected, direction| move_in_grid(30, (8, 3), selected, direction);
        assert_eq!(step(None, Direction::Down), Some(0));
        assert_eq!(step(Some(0), Direction::Right), Some(1));
        assert_eq!(step(Some(0), Direction::Left), Some(0));
        assert_eq!(step(Some(0), Direction::Up), Some(0));
        assert_eq!(step(Some(0), Direction::Down), Some(8));
        assert_eq!(step(Some(16), Direction::Down), Some(16), "last row");
        // Off the right edge of the first row: the next page's first row.
        assert_eq!(step(Some(7), Direction::Right), Some(24));
        assert_eq!(step(Some(24), Direction::Left), Some(7));
        // The second row of the next page does not exist.
        assert_eq!(step(Some(15), Direction::Right), Some(15));
        assert_eq!(step(Some(29), Direction::Right), Some(29));
        assert_eq!(move_in_grid(0, (8, 3), None, Direction::Down), None);
    }
}
