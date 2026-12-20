// SPDX-License-Identifier: GPL-3.0-or-later

//! Desktop entries: the name, icon and command of an installed application.
//!
//! A notification or a media player names its application by desktop entry;
//! GNOME Shell shows that application's name and icon and starts it on a
//! click. This reads the few keys that takes straight from the `.desktop`
//! file, in the user's language where the file has it.
//!
//! The overview lists every installed application ([`DesktopEntry::all`]),
//! which takes a few more keys: whether an entry is meant to be shown, and
//! what a search looks at.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gniri_core::files::{self, on_path};
use serde::Deserialize;

use crate::apps::App;
use crate::key_file;

/// One of an entry's `Actions`: something else the application can be
/// started to do, such as opening a new window (a `[Desktop Action]`
/// group).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Action {
    /// The name the entry's `Actions` key lists it by.
    pub id: String,
    /// What a menu calls it, in the user's language where the file has it.
    pub name: String,
    /// An entry that is `DBusActivatable` may leave it out.
    pub exec: Option<String>,
}

impl Action {
    /// The command that runs the action of `app`, if it has one.
    pub fn command(&self, app: &App) -> Option<Vec<String>> {
        let command = split_exec(self.exec.as_deref()?, &app.name)?;
        Some(in_folder(app.path.as_deref(), command))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DesktopEntry {
    /// The file's name without ".desktop".
    pub id: String,
    pub name: String,
    /// The name in English, where `name` is a translation of it: a search
    /// finds the application by either.
    pub english_name: Option<String>,
    pub icon: Option<String>,
    /// The `Exec` key, for [`split_exec`].
    pub exec: Option<String>,
    /// The folder its commands run in.
    pub path: Option<String>,
    pub generic_name: Option<String>,
    pub comment: Option<String>,
    pub keywords: Vec<String>,
    /// `Categories`: what kind of application it is, which is what GNOME
    /// sorts its default folders by.
    pub categories: Vec<String>,
    /// The window class (on Wayland the application id) of the windows it
    /// opens, where that is not the entry's own id.
    pub startup_wm_class: Option<String>,
    /// `NoDisplay`: installed, but not for menus.
    pub no_display: bool,
    /// `Terminal`: the command wants a terminal to run in.
    pub terminal: bool,
    /// `OnlyShowIn` and `NotShowIn`: desktop names.
    pub only_show_in: Vec<String>,
    pub not_show_in: Vec<String>,
    /// `TryExec`: a program that must exist for the entry to count.
    pub try_exec: Option<String>,
    /// `Actions`, in the order the entry lists them; one without a group
    /// of its own, or without a name there, is left out.
    pub actions: Vec<Action>,
    /// `SingleMainWindow`, or GNOME's older `X-GNOME-SingleWindow`:
    /// whether the application says it has one window and no more.
    /// `None` where it says nothing.
    pub single_main_window: Option<bool>,
    /// `DBusActivatable`: the application can be started, and asked for
    /// its actions, over the session bus under the entry's id.
    pub dbus_activatable: bool,
}

/// A `;`-separated list, as the specification writes them, with its
/// escapes undone: `\;` is a `;` within an item.
fn list(value: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut item = String::new();
    let mut characters = value.chars();
    while let Some(character) = characters.next() {
        match character {
            ';' => items.push(std::mem::take(&mut item)),
            '\\' => match characters.next() {
                Some(';') => item.push(';'),
                next => {
                    item.push('\\');
                    item.extend(next);
                }
            },
            _ => item.push(character),
        }
    }
    items.push(item);
    items
        .iter()
        .map(|item| unescape(item.trim()))
        .filter(|item| !item.is_empty())
        .collect()
}

/// The locales a text is wanted in, best first, for a locale named as the
/// environment names one: "de_DE.UTF-8@euro" gives "de_DE@euro", "de_DE",
/// "de@euro" and "de" (the order the desktop entry specification asks for).
fn locale_variants(locale: &str) -> Vec<String> {
    let (locale, modifier) = match locale.split_once('@') {
        Some((locale, modifier)) => (locale, Some(modifier)),
        None => (locale, None),
    };
    let locale = locale.split('.').next().unwrap_or(locale);
    let (language, country) = match locale.split_once('_') {
        Some((language, country)) => (language, Some(country)),
        None => (locale, None),
    };
    if language.is_empty() || language == "C" || language == "POSIX" {
        return Vec::new();
    }
    let mut variants = Vec::new();
    if let (Some(country), Some(modifier)) = (country, modifier) {
        variants.push(format!("{language}_{country}@{modifier}"));
    }
    if let Some(country) = country {
        variants.push(format!("{language}_{country}"));
    }
    if let Some(modifier) = modifier {
        variants.push(format!("{language}@{modifier}"));
    }
    variants.push(language.to_owned());
    variants
}

/// The languages texts are wanted in, best first, as gettext works them
/// out from what `var` says of the environment: `LANGUAGE`'s list, unless
/// the locale for messages is "C", and then that locale.
pub fn languages_from(var: impl Fn(&str) -> Option<String>) -> Vec<String> {
    let var = |name: &str| var(name).filter(|value| !value.is_empty());
    let Some(locale) = var("LC_ALL")
        .or_else(|| var("LC_MESSAGES"))
        .or_else(|| var("LANG"))
    else {
        return Vec::new();
    };
    let own = locale_variants(&locale);
    if own.is_empty() {
        return own;
    }
    let mut languages: Vec<String> = var("LANGUAGE")
        .map(|list| list.split(':').flat_map(locale_variants).collect())
        .unwrap_or_default();
    for variant in own {
        if !languages.contains(&variant) {
            languages.push(variant);
        }
    }
    languages
}

/// The user's languages, read from the environment once.
fn languages() -> &'static [String] {
    static LANGUAGES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    LANGUAGES.get_or_init(|| languages_from(|name| std::env::var(name).ok()))
}

/// A key's value in the best language a file has it in.
#[derive(Default)]
struct Localized {
    /// The value, and its language's place in the list of those wanted.
    best: Option<(usize, String)>,
}

impl Localized {
    fn offer(&mut self, language: &str, value: &str, wanted: &[String]) {
        let Some(rank) = wanted.iter().position(|other| other == language) else {
            return;
        };
        if value.is_empty() || self.best.as_ref().is_some_and(|(best, _)| *best <= rank) {
            return;
        }
        self.best = Some((rank, value.to_owned()));
    }

