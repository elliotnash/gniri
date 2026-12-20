// SPDX-License-Identifier: GPL-3.0-or-later

//! Installed applications: what the dash, the app grid and the search
//! show. Port of the parts of `ShellAppSystem`, `ShellWindowTracker` and
//! GIO's desktop file index that the overview uses.
//!
//! The list comes from the desktop entries ([`crate::desktop_entry`]).
//! Which applications run is not kept here: the compositor says which
//! windows are open, and [`State::dash`] puts the two together.

pub mod backend;
pub mod choices;
pub mod layout;

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

pub use self::choices::Choices;
use self::choices::Chosen;
pub use self::layout::{Entry, Folder, GridItem, Layout, ShownFolder};
use crate::desktop_entry::{self, DesktopEntry, bare_id};
use crate::model::Model;
use crate::niri::Window;

/// One installed application.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct App {
    /// Its desktop entry's name without ".desktop".
    pub id: String,
    pub name: String,
    /// The name in English, where `name` is in another language.
    pub english_name: Option<String>,
    /// An icon name, or the path of an image file.
    pub icon: Option<String>,
    pub exec: Option<String>,
    /// The folder its commands run in.
    pub path: Option<String>,
    pub generic_name: Option<String>,
    pub comment: Option<String>,
    pub keywords: Vec<String>,
    /// The entry's `Categories`.
    pub categories: Vec<String>,
    /// The application id of its windows, where that is not `id`.
    pub startup_wm_class: Option<String>,
    /// The command wants a terminal to run in.
    pub terminal: bool,
    /// What else it can be started to do: the entry's `Actions`.
    pub actions: Vec<desktop_entry::Action>,
    /// Whether the entry says it has one window and no more; `None`
    /// where it says nothing.
    pub single_main_window: Option<bool>,
    /// The entry is `DBusActivatable`.
    pub dbus_activatable: bool,
}

impl From<DesktopEntry> for App {
    fn from(entry: DesktopEntry) -> Self {
        Self {
            id: entry.id,
            name: entry.name,
            english_name: entry.english_name,
            icon: entry.icon,
            exec: entry.exec,
            path: entry.path,
            generic_name: entry.generic_name,
            comment: entry.comment,
            keywords: entry.keywords,
            categories: entry.categories,
            startup_wm_class: entry.startup_wm_class,
            terminal: entry.terminal,
            actions: entry.actions,
            single_main_window: entry.single_main_window,
            dbus_activatable: entry.dbus_activatable,
        }
    }
}

impl App {
    /// The command that starts the application.
    pub fn command(&self) -> Option<Vec<String>> {
        let command = desktop_entry::split_exec(self.exec.as_deref()?, &self.name)?;
        Some(desktop_entry::in_folder(self.path.as_deref(), command))
    }

    /// The program the command runs, without its directory: what a search
    /// for "nautilus" finds Files by.
    fn program(&self) -> Option<String> {
        let command = desktop_entry::split_exec(self.exec.as_deref()?, &self.name)?;
        // `env VAR=value program` and the like start with something that
        // is not the program.
        let mut words = command.iter().map(String::as_str);
        let mut word = words.next()?;
        if word.rsplit('/').next() == Some("env") {
            word = words.find(|word| !word.contains('=') && !word.starts_with('-'))?;
        }
        word.rsplit('/').next().map(str::to_owned)
    }
}

/// Where in an entry a search term was found, best first
/// (`desktop_key_match_category` in GIO's gdesktopappinfo.c).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Field {
    Name,
    Exec,
    Keywords,
    GenericName,
    Comment,
}

/// How well an application matches a search: how its worst term matched.
/// A term at the start of a word beats one inside a word, whatever the
/// field (GIO 2.80's match types).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    inside_a_word: bool,
    field: Field,
}

/// Lower-case words of `text`: runs of letters and digits
/// (`g_str_tokenize_and_fold`, without its transliteration).
fn words(text: &str) -> Vec<String> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// The terms of a search as typed: lower-case words.
pub fn terms(query: &str) -> Vec<String> {
    query.split_whitespace().flat_map(words).collect()
}

impl App {
    /// The words a search looks at, with where each is from.
    fn index(&self) -> Vec<(Field, String)> {
        fn add(index: &mut Vec<(Field, String)>, field: Field, text: &str) {
            index.extend(words(text).into_iter().map(|word| (field, word)));
        }
        let mut index = Vec::new();
        add(&mut index, Field::Name, &self.name);
        if let Some(english_name) = &self.english_name {
            add(&mut index, Field::Name, english_name);
        }
        if let Some(program) = self.program() {
            // The program's name counts as one word, dashes and all.
            index.push((Field::Exec, program.to_lowercase()));
        }
        for keyword in &self.keywords {
            add(&mut index, Field::Keywords, keyword);
        }
        if let Some(generic_name) = &self.generic_name {
            add(&mut index, Field::GenericName, generic_name);
        }
        if let Some(comment) = &self.comment {
            add(&mut index, Field::Comment, comment);
        }
        index
    }

