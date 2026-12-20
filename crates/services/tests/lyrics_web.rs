// SPDX-License-Identifier: GPL-3.0-or-later

//! The lyrics backend against providers this test serves itself, with
//! lyrics it made up. Nothing here leaves the machine.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gniri_services::lyrics::backend::{Options, spawn_with};
use gniri_services::lyrics::{Command, Event, Hosts, Lyrics, Provider, Song, State};
use gniri_services::{Link, Model};

const ALL: [Provider; 3] = [
    Provider::Lrclib,
    Provider::LyricsPlus,
    Provider::BetterLyrics,
];

/// What is answered to a request whose address starts so: a status and a
/// body, after a while.
#[derive(Clone)]
struct Answer {
    status: u16,
    body: String,
    after: Duration,
}

fn answer(body: impl Into<String>) -> Answer {
    Answer {
        status: 200,
        body: body.into(),
        after: Duration::ZERO,
    }
}

#[derive(Default)]
struct Server {
    answers: HashMap<&'static str, Answer>,
    /// Every request's first line and its headers.
    asked: Vec<String>,
}

struct Providers {
    server: Arc<Mutex<Server>>,
    address: String,
    cache: PathBuf,
}

fn serve(stream: TcpStream, server: &Mutex<Server>) {
    let mut reader = BufReader::new(&stream);
    loop {
        let mut request = String::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            if line.trim().is_empty() {
                break;
            }
            request.push_str(&line);
        }
        let path = request
            .split(' ')
            .nth(1)
            .and_then(|address| address.split('?').next())
            .unwrap_or_default()
            .to_owned();
        let found = {
            let mut server = server.lock().unwrap();
            server.asked.push(request);
            server.answers.get(path.as_str()).cloned()
        };
        let found = found.unwrap_or(Answer {
            status: 404,
            ..answer("{}")
        });
        std::thread::sleep(found.after);
        let head = format!(
            "HTTP/1.1 {} Whatever\r\nContent-Length: {}\r\n\r\n",
            found.status,
            found.body.len()
        );
        let sent = (&stream)
            .write_all(head.as_bytes())
            .and_then(|()| (&stream).write_all(found.body.as_bytes()));
        if sent.is_err() {
            return;
        }
    }
}

impl Providers {
    fn start(name: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let server = Arc::new(Mutex::new(Server::default()));
        std::thread::spawn({
            let server = Arc::clone(&server);
            move || {
                for stream in listener.incoming().flatten() {
                    let server = Arc::clone(&server);
                    std::thread::spawn(move || serve(stream, &server));
                }
            }
        });
        let cache =
            std::env::temp_dir().join(format!("gniri-lyrics-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cache);
        Self {
            server,
            address,
            cache,
        }
    }

    fn answer(&self, path: &'static str, answer: Answer) {
        self.server.lock().unwrap().answers.insert(path, answer);
    }

    fn asked(&self) -> Vec<String> {
        self.server.lock().unwrap().asked.clone()
    }

    fn shell(&self) -> Shell {
        let link = spawn_with(Options {
            hosts: Hosts {
                lrclib: self.address.clone(),
                lyricsplus: self.address.clone(),
                better_lyrics: self.address.clone(),
            },
            cache: Some(self.cache.clone()),
            settle: Duration::from_millis(20),
        });
        Shell {
            link,
            state: State::default(),
        }
    }
}

impl Drop for Providers {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.cache);
    }
}

struct Shell {
    link: Link<State>,
    state: State,
}

impl Shell {
    fn look(&mut self, song: &Song, providers: &[Provider]) {
        let command = Command::Look {
            song: song.clone(),
            providers: providers.to_vec(),
        };
        self.state.predict(&command);
        self.link.commands.try_send(command).unwrap();
    }

