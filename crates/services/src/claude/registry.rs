// SPDX-License-Identifier: GPL-3.0-or-later

//! Claude Code's records of its running sessions,
//! `<claude dir>/sessions/<pid>.json`, and what `/proc` adds. A record counts
//! only while its process runs and started when the record says (`procStart`):
//! one outlives a killed session, whose pid may be another program's by then.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::{Session, Status};

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Record {
    pid: u32,
    session_id: String,
    cwd: PathBuf,
    proc_start: Option<String>,
    kind: String,
    name: Option<String>,
    status: Option<String>,
    waiting_for: Option<String>,
    status_updated_at: Option<i64>,
    started_at: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Process {
    pub parent: u32,
    pub command: String,
    pub state: char,
    pub start: u64,
}

/// Reads `/proc` or, for tests, a directory laid out like it.
#[derive(Clone, Debug)]
pub struct Proc {
    root: PathBuf,
}

impl Default for Proc {
    fn default() -> Self {
        Self {
            root: PathBuf::from("/proc"),
        }
    }
}

const SHELLS: &[&str] = &[
    "sh", "bash", "zsh", "fish", "dash", "ksh", "mksh", "tcsh", "csh", "nu", "xonsh", "elvish",
    "ion", "env", "sudo", "doas", "script",
];

impl Proc {
    pub fn at(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn process(&self, pid: u32) -> Option<Process> {
        let stat = std::fs::read_to_string(self.root.join(pid.to_string()).join("stat")).ok()?;
        parse_stat(&stat)
    }

    /// The Ghostty surface the process runs in.
    pub fn surface(&self, pid: u32) -> Option<u64> {
        let environ = std::fs::read(self.root.join(pid.to_string()).join("environ")).ok()?;
        environ
            .split(|byte| *byte == 0)
            .find_map(|entry| entry.strip_prefix(b"GHOSTTY_SURFACE_ID="))
            .and_then(|value| std::str::from_utf8(value).ok())
            .and_then(|value| {
                let value = value.trim();
                match value.strip_prefix("0x") {
                    Some(hex) => u64::from_str_radix(hex, 16).ok(),
                    None => value.parse().ok(),
                }
            })
    }

    /// Its terminal is gone: what it reads from was deleted.
    pub fn orphaned(&self, pid: u32) -> bool {
        std::fs::read_link(self.root.join(pid.to_string()).join("fd/0"))
            .is_ok_and(|target| target.to_string_lossy().ends_with(" (deleted)"))
    }

    /// The first ancestor that is not a shell: the terminal.
    pub fn terminal(&self, pid: u32) -> Option<u32> {
        let mut current = self.process(pid)?.parent;
        for _ in 0..16 {
            if current <= 1 {
                return None;
            }
            let process = self.process(current)?;
            if process.command == "systemd" {
                return None;
            }
            if !SHELLS.contains(&process.command.as_str()) {
                return Some(current);
            }
            current = process.parent;
        }
        None
    }
}

/// `pid (command) state parent … start …`: the command may hold spaces
/// and brackets, so the fields count from the last `)`.
fn parse_stat(stat: &str) -> Option<Process> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let command = stat.get(open + 1..close)?.to_owned();
    let fields: Vec<&str> = stat.get(close + 1..)?.split_whitespace().collect();
    Some(Process {
        state: fields.first()?.chars().next()?,
        parent: fields.get(1)?.parse().ok()?,
        // Field 22 of the whole line, the 20th after the command.
        start: fields.get(19)?.parse().ok()?,
        command,
    })
}

/// The sessions whose records `dir` holds and whose processes run, as far
/// as the records and `/proc` tell. What the plugin adds (asks, answers,
/// the bridge) and what the user saw are left at their defaults.
pub fn read(dir: &Path, proc: &Proc) -> Vec<Session> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut sessions: Vec<Session> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .filter_map(|entry| {
            let text = std::fs::read_to_string(entry.path()).ok()?;
            serde_json::from_str::<Record>(&text).ok()
        })
        .filter_map(|record| session(record, proc))
        .collect();
    sessions.sort_by_key(|session| session.pid);
    sessions
}

