// SPDX-License-Identifier: GPL-3.0-or-later

//! The screen locker: `gniri lock`, a process of its own, so that nothing
//! that goes wrong in the shell can take the lock screen down with it. It
//! prints `locked` once the compositor has confirmed the lock, and its exit
//! status says how it ended.

use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use async_channel::Sender;

use crate::{program, thread};

pub const LOCKED_LINE: &str = "locked";
/// Exit status of a locker the compositor would not give the lock: another
/// locker has it, or the compositor has no session lock.
pub const REFUSED_STATUS: i32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    /// The user unlocked.
    Unlocked,
    /// The compositor would not let it lock.
    Refused,
    /// It crashed or was killed. If it had locked, the compositor keeps
    /// the screen locked and blank until a new locker takes over.
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Report {
    /// The compositor confirmed the lock: nothing of the session shows.
    Locked,
    Gone(Exit),
}

pub trait Locker: Send + 'static {
    /// Starts a locker, which reports on `reports` until it is gone. One
    /// that cannot start is gone at once, as [`Exit::Failed`].
    fn start(&self, reports: Sender<Report>);
}

pub struct Process {
    /// This program's path at startup ([`program::file`]).
    pub program: PathBuf,
    pub arguments: Vec<String>,
}

impl Process {
    /// This program again, as `gniri lock`, with `arguments` before the
    /// subcommand.
    pub fn this_program(mut arguments: Vec<String>) -> Self {
        arguments.push("lock".to_owned());
        Self {
            program: program::path(),
            arguments,
        }
    }
}

/// What an exit status says ([`REFUSED_STATUS`]).
pub fn exit(status: Option<i32>) -> Exit {
    match status {
        Some(0) => Exit::Unlocked,
        Some(REFUSED_STATUS) => Exit::Refused,
        _ => Exit::Failed,
    }
}

impl Locker for Process {
    fn start(&self, reports: Sender<Report>) {
        let mut command = Command::new(program::file(&self.program));
        command
            // What `ps` shows, the running copy's too.
            .arg0(&self.program)
            .args(&self.arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::piped());
        let watch = {
            let reports = reports.clone();
            move || {
                let exit = match command.spawn() {
                    Ok(child) => follow(child, &reports),
                    Err(error) => {
                        eprintln!("gniri: session: cannot start the screen locker: {error}");
                        Exit::Failed
                    }
                };
                let _ = reports.send_blocking(Report::Gone(exit));
            }
        };
        if !thread::spawn("locker", watch) {
            let _ = reports.send_blocking(Report::Gone(Exit::Failed));
        }
    }
}

/// Reports the lock, and returns once the locker has ended.
fn follow(mut child: Child, reports: &Sender<Report>) -> Exit {
    let output = child.stdout.take().expect("stdout is piped");
    for line in BufReader::new(output).lines().map_while(Result::ok) {
        if line.trim() == LOCKED_LINE {
            let _ = reports.send_blocking(Report::Locked);
        }
    }
    exit(child.wait().ok().and_then(|status| status.code()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(script: &str) -> Vec<Report> {
        reports_of(Process {
            program: "/bin/sh".into(),
            arguments: vec!["-c".to_owned(), script.to_owned()],
        })
    }

    fn reports_of(locker: Process) -> Vec<Report> {
        let (sender, receiver) = async_channel::unbounded();
        locker.start(sender);
        let mut reports = Vec::new();
        while let Ok(report) = receiver.recv_blocking() {
            reports.push(report);
        }
        reports
    }

    #[test]
    fn a_locker_reports_the_lock_and_how_it_ended() {
        assert_eq!(
            run("echo starting; echo locked; exit 0"),
            [Report::Locked, Report::Gone(Exit::Unlocked)]
        );
        assert_eq!(run("exit 3"), [Report::Gone(Exit::Refused)]);
        assert_eq!(
            run("echo locked; kill -KILL $$"),
            [Report::Locked, Report::Gone(Exit::Failed)]
        );
        assert_eq!(run("exit 1"), [Report::Gone(Exit::Failed)]);
    }

    #[test]
    fn a_locker_that_cannot_start_has_failed() {
        let not_a_program = Process {
            program: "/dev/null".into(),
            arguments: Vec::new(),
        };
        assert_eq!(reports_of(not_a_program), [Report::Gone(Exit::Failed)]);
    }

    #[test]
    fn a_locker_whose_file_is_gone_is_the_copy_that_runs() {
        // Here that is the test binary, which lists its tests and ends.
        let moved = Process {
            program: "/gniri-moved-away".into(),
            arguments: vec!["--list".to_owned()],
        };
        assert_eq!(reports_of(moved), [Report::Gone(Exit::Unlocked)]);
    }
}