    fn take<T>(self, read: fn(&str) -> T) -> Option<T> {
        self.best.map(|(_, value)| read(&value))
    }
}

/// `Name[de]`: a key in one language, and that language.
fn language_of(key: &str) -> Option<(&str, &str)> {
    key.strip_suffix(']')?.split_once('[')
}

/// An entry's id, which lists of favourites, key files and settings write
/// with or without ".desktop".
pub fn bare_id(id: &str) -> &str {
    id.strip_suffix(".desktop").unwrap_or(id)
}

/// The desktop names an entry's `OnlyShowIn` and `NotShowIn` are held
/// against: `$XDG_CURRENT_DESKTOP`.
pub fn current_desktops() -> Vec<String> {
    std::env::var("XDG_CURRENT_DESKTOP")
        .map(|names| {
            names
                .split(':')
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The name a desktop directory file gives a group of applications, in the
/// user's language: `file` is "X-GNOME-Shell-Utilities.directory" or the
/// like, looked for in the `desktop-directories` of the data directories
/// (`shell_util_get_translated_folder_name`).
pub fn directory_name(file: &str) -> Option<String> {
    directory_name_in(file, &data_dirs(), languages())
}

/// The same in these directories, for these languages.
pub fn directory_name_in(file: &str, dirs: &[PathBuf], languages: &[String]) -> Option<String> {
    // A file name, never a path.
    if file.is_empty() || file.contains('/') {
        return None;
    }
    let text = dirs
        .iter()
        .find_map(|dir| std::fs::read_to_string(dir.join("desktop-directories").join(file)).ok())?;
    let mut plain = None;
    let mut name = Localized::default();
    for (group, key, value) in key_file::entries(&text) {
        if group != "Desktop Entry" {
            continue;
        }
        if key == "Name" {
            plain = Some(value);
        } else if let Some(("Name", language)) = language_of(key) {
            name.offer(language, value, languages);
        }
    }
    name.take(unescape)
        .or_else(|| plain.map(unescape))
        .filter(|name| !name.is_empty())
}

/// The directories applications install their data in, most specific
/// first (the XDG base directory specification).
pub fn data_dirs() -> Vec<PathBuf> {
    files::base_dir("XDG_DATA_HOME", ".local/share")
        .into_iter()
        .chain(system_data_dirs())
        .collect()
}

/// Those of the system, without the user's own.
pub fn system_data_dirs() -> Vec<PathBuf> {
    match std::env::var_os("XDG_DATA_DIRS").filter(|list| !list.is_empty()) {
        Some(list) => std::env::split_paths(&list).collect(),
        None => ["/usr/local/share", "/usr/share"].map(PathBuf::from).into(),
    }
}

/// The directories applications install their entries in.
pub fn application_dirs() -> Vec<PathBuf> {
    data_dirs()
        .into_iter()
        .map(|dir| dir.join("applications"))
        .collect()
}

impl DesktopEntry {
    /// Reads the `[Desktop Entry]` group of a file's text, with its texts
    /// in the user's language where the file has them.
    pub fn parse(id: &str, text: &str) -> Option<Self> {
        Self::parse_in(id, text, languages())
    }

    /// The same, for the given languages, best first.
    pub fn parse_in(id: &str, text: &str, languages: &[String]) -> Option<Self> {
        let mut entry = Self {
            id: id.to_owned(),
            ..Self::default()
        };
        /// What a `[Desktop Action]` group says.
        #[derive(Default)]
        struct ActionGroup {
            name: String,
            localized: Localized,
            exec: Option<String>,
        }

        let mut name = Localized::default();
        let mut generic_name = Localized::default();
        let mut comment = Localized::default();
        let mut keywords = Localized::default();
        let mut listed: Vec<String> = Vec::new();
        let mut actions: HashMap<&str, ActionGroup> = HashMap::new();
        let mut single_window = None;
        let mut gnome_single_window = None;
        for (group, key, value) in key_file::entries(text) {
            let action = group.strip_prefix("Desktop Action ").map(str::trim);
            if action.is_none() && group != "Desktop Entry" {
                continue;
            }
            let text = || Some(unescape(value)).filter(|value| !value.is_empty());
            let localized = language_of(key);
            if let Some(id) = action {
                let action = actions.entry(id).or_default();
                match (key, localized) {
                    (_, Some(("Name", language))) => {
                        action.localized.offer(language, value, languages);
                    }
                    ("Name", None) => action.name = unescape(value),
                    ("Exec", None) => action.exec = text(),
                    _ => {}
                }
                continue;
            }
            if let Some((key, language)) = localized {
                match key {
                    "Name" => name.offer(language, value, languages),
                    "GenericName" => generic_name.offer(language, value, languages),
                    "Comment" => comment.offer(language, value, languages),
                    "Keywords" => keywords.offer(language, value, languages),
                    _ => {}
                }
                continue;
            }
            match key {
                "Name" => entry.name = unescape(value),
                "Icon" => entry.icon = text(),
                "Exec" => entry.exec = text(),
                "Path" => entry.path = text(),
                "GenericName" => entry.generic_name = text(),
                "Comment" => entry.comment = text(),
                "Keywords" => entry.keywords = list(value),
                "Categories" => entry.categories = list(value),
                "StartupWMClass" => entry.startup_wm_class = text(),
                "NoDisplay" => entry.no_display = value == "true",
                "Terminal" => entry.terminal = value == "true",
                "OnlyShowIn" => entry.only_show_in = list(value),
                "NotShowIn" => entry.not_show_in = list(value),
                "TryExec" => entry.try_exec = text(),
                "Actions" => listed = list(value),
                "SingleMainWindow" => single_window = Some(value == "true"),
                "X-GNOME-SingleWindow" => gnome_single_window = Some(value == "true"),
                "DBusActivatable" => entry.dbus_activatable = value == "true",
                "Type" if value != "Application" => return None,
                "Hidden" if value == "true" => return None,
                _ => {}
            }
        }
        if entry.name.is_empty() {
            return None;
        }
        if let Some(name) = name.take(unescape).filter(|name| *name != entry.name) {
            entry.english_name = Some(std::mem::replace(&mut entry.name, name));
        }
        if let Some(generic_name) = generic_name.take(unescape) {
            entry.generic_name = Some(generic_name);
        }
        if let Some(comment) = comment.take(unescape) {
            entry.comment = Some(comment);
        }
        if let Some(keywords) = keywords.take(list) {
            // In whatever language the words are typed: both lists.
            for keyword in keywords {
                if !entry.keywords.contains(&keyword) {
                    entry.keywords.push(keyword);
                }
            }
        }
        // The specification's key wins over GNOME's own.
        entry.single_main_window = single_window.or(gnome_single_window);
        for id in listed {
            let Some(group) = actions.remove(id.as_str()) else {
                continue;
            };
            let name = group.localized.take(unescape).unwrap_or(group.name);
            if !name.is_empty() {
                entry.actions.push(Action {
                    id,
                    name,
                    exec: group.exec,
                });
            }
        }
        Some(entry)
    }

    /// Finds `<id>.desktop` in `dirs`. The first directory that has it
    /// counts, also where its file says that there is no such application.
    pub fn find_in(id: &str, dirs: &[PathBuf]) -> Option<Self> {
        let id = bare_id(id);
        // An id is a file name, never a path.
        if id.is_empty() || id.contains('/') {
            return None;
        }
        let file = format!("{id}.desktop");
        let text = dirs
            .iter()
            .find_map(|dir| std::fs::read_to_string(dir.join(&file)).ok())?;
        Self::parse(id, &text)
    }

    /// Finds an installed application's entry.
    pub fn find(id: &str) -> Option<Self> {
        Self::find_in(id, &application_dirs())
    }

    /// Every entry in `dirs`, by id. A directory earlier in the list hides
    /// the entries of the same id in later ones, also where its own file
    /// says `Hidden` or is no application: that is how a user removes an
    /// application the system installs. A file in a subdirectory has the
    /// directory's name in its id, joined with a dash.
    pub fn all_in(dirs: &[PathBuf]) -> Vec<Self> {
        fn visit(
            dir: &Path,
            prefix: &str,
            seen: &mut std::collections::HashSet<String>,
            found: &mut Vec<DesktopEntry>,
            fresh: &mut Vec<String>,
        ) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.filter_map(Result::ok) {
                let path = entry.path();
                let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                    continue;
                };
                if path.is_dir() {
                    visit(&path, &format!("{prefix}{name}-"), seen, found, fresh);
                } else if let Some(stem) = name.strip_suffix(".desktop") {
                    let id = format!("{prefix}{stem}");
                    if seen.contains(&id) {
                        continue;
                    }
                    fresh.push(id.clone());
                    if let Some(entry) = std::fs::read_to_string(&path)
                        .ok()
                        .and_then(|text| DesktopEntry::parse(&id, &text))
                    {
                        found.push(entry);
                    }
                }
            }
        }

        let mut seen = std::collections::HashSet::new();
        let mut found = Vec::new();
        for dir in dirs {
            // Ids only count as seen once their directory is done: two
            // files of one directory never hide each other.
            let mut fresh = Vec::new();
            visit(dir, "", &mut seen, &mut found, &mut fresh);
            seen.extend(fresh);
        }
        found.sort_by(|a, b| a.id.cmp(&b.id));
        found
    }

    /// Every installed application's entry.
    pub fn all() -> Vec<Self> {
        Self::all_in(&application_dirs())
    }

    /// Whether the entry belongs in a list of applications on a desktop
    /// called any of `desktops`: `g_app_info_should_show`, and GIO's rule
    /// that an entry whose `TryExec` program is missing does not exist.
    ///
    /// gniri stands in for GNOME Shell and starts GNOME's own programs
    /// (Settings is `OnlyShowIn=GNOME`), so an entry made for GNOME alone
    /// is shown as well. `NotShowIn` goes by the real desktop names only.
    pub fn should_show(&self, desktops: &[String]) -> bool {
        let named = |list: &[String]| list.iter().any(|name| desktops.contains(name));
        !self.no_display
            && (self.only_show_in.is_empty()
                || named(&self.only_show_in)
                || self.only_show_in.iter().any(|name| name == "GNOME"))
            && !named(&self.not_show_in)
            && self.try_exec.as_deref().is_none_or(on_path)
    }

    /// The command that starts the application with no files.
    pub fn command(&self) -> Option<Vec<String>> {
        let command = split_exec(self.exec.as_deref()?, &self.name)?;
        Some(in_folder(self.path.as_deref(), command))
    }
}

/// `command`, run in `folder` if there is such a folder: niri starts
/// programs in its own.
pub fn in_folder(folder: Option<&str>, command: Vec<String>) -> Vec<String> {
    match folder.filter(|folder| Path::new(folder).is_dir()) {
        Some(folder) => ["env", "-C", folder]
            .map(str::to_owned)
            .into_iter()
            .chain(command)
            .collect(),
        None => command,
    }
}

/// A string value with its escapes undone. One that is none is kept.
fn unescape(value: &str) -> String {
    let mut text = String::with_capacity(value.len());
    let mut characters = value.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            text.push(character);
            continue;
        }
        match characters.next() {
            Some('s') => text.push(' '),
            Some('n') => text.push('\n'),
            Some('t') => text.push('\t'),
            Some('r') => text.push('\r'),
            Some('\\') | None => text.push('\\'),
            Some(other) => text.extend(['\\', other]),
        }
    }
    text
}

