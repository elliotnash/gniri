// SPDX-License-Identifier: GPL-3.0-or-later

//! Claude Code sessions: which run, what each is doing and asks. Each keeps
//! a record ([`registry`]); gniri's plugin adds its asks, finished turns and
//! limits over a socket ([`protocol`]). Without the plugin the records alone
//! still say which session waits and which finished.

pub mod backend;
pub mod client;
pub mod computer_use;
pub mod history;
pub mod protocol;
pub mod registry;

use std::path::{Path, PathBuf};

use gniri_core::files;
use serde::{Deserialize, Serialize};

use crate::model::Model;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct State {
    /// The backend runs and its socket takes the plugin's connections.
    pub available: bool,
    /// The running sessions, oldest first.
    pub sessions: Vec<Session>,
    /// The plan limits, as the last session to report them had them.
    pub usage: Vec<Limit>,
    pub computer_use: Option<Lease>,
    /// Past sessions, most recent first.
    pub history: Vec<Past>,
    /// The folders sessions ran in, most recent first.
    pub projects: Vec<PathBuf>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Session {
    pub pid: u32,
    /// Claude Code's session id, a UUID.
    pub id: String,
    pub name: String,
    pub cwd: PathBuf,
    pub background: bool,
    pub status: Status,
    /// What it waits for, as Claude Code words it: "input needed",
    /// "permission prompt".
    pub waiting_for: Option<String>,
    /// When the status last changed, in milliseconds since the epoch.
    pub since: i64,
    /// The Ghostty surface it runs in (`GHOSTTY_SURFACE_ID`).
    pub surface: Option<u64>,
    /// The process of the terminal it runs in.
    pub terminal: Option<u32>,
    /// Its terminal is gone, or it was stopped (Ctrl+Z). The backend leaves
    /// such sessions out: there is nothing to go back to.
    pub detached: bool,
    /// It finished a turn that nobody has looked at since.
    pub unread: bool,
    /// What it said at the end of its last turn, as the plugin reports it.
    pub answer: Option<String>,
    /// Questions and prompts it shows, oldest first.
    pub asks: Vec<Ask>,
    /// The plugin's program runs in it: replies can be sent.
    pub bridged: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Working,
    Waiting,
    #[default]
    Idle,
}

/// A question, plan or permission prompt a session shows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Ask {
    pub id: u64,
    /// When it was asked, in milliseconds since the epoch.
    pub since: i64,
    pub kind: AskKind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AskKind {
    Questions(Vec<Question>),
    /// The plan Claude asks to go ahead with, where it was found.
    Plan(Option<String>),
    Permission {
        tool: String,
        /// The command, file or address it is about, on one line.
        summary: String,
    },
}

impl Default for AskKind {
    fn default() -> Self {
        Self::Questions(Vec::new())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Question {
    pub question: String,
    /// A short label for it, such as "Colour".
    pub header: String,
    pub options: Vec<Choice>,
    pub multiple: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Choice {
    pub label: String,
    pub description: String,
}

/// What the user decided about an [`Ask`].
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    /// One answer per question: a choice's label, several joined by ", ",
    /// or the user's own words.
    Questions(Vec<String>),
    /// Go ahead with the plan, or run the tool.
    Allow,
    /// Keep planning, or refuse the tool; the reason goes to Claude.
    Deny(Option<String>),
}

/// One of the plan's limits.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limit {
    /// `five_hour`, `seven_day`, or a gateway's `spend_limit`.
    pub kind: String,
    /// 0 to 100.
    pub percent: f64,
    /// When it resets, in seconds since the epoch.
    pub resets: Option<i64>,
}

impl Limit {
    /// The percentage used at `now`: none once it has reset, until a session
    /// reports it again.
    pub fn percent_at(&self, now: i64) -> f64 {
        match self.resets {
            Some(resets) if resets <= now => 0.0,
            _ => self.percent.clamp(0.0, 100.0),
        }
    }

    /// When it resets, if that is still to come.
    pub fn resets_after(&self, now: i64) -> Option<i64> {
        self.resets.filter(|resets| *resets > now)
    }
}

/// An agent holds niri-computer-use's lease on the desktop.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Lease {
    /// The process of the session that holds it, where it is one.
    pub session: Option<u32>,
    /// Who holds it, as the server names it: `claude-code/4711`.
    pub label: String,
    /// Waits for the user to allow it.
    pub pending: bool,
    /// The tool it runs now, or ran last.
    pub tool: Option<String>,
    /// The tool is still running.
    pub acting: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Past {
    pub id: String,
    pub title: String,
    pub cwd: PathBuf,
    /// When it last changed, in seconds since the epoch.
    pub modified: i64,
}

impl Session {
    /// The folder's own name, as a row shows it.
    pub fn folder(&self) -> String {
        folder_name(&self.cwd)
    }

    /// The ask the shell shows: the oldest.
    pub fn open_ask(&self) -> Option<&Ask> {
        self.asks.first()
    }

    /// What `claude attach` takes for a background session.
    pub fn short_id(&self) -> &str {
        self.id.get(..8).unwrap_or(&self.id)
    }
}

pub fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// How much a session wants the user's attention, most first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Attention {
    None,
    Finished,
    Waiting,
}

impl Session {
    pub fn attention(&self) -> Attention {
        if self.status == Status::Waiting {
            Attention::Waiting
        } else if self.unread {
            Attention::Finished
        } else {
            Attention::None
        }
    }
}

impl State {
    pub fn session(&self, id: &str) -> Option<&Session> {
        self.sessions.iter().find(|session| session.id == id)
    }

    pub fn session_by_pid(&self, pid: u32) -> Option<&Session> {
        self.sessions.iter().find(|session| session.pid == pid)
    }

    /// The sessions that want the user, those that waited longest first.
    pub fn queue(&self) -> Vec<&Session> {
        let mut queue: Vec<&Session> = self
            .sessions
            .iter()
            .filter(|session| session.attention() > Attention::None)
            .collect();
        queue.sort_by_key(|session| (std::cmp::Reverse(session.attention()), session.since));
        queue
    }

    /// The asks there are, oldest first, with their sessions.
    pub fn asks(&self) -> Vec<(&Session, &Ask)> {
        let mut asks: Vec<(&Session, &Ask)> = self
            .sessions
            .iter()
            .flat_map(|session| session.asks.iter().map(move |ask| (session, ask)))
            .collect();
        asks.sort_by_key(|(_, ask)| (ask.since, ask.id));
        asks
    }

    /// The limits as they stand at `now`.
    pub fn usage_at(&self, now: i64) -> Vec<Limit> {
        self.usage
            .iter()
            .map(|limit| Limit {
                kind: limit.kind.clone(),
                percent: limit.percent_at(now),
                resets: limit.resets_after(now),
            })
            .collect()
    }

    pub fn working(&self) -> bool {
        self.sessions
            .iter()
            .any(|session| session.status == Status::Working)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Available(bool),
    Sessions(Vec<Session>),
    Usage(Vec<Limit>),
    ComputerUse(Option<Lease>),
    History {
        past: Vec<Past>,
        projects: Vec<PathBuf>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Sessions,
    ComputerUse,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Reads the sessions and goes on reading them while true. While false
    /// nothing is read, and a question is left to the terminal.
    Follow(bool),
    Refresh(Part),
    /// The user looked at the session (by its id): its turn is read.
    Seen(String),
    Answer {
        ask: u64,
        answer: Answer,
    },
    /// Sends the session a prompt, as if typed and sent there.
    Reply {
        session: String,
        text: String,
    },
    /// Puts text in the session's prompt box, to finish there.
    Fill {
        session: String,
        text: String,
    },
}

impl Model for State {
    type Event = Event;
    type Command = Command;

    fn apply(&mut self, event: Event) {
        match event {
            Event::Available(available) => self.available = available,
            Event::Sessions(sessions) => self.sessions = sessions,
            Event::Usage(usage) => self.usage = usage,
            Event::ComputerUse(lease) => self.computer_use = lease,
            Event::History { past, projects } => {
                self.history = past;
                self.projects = projects;
            }
        }
    }

    fn predict(&mut self, command: &Command) {
        match command {
            Command::Follow(_) | Command::Refresh(_) | Command::Fill { .. } => {}
            Command::Seen(id) => {
                if let Some(session) = self.sessions.iter_mut().find(|session| &session.id == id) {
                    session.unread = false;
                }
            }
            Command::Answer { ask, .. } => {
                for session in &mut self.sessions {
                    session.asks.retain(|open| open.id != *ask);
                }
            }
            Command::Reply { session, .. } => {
                if let Some(session) = self
                    .sessions
                    .iter_mut()
                    .find(|candidate| &candidate.id == session)
                {
                    session.unread = false;
                    session.status = Status::Working;
                }
            }
        }
    }
}

/// Where Claude Code keeps its files: `$CLAUDE_CONFIG_DIR`, else
/// `~/.claude`. `$GNIRI_CLAUDE_DIR` overrides both, for tests.
pub fn claude_dir() -> Option<PathBuf> {
    for variable in ["GNIRI_CLAUDE_DIR", "CLAUDE_CONFIG_DIR"] {
        if let Some(dir) = std::env::var_os(variable).filter(|dir| !dir.is_empty()) {
            return Some(PathBuf::from(dir));
        }
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".claude"))
}

/// The socket the plugin's hook and program connect to:
/// `$XDG_RUNTIME_DIR/gniri-claude.<wayland display>.sock`, or
/// `$GNIRI_CLAUDE_SOCKET`.
pub fn socket_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("GNIRI_CLAUDE_SOCKET").filter(|path| !path.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let runtime = files::runtime_dir()?;
    let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-0".to_owned());
    let display = Path::new(&display)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or(display);
    Some(runtime.join(format!("gniri-claude.{display}.sock")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, status: Status, unread: bool, since: i64) -> Session {
        Session {
            id: id.to_owned(),
            status,
            unread,
            since,
            ..Session::default()
        }
    }

    #[test]
    fn the_queue_puts_waiting_sessions_before_finished_ones_oldest_first() {
        let state = State {
            sessions: vec![
                session("finished-early", Status::Idle, true, 1),
                session("working", Status::Working, false, 2),
                session("waiting-late", Status::Waiting, false, 9),
                session("waiting-early", Status::Waiting, false, 5),
                session("idle", Status::Idle, false, 0),
            ],
            ..State::default()
        };
        let queue: Vec<&str> = state.queue().iter().map(|s| s.id.as_str()).collect();
        assert_eq!(queue, ["waiting-early", "waiting-late", "finished-early"]);
        assert!(state.working());
    }

    #[test]
    fn a_limit_is_unused_once_it_has_reset() {
        let limit = Limit {
            kind: "five_hour".to_owned(),
            percent: 97.0,
            resets: Some(1000),
        };
        assert_eq!(limit.percent_at(999), 97.0);
        assert_eq!(limit.resets_after(999), Some(1000));
        assert_eq!(limit.percent_at(1000), 0.0);
        assert_eq!(limit.resets_after(1000), None);
        let unknown = Limit {
            resets: None,
            percent: 130.0,
            ..limit.clone()
        };
        assert_eq!(unknown.percent_at(5000), 100.0);

        let state = State {
            usage: vec![limit.clone(), unknown.clone()],
            ..State::default()
        };
        assert_eq!(state.usage_at(999)[0], limit);
        assert_eq!(
            state.usage_at(1000),
            [
                Limit {
                    percent: 0.0,
                    resets: None,
                    ..limit.clone()
                },
                Limit {
                    percent: 100.0,
                    ..unknown
                },
            ]
        );
    }

    #[test]
    fn seeing_or_replying_reads_a_turn_and_answering_takes_the_ask_away() {
        let mut state = State {
            sessions: vec![Session {
                asks: vec![Ask {
                    id: 3,
                    ..Ask::default()
                }],
                ..session("a", Status::Idle, true, 0)
            }],
            ..State::default()
        };
        state.predict(&Command::Seen("a".to_owned()));
        assert!(!state.sessions[0].unread);
        state.predict(&Command::Answer {
            ask: 3,
            answer: Answer::Allow,
        });
        assert!(state.sessions[0].asks.is_empty());
        state.sessions[0].unread = true;
        state.predict(&Command::Reply {
            session: "a".to_owned(),
            text: "yes".to_owned(),
        });
        assert!(!state.sessions[0].unread);
        assert_eq!(state.sessions[0].status, Status::Working);
    }
}
