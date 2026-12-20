// SPDX-License-Identifier: GPL-3.0-or-later

//! Looks a song's lyrics up: in the cache, then with every provider at once.
//! The first lyrics that come are shown, and ones with a time for each word
//! take their place.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime};

use async_channel::Sender;

use super::cache::{self, Cache};
use super::providers::{Failure, Web};
use super::{Command, Event, Hosts, Lyrics, Provider, Song, State};
use crate::model::Link;

/// How long a provider that wants to be asked less is left alone.
const LEAVE_ALONE: Duration = Duration::from_secs(10 * 60);

pub struct Options {
    pub hosts: Hosts,
    /// Where to keep what is found.
    pub cache: Option<PathBuf>,
    /// How long a song has to play before it is asked for: somebody may be
    /// skipping through many.
    pub settle: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            hosts: Hosts::default(),
            cache: cache::default_path(),
            settle: Duration::from_millis(400),
        }
    }
}

enum Work {
    Command(Command),
    Found(Song, Lyrics),
    /// A provider has no more to say.
    Done(Song, Provider, Result<(), Failure>),
}

struct Search {
    song: Song,
    providers: Vec<Provider>,
    /// When to ask, until that is done.
    due: Option<Instant>,
    best: Option<Lyrics>,
    waiting: usize,
    failed: bool,
}

struct Worker {
    events: Sender<Event>,
    queue: mpsc::Sender<Work>,
    web: Web,
    cache: Cache,
    settle: Duration,
    search: Option<Search>,
    left_alone: HashMap<Provider, Instant>,
    /// The providers whose last failure was told.
    told: HashSet<Provider>,
}

pub fn spawn() -> Link<State> {
    spawn_with(Options::default())
}

pub fn spawn_with(options: Options) -> Link<State> {
    let (link, events, commands) = Link::new();
    let (queue, work) = mpsc::channel();
    let forwarded = std::thread::Builder::new()
        .name("lyrics-commands".to_owned())
        .spawn({
            let queue = queue.clone();
            move || {
                while let Ok(command) = commands.recv_blocking() {
                    if queue.send(Work::Command(command)).is_err() {
                        return;
                    }
                }
            }
        });
    let worked = std::thread::Builder::new()
        .name("lyrics".to_owned())
        .spawn(move || {
            let mut worker = Worker {
                events,
                queue,
                web: Web::new(options.hosts),
                cache: Cache(options.cache),
                settle: options.settle,
                search: None,
                left_alone: HashMap::new(),
                told: HashSet::new(),
            };
            worker.cache.forget_unused(SystemTime::now());
            worker.run(&work);
        });
    if let Err(error) = forwarded.and(worked) {
        eprintln!("gniri: lyrics: cannot start a thread: {error}");
    }
    link
}

impl Worker {
    fn run(&mut self, work: &mpsc::Receiver<Work>) {
        loop {
            let due = self.search.as_ref().and_then(|search| search.due);
            let next = match due {
                Some(due) => work.recv_timeout(due.saturating_duration_since(Instant::now())),
                None => work.recv().map_err(RecvTimeoutError::from),
            };
            match next {
                Ok(Work::Command(Command::Look { song, providers })) => self.look(song, providers),
                Ok(Work::Command(Command::Stop)) => self.search = None,
                Ok(Work::Found(song, lyrics)) => self.found(&song, lyrics),
                Ok(Work::Done(song, provider, result)) => self.done(&song, provider, result),
                Err(RecvTimeoutError::Timeout) => self.ask(),
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn show(&self, song: &Song, lyrics: &Lyrics) {
        let _ = self.events.try_send(Event {
            song: song.clone(),
            lyrics: Arc::new(lyrics.clone()),
        });
    }

    fn look(&mut self, song: Song, providers: Vec<Provider>) {
        let known = self.cache.read(&song);
        let settled = known
            .as_ref()
            .is_some_and(|known| known.is_settled(SystemTime::now()));
        let best = known.and_then(|known| known.lyrics);
        if let Some(lyrics) = &best {
            self.show(&song, lyrics);
        }
        self.search = (!settled).then(|| Search {
            song,
            providers,
            due: Some(Instant::now() + self.settle),
            best,
            waiting: 0,
            failed: false,
        });
    }

    fn ask(&mut self) {
        let Some(search) = &mut self.search else {
            return;
        };
        search.due = None;
        let now = Instant::now();
        self.left_alone.retain(|_, until| *until > now);
        for provider in search.providers.iter().copied() {
            if self.left_alone.contains_key(&provider) {
                search.failed = true;
                continue;
            }
            let (web, queue, song) = (self.web.clone(), self.queue.clone(), search.song.clone());
            let started = std::thread::Builder::new()
                .name("lyrics-provider".to_owned())
                .spawn(move || {
                    let mut found = |lyrics| {
                        let _ = queue.send(Work::Found(song.clone(), lyrics));
                    };
                    let result = provider.ask(&web, &song, &mut found);
                    let _ = queue.send(Work::Done(song, provider, result));
                });
            match started {
                Ok(_) => search.waiting += 1,
                Err(_) => search.failed = true,
            }
        }
    }

    fn found(&mut self, song: &Song, lyrics: Lyrics) {
        let Some(search) = self.search.as_mut().filter(|search| search.song == *song) else {
            return;
        };
        if search
            .best
            .as_ref()
            .is_some_and(|best| !lyrics.better_than(best))
        {
            return;
        }
        self.cache.write(song, Some(&lyrics), false);
        search.best = Some(lyrics.clone());
        self.show(song, &lyrics);
    }

    fn done(&mut self, song: &Song, provider: Provider, result: Result<(), Failure>) {
        let failed = result.is_err();
        match result {
            Ok(()) => {
                self.told.remove(&provider);
            }
            Err(failure) => {
                let why = match failure {
                    Failure::Busy => {
                        self.left_alone
                            .insert(provider, Instant::now() + LEAVE_ALONE);
                        "it was asked too often".to_owned()
                    }
                    Failure::Other(why) => why,
                };
                if self.told.insert(provider) {
                    eprintln!("gniri: lyrics: {}: {why}", provider.name());
                }
            }
        }
        let Some(search) = self.search.as_mut().filter(|search| search.song == *song) else {
            return;
        };
        search.failed |= failed;
        search.waiting = search.waiting.saturating_sub(1);
        if search.waiting == 0 && !search.failed {
            self.cache.write(song, search.best.as_ref(), true);
        }
    }
}