/// Splits an `Exec` value into arguments, leaving out the field codes that
/// stand for files. `name` is what `%c` stands for.
///
/// This goes by what GLib does and not by the specification, which has no
/// single quotes and no field codes within quotes: installed entries have
/// both.
pub fn split_exec(exec: &str, name: &str) -> Option<Vec<String>> {
    let mut arguments = Vec::new();
    let mut argument: Option<String> = None;
    let mut quote = None;
    let mut characters = exec.chars();
    while let Some(character) = characters.next() {
        match (character, quote) {
            ('%', _) => match characters.next() {
                Some('%') | None => argument.get_or_insert_default().push('%'),
                Some('c') => argument.get_or_insert_default().push_str(name),
                _ => {}
            },
            ('\'', Some('\'')) | ('"', Some('"')) => quote = None,
            ('\'' | '"', None) => {
                quote = Some(character);
                argument.get_or_insert_default();
            }
            ('\\', None | Some('"')) => {
                let next = characters.next()?;
                let argument = argument.get_or_insert_default();
                if quote.is_some() && !"\"`$\\".contains(next) {
                    argument.push('\\');
                }
                argument.push(next);
            }
            (' ' | '\t' | '\n', None) => arguments.extend(argument.take()),
            (other, _) => argument.get_or_insert_default().push(other),
        }
    }
    if quote.is_some() {
        return None;
    }
    arguments.extend(argument);
    (!arguments.is_empty()).then_some(arguments)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOFTWARE: &str = "\
# A comment
[Desktop Entry]
Name=Software
Name[de]=Software-Verwaltung
Icon=org.gnome.Software
Exec=gnome-software %U
Type=Application

[Desktop Action search]
Name=Search
Exec=gnome-software --search
";

    #[test]
    fn an_action_does_not_change_the_entry() {
        let entry = DesktopEntry::parse_in("org.gnome.Software", SOFTWARE, &[]).unwrap();
        assert_eq!(entry.name, "Software");
        assert_eq!(entry.english_name, None);
        assert_eq!(entry.icon.as_deref(), Some("org.gnome.Software"));
        assert_eq!(entry.command().unwrap(), ["gnome-software"]);
        // The group is there, but the entry does not list it.
        assert!(entry.actions.is_empty());
    }

    #[test]
    fn reads_the_actions_the_entry_lists() {
        let text = "\
[Desktop Entry]
Name=Files
Exec=nautilus --new-window %U
DBusActivatable=true
Actions=new-window;missing;nameless;search;

[Desktop Action search]
Name=Search
Name[de]=Suchen
Exec=nautilus --search %c

[Desktop Action new-window]
Name=New Window
Name[de]=Neues Fenster

[Desktop Action nameless]
Exec=nautilus --nameless

[Desktop Action unlisted]
Name=Not Offered
Exec=nautilus --unlisted

[Some Other Group]
Name=Not the application's
";
        let german = ["de".to_owned()];
        let entry = DesktopEntry::parse_in("org.gnome.Nautilus", text, &german).unwrap();
        assert_eq!(entry.name, "Files");
        assert!(entry.dbus_activatable);
        // In the order of the `Actions` key, whatever that of the groups.
        assert_eq!(
            entry.actions,
            [
                Action {
                    id: "new-window".to_owned(),
                    name: "Neues Fenster".to_owned(),
                    exec: None,
                },
                Action {
                    id: "search".to_owned(),
                    name: "Suchen".to_owned(),
                    exec: Some("nautilus --search %c".to_owned()),
                },
            ]
        );
        let app = App::from(entry);
        assert_eq!(app.actions[0].command(&app), None);
        assert_eq!(
            app.actions[1].command(&app).unwrap(),
            ["nautilus", "--search", "Files"]
        );
        let english = DesktopEntry::parse_in("org.gnome.Nautilus", text, &[]).unwrap();
        assert_eq!(english.actions[0].name, "New Window");
    }

    #[test]
    fn an_entry_can_say_it_has_one_window_only() {
        let entry = |text: &str| {
            DesktopEntry::parse("x", &format!("[Desktop Entry]\nName=X\n{text}")).unwrap()
        };
        assert_eq!(entry("").single_main_window, None);
        assert_eq!(
            entry("SingleMainWindow=true").single_main_window,
            Some(true)
        );
        assert_eq!(
            entry("X-GNOME-SingleWindow=true").single_main_window,
            Some(true)
        );
        assert_eq!(
            entry("X-GNOME-SingleWindow=true\nSingleMainWindow=false").single_main_window,
            Some(false)
        );
        assert!(!entry("").dbus_activatable);
    }

    fn languages(environment: &[(&str, &str)]) -> Vec<String> {
        languages_from(|name| {
            environment
                .iter()
                .find(|(variable, _)| *variable == name)
                .map(|(_, value)| (*value).to_owned())
        })
    }

    #[test]
    fn the_environment_says_which_languages_are_wanted() {
        assert_eq!(languages(&[("LANG", "de_DE.UTF-8")]), ["de_DE", "de"]);
        assert_eq!(
            languages(&[("LANG", "sr_RS.UTF-8@latin")]),
            ["sr_RS@latin", "sr_RS", "sr@latin", "sr"]
        );
        // The more specific variable wins; `LANGUAGE` comes before both.
        assert_eq!(
            languages(&[
                ("LANG", "en_US.UTF-8"),
                ("LC_MESSAGES", "fr_FR.UTF-8"),
                ("LANGUAGE", "de:fr")
            ]),
            ["de", "fr", "fr_FR"]
        );
        // Not in the C locale, where nothing is translated.
        assert!(languages(&[("LANG", "C.UTF-8"), ("LANGUAGE", "de")]).is_empty());
        assert!(languages(&[("LC_ALL", "POSIX"), ("LANG", "de_DE")]).is_empty());
        assert!(languages(&[]).is_empty());
    }

    #[test]
    fn a_desktop_directory_names_a_folder() {
        let dir = std::env::temp_dir().join(format!("gniri-directories-{}", std::process::id()));
        let directories = dir.join("desktop-directories");
        std::fs::create_dir_all(&directories).unwrap();
        std::fs::write(
            directories.join("X-Test.directory"),
            "[Desktop Entry]\nName=Utilities\nName[de]=Dienstprogramme\nType=Directory\n",
        )
        .unwrap();
        let dirs = [dir.clone()];
        let german = ["de_DE".to_owned(), "de".to_owned()];
        assert_eq!(
            directory_name_in("X-Test.directory", &dirs, &german).as_deref(),
            Some("Dienstprogramme")
        );
        assert_eq!(
            directory_name_in("X-Test.directory", &dirs, &[]).as_deref(),
            Some("Utilities")
        );
        assert_eq!(directory_name_in("X-Other.directory", &dirs, &[]), None);
        assert_eq!(directory_name_in("../X-Test.directory", &dirs, &[]), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn texts_are_in_the_best_language_the_file_has() {
        let text = "\
[Desktop Entry]
Name=Files
Name[de]=Dateien
Name[de_AT]=Dateien (AT)
Name[fr]=Fichiers
GenericName=File Manager
Comment=Access and organize files
Comment[de]=Auf Dateien zugreifen und diese organisieren
Keywords=folder;manager;
Keywords[de]=Ordner;Verwaltung;folder;
Categories=GNOME;GTK;Utility;Core;FileManager;
";
        let parse = |languages: &[&str]| {
            let languages: Vec<String> = languages.iter().map(|&name| name.to_owned()).collect();
            DesktopEntry::parse_in("org.gnome.Nautilus", text, &languages).unwrap()
        };
        let german = parse(&["de_DE", "de"]);
        assert_eq!(german.name, "Dateien");
        assert_eq!(german.english_name.as_deref(), Some("Files"));
        // No German for it: the file's own.
        assert_eq!(german.generic_name.as_deref(), Some("File Manager"));
        assert_eq!(
            german.comment.as_deref(),
            Some("Auf Dateien zugreifen und diese organisieren")
        );
        assert_eq!(
            german.keywords,
            ["folder", "manager", "Ordner", "Verwaltung"]
        );
        assert_eq!(german.categories[2], "Utility");

        assert_eq!(parse(&["de_AT", "de"]).name, "Dateien (AT)");
        // The first language wanted that the file has, wherever it stands
        // in the file.
        assert_eq!(parse(&["fr", "de"]).name, "Fichiers");
        assert_eq!(parse(&["nl", "de"]).name, "Dateien");
        let english = parse(&["en_US", "en"]);
        assert_eq!(
            (english.name.as_str(), english.english_name),
            ("Files", None)
        );
    }

    #[test]
    fn rejects_what_is_not_an_application() {
        assert_eq!(
            DesktopEntry::parse("x", "[Desktop Entry]\nType=Link\nName=X"),
            None
        );
        assert_eq!(
            DesktopEntry::parse("x", "[Desktop Entry]\nName=X\nHidden=true"),
            None
        );
        assert_eq!(DesktopEntry::parse("x", "[Desktop Entry]\nIcon=x"), None);
    }

    #[test]
    fn commands_follow_the_quoting_rules() {
        let entry = |exec: &str| DesktopEntry {
            name: "My App".to_owned(),
            exec: Some(exec.to_owned()),
            ..DesktopEntry::default()
        };
        assert_eq!(
            entry("env A=1 \"/opt/my app/run\" --title %c %F")
                .command()
                .unwrap(),
            ["env", "A=1", "/opt/my app/run", "--title", "My App"]
        );
        assert_eq!(
            entry("sh -c \"echo \\\"hi\\\" 100%%\"").command().unwrap(),
            ["sh", "-c", "echo \"hi\" 100%"]
        );
        assert_eq!(
            entry("printf 100%% \"\"").command().unwrap(),
            ["printf", "100%", ""]
        );
        assert_eq!(
            entry("sh -c 'foo \"%F\" \\x' a\\ b").command().unwrap(),
            ["sh", "-c", "foo \"\" \\x", "a b"]
        );
        assert_eq!(
            entry(r#"foo "\d \$HOME""#).command().unwrap(),
            ["foo", r"\d $HOME"]
        );
        assert_eq!(entry("\"unterminated").command(), None);
        assert_eq!(entry("'unterminated").command(), None);
        assert_eq!(entry("%U").command(), None);
    }

    #[test]
    fn a_values_escapes_come_off_before_the_commands_quoting() {
        let command = |exec: &str| {
            let text = format!("[Desktop Entry]\nName=X\nExec={exec}");
            DesktopEntry::parse("x", &text).unwrap().command().unwrap()
        };
        assert_eq!(
            command(r#"/bin/sh -c "\\$SHELL -i -c 'scrcpy --stay-awake'""#),
            ["/bin/sh", "-c", "$SHELL -i -c 'scrcpy --stay-awake'"]
        );
        // As Wine writes them.
        assert_eq!(
            command(r"wine C:\\\\windows\\\\start.exe /Unix /home/me/Start\\ Menu/Game.lnk"),
            [
                "wine",
                r"C:\windows\start.exe",
                "/Unix",
                "/home/me/Start Menu/Game.lnk"
            ]
        );
        let entry = DesktopEntry::parse("x", "[Desktop Entry]\nName=A\\sB\\\\C\\z").unwrap();
        assert_eq!(entry.name, r"A B\C\z");
    }

    #[test]
    fn a_lists_escapes_come_off_its_items() {
        let text = "[Desktop Entry]\nName=X\nKeywords=a\\;b;c\\sd ;\\\\;\nKeywords[de]=e\\;f;";
        let entry = DesktopEntry::parse_in("x", text, &["de".to_owned()]).unwrap();
        assert_eq!(entry.keywords, ["a;b", "c d", "\\", "e;f"]);
    }

    #[test]
    fn a_command_runs_in_the_folder_the_entry_names() {
        let app = |path: &str| {
            let text = format!(
                "[Desktop Entry]\nName=X\nExec=x %f\nPath={path}\nActions=new;\n\
                 [Desktop Action new]\nName=New\nExec=x --new\n"
            );
            App::from(DesktopEntry::parse("x", &text).unwrap())
        };
        let there = app("/usr/");
        assert_eq!(there.command().unwrap(), ["env", "-C", "/usr/", "x"]);
        assert_eq!(
            there.actions[0].command(&there).unwrap(),
            ["env", "-C", "/usr/", "x", "--new"]
        );
        for path in ["", "/nonexistent/folder"] {
            assert_eq!(app(path).command().unwrap(), ["x"]);
        }
    }

    #[test]
    fn reads_what_the_overview_needs() {
        let entry = DesktopEntry::parse(
            "org.example.Editor",
            "[Desktop Entry]\nName=Editor\nGenericName=Text Editor\n\
             Comment=Edit text files\nKeywords=write;notes;\n\
             StartupWMClass=editor-window\nTerminal=true\nNoDisplay=true\n\
             OnlyShowIn=GNOME;Unity;\nNotShowIn=KDE;\nTryExec=/nonexistent/editor\n",
        )
        .unwrap();
        assert_eq!(entry.generic_name.as_deref(), Some("Text Editor"));
        assert_eq!(entry.comment.as_deref(), Some("Edit text files"));
        assert_eq!(entry.keywords, ["write", "notes"]);
        assert_eq!(entry.startup_wm_class.as_deref(), Some("editor-window"));
        assert!(entry.terminal && entry.no_display);
        assert_eq!(entry.only_show_in, ["GNOME", "Unity"]);
        assert_eq!(entry.not_show_in, ["KDE"]);
        assert_eq!(entry.try_exec.as_deref(), Some("/nonexistent/editor"));
    }

    #[test]
    fn an_entry_is_shown_unless_it_says_otherwise() {
        let niri = ["niri".to_owned()];
        let entry = |text: &str| {
            DesktopEntry::parse("x", &format!("[Desktop Entry]\nName=X\n{text}")).unwrap()
        };
        assert!(entry("").should_show(&niri));
        assert!(!entry("NoDisplay=true").should_show(&niri));
        assert!(!entry("OnlyShowIn=KDE;").should_show(&niri));
        assert!(entry("OnlyShowIn=KDE;niri;").should_show(&niri));
        // Made for GNOME: gniri shows it too.
        assert!(entry("OnlyShowIn=GNOME;").should_show(&niri));
        assert!(!entry("NotShowIn=niri;").should_show(&niri));
        assert!(entry("NotShowIn=GNOME;").should_show(&niri));
        assert!(!entry("TryExec=/nonexistent/program").should_show(&niri));
        assert!(entry("TryExec=/bin/sh").should_show(&niri));
        assert!(entry("TryExec=sh").should_show(&niri));
    }

    #[test]
    fn lists_every_entry_once_and_lets_a_user_hide_one() {
        let root = std::env::temp_dir().join(format!("gniri-desktop-all-{}", std::process::id()));
        let (user, system) = (root.join("user"), root.join("system"));
        std::fs::create_dir_all(&user).unwrap();
        std::fs::create_dir_all(system.join("kde4")).unwrap();
        let write = |dir: &Path, name: &str, text: &str| {
            std::fs::write(dir.join(name), format!("[Desktop Entry]\n{text}")).unwrap();
        };
        write(&system, "a.desktop", "Name=System A");
        write(&system, "b.desktop", "Name=B");
        write(&system, "c.desktop", "Name=C");
        write(&system.join("kde4"), "d.desktop", "Name=D");
        write(&system, "readme.txt", "Name=Not an entry");
        write(&user, "a.desktop", "Name=User A");
        write(&user, "b.desktop", "Name=B\nHidden=true");

        let entries = DesktopEntry::all_in(&[user, system]);
        let found: Vec<(&str, &str)> = entries
            .iter()
            .map(|entry| (entry.id.as_str(), entry.name.as_str()))
            .collect();
        assert_eq!(found, [("a", "User A"), ("c", "C"), ("kde4-d", "D")]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn finds_the_first_matching_file() {
        let root = std::env::temp_dir().join(format!("gniri-desktop-{}", std::process::id()));
        let (first, second) = (root.join("a"), root.join("b"));
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        std::fs::write(second.join("app.desktop"), "[Desktop Entry]\nName=Second").unwrap();
        let dirs = [first.clone(), second];
        assert_eq!(DesktopEntry::find_in("app", &dirs).unwrap().name, "Second");
        assert_eq!(
            DesktopEntry::find_in("app.desktop", &dirs).unwrap().id,
            "app"
        );
        std::fs::write(first.join("app.desktop"), "[Desktop Entry]\nName=First").unwrap();
        assert_eq!(DesktopEntry::find_in("app", &dirs).unwrap().name, "First");
        std::fs::write(
            first.join("app.desktop"),
            "[Desktop Entry]\nName=First\nHidden=true",
        )
        .unwrap();
        assert_eq!(DesktopEntry::find_in("app", &dirs), None, "taken away");
        assert_eq!(DesktopEntry::find_in("../app", &dirs), None);
        assert_eq!(DesktopEntry::find_in("missing", &dirs), None);
        std::fs::remove_dir_all(root).unwrap();
    }
}
