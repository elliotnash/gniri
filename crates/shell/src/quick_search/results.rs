// SPDX-License-Identifier: GPL-3.0-or-later

//! What the quick search shows for what is typed, and in what order the
//! keys go through it: pure functions of the services' state.
//!
//! The order follows GNOME's design for its search (`os-mockups`,
//! `shell-search.svg`): a row of applications, the answers of a
//! calculation, the system's actions, then a section for each kind of
//! result under a header. A row to search the web comes last.

use std::path::PathBuf;

use gniri_services::apps;
use gniri_services::claude;
use gniri_services::niri::Window;
use gniri_services::search::{self, ResultItem};
use gniri_services::session;

use super::Section;
use super::actions::{self, Action};
use super::path::{Lookup, Place};

/// The provider whose answers are calculations: shown as cards of their
/// own, not in a section. Each calculation comes with a result to open
/// Calculator on it, which the card's own button stands for.
pub const CALCULATOR: &str = "org.gnome.Calculator";

/// The provider whose section has the file or folder that a path leads to.
pub const FILES: &str = "org.gnome.Nautilus";

/// How many projects a new Claude Code session is offered in.
const NEW_SESSIONS: usize = 3;
/// How many words a prompt for a new session has at least.
const PROMPT_WORDS: usize = 3;

/// What the quick search draws from.
pub struct Sources<'a> {
    pub apps: &'a apps::State,
    pub habits: apps::Habits<'a>,
    pub search: &'a search::State,
    pub windows: &'a [Window],
    /// What logind lets this session do.
    pub session: &'a session::State,
    /// Whether there is a row to search the web.
    pub web: bool,
    /// What the path that is typed leads to.
    pub lookup: &'a Lookup,
    /// Claude Code's sessions, those that run and those that ran, while
    /// gniri follows them.
    pub claude: Option<&'a claude::State>,
}

impl Sources<'_> {
    fn place(&self) -> Option<&Place> {
        match self.lookup {
            Lookup::Done(place) => place.as_ref(),
            Lookup::NotAPath | Lookup::Pending => None,
        }
    }
}

/// Whether a section's header offers to show all of it, or to go back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShowAll {
    /// It shows everything it has.
    None,
    Show,
    /// It is the filter: "Hide All" goes back to every section.
    Hide,
}

/// What stands in the place of results while there are none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Searching,
    NoResults,
}

/// One part of what the quick search shows, top to bottom.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    /// Applications, in rows as wide as there is room for: one row, except
    /// under the applications' filter. `recent` while nothing is typed.
    Apps {
        apps: Vec<String>,
        recent: bool,
    },
    /// A calculation's answer.
    Calculation {
        provider: String,
        result: ResultItem,
    },
    Action(Action),
    /// A kind of result under a header.
    Section {
        section: Section,
        show_all: ShowAll,
        rows: Vec<Target>,
    },
    Status(Status),
    /// Search the web for what is typed.
    Web,
}

/// Something the keys can be on, and Enter takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    App(String),
    Calculation {
        provider: String,
        result: String,
    },
    Action(Action),
    /// A section's header: only Ctrl and the arrow keys go there.
    Header(Section),
    Window(u64),
    /// The file or folder that the path that is typed leads to.
    Place(Place),
    /// A Claude Code session that runs, by its id.
    Session(String),
    /// One that ran, to resume.
    Resume(String),
    /// A new one in `project`, which starts on what is typed.
    NewSession {
        project: PathBuf,
        prompt: String,
    },
    Result {
        provider: String,
        result: String,
    },
    Web,
}

/// Whether `window` is one every term is in the title or the
/// application's name of.
fn window_matches(apps: &apps::State, window: &Window, terms: &[String]) -> bool {
    let app = apps.app_of_window(window);
    let text = [
        window.title.as_deref().unwrap_or_default(),
        app.map(|app| app.name.as_str())
            .or(window.app_id.as_deref())
            .unwrap_or_default(),
    ]
    .join(" ")
    .to_lowercase();
    terms.iter().all(|term| text.contains(term.as_str()))
}

/// The Claude Code sessions every term is in the name or folder of: those
/// that run, the ones that want the user first, then those that ran, the
/// last first.
fn claude_rows(state: &claude::State, terms: &[String]) -> Vec<Target> {
    let matches = |name: &str, folder: &str| {
        let text = format!("{name} {folder}").to_lowercase();
        terms.iter().all(|term| text.contains(term.as_str()))
    };
    let mut open: Vec<&claude::Session> = state
        .sessions
        .iter()
        .filter(|session| matches(&session.name, &session.folder()))
        .collect();
    open.sort_by_key(|session| {
        (
            std::cmp::Reverse(session.attention()),
            std::cmp::Reverse(session.since),
        )
    });
    let past = state
        .history
        .iter()
        .filter(|past| !state.sessions.iter().any(|session| session.id == past.id))
        .filter(|past| matches(&past.title, &claude::folder_name(&past.cwd)));
    open.into_iter()
        .map(|session| Target::Session(session.id.clone()))
        .chain(past.map(|past| Target::Resume(past.id.clone())))
        .collect()
}

