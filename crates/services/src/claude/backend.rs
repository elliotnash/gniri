// SPDX-License-Identifier: GPL-3.0-or-later

//! One worker thread owns everything. The socket's threads only read: each
//! connection's lines go to the worker as `Work`, and the worker writes the
//! answers.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_channel::Sender;
use serde_json::Value;

use super::protocol::{self, Hello, Order, Report};
use super::registry::{self, Proc};
use super::{
    Ask, AskKind, Command, Event, Lease, Limit, Part, Past, Session, State, Status, computer_use,
    history,
};
use crate::model::Link;
use crate::thread;

/// Where the backend looks and listens.
#[derive(Clone, Debug, Default)]
pub struct Places {
    pub claude_dir: Option<PathBuf>,
    pub socket: Option<PathBuf>,
    pub computer_use: Option<PathBuf>,
    pub proc: Proc,
}

impl Places {
    pub fn of_this_session() -> Self {
        Self {
            claude_dir: super::claude_dir(),
            socket: super::socket_path(),
            computer_use: computer_use::dir(),
            proc: Proc::default(),
        }
    }
}

enum Work {
    Command(Command),
    Ask {
        connection: u64,
        input: Value,
        writer: UnixStream,
    },
    Bridge {
        connection: u64,
        pid: u32,
        writer: UnixStream,
    },
    Report {
        connection: u64,
        report: Report,
    },
    Gone(u64),
}

struct Pending {
    id: u64,
    session: String,
    since: i64,
    input: Value,
    kind: AskKind,
    writer: UnixStream,
    /// The record said the session waits since it was asked: once it no
    /// longer does, it was answered in the terminal.
    seen_waiting: bool,
}

struct Worker {
    places: Places,
    events: Sender<Event>,
    following: bool,
    records: Vec<Session>,
    unread: HashSet<String>,
    answers: HashMap<u32, String>,
    pending: Vec<Pending>,
    /// By connection: the session's process, and the way to it.
    bridges: HashMap<u64, (u32, UnixStream)>,
    index: history::Index,
    history: Option<(Vec<Past>, Vec<PathBuf>)>,
    sent: Option<Vec<Session>>,
    usage: Vec<Limit>,
    lease: Option<Lease>,
}

const WRITE_PATIENCE: Duration = Duration::from_secs(1);
/// What keeps the socket from taking a connection, such as too many open
/// files, mostly keeps it from taking the next.
const ACCEPT_PAUSE: Duration = Duration::from_secs(1);
/// A process that ends or stops changes no file.
const LIVENESS: Duration = Duration::from_secs(5);
const HISTORY: Duration = Duration::from_secs(60);

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_millis() as i64)
        .unwrap_or_default()
}

/// `following`: whether to read the sessions from the start
/// ([`Command::Follow`]).
pub fn spawn(following: bool) -> Link<State> {
    spawn_with(Places::of_this_session(), following)
}

pub fn spawn_with(places: Places, following: bool) -> Link<State> {
    let (link, events, commands) = Link::new();
    let (work, queue) = mpsc::channel();

    if let Some(path) = places.socket.clone() {
        match listen(&path) {
            Ok(listener) => {
                let _ = events.try_send(Event::Available(true));
                let work = work.clone();
                thread::spawn("claude-socket", move || accept(listener, work));
            }
            Err(error) => eprintln!(
                "gniri: claude: cannot listen on {}: {error}",
                path.display()
            ),
        }
    }

    thread::spawn("claude-commands", move || {
        while let Ok(command) = commands.recv_blocking() {
            if work.send(Work::Command(command)).is_err() {
                return;
            }
        }
    });
    thread::spawn("claude", move || {
        let mut worker = Worker {
            places,
            events,
            following: false,
            records: Vec::new(),
            unread: HashSet::new(),
            answers: HashMap::new(),
            pending: Vec::new(),
            bridges: HashMap::new(),
            index: history::Index::default(),
            history: None,
            sent: None,
            usage: Vec::new(),
            lease: None,
        };
        worker.follow(following);
        worker.run(&queue);
    });
    link
}

/// Takes the socket over from a gniri that is gone, never from one that
/// still answers.
fn listen(path: &PathBuf) -> std::io::Result<UnixListener> {
    if path.exists() {
        if UnixStream::connect(path).is_ok() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                "another shell listens there",
            ));
        }
        let _ = std::fs::remove_file(path);
    }
    UnixListener::bind(path)
}

