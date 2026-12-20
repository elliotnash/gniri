// SPDX-License-Identifier: GPL-3.0-or-later

//! What runs beside this process, and ends with it.

use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus};
use std::sync::{Mutex, MutexGuard, PoisonError};

use anyhow::{Context, Result};

use crate::runtime;

/// The leaders of the groups that run.
static RUNNING: Mutex<Vec<u32>> = Mutex::new(Vec::new());

fn running() -> MutexGuard<'static, Vec<u32>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A process and everything it starts. Dropping it kills what still runs.
pub struct Group {
    leader: Child,
}

impl Group {
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        // Locked until it is in the list, or a signal in between would miss
        // it.
        let mut running = running();
        let leader = command.process_group(0).spawn()?;
        running.push(leader.id());
        Ok(Self { leader })
    }

    /// The leader, to read from or to ask for its status.
    pub fn leader(&mut self) -> &mut Child {
        &mut self.leader
    }

    pub fn id(&self) -> u32 {
        self.leader.id()
    }

    /// How the leader ended, if it has.
    pub fn ended(&mut self) -> io::Result<Option<ExitStatus>> {
        self.leader.try_wait()
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        let mut running = running();
        if matches!(self.ended(), Ok(None)) {
            kill(self.id());
            let _ = self.leader.wait();
        }
        running.retain(|leader| *leader != self.id());
    }
}

/// SIGKILL, as a niri stalled behind a lock screen ignores SIGTERM.
fn kill(leader: u32) {
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{leader}")])
        .status();
}

/// Has a signal that ends this process end the groups too. They would not
/// hear of a Ctrl-C: the terminal only tells the group in front.
pub fn end_on_signals() -> Result<()> {
    ctrlc::set_handler(|| {
        // Locked for good, so nothing more is started.
        for leader in running().iter() {
            kill(*leader);
        }
        runtime::remove_own();
        std::process::exit(130);
    })
    .context("installing the signal handler")
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::path::Path;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn a_dropped_group_takes_what_it_started_with_it() {
        let mut command = Command::new("sh");
        command
            .args(["-c", "sleep 60 & echo $!; wait"])
            .stdout(Stdio::piped());
        let mut group = Group::spawn(&mut command).unwrap();
        let mut child = String::new();
        BufReader::new(group.leader().stdout.take().unwrap())
            .read_line(&mut child)
            .unwrap();
        let cmdline = format!("/proc/{}/cmdline", child.trim());
        assert!(Path::new(&cmdline).exists());
        drop(group);
        // A killed process keeps its entry, empty, until it is waited for.
        let started = Instant::now();
        while std::fs::read(&cmdline).is_ok_and(|line| !line.is_empty()) {
            assert!(started.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