/// New sessions that start on what is typed, once it reads as a prompt:
/// in the projects used last, one whose folder it names first.
fn new_sessions(state: &claude::State, query: &str) -> Vec<Target> {
    let prompt = query.trim();
    let words = prompt
        .split_whitespace()
        .filter(|word| word.chars().any(char::is_alphabetic))
        .count();
    if words < PROMPT_WORDS {
        return Vec::new();
    }
    let lower = prompt.to_lowercase();
    let named = state.projects.iter().find(|project| {
        let name = claude::folder_name(project).to_lowercase();
        name.chars().count() >= 3 && lower.contains(&name)
    });
    let mut projects: Vec<&PathBuf> = named.into_iter().collect();
    for project in &state.projects {
        if projects.len() == NEW_SESSIONS {
            break;
        }
        if !projects.contains(&project) {
            projects.push(project);
        }
    }
    projects
        .into_iter()
        .map(|project| Target::NewSession {
            project: project.clone(),
            prompt: prompt.to_owned(),
        })
        .collect()
}

/// What each kind of result found.
struct Found<'a> {
    /// What Files has for a path: the file or folder itself, then the
    /// rest.
    files: Option<(ShowAll, Vec<Target>)>,
    apps: Vec<String>,
    windows: Vec<u64>,
    /// Claude Code's sessions, and new ones to start.
    claude: Vec<Target>,
    new_sessions: Vec<Target>,
    calculations: Vec<(&'a str, &'a ResultItem)>,
    actions: Vec<Action>,
    providers: Vec<&'a search::Provider>,
}

/// A provider's results, without the one that is `place`.
fn rows<'a>(
    provider: &'a search::Provider,
    place: Option<&'a Place>,
) -> impl Iterator<Item = Target> + 'a {
    provider
        .results
        .iter()
        .filter(move |result| !place.is_some_and(|place| place.is_at(&result.id)))
        .map(|result| Target::Result {
            provider: provider.id.clone(),
            result: result.id.clone(),
        })
}

fn show_all(provider: &search::Provider) -> ShowAll {
    if provider.more() > 0 {
        ShowAll::Show
    } else {
        ShowAll::None
    }
}

/// The windows every one of `words` is in the title or the application's
/// name of, the one used last first.
pub fn windows<'a>(apps: &apps::State, windows: &'a [Window], words: &[String]) -> Vec<&'a Window> {
    if words.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<&Window> = windows
        .iter()
        .filter(|window| window_matches(apps, window, words))
        .collect();
    found.sort_by_key(|window| std::cmp::Reverse(window.focus_time));
    found
}

fn find<'a>(sources: &Sources<'a>, query: &str) -> Found<'a> {
    let words = apps::terms(query);
    let terms: Vec<String> = query.split_whitespace().map(str::to_owned).collect();
    let place = sources.place();
    let apps = if place.is_some() {
        Vec::new()
    } else {
        sources
            .apps
            .search_used(&words, sources.habits)
            .into_iter()
            .map(|app| app.id.clone())
            .collect()
    };
    let calculations = sources
        .search
        .shown()
        .filter(|provider| provider.id == CALCULATOR)
        .flat_map(|provider| {
            provider
                .results
                .iter()
                .filter(|result| result.clipboard_text.is_some())
                .map(|result| (provider.id.as_str(), result))
        })
        .collect();
    let session = sources.session;
    let actions = actions::matching(&terms, |action| match action {
        Action::Suspend => session.can_suspend,
        Action::Restart => session.can_restart,
        Action::PowerOff => session.can_power_off,
        _ => true,
    });
    let (files, providers): (Vec<_>, Vec<_>) = sources
        .search
        .shown()
        .filter(|provider| provider.id != CALCULATOR)
        .partition(|provider| place.is_some() && provider.id == FILES);
    let files = place.map(|place| {
        let files = files.first();
        let rest = files.into_iter().flat_map(|files| rows(files, Some(place)));
        (
            files.map_or(ShowAll::None, |files| show_all(files)),
            std::iter::once(Target::Place(place.clone()))
                .chain(rest)
                .collect(),
        )
    });
    let (claude, new_sessions) = match sources.claude {
        Some(state) if !words.is_empty() && place.is_none() => {
            (claude_rows(state, &words), new_sessions(state, query))
        }
        _ => (Vec::new(), Vec::new()),
    };
    Found {
        files,
        apps,
        windows: windows(sources.apps, sources.windows, &words)
            .into_iter()
            .map(|window| window.id)
            .collect(),
        claude,
        new_sessions,
        calculations,
        actions,
        providers,
    }
}