fn session(record: Record, proc: &Proc) -> Option<Session> {
    if record.pid == 0
        || record.session_id.is_empty()
        || matches!(record.kind.as_str(), "daemon" | "daemon-worker")
    {
        return None;
    }
    let process = proc.process(record.pid)?;
    if let Some(start) = record
        .proc_start
        .as_deref()
        .and_then(|s| s.parse::<u64>().ok())
        && start != process.start
    {
        return None;
    }
    if process.state == 'Z' {
        return None;
    }
    let status = match record.status.as_deref() {
        Some("busy" | "shell") => Status::Working,
        Some("waiting") => Status::Waiting,
        _ => Status::Idle,
    };
    let name = record
        .name
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| super::folder_name(&record.cwd));
    let background = record.kind == "bg" || record.kind == "background";
    // A background session inherits these from wherever its daemon started,
    // not from the terminal it is attached in.
    let (surface, terminal) = match background {
        true => (None, None),
        false => (proc.surface(record.pid), proc.terminal(record.pid)),
    };
    Some(Session {
        pid: record.pid,
        id: record.session_id,
        name,
        background,
        status,
        waiting_for: record.waiting_for.filter(|_| status == Status::Waiting),
        since: record.status_updated_at.unwrap_or(record.started_at),
        surface,
        terminal,
        detached: process.state == 'T' || proc.orphaned(record.pid),
        cwd: record.cwd,
        ..Session::default()
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    /// A directory laid out like `/proc`, and one for the records.
    pub(crate) struct Fake {
        pub root: PathBuf,
    }

    impl Fake {
        pub(crate) fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "gniri-claude-{name}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("proc")).unwrap();
            std::fs::create_dir_all(root.join("sessions")).unwrap();
            Self { root }
        }

        pub(crate) fn proc(&self) -> Proc {
            Proc::at(self.root.join("proc"))
        }

        pub(crate) fn sessions(&self) -> PathBuf {
            self.root.join("sessions")
        }

        pub(crate) fn process(&self, pid: u32, command: &str, state: char, parent: u32) {
            let dir = self.root.join("proc").join(pid.to_string());
            std::fs::create_dir_all(dir.join("fd")).unwrap();
            let rest = "0 ".repeat(17);
            std::fs::write(
                dir.join("stat"),
                format!(
                    "{pid} ({command}) {state} {parent} {rest}{} 0 0",
                    1000 + pid
                ),
            )
            .unwrap();
        }

        pub(crate) fn environ(&self, pid: u32, entries: &[&str]) {
            let dir = self.root.join("proc").join(pid.to_string());
            std::fs::write(dir.join("environ"), entries.join("\0")).unwrap();
        }

        pub(crate) fn tty(&self, pid: u32, target: &str) {
            let link = self.root.join("proc").join(pid.to_string()).join("fd/0");
            let _ = std::fs::remove_file(&link);
            symlink(target, link).unwrap();
        }

        pub(crate) fn record(&self, pid: u32, json: &str) {
            std::fs::write(self.sessions().join(format!("{pid}.json")), json).unwrap();
        }

        /// A session `claude` with this pid, in a Ghostty surface, under
        /// a shell.
        pub(crate) fn claude(&self, pid: u32, id: &str, status: &str) {
            self.process(10, "ghostty", 'S', 1);
            self.process(pid + 1, "fish", 'S', 10);
            self.process(pid, "claude", 'S', pid + 1);
            self.environ(
                pid,
                &["TERM=xterm", "GHOSTTY_SURFACE_ID=0x00000000000000ff"],
            );
            self.tty(pid, "/dev/pts/3");
            self.record(
                pid,
                &format!(
                    r#"{{"pid":{pid},"sessionId":"{id}","cwd":"/home/u/Code/gniri","procStart":"{}","kind":"interactive","name":"Fix the tray","status":"{status}","statusUpdatedAt":{pid},"startedAt":1}}"#,
                    1000 + pid
                ),
            );
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn stat_fields_count_from_the_last_bracket() {
        let line = "42 (a (b) c) T 7 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 1234 9";
        let process = parse_stat(line).unwrap();
        assert_eq!(process.command, "a (b) c");
        assert_eq!(
            (process.state, process.parent, process.start),
            ('T', 7, 1234)
        );
    }

    #[test]
    fn a_running_session_has_its_status_surface_and_terminal() {
        let fake = Fake::new("running");
        fake.claude(100, "aaaa", "waiting");
        let sessions = read(&fake.sessions(), &fake.proc());
        assert_eq!(sessions.len(), 1);
        let session = &sessions[0];
        assert_eq!(session.id, "aaaa");
        assert_eq!(session.name, "Fix the tray");
        assert_eq!(session.folder(), "gniri");
        assert_eq!(session.status, Status::Waiting);
        assert_eq!(session.surface, Some(255));
        assert_eq!(session.terminal, Some(10));
        assert!(!session.detached);
    }

    #[test]
    fn a_background_session_has_no_surface_or_terminal_of_its_own() {
        let fake = Fake::new("background");
        fake.claude(100, "parent", "idle");
        fake.process(200, "2.1.353", 'S', 100);
        fake.environ(200, &["GHOSTTY_SURFACE_ID=0x00000000000000ff"]);
        fake.record(
            200,
            r#"{"pid":200,"sessionId":"fork","cwd":"/","procStart":"1200","kind":"bg"}"#,
        );
        let sessions = read(&fake.sessions(), &fake.proc());
        let fork = sessions.iter().find(|s| s.id == "fork").unwrap();
        assert!(fork.background);
        assert_eq!((fork.surface, fork.terminal), (None, None));
    }

    #[test]
    fn dead_reused_and_daemon_records_do_not_count() {
        let fake = Fake::new("dead");
        fake.claude(100, "alive", "busy");
        // No process at all.
        fake.record(
            200,
            r#"{"pid":200,"sessionId":"dead","cwd":"/","kind":"interactive"}"#,
        );
        // The pid belongs to a later process.
        fake.process(300, "claude", 'S', 1);
        fake.record(
            300,
            r#"{"pid":300,"sessionId":"reused","cwd":"/","procStart":"5","kind":"interactive"}"#,
        );
        fake.process(400, "claude", 'S', 1);
        fake.record(
            400,
            r#"{"pid":400,"sessionId":"worker","cwd":"/","procStart":"1400","kind":"daemon-worker"}"#,
        );
        let sessions = read(&fake.sessions(), &fake.proc());
        let ids: Vec<&str> = sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["alive"]);
        assert_eq!(sessions[0].status, Status::Working);
    }

    #[test]
    fn a_stopped_session_or_one_whose_terminal_closed_is_detached() {
        let fake = Fake::new("detached");
        fake.claude(100, "stopped", "idle");
        fake.process(100, "claude", 'T', 101);
        fake.claude(200, "orphan", "idle");
        fake.tty(200, "/dev/pts/6 (deleted)");
        let sessions = read(&fake.sessions(), &fake.proc());
        assert!(sessions.iter().all(|session| session.detached));
    }
}
