// SPDX-License-Identifier: GPL-3.0-or-later

//! The plugin's side of the socket: what `gniri claude hook` and
//! `gniri claude bridge` do.

use std::io::{BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use serde_json::Value;

use super::protocol::Hello;

const RETRY: Duration = Duration::from_secs(2);

/// Hands the hook's input to gniri and waits for the decision to print.
/// Nothing when gniri is not running, or leaves the decision to the
/// terminal.
pub fn hook(input: &str, socket: &Path) -> Option<String> {
    let input: Value = serde_json::from_str(input).ok()?;
    let mut stream = UnixStream::connect(socket).ok()?;
    let hello = serde_json::to_string(&Hello::Ask(input)).ok()?;
    writeln!(stream, "{hello}").ok()?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).ok()?;
    let line = line.trim();
    (!line.is_empty()).then(|| line.to_owned())
}

/// Relays between the plugin's mod (`input`, `output`) and gniri until
/// `input` ends. While gniri is away it keeps trying again, so that a
/// session outlives a restart of the shell.
pub fn bridge(
    pid: u32,
    socket: &Path,
    input: impl BufRead + Send + 'static,
    mut output: impl Write,
) {
    let current: Arc<Mutex<Option<UnixStream>>> = Arc::default();
    // Limits are reported rarely: the last goes to a shell that comes back.
    let measure: Arc<Mutex<Option<String>>> = Arc::default();
    let (ended, end) = mpsc::channel();
    {
        let current = current.clone();
        let measure = measure.clone();
        std::thread::spawn(move || {
            for line in input.lines() {
                let Ok(line) = line else { break };
                if line.trim().is_empty() {
                    continue;
                }
                if line.starts_with("{\"measure\"") {
                    *measure.lock().unwrap() = Some(line.clone());
                }
                if let Some(stream) = current.lock().unwrap().as_mut()
                    && writeln!(stream, "{line}").is_err()
                {
                    let _ = stream.shutdown(Shutdown::Both);
                }
            }
            let _ = ended.send(());
            if let Some(stream) = current.lock().unwrap().take() {
                let _ = stream.shutdown(Shutdown::Both);
            }
        });
    }

    let hello = Hello::Bridge { pid };
    let Ok(hello) = serde_json::to_string(&hello) else {
        return;
    };
    loop {
        if let Ok(mut stream) = UnixStream::connect(socket) {
            let greeted = writeln!(stream, "{hello}").and_then(|()| {
                match measure.lock().unwrap().as_deref() {
                    Some(line) => writeln!(stream, "{line}"),
                    None => Ok(()),
                }
            });
            if greeted.is_ok()
                && let Ok(writer) = stream.try_clone()
            {
                *current.lock().unwrap() = Some(writer);
                // The input may have ended before there was a stream to close.
                if end.try_recv().is_ok() {
                    return;
                }
                for line in BufReader::new(stream).lines() {
                    let Ok(line) = line else { break };
                    if writeln!(output, "{line}")
                        .and_then(|()| output.flush())
                        .is_err()
                    {
                        return;
                    }
                }
                current.lock().unwrap().take();
            }
        }
        if end.recv_timeout(RETRY).is_ok() || !Path::new(&format!("/proc/{pid}")).exists() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::super::backend::{Places, spawn_with};
    use super::super::registry::tests::Fake;
    use super::super::{Answer, Command, State};
    use super::*;
    use crate::model::Model;

    fn wait(link: &crate::Link<State>, done: impl Fn(&State) -> bool) -> State {
        let mut state = State::default();
        loop {
            state.apply(link.events.recv_blocking().unwrap());
            if done(&state) {
                return state;
            }
        }
    }

    #[test]
    fn the_hook_prints_the_decision_or_nothing() {
        let fake = Fake::new("hook");
        let socket = fake.root.join("claude.sock");
        assert_eq!(hook("{}", &socket), None);

        fake.claude(100, "s1", "waiting");
        let link = spawn_with(
            Places {
                claude_dir: Some(fake.root.clone()),
                socket: Some(socket.clone()),
                proc: fake.proc(),
                ..Places::default()
            },
            true,
        );
        let asked = std::thread::spawn({
            let socket = socket.clone();
            move || {
                hook(
                    r#"{"session_id":"s1","tool_name":"ExitPlanMode","tool_input":{}}"#,
                    &socket,
                )
            }
        });
        let state = wait(&link, |state| {
            state.sessions.first().is_some_and(|s| !s.asks.is_empty())
        });
        link.commands
            .send_blocking(Command::Answer {
                ask: state.sessions[0].asks[0].id,
                answer: Answer::Allow,
            })
            .unwrap();
        let printed: Value = serde_json::from_str(&asked.join().unwrap().unwrap()).unwrap();
        assert_eq!(
            printed["hookSpecificOutput"]["decision"]["behavior"],
            "allow"
        );
    }

    #[test]
    fn the_bridge_relays_both_ways_and_ends_with_its_input() {
        let fake = Fake::new("bridge-client");
        fake.claude(100, "s1", "idle");
        let socket = fake.root.join("claude.sock");
        let link = spawn_with(
            Places {
                claude_dir: Some(fake.root.clone()),
                socket: Some(socket.clone()),
                proc: fake.proc(),
                ..Places::default()
            },
            true,
        );
        let (mut to_bridge, input) = UnixStream::pair().unwrap();
        let (output, mut from_bridge) = UnixStream::pair().unwrap();
        let relay = std::thread::spawn(move || {
            bridge(100, &socket, BufReader::new(input), output);
        });

        wait(&link, |state| {
            state.sessions.first().is_some_and(|s| s.bridged)
        });
        writeln!(to_bridge, r#"{{"turn":{{"answer":"Done."}}}}"#).unwrap();
        wait(&link, |state| {
            state.sessions.first().is_some_and(|s| s.answer.is_some())
        });
        link.commands
            .send_blocking(Command::Fill {
                session: "s1".to_owned(),
                text: "and then".to_owned(),
            })
            .unwrap();
        let mut line = String::new();
        BufReader::new(&mut from_bridge)
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line, "{\"fill\":\"and then\"}\n");

        drop(to_bridge);
        relay.join().unwrap();
        let mut rest = Vec::new();
        from_bridge.read_to_end(&mut rest).unwrap();
        assert!(rest.is_empty());
    }
}