/// The sections that found something, which the filter pills name: Files
/// for a path, the applications, the windows, then each provider.
pub fn sections(sources: &Sources<'_>, query: &str) -> Vec<Section> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    sections_of(&find(sources, query))
}

fn sections_of(found: &Found<'_>) -> Vec<Section> {
    let mut sections = Vec::new();
    if found.files.is_some() {
        sections.push(Section::Provider(FILES.to_owned()));
    }
    if !found.apps.is_empty() {
        sections.push(Section::Apps);
    }
    if !found.windows.is_empty() {
        sections.push(Section::Windows);
    }
    if !found.claude.is_empty() || !found.new_sessions.is_empty() {
        sections.push(Section::Claude);
    }
    sections.extend(
        found
            .providers
            .iter()
            .map(|provider| Section::Provider(provider.id.clone())),
    );
    sections
}

/// The filter Tab (or with `forward` false Shift+Tab) goes to: the next of
/// `sections`, and after the last none.
pub fn next_filter(
    sections: &[Section],
    filter: Option<&Section>,
    forward: bool,
) -> Option<Section> {
    // None, then every section, round and round.
    let count = sections.len() + 1;
    let at = match filter {
        None => 0,
        Some(filter) => sections
            .iter()
            .position(|section| section == filter)
            .map_or(0, |index| index + 1),
    };
    let next = if forward {
        (at + 1) % count
    } else {
        (at + count - 1) % count
    };
    next.checked_sub(1).map(|index| sections[index].clone())
}

/// What the quick search shows for `query` under `filter`, with rows of
/// `columns` applications, and the [`sections`] there are.
pub fn blocks(
    sources: &Sources<'_>,
    query: &str,
    filter: Option<&Section>,
    columns: usize,
) -> (Vec<Block>, Vec<Section>) {
    let columns = columns.max(1);
    // Nothing typed: the applications used last, if any.
    if query.trim().is_empty() {
        let recent: Vec<String> = sources
            .apps
            .recent(sources.habits.usage, sources.habits.now, columns)
            .into_iter()
            .map(|app| app.id.clone())
            .collect();
        let blocks = if recent.is_empty() {
            Vec::new()
        } else {
            vec![Block::Apps {
                apps: recent,
                recent: true,
            }]
        };
        return (blocks, Vec::new());
    }
    let found = find(sources, query);
    let sections = sections_of(&found);
    let blocks = if *sources.lookup == Lookup::Pending {
        vec![Block::Status(Status::Searching)]
    } else {
        blocks_of(sources, found, filter, columns)
    };
    (blocks, sections)
}