fn accept(listener: UnixListener, work: mpsc::Sender<Work>) {
    let mut next = 0;
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            std::thread::sleep(ACCEPT_PAUSE);
            continue;
        };
        next += 1;
        let connection = next;
        let work = work.clone();
        thread::spawn("claude-connection", move || read(connection, stream, &work));
    }
}

fn read(connection: u64, stream: UnixStream, work: &mpsc::Sender<Work>) {
    let Ok(writer) = stream.try_clone() else {
        return;
    };
    let _ = writer.set_write_timeout(Some(WRITE_PATIENCE));
    let mut lines = BufReader::new(stream).lines();
    let Some(Ok(first)) = lines.next() else {
        return;
    };
    let opened = match serde_json::from_str::<Hello>(&first) {
        Ok(Hello::Ask(input)) => work.send(Work::Ask {
            connection,
            input,
            writer,
        }),
        Ok(Hello::Bridge { pid }) => work.send(Work::Bridge {
            connection,
            pid,
            writer,
        }),
        Err(_) => return,
    };
    if opened.is_err() {
        return;
    }
    for line in lines {
        let Ok(line) = line else { break };
        if let Ok(report) = serde_json::from_str::<Report>(&line) {
            let _ = work.send(Work::Report { connection, report });
        }
    }
    let _ = work.send(Work::Gone(connection));
}