    /// How well the application matches every one of `terms`, or `None` if
    /// one of them is nowhere in it.
    fn rank(&self, terms: &[String]) -> Option<Rank> {
        let index = self.index();
        let mut worst = None;
        for term in terms {
            let best = index
                .iter()
                .filter_map(|(field, word)| {
                    let inside_a_word = if word.starts_with(term.as_str()) {
                        false
                    } else if word.contains(term.as_str()) {
                        true
                    } else {
                        return None;
                    };
                    Some(Rank {
                        inside_a_word,
                        field: *field,
                    })
                })
                .min()?;
            worst = worst.max(Some(best));
        }
        worst
    }
}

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

    /// The applications matching every one of `terms`, best match first,
    /// equal matches in name order.
    pub fn search(&self, terms: &[String]) -> Vec<&App> {
        self.search_used(
            terms,
            Habits {
                usage: &Usage::default(),
                choices: &Choices::default(),
                now: 0,
            },
        )
    }

    /// [`State::search`] with the applications that were chosen for such a
    /// search before ahead of the others, and equal matches ordered by how
    /// much each is used, as GNOME orders them, then by name.
    pub fn search_used(&self, terms: &[String], habits: Habits<'_>) -> Vec<&App> {
        if terms.is_empty() {
            return Vec::new();
        }
        let Habits {
            usage,
            choices,
            now,
        } = habits;
        let mut found: Vec<(Chosen, Rank, f64, &App)> = self
            .installed
            .iter()
            .filter_map(|app| {
                let rank = app.rank(terms)?;
                let chosen = choices.score(app, terms, rank, now);
                Some((chosen, rank, usage.score(&app.id, now), app))
            })
            .collect();
        // Stable: `installed` is in name order already.
        found.sort_by(|(chosen, rank, score, _), (others, other_rank, other, _)| {
            chosen
                .order(others)
                .then_with(|| rank.cmp(other_rank))
                .then_with(|| other.total_cmp(score))
        });
        found.into_iter().map(|(_, _, _, app)| app).collect()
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

/// What the order of a search's applications goes by, beside how well each
/// matches.
#[derive(Clone, Copy)]
pub struct Habits<'a> {
    pub usage: &'a Usage,
    pub choices: &'a Choices,
    /// Now, in seconds since the epoch.
    pub now: i64,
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

/// How long it takes an application's use to count for half as much.
pub const USAGE_HALF_LIFE: i64 = 7 * 24 * 60 * 60;
/// How many applications' use is remembered: the least used go first.
const USAGE_KEPT: usize = 100;

/// How much an application has been used lately: a count that halves
/// every [`USAGE_HALF_LIFE`] after `last`, when one was last added to it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Used {
    pub score: f64,
    /// Seconds since the epoch.
    pub last: i64,
}

impl Used {
    /// What the score has come down to by `now`.
    fn at(self, now: i64) -> f64 {
        let age = (now - self.last).max(0) as f64;
        self.score * 0.5_f64.powf(age / USAGE_HALF_LIFE as f64)
    }
}

/// How much each application has been used: for the quick search's row of
/// recent applications, and to order equally good matches of a search, as
/// GNOME's `ShellAppUsage` does with the time each has had the focus.
/// Here a use is a start or a switch to it from the shell.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Usage(pub BTreeMap<String, Used>);

impl Usage {
    /// Counts a use of the application `id` at `now`.
    pub fn note(&mut self, id: &str, now: i64) {
        let id = bare_id(id);
        let used = self.0.get(id).copied().unwrap_or_default();
        self.0.insert(
            id.to_owned(),
            Used {
                score: used.at(now) + 1.0,
                last: now.max(used.last),
            },
        );
        if self.0.len() > USAGE_KEPT {
            let ranked = self.ranked(now);
            for gone in ranked[USAGE_KEPT..]
                .iter()
                .map(|id| (*id).to_owned())
                .collect::<Vec<_>>()
            {
                self.0.remove(&gone);
            }
        }
    }

    /// The score of the application `id` at `now`; 0 if it was never used.
    pub fn score(&self, id: &str, now: i64) -> f64 {
        self.0.get(bare_id(id)).map_or(0.0, |used| used.at(now))
    }

