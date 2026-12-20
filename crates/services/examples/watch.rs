// SPDX-License-Identifier: GPL-3.0-or-later

//! Prints what a backend reports from the real system, for development:
//!
//! ```text
//! cargo run -p gniri-services --example watch -- power
//! ```
//!
//! Services: power, network, bluetooth, brightness, audio, rfkill, mpris,
//! session, idle, apps, search, events, tray, caffeine, claude, lyrics.
//!
//! It only listens; it never sends a command. `session` shows what logind
//! would let this session do and never locks: a request to lock is only
//! printed. `idle` reports five and ten seconds without input. `apps`
//! lists the installed applications once.
//!
//! `events` asks the calendar server for the events of the next thirty
//! days, which starts it and Evolution Data Server, as GNOME Shell's date
//! menu does.
//!
//! `search` is the exception: it searches for the words after it, which
//! starts the applications that answer searches, as GNOME Shell's own
//! search does.
//!
//! ```text
//! cargo run -p gniri-services --example watch -- search calc
//! ```
//!
//! So is `lyrics`: it asks every provider for a song, given its artist, its
//! title, its length in seconds and perhaps its album, and keeps nothing.
//!
//! ```text
//! cargo run -p gniri-services --example watch -- lyrics "Marlow Fen" "Low Tide" 214
//! ```

use std::time::Duration;

use gniri_services::session::locker::{Locker, Report};
use gniri_services::{Bus, Link, Model};
use gniri_services::{
    apps, audio, bluetooth, brightness, caffeine, claude, events, idle, logind, lyrics, mpris,
    network, power, rfkill, search, session, tray,
};

/// A locker that locks nothing.
struct Printer;

impl Locker for Printer {
    fn start(&self, _reports: async_channel::Sender<Report>) -> std::io::Result<()> {
        println!("the screen locker would start now");
        Ok(())
    }
}

fn print<M: Model + std::fmt::Debug + Default>(link: Link<M>) {
    let mut state = M::default();
    while let Ok(event) = link.events.recv_blocking() {
        println!("event: {event:?}");
        state.apply(event);
        println!("state: {state:#?}");
    }
}

fn main() {
    let service = std::env::args().nth(1).unwrap_or_default();
    let mut bus = Bus::system();
    // Starts the bus thread once the chosen backend is on it.
    macro_rules! on_bus {
        ($module:ident) => {{
            let link = bus.add::<$module::State, _, _>(stringify!($module), $module::backend::run);
            bus.start();
            print(link);
        }};
    }
    match service.as_str() {
        "power" => on_bus!(power),
        "network" => on_bus!(network),
        "bluetooth" => on_bus!(bluetooth),
        "brightness" => on_bus!(brightness),
        "audio" => print(audio::backend::spawn()),
        "rfkill" => print(rfkill::backend::spawn()),
        "tray" => {
            let mut bus = Bus::session();
            let link = bus.add::<tray::State, _, _>("tray", tray::backend::run);
            bus.start();
            print(link);
        }
        "caffeine" => {
            let mut bus = Bus::session();
            let link = bus.add::<caffeine::State, _, _>("caffeine", caffeine::backend::run);
            bus.start();
            print(link);
        }
        "mpris" => {
            let mut bus = Bus::session();
            let link = bus.add::<mpris::State, _, _>("mpris", mpris::backend::run);
            bus.start();
            print(link);
        }
        "session" => {
            let link =
                bus.add::<session::State, _, _>("session", |connection, events, commands| {
                    session::backend::run(
                        connection,
                        events,
                        commands,
                        Box::new(Printer),
                        session::backend::Options {
                            session_id: logind::session_id_from_env(),
                            // No inhibitor: this must not hold up a real
                            // suspend.
                            lock_on_suspend: false,
                        },
                    )
                });
            bus.start();
            print(link);
        }
        "idle" => print(idle::backend::spawn(vec![
            (idle::Timer::Dim, Duration::from_secs(5)),
            (idle::Timer::Blank, Duration::from_secs(10)),
        ])),
        "apps" => print(apps::backend::spawn()),
        "claude" => {
            // Reads only; another shell already listening keeps its socket.
            let places = claude::backend::Places {
                socket: None,
                ..claude::backend::Places::of_this_session()
            };
            print(claude::backend::spawn_with(places));
        }
        "events" => {
            let mut bus = Bus::session();
            let link = bus.add::<events::State, _, _>("events", events::backend::run);
            bus.start();
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_secs() as i64);
            let _ = link
                .commands
                .send_blocking(events::Command::SetRange(now, now + 30 * 86_400));
            print(link);
        }
        "lyrics" => {
            let arguments: Vec<String> = std::env::args().skip(2).collect();
            let [artist, title, length, album @ ..] = &arguments[..] else {
                eprintln!("lyrics: whose, which and how long?");
                return;
            };
            let link = lyrics::backend::spawn_with(lyrics::backend::Options {
                cache: None,
                ..lyrics::backend::Options::default()
            });
            let look = lyrics::Command::Look {
                song: lyrics::Song {
                    title: title.clone(),
                    artist: artist.clone(),
                    album: album.first().cloned(),
                    length: Duration::from_secs_f64(length.parse().unwrap_or_default()),
                },
                providers: vec![
                    lyrics::Provider::Lrclib,
                    lyrics::Provider::LyricsPlus,
                    lyrics::Provider::BetterLyrics,
                ],
            };
            let _ = link.commands.send_blocking(look);
            print(link);
        }
        "search" => {
            let terms: Vec<String> = std::env::args().skip(2).collect();
            let mut bus = Bus::session();
            let link = bus.add::<search::State, _, _>("search", |connection, events, commands| {
                search::backend::run(
                    connection,
                    events,
                    commands,
                    search::backend::Options::default(),
                )
            });
            bus.start();
            let mut state = search::State::default();
            let command = search::Command::Search(terms);
            state.predict(&command);
            let _ = link.commands.send_blocking(command);
            while let Ok(event) = link.events.recv_blocking() {
                println!("event: {event:?}");
                state.apply(event);
                if !state.searching() && !state.terms.is_empty() {
                    println!("state: {state:#?}");
                }
            }
        }
        _ => eprintln!(
            "usage: watch power|network|bluetooth|brightness|audio|rfkill|mpris|session|idle|\
             apps|events|tray|caffeine|search <words>"
        ),
    }
}