impl Worker {
    fn run(&mut self, queue: &mpsc::Receiver<Work>) {
        let mut look = Instant::now() + LIVENESS;
        let mut read = Instant::now() + HISTORY;
        loop {
            // Without a session nothing can end, and nothing writes history.
            let work = if !self.following || (self.records.is_empty() && self.pending.is_empty()) {
                queue.recv().map_err(mpsc::RecvTimeoutError::from)
            } else {
                let now = Instant::now();
                if now >= look {
                    self.refresh(Part::Sessions);
                    look = now + LIVENESS;
                }
                if now >= read {
                    self.read_history();
                    read = now + HISTORY;
                }
                queue.recv_timeout(look.min(read).saturating_duration_since(now))
            };
            match work {
                Ok(work) => self.work(work),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    }

    fn work(&mut self, work: Work) {
        match work {
            Work::Command(command) => self.command(command),
            Work::Ask { writer, .. } if !self.following => {
                let _ = writer.shutdown(Shutdown::Both);
            }
            Work::Ask {
                connection,
                input,
                writer,
            } => {
                let session = input
                    .get("session_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let kind = protocol::ask_kind(&input, self.places.claude_dir.as_deref());
                self.pending.push(Pending {
                    id: connection,
                    session,
                    since: now_ms(),
                    input,
                    kind,
                    writer,
                    seen_waiting: false,
                });
                // The record may already say it waits.
                self.refresh(Part::Sessions);
            }
            Work::Bridge {
                connection,
                pid,
                writer,
            } => {
                self.bridges.insert(connection, (pid, writer));
                self.publish();
            }
            Work::Report { connection, report } => {
                let Some(&(pid, _)) = self.bridges.get(&connection) else {
                    return;
                };
                match report {
                    Report::Turn { answer } => {
                        if let Some(answer) = answer.filter(|answer| !answer.trim().is_empty()) {
                            self.answers.insert(pid, answer);
                            self.publish();
                        }
                    }
                    Report::Measure { rate_limits } => {
                        let usage: Vec<Limit> =
                            rate_limits.iter().map(|limit| limit.limit()).collect();
                        if !usage.is_empty() && usage != self.usage {
                            self.usage = usage.clone();
                            let _ = self.events.send_blocking(Event::Usage(usage));
                        }
                    }
                }
            }
            Work::Gone(connection) => {
                let before = (self.pending.len(), self.bridges.len());
                self.pending.retain(|pending| pending.id != connection);
                self.bridges.remove(&connection);
                if before != (self.pending.len(), self.bridges.len()) {
                    self.publish();
                }
            }
        }
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Follow(following) => self.follow(following),
            Command::Refresh(part) if self.following => self.refresh(part),
            Command::Refresh(_) => {}
            Command::Seen(id) => {
                if self.unread.remove(&id) {
                    self.publish();
                }
            }
            Command::Answer { ask, answer } => {
                if let Some(at) = self.pending.iter().position(|pending| pending.id == ask) {
                    let mut pending = self.pending.remove(at);
                    let line = protocol::decision(&pending.input, &pending.kind, &answer);
                    let _ = writeln!(pending.writer, "{line}");
                    let _ = pending.writer.shutdown(Shutdown::Both);
                    self.publish();
                }
            }
            Command::Reply { session, text } => {
                self.order(&session, &Order::Submit(text));
                self.unread.remove(&session);
                self.publish();
            }
            Command::Fill { session, text } => self.order(&session, &Order::Fill(text)),
        }
    }

    fn follow(&mut self, following: bool) {
        if following == self.following {
            return;
        }
        self.following = following;
        if following {
            self.refresh(Part::Sessions);
            self.refresh(Part::ComputerUse);
            self.read_history();
        } else {
            for pending in self.pending.drain(..) {
                let _ = pending.writer.shutdown(Shutdown::Both);
            }
            self.publish();
        }
    }

    fn order(&mut self, session: &str, order: &Order) {
        let Some(pid) = self.records.iter().find(|r| r.id == session).map(|r| r.pid) else {
            return;
        };
        let Ok(line) = serde_json::to_string(order) else {
            return;
        };
        let mut broken = Vec::new();
        for (connection, (bridged, writer)) in &mut self.bridges {
            if *bridged == pid && writeln!(writer, "{line}").is_err() {
                broken.push(*connection);
            }
        }
        for connection in broken {
            self.bridges.remove(&connection);
        }
    }

    fn refresh(&mut self, part: Part) {
        match part {
            Part::Sessions => {
                let Some(dir) = &self.places.claude_dir else {
                    return;
                };
                let records = registry::read(&dir.join("sessions"), &self.places.proc);
                self.note_changes(&records);
                let last_ended = records.is_empty() && !self.records.is_empty();
                self.records = records;
                self.close_answered();
                self.publish();
                if last_ended {
                    self.read_history();
                }
            }
            Part::ComputerUse => {
                let lease = self
                    .places
                    .computer_use
                    .as_deref()
                    .and_then(|dir| computer_use::read(dir, &self.places.proc));
                if lease != self.lease {
                    self.lease = lease.clone();
                    let _ = self.events.send_blocking(Event::ComputerUse(lease));
                }
            }
        }
    }

    fn read_history(&mut self) {
        let Some(dir) = &self.places.claude_dir else {
            return;
        };
        let history = self.index.scan(&dir.join("projects"));
        if self.history.as_ref() != Some(&history) {
            self.history = Some(history.clone());
            let (past, projects) = history;
            let _ = self.events.send_blocking(Event::History { past, projects });
        }
    }

    /// A session that worked and now idles finished a turn.
    fn note_changes(&mut self, records: &[Session]) {
        for record in records {
            let before = self
                .records
                .iter()
                .find(|old| old.id == record.id)
                .map(|old| old.status);
            if before == Some(Status::Working) && record.status == Status::Idle {
                self.unread.insert(record.id.clone());
            }
            if record.status == Status::Working {
                self.unread.remove(&record.id);
            }
        }
        let live: HashSet<&str> = records.iter().map(|record| record.id.as_str()).collect();
        self.unread.retain(|id| live.contains(id.as_str()));
        let pids: HashSet<u32> = records.iter().map(|record| record.pid).collect();
        self.answers.retain(|pid, _| pids.contains(pid));
    }

    /// Lets go of the asks the terminal answered, or whose session ended.
    fn close_answered(&mut self) {
        let records = &self.records;
        self.pending.retain_mut(|pending| {
            let record = records.iter().find(|record| record.id == pending.session);
            let answered = match record {
                None => now_ms() - pending.since > 5_000,
                Some(record) if record.status == Status::Waiting => {
                    pending.seen_waiting = true;
                    false
                }
                Some(record) => pending.seen_waiting || record.since > pending.since + 500,
            };
            if answered {
                let _ = pending.writer.shutdown(Shutdown::Both);
            }
            !answered
        });
    }

    fn publish(&mut self) {
        let sessions: Vec<Session> = self
            .records
            .iter()
            .filter(|record| !record.detached)
            .map(|record| {
                let mut session = record.clone();
                session.unread = self.unread.contains(&record.id);
                session.answer = self.answers.get(&record.pid).cloned();
                session.bridged = self.bridges.values().any(|(pid, _)| *pid == record.pid);
                session.asks = self
                    .pending
                    .iter()
                    .filter(|pending| pending.session == record.id)
                    .map(|pending| Ask {
                        id: pending.id,
                        since: pending.since,
                        kind: pending.kind.clone(),
                    })
                    .collect();
                session
            })
            .collect();
        if self.sent.as_ref() != Some(&sessions) {
            self.sent = Some(sessions.clone());
            let _ = self.events.send_blocking(Event::Sessions(sessions));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::registry::tests::Fake;
    use super::*;
    use crate::model::Model;

    #[test]
    fn a_turn_that_ends_is_unread_until_seen() {
        let fake = Fake::new("unread");
        fake.claude(100, "a", "busy");
        let link = spawn_with(
            Places {
                claude_dir: Some(fake.root.clone()),
                proc: fake.proc(),
                ..Places::default()
            },
            true,
        );
        let sessions = |link: &Link<State>| loop {
            if let Event::Sessions(sessions) = link.events.recv_blocking().unwrap() {
                return sessions;
            }
        };
        let first = sessions(&link);
        assert_eq!(first[0].status, Status::Working);
        assert!(!first[0].unread);

        fake.claude(100, "a", "idle");
        link.commands
            .send_blocking(Command::Refresh(Part::Sessions))
            .unwrap();
        assert!(sessions(&link)[0].unread);

        link.commands
            .send_blocking(Command::Seen("a".to_owned()))
            .unwrap();
        assert!(!sessions(&link)[0].unread);
    }

    #[test]
    fn a_session_with_no_terminal_to_go_back_to_is_left_out() {
        let fake = Fake::new("left-out");
        fake.claude(100, "a", "idle");
        fake.claude(200, "stopped", "idle");
        fake.process(200, "claude", 'T', 101);
        let link = spawn_with(
            Places {
                claude_dir: Some(fake.root.clone()),
                proc: fake.proc(),
                ..Places::default()
            },
            true,
        );
        let sessions = loop {
            if let Event::Sessions(sessions) = link.events.recv_blocking().unwrap() {
                break sessions;
            }
        };
        let ids: Vec<&str> = sessions.iter().map(|session| session.id.as_str()).collect();
        assert_eq!(ids, ["a"]);
    }

    struct Bench {
        fake: Fake,
        link: Link<State>,
        socket: PathBuf,
    }

    impl Bench {
        fn new(name: &str) -> Self {
            Self::following(name, true)
        }

        fn following(name: &str, following: bool) -> Self {
            let fake = Fake::new(name);
            fake.claude(100, "s1", "waiting");
            let socket = fake.root.join("claude.sock");
            let link = spawn_with(
                Places {
                    claude_dir: Some(fake.root.clone()),
                    socket: Some(socket.clone()),
                    proc: fake.proc(),
                    ..Places::default()
                },
                following,
            );
            Self { fake, link, socket }
        }

        fn follow(&self, following: bool) {
            self.link
                .commands
                .send_blocking(Command::Follow(following))
                .unwrap();
        }

        fn connect(&self, hello: &Hello) -> UnixStream {
            let mut stream = UnixStream::connect(&self.socket).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            writeln!(stream, "{}", serde_json::to_string(hello).unwrap()).unwrap();
            stream
        }

        /// The first state the events say that `done` holds for.
        fn wait(&self, done: impl Fn(&State) -> bool) -> State {
            let mut state = State::default();
            loop {
                let event = self.link.events.recv_blocking().expect("the backend runs");
                state.apply(event);
                if done(&state) {
                    return state;
                }
            }
        }

        fn refresh(&self) {
            self.link
                .commands
                .send_blocking(Command::Refresh(Part::Sessions))
                .unwrap();
        }
    }

    fn question() -> Hello {
        Hello::Ask(serde_json::json!({
            "session_id": "s1",
            "tool_name": "AskUserQuestion",
            "tool_input": {"questions": [{"question": "Which colour?", "header": "Colour",
                "multiSelect": false, "options": [{"label": "Red", "description": ""},
                {"label": "Blue", "description": ""}]}]}
        }))
    }

    fn line(stream: &UnixStream) -> Option<String> {
        let mut line = String::new();
        match BufReader::new(stream).read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line),
        }
    }

    #[test]
    fn a_question_is_shown_and_its_answer_goes_back_to_the_hook() {
        let bench = Bench::new("answer");
        let hook = bench.connect(&question());
        let state = bench.wait(|state| state.sessions.first().is_some_and(|s| !s.asks.is_empty()));
        let ask = &state.sessions[0].asks[0];
        assert!(
            matches!(&ask.kind, AskKind::Questions(questions) if questions[0].options.len() == 2)
        );

        bench
            .link
            .commands
            .send_blocking(Command::Answer {
                ask: ask.id,
                answer: super::super::Answer::Questions(vec!["Blue".to_owned()]),
            })
            .unwrap();
        let output: Value = serde_json::from_str(&line(&hook).expect("a decision")).unwrap();
        let decision = &output["hookSpecificOutput"]["decision"];
        assert_eq!(decision["behavior"], "allow");
        assert_eq!(decision["updatedInput"]["answers"]["Which colour?"], "Blue");
        bench.wait(|state| state.sessions[0].asks.is_empty());
    }

    #[test]
    fn an_answer_in_the_terminal_lets_the_hook_go_without_a_decision() {
        let bench = Bench::new("terminal");
        let hook = bench.connect(&question());
        bench.wait(|state| state.sessions.first().is_some_and(|s| !s.asks.is_empty()));
        bench.fake.claude(100, "s1", "busy");
        bench.refresh();
        bench.wait(|state| state.sessions[0].asks.is_empty());
        assert_eq!(line(&hook), None);
    }

    #[test]
    fn nothing_is_read_unless_followed_and_questions_are_left_to_the_terminal() {
        let bench = Bench::following("follow", false);
        let hook = bench.connect(&question());
        let asked = Instant::now();
        assert_eq!(line(&hook), None);
        assert!(asked.elapsed() < Duration::from_secs(2), "let go at once");
        bench.refresh();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(bench.link.events.try_recv(), Ok(Event::Available(true)));
        assert!(bench.link.events.is_empty(), "nothing is read");

        bench.follow(true);
        bench.wait(|state| !state.sessions.is_empty());
        let hook = bench.connect(&question());
        bench.wait(|state| state.sessions.first().is_some_and(|s| !s.asks.is_empty()));
        bench.follow(false);
        assert_eq!(line(&hook), None);
        bench.wait(|state| state.sessions[0].asks.is_empty());
    }

    #[test]
    fn a_session_whose_process_ends_goes_without_being_told() {
        let bench = Bench::new("ends");
        bench.wait(|state| !state.sessions.is_empty());
        std::fs::remove_dir_all(bench.fake.root.join("proc/100")).unwrap();
        bench.wait(|state| state.sessions.is_empty());
    }

    #[test]
    fn a_hook_that_goes_away_takes_its_ask_with_it() {
        let bench = Bench::new("gone");
        let hook = bench.connect(&question());
        bench.wait(|state| state.sessions.first().is_some_and(|s| !s.asks.is_empty()));
        drop(hook);
        bench.wait(|state| state.sessions[0].asks.is_empty());
    }

    #[test]
    fn a_bridge_reports_turns_and_limits_and_takes_replies() {
        let bench = Bench::new("bridge");
        let mut bridge = bench.connect(&Hello::Bridge { pid: 100 });
        bench.wait(|state| state.sessions.first().is_some_and(|s| s.bridged));
        writeln!(
            bridge,
            r#"{{"turn":{{"answer":"All done.","reason":"answer"}}}}"#
        )
        .unwrap();
        writeln!(
            bridge,
            r#"{{"measure":{{"rateLimits":[{{"kind":"five_hour","percentUsed":42,"resetsAt":"1970-01-01T00:01:00Z"}}]}}}}"#
        )
        .unwrap();
        let state =
            bench.wait(|state| !state.usage.is_empty() && state.sessions[0].answer.is_some());
        assert_eq!(state.sessions[0].answer.as_deref(), Some("All done."));
        assert_eq!(state.usage[0].percent, 42.0);
        assert_eq!(state.usage[0].resets, Some(60));

        bench
            .link
            .commands
            .send_blocking(Command::Reply {
                session: "s1".to_owned(),
                text: "Yes, do that".to_owned(),
            })
            .unwrap();
        assert_eq!(
            line(&bridge).as_deref(),
            Some("{\"submit\":\"Yes, do that\"}\n")
        );
        drop(bridge);
        bench.wait(|state| !state.sessions[0].bridged);
    }
}