    /// Every application that was used, most used lately first; of two
    /// alike, the one used last.
    pub fn ranked(&self, now: i64) -> Vec<&str> {
        let mut ranked: Vec<(&str, f64, i64)> = self
            .0
            .iter()
            .map(|(id, used)| (id.as_str(), used.at(now), used.last))
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then(b.2.cmp(&a.2)));
        ranked.into_iter().map(|(id, _, _)| id).collect()
    }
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
    fn a_search_finds_names_before_keywords_before_comments() {
        let state = sample();
        // Name, then name again (a later word), then the comment.
        assert_eq!(
            names(state.search(&terms("calc"))),
            ["Calculator", "KiCad PCB Calculator", "Text Editor"]
        );
        assert_eq!(names(state.search(&terms("folder"))), ["Files"]);
        // The program's name, though the entry is called something else.
        assert_eq!(names(state.search(&terms("nautilus"))), ["Files"]);
        assert_eq!(
            names(state.search(&terms("pcbcalc"))),
            ["KiCad PCB Calculator"]
        );
        assert_eq!(names(state.search(&terms("ARITH"))), ["Calculator"]);
    }

    #[test]
    fn use_orders_equal_matches_and_fades() {
        const DAY: i64 = 24 * 60 * 60;
        let state = sample();
        let mut usage = Usage::default();
        let now = 1_000 * DAY;
        // Used often long ago, against once yesterday.
        for _ in 0..4 {
            usage.note("org.kicad.pcbcalculator.desktop", now - 30 * DAY);
        }
        usage.note("org.gnome.TextEditor", now - DAY);
        assert!(usage.score("org.kicad.pcbcalculator", now) < 0.3);
        assert!(usage.score("org.gnome.TextEditor", now) > 0.85);
        assert_eq!(
            names(state.recent(&usage, now, 5)),
            ["Text Editor", "KiCad PCB Calculator"]
        );

        let choices = Choices::default();
        fn used<'a>(usage: &'a Usage, choices: &'a Choices, now: i64) -> Habits<'a> {
            Habits {
                usage,
                choices,
                now,
            }
        }
        // Among equal matches use decides ("calc" starts a word of both
        // names); a better match still wins (Text Editor has it only in
        // its comment, though it was used too).
        usage.note("org.kicad.pcbcalculator", now);
        assert_eq!(
            names(state.search_used(&terms("calc"), used(&usage, &choices, now))),
            ["KiCad PCB Calculator", "Calculator", "Text Editor"]
        );
        // Without any use, name order.
        assert_eq!(
            names(state.search_used(&terms("calc"), used(&Usage::default(), &choices, now))),
            ["Calculator", "KiCad PCB Calculator", "Text Editor"]
        );

        // Something that is not installed (any more) is not recent.
        usage.note("org.example.Gone", now);
        assert_eq!(state.recent(&usage, now, 1).len(), 1);
        assert!(!names(state.recent(&usage, now, 9)).contains(&"Gone"));
    }

    #[test]
    fn only_so_many_applications_are_remembered() {
        let mut usage = Usage::default();
        for number in 0..(USAGE_KEPT as i64 + 5) {
            usage.note(&format!("app-{number}"), number * 60);
        }
        assert_eq!(usage.0.len(), USAGE_KEPT);
        assert!(!usage.0.contains_key("app-0"), "the least used went");
        assert!(usage.0.contains_key(&format!("app-{}", USAGE_KEPT + 4)));
    }

    #[test]
    fn every_term_must_match_and_the_worst_one_ranks() {
        let state = sample();
        assert_eq!(
            names(state.search(&terms("kicad calc"))),
            ["KiCad PCB Calculator"]
        );
        assert!(state.search(&terms("kicad folder")).is_empty());
        assert!(state.search(&terms("")).is_empty());
        assert!(state.search(&terms("   ")).is_empty());
        // "text" is in Text Editor's name, "files" only in its comment: the
        // comment ranks it. Files has "files" in its name but no "text".
        assert_eq!(names(state.search(&terms("text files"))), ["Text Editor"]);
    }

    #[test]
    fn a_term_inside_a_word_matches_after_every_word_start() {
        let state = sample();
        // "ditor" is inside "Editor"; "edit" starts a word of the comment
        // of the same entry and of nothing else.
        assert_eq!(names(state.search(&terms("ditor"))), ["Text Editor"]);
        // "alc" is inside names; nothing starts with it.
        assert_eq!(
            names(state.search(&terms("alc"))),
            ["Calculator", "KiCad PCB Calculator", "Text Editor"]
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