    /// The next lyrics that come, within `limit`.
    fn next(&mut self, limit: Duration) -> Option<Event> {
        let end = Instant::now() + limit;
        while Instant::now() < end {
            if let Ok(event) = self.link.events.try_recv() {
                self.state.apply(event.clone());
                return Some(event);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        None
    }

    fn found(&mut self) -> Arc<Lyrics> {
        self.next(Duration::from_secs(5)).expect("lyrics").lyrics
    }

    fn quiet(&mut self) -> bool {
        self.next(Duration::from_millis(300)).is_none()
    }
}

fn song(title: &str) -> Song {
    Song {
        title: title.to_owned(),
        artist: "Marlow Fen".to_owned(),
        album: Some("Slow Light".to_owned()),
        length: Duration::from_secs(214),
    }
}

const TEXTS: [&str; 5] = [
    "We left our shoes",
    "and the harbour hummed",
    "You said the sea forgets",
    "I said then let it",
    "Low tide, slow light",
];

fn by_line(offset: f64) -> String {
    let lines: Vec<String> = TEXTS
        .iter()
        .zip([10.0, 14.0, 18.0, 22.0, 26.0])
        .map(|(text, start)| format!("[00:{:05.2}]{text}", start + offset))
        .collect();
    serde_json::json!({
        "trackName": "Low Tide", "artistName": "Marlow Fen", "duration": 214.0,
        "syncedLyrics": lines.join("\n"), "lyricsfile": null,
    })
    .to_string()
}

fn by_word(offset: f64) -> String {
    let lines: Vec<serde_json::Value> = TEXTS
        .iter()
        .zip([10_000.0, 14_000.0, 18_000.0, 22_000.0, 26_000.0])
        .map(|(text, start)| {
            let start = start + offset * 1000.0;
            let words: Vec<_> = text
                .split_inclusive(' ')
                .enumerate()
                .map(|(index, word)| {
                    let time = start + 500.0 * index as f64;
                    serde_json::json!({"time": time, "duration": 500, "text": word})
                })
                .collect();
            serde_json::json!({"time": start, "duration": 3000, "text": text, "syllabus": words})
        })
        .collect();
    serde_json::json!({"type": "Word", "metadata": {}, "lyrics": lines}).to_string()
}

fn has_words(lyrics: &Lyrics) -> bool {
    let at = Duration::from_secs(11);
    lyrics.at(at).expect("a line is sung").light(at).is_some()
}

#[test]
fn the_first_lyrics_show_and_better_ones_take_their_place() {
    let providers = Providers::start("upgrade");
    providers.answer("/api/get", answer(by_line(0.0)));
    providers.answer(
        "/v2/lyrics/get",
        Answer {
            after: Duration::from_millis(300),
            ..answer(by_word(0.2))
        },
    );
    let mut shell = providers.shell();
    let song = song("Low Tide");
    shell.look(&song, &ALL);
    assert!(!has_words(&shell.found()), "the first to answer");
    assert!(has_words(&shell.found()), "the better one");
    assert!(has_words(shell.state.of(&song).unwrap()));

    for request in providers.asked() {
        let request = request.to_lowercase();
        assert!(request.contains("user-agent: gniri/"), "{request}");
        assert!(!request.contains("cookie:") && !request.contains("referer:"));
    }

    // It is known from now on.
    let before = providers.asked().len();
    let mut shell = providers.shell();
    shell.look(&song, &ALL);
    assert!(has_words(&shell.found()));
    assert!(shell.quiet());
    assert_eq!(providers.asked().len(), before);
}

#[test]
fn lyrics_for_another_recording_do_not() {
    let providers = Providers::start("disagree");
    providers.answer("/api/get", answer(by_line(0.0)));
    providers.answer(
        "/v2/lyrics/get",
        Answer {
            after: Duration::from_millis(100),
            ..answer(by_word(3.0))
        },
    );
    let mut shell = providers.shell();
    shell.look(&song("Low Tide"), &ALL);
    assert!(!has_words(&shell.found()));
    assert!(shell.quiet());
}

#[test]
fn only_the_providers_that_are_wanted_are_asked() {
    let providers = Providers::start("wanted");
    providers.answer("/v2/lyrics/get", answer(by_word(0.0)));
    let mut shell = providers.shell();
    shell.look(&song("Low Tide"), &[Provider::BetterLyrics]);
    assert!(shell.quiet());
    let asked = providers.asked();
    assert!(!asked.is_empty());
    assert!(asked.iter().all(|request| request.contains("/getLyrics?")));
}

#[test]
fn a_song_is_asked_for_without_what_shops_add_to_its_title() {
    let providers = Providers::start("titles");
    let mut shell = providers.shell();
    shell.look(
        &song("Low Tide - Remastered 2009"),
        &[Provider::BetterLyrics],
    );
    assert!(shell.quiet());
    let asked = providers.asked();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(asked[0].contains("Remastered"));
    assert!(!asked[1].contains("Remastered"));
}

#[test]
fn a_song_nobody_knows_is_asked_for_once_but_not_if_one_failed() {
    let providers = Providers::start("misses");
    let wait = |count: usize| {
        let end = Instant::now() + Duration::from_secs(5);
        while providers.asked().len() < count && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let mut shell = providers.shell();
    shell.look(&song("Low Tide"), &[Provider::BetterLyrics]);
    wait(1);
    assert!(shell.quiet());
    let mut shell = providers.shell();
    shell.look(&song("Low Tide"), &[Provider::BetterLyrics]);
    assert!(shell.quiet());
    assert_eq!(providers.asked().len(), 1, "nobody knew it");

    providers.answer(
        "/getLyrics",
        Answer {
            status: 503,
            ..answer("")
        },
    );
    for count in [2, 3] {
        let mut shell = providers.shell();
        shell.look(&song("High Tide"), &[Provider::BetterLyrics]);
        wait(count);
        assert!(shell.quiet());
    }
    assert_eq!(providers.asked().len(), 3, "it may know it yet");
}

#[test]
fn skipping_through_songs_asks_for_the_last_only() {
    let providers = Providers::start("skipping");
    providers.answer("/v2/lyrics/get", answer(by_word(0.0)));
    let mut shell = providers.shell();
    for title in ["One", "Two", "Three"] {
        shell.look(&song(title), &[Provider::LyricsPlus]);
    }
    let found = shell.next(Duration::from_secs(5)).expect("lyrics");
    assert_eq!(found.song, song("Three"));
    assert!(shell.quiet());
    let asked = providers.asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].contains("title=Three"));
}

#[test]
fn a_provider_that_is_busy_is_left_alone() {
    let providers = Providers::start("busy");
    providers.answer(
        "/v2/lyrics/get",
        Answer {
            status: 429,
            ..answer("")
        },
    );
    let mut shell = providers.shell();
    shell.look(&song("One"), &[Provider::LyricsPlus]);
    assert!(shell.quiet());
    shell.look(&song("Two"), &[Provider::LyricsPlus]);
    assert!(shell.quiet());
    assert_eq!(providers.asked().len(), 1);
}