fn blocks_of(
    sources: &Sources<'_>,
    found: Found<'_>,
    filter: Option<&Section>,
    columns: usize,
) -> Vec<Block> {
    let status = || {
        Block::Status(if sources.search.searching() {
            Status::Searching
        } else {
            Status::NoResults
        })
    };
    let windows_section = |rows: Vec<u64>, show_all| Block::Section {
        section: Section::Windows,
        show_all,
        rows: rows.into_iter().map(Target::Window).collect(),
    };
    let claude_section = |rows: Vec<Target>, new: Vec<Target>, show_all| Block::Section {
        section: Section::Claude,
        show_all,
        rows: rows.into_iter().chain(new).collect(),
    };
    let provider_section = |provider: &search::Provider, show_all| Block::Section {
        section: Section::Provider(provider.id.clone()),
        show_all,
        rows: rows(provider, None).collect(),
    };
    let files_section = |rows, show_all| Block::Section {
        section: Section::Provider(FILES.to_owned()),
        show_all,
        rows,
    };

    // One section alone, with everything it has.
    if let Some(filter) = filter {
        let block = match filter {
            Section::Apps => (!found.apps.is_empty()).then_some(Block::Apps {
                apps: found.apps,
                recent: false,
            }),
            Section::Windows => {
                (!found.windows.is_empty()).then(|| windows_section(found.windows, ShowAll::Hide))
            }
            Section::Claude => (!found.claude.is_empty() || !found.new_sessions.is_empty())
                .then(|| claude_section(found.claude, found.new_sessions, ShowAll::Hide)),
            Section::Provider(id) if id == FILES && found.files.is_some() => found
                .files
                .map(|(_, rows)| files_section(rows, ShowAll::Hide)),
            Section::Provider(id) => found
                .providers
                .iter()
                .find(|provider| provider.id == *id)
                .map(|provider| provider_section(provider, ShowAll::Hide)),
        };
        return vec![block.unwrap_or_else(status)];
    }

    let mut blocks = Vec::new();
    if let Some((show_all, rows)) = found.files {
        blocks.push(files_section(rows, show_all));
    }
    if !found.apps.is_empty() {
        blocks.push(Block::Apps {
            apps: found.apps.into_iter().take(columns).collect(),
            recent: false,
        });
    }
    blocks.extend(
        found
            .calculations
            .into_iter()
            .map(|(provider, result)| Block::Calculation {
                provider: provider.to_owned(),
                result: result.clone(),
            }),
    );
    blocks.extend(found.actions.into_iter().map(Block::Action));
    if !found.windows.is_empty() {
        let more = found.windows.len() > search::MAX_RESULTS;
        let shown = found
            .windows
            .into_iter()
            .take(search::MAX_RESULTS)
            .collect();
        let show_all = if more { ShowAll::Show } else { ShowAll::None };
        blocks.push(windows_section(shown, show_all));
    }
    if !found.claude.is_empty() || !found.new_sessions.is_empty() {
        let more = found.claude.len() > search::MAX_RESULTS;
        let shown = found.claude.into_iter().take(search::MAX_RESULTS).collect();
        let show_all = if more { ShowAll::Show } else { ShowAll::None };
        blocks.push(claude_section(shown, found.new_sessions, show_all));
    }
    for provider in &found.providers {
        blocks.push(provider_section(provider, show_all(provider)));
    }
    if blocks.is_empty() {
        blocks.push(status());
    }
    if sources.web {
        blocks.push(Block::Web);
    }
    blocks
}

/// A key that moves the selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Along the applications.
    Back,
    Forward,
    Up,
    Down,
    /// Ctrl+Up: to the header before.
    PreviousSection,
    /// Ctrl+Down: to the header after.
    NextSection,
}

/// What Enter takes with nothing chosen: the first target that is not a
/// header.
pub fn first(targets: &[Target]) -> Option<usize> {
    targets
        .iter()
        .position(|target| !matches!(target, Target::Header(_)))
}

/// What Enter takes: `selected`, while it is among `targets`, or else the
/// first.
pub fn chosen(targets: &[Target], selected: Option<&Target>) -> Option<usize> {
    selected
        .and_then(|selected| targets.iter().position(|target| target == selected))
        .or_else(|| first(targets))
}

/// Where `step` takes the selection among `targets`, whose applications
/// come first, in rows of `columns`. Nothing chosen is the first target,
/// and a step goes on from there.
pub fn step(
    targets: &[Target],
    columns: usize,
    selected: Option<usize>,
    step: Step,
) -> Option<usize> {
    let columns = columns.max(1);
    let current = selected
        .filter(|selected| *selected < targets.len())
        .or_else(|| first(targets))?;
    let apps = targets
        .iter()
        .take_while(|target| matches!(target, Target::App(_)))
        .count();
    let header = |index: usize| matches!(targets[index], Target::Header(_));
    // The next target that is no header, after or before `from`.
    let after = |from: usize| (from + 1..targets.len()).find(|index| !header(*index));
    let before = |from: usize| (0..from).rev().find(|index| !header(*index));
    let in_grid = current < apps;
    let (row, column) = (current / columns, current % columns);
    Some(match step {
        Step::Back if in_grid && column > 0 => current - 1,
        Step::Forward if in_grid && column + 1 < columns && current + 1 < apps => current + 1,
        Step::Back | Step::Forward => current,
        Step::Down if in_grid && current + columns < apps => current + columns,
        // Down from the last row of the applications: under them.
        Step::Down if in_grid => (apps..targets.len())
            .find(|index| !header(*index))
            .unwrap_or(current),
        Step::Down => after(current).unwrap_or(current),
        Step::Up if in_grid => {
            if row > 0 {
                current - columns
            } else {
                current
            }
        }
        // Up into the applications: the start of their last row.
        Step::Up => match before(current) {
            Some(previous) if previous < apps => (apps - 1) / columns * columns,
            Some(previous) => previous,
            None => current,
        },
        Step::NextSection => (current + 1..targets.len())
            .find(|index| header(*index))
            .unwrap_or(current),
        Step::PreviousSection => (0..current)
            .rev()
            .find(|index| header(*index))
            .unwrap_or(current),
    })
}

