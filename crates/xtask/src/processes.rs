// SPDX-License-Identifier: GPL-3.0-or-later

//! The processes this one starts, which end with it.

use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result};

use crate::runtime;

/// The signal that ends a group, and its leader.
type Running = (Signal, u32);

#[derive(Clone, Copy, PartialEq)]
enum Signal {
    /// To all of it: a niri stalled behind a lock screen ignores SIGTERM.
    Kill,
    /// To an xtask, which ends the groups it has started itself.
    Terminate,
}

static RUNNING: Mutex<Vec<Running>> = Mutex::new(Vec::new());

/// What a signal does: end everything, or only a [`Group::wait_or_stop`].
static ON_SIGNAL: AtomicU8 = AtomicU8::new(END);
const END: u8 = 0;
const STOP_WAITING: u8 = 1;
const STOPPED: u8 = 2;

fn running() -> MutexGuard<'static, Vec<Running>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A process and everything it starts. Dropping it kills what still runs.
pub struct Group {
    leader: Child,
    ended_by: Signal,
}

impl Group {
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        Self::spawn_ended_by(Signal::Kill, command)
    }

    pub fn spawn_xtask(command: &mut Command) -> io::Result<Self> {
        Self::spawn_ended_by(Signal::Terminate, command)
    }

    fn spawn_ended_by(ended_by: Signal, command: &mut Command) -> io::Result<Self> {
        // Locked until it is in the list, or a signal in between would miss
        // it.
        let mut running = running();
        let leader = command.process_group(0).spawn()?;
        running.push((ended_by, leader.id()));
        Ok(Self { leader, ended_by })
    }

    pub fn leader(&mut self) -> &mut Child {
        &mut self.leader
    }

    pub fn id(&self) -> u32 {
        self.leader.id()
    }

    pub fn ended(&mut self) -> io::Result<Option<ExitStatus>> {
        self.leader.try_wait()
    }

    /// Waits until it ends, or until a signal asks this process to stop and
    /// leaves the rest to the caller. A second signal ends everything.
    pub fn wait_or_stop(&mut self) -> io::Result<()> {
        ON_SIGNAL.store(STOP_WAITING, Ordering::SeqCst);
        let ended = loop {
            match self.ended() {
                Ok(None) if ON_SIGNAL.load(Ordering::SeqCst) != STOPPED => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Ok(_) => break Ok(()),
                Err(error) => break Err(error),
            }
        };
        ON_SIGNAL.store(END, Ordering::SeqCst);
        ended
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        let mut running = running();
        if matches!(self.ended(), Ok(None)) {
            end((self.ended_by, self.id()));
            let _ = self.leader.wait();
        }
        running.retain(|(_, leader)| *leader != self.id());
    }
}

fn end((signal, leader): Running) {
    let (signal, process) = match signal {
        Signal::Kill => ("-KILL", format!("-{leader}")),
        Signal::Terminate => ("-TERM", leader.to_string()),
    };
    let _ = Command::new("kill").args([signal, "--", &process]).status();
}

/// Has a signal that ends this process end the groups too. They would not
/// hear of a Ctrl-C: the terminal only tells the group in front.
pub fn end_on_signals() -> Result<()> {
    ctrlc::set_handler(|| {
        if ON_SIGNAL
            .compare_exchange(STOP_WAITING, STOPPED, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            return;
        }
        // Locked for good, so nothing more is started.
        for group in running().iter() {
            end(*group);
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