/// The section `targets[index]` is in: that of the header before it, if
/// there is one between it and anything that is in no section.
pub fn section_of(targets: &[Target], index: usize) -> Option<Section> {
    for target in targets[..=index.min(targets.len().checked_sub(1)?)]
        .iter()
        .rev()
    {
        match target {
            Target::Header(section) => return Some(section.clone()),
            Target::Window(_)
            | Target::Place(_)
            | Target::Result { .. }
            | Target::Session(_)
            | Target::Resume(_)
            | Target::NewSession { .. } => {}
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use gniri_services::apps::{App, Choices, Habits, Usage};
    use gniri_services::model::Model;
    use gniri_services::search::{Event, Provider, ProviderInfo};

    fn app(id: &str, name: &str) -> App {
        App {
            id: id.to_owned(),
            name: name.to_owned(),
            exec: Some(id.to_owned()),
            ..App::default()
        }
    }

    fn blocks(
        sources: &Sources<'_>,
        query: &str,
        filter: Option<&Section>,
        columns: usize,
    ) -> Vec<Block> {
        super::blocks(sources, query, filter, columns).0
    }

    fn installed() -> apps::State {
        let mut state = apps::State::default();
        state.apply(apps::Event::Installed(vec![
            app("org.gnome.Calculator", "Calculator"),
            app("org.gnome.Nautilus", "Files"),
            app("org.gnome.TextEditor", "Text Editor"),
            app("org.kicad.pcbcalc", "PCB Calculator"),
            app("org.gnome.Settings", "Settings"),
        ]));
        state
    }

    fn item(id: &str) -> ResultItem {
        ResultItem {
            id: id.to_owned(),
            name: id.to_owned(),
            ..ResultItem::default()
        }
    }

    fn provider(id: &str, results: usize, total: usize) -> Provider {
        Provider {
            id: id.to_owned(),
            name: id.to_owned(),
            results: (0..results).map(|n| item(&format!("{id}-{n}"))).collect(),
            total,
            ..Provider::default()
        }
    }

    /// What GNOME Calculator answers: the calculation, and a result that
    /// opens Calculator on it.
    fn calculator() -> Provider {
        Provider {
            id: CALCULATOR.to_owned(),
            name: "Calculator".to_owned(),
            results: vec![
                ResultItem {
                    description: Some(" = 169".to_owned()),
                    clipboard_text: Some("169".to_owned()),
                    ..item("(708-32)/4")
                },
                item("open-in-calculator-(708-32)/4"),
            ],
            total: 2,
            ..Provider::default()
        }
    }

    fn searched(providers: Vec<Provider>) -> search::State {
        let mut state = search::State::default();
        state.apply(Event::Providers(
            providers
                .iter()
                .map(|provider| ProviderInfo {
                    id: provider.id.clone(),
                    name: provider.name.clone(),
                    icon: None,
                })
                .collect(),
        ));
        state.providers = providers;
        state
    }

    fn window(id: u64, app_id: &str, title: &str, focused_at: u64) -> Window {
        Window {
            id,
            app_id: Some(app_id.to_owned()),
            title: Some(title.to_owned()),
            focus_time: Some((focused_at, 0)),
            ..Window::default()
        }
    }

    struct World {
        apps: apps::State,
        usage: Usage,
        choices: Choices,
        search: search::State,
        windows: Vec<Window>,
        session: session::State,
        lookup: Lookup,
        claude: claude::State,
    }

    fn claude() -> claude::State {
        let past = |id: &str, title: &str, cwd: &str, modified| claude::Past {
            id: id.to_owned(),
            title: title.to_owned(),
            cwd: cwd.into(),
            modified,
        };
        claude::State {
            sessions: vec![claude::Session {
                id: "open".to_owned(),
                name: "Fix the tray".to_owned(),
                cwd: "/home/you/Code/gniri".into(),
                ..claude::Session::default()
            }],
            history: vec![
                past("open", "Fix the tray", "/home/you/Code/gniri", 30),
                past("old", "Tray icon sizes", "/home/you/Code/gniri", 20),
                past("board", "Board bring-up", "/home/you/Nova/bat-c02", 10),
            ],
            projects: [
                "/home/you/Scratch",
                "/home/you/Nova/bat-c02",
                "/home/you/Notes",
                "/home/you/Code/gniri",
            ]
            .map(PathBuf::from)
            .to_vec(),
            ..claude::State::default()
        }
    }

    impl World {
        fn new() -> Self {
            Self {
                apps: installed(),
                usage: Usage::default(),
                choices: Choices::default(),
                search: searched(vec![
                    calculator(),
                    provider("org.gnome.Settings", 2, 2),
                    provider("org.gnome.Nautilus", 5, 12),
                    provider("org.example.Empty", 0, 0),
                ]),
                windows: vec![
                    window(1, "org.gnome.TextEditor", "calc notes.txt", 10),
                    window(2, "org.gnome.Nautilus", "Downloads", 30),
                    window(3, "org.gnome.Nautilus", "calc", 20),
                ],
                session: session::State {
                    can_suspend: true,
                    can_restart: true,
                    can_power_off: true,
                    locked: false,
                },
                lookup: Lookup::NotAPath,
                claude: claude(),
            }
        }

        fn sources(&self) -> Sources<'_> {
            Sources {
                apps: &self.apps,
                habits: Habits {
                    usage: &self.usage,
                    choices: &self.choices,
                    now: 1_000_000,
                },
                search: &self.search,
                windows: &self.windows,
                session: &self.session,
                web: true,
                lookup: &self.lookup,
                claude: Some(&self.claude),
            }
        }
    }

    fn claude_rows_of(blocks: &[Block]) -> Vec<Target> {
        blocks
            .iter()
            .find_map(|block| match block {
                Block::Section {
                    section: Section::Claude,
                    rows,
                    ..
                } => Some(rows.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    #[test]
    fn claude_sessions_are_found_and_new_ones_offered_for_a_prompt() {
        let world = World::new();
        let sources = world.sources();
        assert_eq!(
            claude_rows_of(&blocks(&sources, "tray", None, 6)),
            [
                Target::Session("open".to_owned()),
                Target::Resume("old".to_owned()),
            ]
        );
        assert!(sections(&sources, "board").contains(&Section::Claude));

        let prompt = "make the gniri tray icons crisp";
        let new = |project: &str| Target::NewSession {
            project: project.into(),
            prompt: prompt.to_owned(),
        };
        assert_eq!(
            claude_rows_of(&blocks(&sources, prompt, Some(&Section::Claude), 6)),
            [
                new("/home/you/Code/gniri"),
                new("/home/you/Scratch"),
                new("/home/you/Nova/bat-c02"),
            ]
        );
        assert!(new_sessions(&world.claude, "2 + 2").is_empty());
        assert!(new_sessions(&world.claude, "fix tray").is_empty());
    }

    fn kinds(blocks: &[Block]) -> Vec<String> {
        blocks
            .iter()
            .map(|block| match block {
                Block::Apps { apps, recent } => {
                    format!(
                        "apps{} {}",
                        if *recent { " (recent)" } else { "" },
                        apps.join(",")
                    )
                }
                Block::Calculation { result, .. } => format!("calculation {}", result.id),
                Block::Action(action) => format!("action {action:?}"),
                Block::Section {
                    section,
                    show_all,
                    rows,
                } => format!("{section:?} {show_all:?} {}", rows.len()),
                Block::Status(status) => format!("{status:?}"),
                Block::Web => "web".to_owned(),
            })
            .collect()
    }

    #[test]
    fn everything_found_in_the_order_of_the_design() {
        let world = World::new();
        let blocks = blocks(&world.sources(), "calc", None, 6);
        assert_eq!(
            kinds(&blocks),
            [
                "apps org.gnome.Calculator,org.kicad.pcbcalc",
                "calculation (708-32)/4",
                "Windows None 2",
                "Provider(\"org.gnome.Settings\") None 2",
                "Provider(\"org.gnome.Nautilus\") Show 5",
                "web",
            ]
        );
        // The window with "calc" in its title used last comes first.
        let Block::Section { rows, .. } = &blocks[2] else {
            panic!("windows");
        };
        assert_eq!(rows, &[Target::Window(3), Target::Window(1)]);
    }

    #[test]
    fn the_applications_fill_one_row_unless_they_are_the_filter() {
        let world = World::new();
        let one_column = blocks(&world.sources(), "calc", None, 1);
        assert_eq!(kinds(&one_column)[0], "apps org.gnome.Calculator");
        let filtered = blocks(&world.sources(), "calc", Some(&Section::Apps), 1);
        assert_eq!(
            kinds(&filtered),
            ["apps org.gnome.Calculator,org.kicad.pcbcalc"]
        );
    }

    #[test]
    fn a_filter_shows_one_section_with_all_it_has() {
        let world = World::new();
        let files = Section::Provider("org.gnome.Nautilus".to_owned());
        assert_eq!(
            kinds(&blocks(&world.sources(), "calc", Some(&files), 6)),
            ["Provider(\"org.gnome.Nautilus\") Hide 5"]
        );
        // A filter that has nothing for this search says so.
        let empty = Section::Provider("org.example.Empty".to_owned());
        assert_eq!(
            kinds(&blocks(&world.sources(), "calc", Some(&empty), 6)),
            ["NoResults"]
        );
    }

    #[test]
    fn actions_come_after_calculations_and_nothing_found_says_so() {
        let mut world = World::new();
        world.search = searched(vec![]);
        assert_eq!(
            kinds(&blocks(&world.sources(), "lock", None, 6)),
            ["action LockScreen", "web"]
        );
        assert_eq!(
            kinds(&blocks(&world.sources(), "zzz", None, 6)),
            ["NoResults", "web"]
        );
        world.search.providers.push(Provider {
            searching: true,
            ..provider("org.gnome.Software", 0, 0)
        });
        assert_eq!(
            kinds(&blocks(&world.sources(), "zzz", None, 6)),
            ["Searching", "web"]
        );
    }

    #[test]
    fn a_path_is_the_first_of_the_files_which_come_first() {
        let mut world = World::new();
        let place = Place {
            path: "/srv/calc".into(),
            missing: None,
            icon: None,
            opens: true,
        };
        let files = Section::Provider(FILES.to_owned());
        let mut nautilus = provider(FILES, 3, 8);
        nautilus.results[1].id = "file:///srv/calc".to_owned();
        world.search = searched(vec![provider("org.gnome.Settings", 2, 2), nautilus]);

        world.lookup = Lookup::Pending;
        assert_eq!(
            kinds(&blocks(&world.sources(), "/srv/calc", None, 6)),
            ["Searching"],
            "Enter must not search the web meanwhile"
        );

        world.lookup = Lookup::Done(Some(place.clone()));
        let found = blocks(&world.sources(), "calc", None, 6);
        assert_eq!(
            kinds(&found),
            [
                "Provider(\"org.gnome.Nautilus\") Show 3",
                "Windows None 2",
                "Provider(\"org.gnome.Settings\") None 2",
                "web",
            ]
        );
        let result = |id: &str| Target::Result {
            provider: FILES.to_owned(),
            result: id.to_owned(),
        };
        let expected = [
            Target::Place(place.clone()),
            result("org.gnome.Nautilus-0"),
            result("org.gnome.Nautilus-2"),
        ];
        let Block::Section { rows, .. } = &found[0] else {
            panic!("files");
        };
        assert_eq!(rows, &expected, "once, though Files found it too");
        assert_eq!(
            sections(&world.sources(), "calc"),
            [
                files.clone(),
                Section::Windows,
                Section::Provider("org.gnome.Settings".to_owned())
            ]
        );
        assert_eq!(
            blocks(&world.sources(), "calc", Some(&files), 6),
            [Block::Section {
                section: files.clone(),
                show_all: ShowAll::Hide,
                rows: expected.to_vec(),
            }]
        );
        assert_eq!(
            kinds(&blocks(
                &world.sources(),
                "calc",
                Some(&Section::Windows),
                6
            )),
            ["Windows Hide 2"]
        );
    }

    #[test]
    fn a_path_is_found_without_files() {
        let mut world = World::new();
        world.search = searched(vec![]);
        world.windows.clear();
        world.lookup = Lookup::Done(Some(Place {
            path: "/srv".into(),
            missing: None,
            icon: None,
            opens: true,
        }));
        assert_eq!(
            kinds(&blocks(&world.sources(), "/srv", None, 6)),
            ["Provider(\"org.gnome.Nautilus\") None 1", "web"]
        );
        world.lookup = Lookup::Done(None);
        assert_eq!(
            kinds(&blocks(&world.sources(), "/srv", None, 6)),
            ["NoResults", "web"]
        );
    }

    #[test]
    fn with_nothing_typed_the_recent_applications_show() {
        let mut world = World::new();
        assert!(blocks(&world.sources(), " ", None, 6).is_empty());
        world.usage.note("org.gnome.Settings", 999_000);
        world.usage.note("org.gnome.Nautilus", 999_500);
        assert_eq!(
            kinds(&blocks(&world.sources(), "", None, 6)),
            ["apps (recent) org.gnome.Nautilus,org.gnome.Settings"]
        );
    }

    #[test]
    fn the_pills_name_what_found_something_and_tab_goes_round() {
        let world = World::new();
        let sections = sections(&world.sources(), "calc");
        let files = Section::Provider("org.gnome.Nautilus".to_owned());
        let settings = Section::Provider("org.gnome.Settings".to_owned());
        assert_eq!(
            sections,
            [
                Section::Apps,
                Section::Windows,
                settings.clone(),
                files.clone()
            ]
        );
        assert_eq!(next_filter(&sections, None, true), Some(Section::Apps));
        assert_eq!(next_filter(&sections, Some(&files), true), None);
        assert_eq!(next_filter(&sections, None, false), Some(files.clone()));
        assert_eq!(next_filter(&sections, Some(&Section::Apps), false), None);
        assert_eq!(
            next_filter(&sections, Some(&settings), false),
            Some(Section::Windows)
        );
        assert_eq!(next_filter(&[], None, true), None);
    }

    fn sample() -> Vec<Target> {
        let app = |id: &str| Target::App(id.to_owned());
        let result = |id: &str| Target::Result {
            provider: "files".to_owned(),
            result: id.to_owned(),
        };
        vec![
            app("a"),
            app("b"),
            app("c"),
            Target::Action(Action::LockScreen),
            Target::Header(Section::Windows),
            Target::Window(7),
            Target::Header(Section::Provider("files".to_owned())),
            result("x"),
            result("y"),
            Target::Web,
        ]
    }

    #[test]
    fn arrows_go_along_the_applications_and_down_the_rest_past_the_headers() {
        let targets = sample();
        let go = |selected, to| step(&targets, 6, selected, to);
        assert_eq!(go(None, Step::Forward), Some(1));
        assert_eq!(go(Some(2), Step::Forward), Some(2), "end of the row");
        assert_eq!(go(Some(0), Step::Back), Some(0));
        assert_eq!(go(Some(1), Step::Down), Some(3));
        assert_eq!(go(Some(3), Step::Down), Some(5), "over the header");
        assert_eq!(go(Some(5), Step::Down), Some(7));
        assert_eq!(go(Some(9), Step::Down), Some(9));
        assert_eq!(go(Some(7), Step::Up), Some(5));
        assert_eq!(go(Some(3), Step::Up), Some(0), "back to the row");
        assert_eq!(go(Some(0), Step::Up), Some(0));
        assert_eq!(go(Some(5), Step::Back), Some(5));
        assert_eq!(step(&[], 6, None, Step::Down), None);
    }

    #[test]
    fn ctrl_and_the_arrows_go_from_header_to_header() {
        let targets = sample();
        let go = |selected, to| step(&targets, 6, selected, to);
        assert_eq!(go(None, Step::NextSection), Some(4));
        assert_eq!(go(Some(4), Step::NextSection), Some(6));
        assert_eq!(go(Some(6), Step::NextSection), Some(6));
        assert_eq!(go(Some(8), Step::PreviousSection), Some(6), "its own");
        assert_eq!(go(Some(6), Step::PreviousSection), Some(4));
        assert_eq!(go(Some(4), Step::PreviousSection), Some(4));
        // Down from a header is its first row; up, what is above it.
        assert_eq!(go(Some(6), Step::Down), Some(7));
        assert_eq!(go(Some(4), Step::Up), Some(3));
        assert_eq!(
            section_of(&targets, 8),
            Some(Section::Provider("files".to_owned()))
        );
        assert_eq!(section_of(&targets, 5), Some(Section::Windows));
        assert_eq!(section_of(&targets, 3), None);
        assert_eq!(section_of(&targets, 9), None);
    }

    #[test]
    fn the_applications_wrap_in_rows_under_their_filter() {
        let app = |id: usize| Target::App(id.to_string());
        let targets: Vec<Target> = (0..7).map(app).collect();
        let go = |selected, to| step(&targets, 3, selected, to);
        assert_eq!(go(Some(1), Step::Down), Some(4));
        assert_eq!(
            go(Some(4), Step::Down),
            Some(4),
            "nothing under 4 in the last row"
        );
        assert_eq!(go(Some(5), Step::Forward), Some(5), "end of a row");
        assert_eq!(go(Some(6), Step::Up), Some(3));
        assert_eq!(go(Some(5), Step::Down), Some(5));
        assert_eq!(first(&targets), Some(0));
        assert_eq!(
            first(&[Target::Header(Section::Windows), Target::Window(1)]),
            Some(1)
        );
    }

    #[test]
    fn what_the_keys_chose_stays_chosen_wherever_it_moves() {
        let mut targets = sample();
        let chose = Target::Window(7);
        assert_eq!(chosen(&targets, Some(&chose)), Some(5));
        targets.insert(3, Target::Action(Action::Suspend));
        assert_eq!(chosen(&targets, Some(&chose)), Some(6));
        targets.retain(|target| *target != chose);
        assert_eq!(chosen(&targets, Some(&chose)), Some(0), "then the first");
        assert_eq!(chosen(&targets, None), Some(0));
    }
}
