// SPDX-License-Identifier: GPL-3.0-or-later

//! MPRIS players, over the session bus.
//!
//! Two halves run side by side. One only drains the bus's signals and the
//! shell's commands into a queue; the other works the queue off, asking the
//! players for their properties. zbus stops reading the socket while a
//! signal stream is full, so the half that waits for replies must never be
//! the one that empties the streams (docs/DECISIONS.md, M2).

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use futures_lite::StreamExt;
use gniri_core::tr;
use zbus::OwnedVariant;

use super::{Command, Event, Image, PREFIX, Player, Position, Status};
use crate::bus::{Wakes, merge};
use crate::desktop_entry::DesktopEntry;
use crate::process_app;

const PATH: &str = "/org/mpris/MediaPlayer2";
const ROOT: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// Many players announce a new track before their position is the new one's.
const CHECK_AFTER_CHANGE: Duration = Duration::from_secs(1);
/// Not every player says when it jumps.
const CHECK_WHILE_PLAYING: Duration = Duration::from_secs(5);

type Properties = HashMap<String, OwnedVariant>;

enum Work {
    /// A player's bus name has an owner.
    Appeared(String),
    Vanished(String),
    /// The connection with this unique name changed a property.
    Changed(String),
    /// Ask the players that play where they are.
    Check,
    Command(Command),
}

impl Work {
    /// Whether `self` does what `other` does, so one of them can be left out.
    fn repeats(&self, other: &Self) -> bool {
        matches!((self, other), (Self::Changed(owner), Self::Changed(other)) if owner == other)
    }
}

/// A thread that queues a [`Work::Check`] once the last wait it was given is
/// over: the bus thread has no clock of its own.
fn start_clock(queue: Sender<Work>) -> mpsc::Sender<Duration> {
    let (set, waits) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("mpris-clock".to_owned())
        .spawn(move || {
            while let Ok(mut wait) = waits.recv() {
                while let Ok(other) = waits.recv_timeout(wait) {
                    wait = other;
                }
                if queue.try_send(Work::Check).is_err() {
                    return;
                }
            }
        });
    if let Err(error) = spawned {
        eprintln!("gniri: mpris: no clock: {error}");
    }
    set
}

/// Whether a player is where it was thought to be. Some only count whole
/// seconds: being up to one behind says nothing.
fn as_expected(expected: Duration, found: Duration) -> bool {
    found <= expected + Duration::from_millis(100) && expected <= found + Duration::from_secs(1)
}

/// What browsers call themselves on the bus.
const BROWSERS: [&str; 18] = [
    "brave",
    "chrome",
    "chromium",
    "edge",
    "epiphany",
    "falkon",
    "firefox",
    "floorp",
    "google-chrome",
    "librewolf",
    "microsoft-edge",
    "msedge",
    "opera",
    "plasma-browser-integration",
    "qutebrowser",
    "vivaldi",
    "waterfox",
    "zen",
];

fn is_browser(bus_name: &str, app: Option<&DesktopEntry>) -> bool {
    let name = bus_name
        .strip_prefix(PREFIX)
        .and_then(|name| name.split('.').next())
        .unwrap_or_default()
        .to_lowercase();
    BROWSERS.contains(&name.as_str())
        || app.is_some_and(|app| app.categories.iter().any(|kind| kind == "WebBrowser"))
}

fn text(properties: &Properties, name: &str) -> Option<String> {
    let value: &str = properties.get(name)?.downcast_ref().ok()?;
    Some(value.to_owned())
}

fn flag(properties: &Properties, name: &str) -> bool {
    properties
        .get(name)
        .is_some_and(|value| value.downcast_ref::<bool>().unwrap_or(false))
}

/// A time in microseconds, which players do not agree on the type of.
fn time(properties: &Properties, name: &str) -> Option<Duration> {
    let value = properties.get(name)?;
    let micros = value
        .downcast_ref::<i64>()
        .ok()
        .and_then(|micros| u64::try_from(micros).ok())
        .or_else(|| value.downcast_ref::<u64>().ok())
        .or_else(|| value.downcast_ref::<f64>().ok().map(|micros| micros as u64))?;
    Some(Duration::from_micros(micros))
}

fn position(playback: &Properties, status: Status) -> Position {
    let at = time(playback, "Position").unwrap_or_default();
    if status != Status::Playing {
        return Position::resting(at);
    }
    let rate = playback
        .get("Rate")
        .and_then(|rate| rate.downcast_ref::<f64>().ok())
        .filter(|rate| *rate > 0.0)
        .unwrap_or(1.0);
    Position::running(at, Instant::now(), rate)
}

/// A player from the properties of its two interfaces, and the Flatpak it
/// runs in, if any. Port of `MprisPlayer._updateState`, including what it
/// shows for metadata that is missing or of the wrong type.
pub fn player(
    bus_name: &str,
    root: &Properties,
    playback: &Properties,
    sandbox: Option<&str>,
    find_app: impl Fn(&str) -> Option<DesktopEntry>,
) -> Player {
    let metadata: Properties = playback
        .get("Metadata")
        .and_then(|value| value.try_clone().ok())
        .and_then(|value| Properties::try_from(value).ok())
        .unwrap_or_default();
    let artists = metadata
        .get("xesam:artist")
        .and_then(|value| value.try_clone().ok())
        .and_then(|value| Vec::<String>::try_from(value).ok())
        .unwrap_or_else(|| vec![tr("Unknown artist")]);
    let title = text(&metadata, "xesam:title").unwrap_or_else(|| tr("Unknown title"));
    let cover = text(&metadata, "mpris:artUrl")
        .filter(|url| !url.is_empty())
        .and_then(|url| {
            if url.starts_with("file://") {
                Image::from_hint(&url)
            } else {
                Some(Image::Uri(url))
            }
        });

    let app = sandbox.and_then(&find_app).or_else(|| {
        text(root, "DesktopEntry")
            .filter(|id| !id.is_empty())
            .and_then(|id| find_app(&id))
    });
    let browser = is_browser(bus_name, app.as_ref());
    let (name, icon, app) = match app {
        Some(app) => (
            app.name,
            app.icon.as_deref().and_then(Image::from_hint),
            Some(app.id),
        ),
        None => (text(root, "Identity").unwrap_or_default(), None, None),
    };

    let status = text(playback, "PlaybackStatus")
        .map(|status| Status::from_property(&status))
        .unwrap_or_default();

    Player {
        bus_name: bus_name.to_owned(),
        name,
        icon,
        app,
        status,
        title,
        artists,
        album: text(&metadata, "xesam:album").filter(|album| !album.trim().is_empty()),
        cover,
        length: time(&metadata, "mpris:length").filter(|length| !length.is_zero()),
        position: position(playback, status),
        can_play: flag(playback, "CanPlay"),
        can_go_next: flag(playback, "CanGoNext"),
        can_go_previous: flag(playback, "CanGoPrevious"),
        can_raise: flag(root, "CanRaise"),
        browser,
    }
}

async fn get_all(
    connection: &zbus::Connection,
    bus_name: &str,
    interface: &str,
) -> zbus::Result<Properties> {
    connection
        .call_method(
            Some(bus_name),
            PATH,
            Some(PROPERTIES),
            "GetAll",
            &(interface),
        )
        .await?
        .body()
        .deserialize()
}

struct Worker {
    connection: zbus::Connection,
    events: Sender<Event>,
    /// Bus name of each known player, by the unique name that owns it.
    owners: HashMap<String, String>,
    /// The Flatpak each sandboxed player runs in, by bus name.
    sandboxes: HashMap<String, String>,
    /// Where each player that plays is thought to be, by bus name.
    playing: HashMap<String, Position>,
    clock: mpsc::Sender<Duration>,
}

impl Worker {
    /// Reads a player and reports it. A player that does not answer is
    /// reported gone.
    async fn read(&mut self, bus_name: &str) -> bool {
        let root = get_all(&self.connection, bus_name, ROOT).await;
        let playback = get_all(&self.connection, bus_name, PLAYER).await;
        self.playing.remove(bus_name);
        let event = match (root, playback) {
            (Ok(root), Ok(playback)) => {
                let player = player(
                    bus_name,
                    &root,
                    &playback,
                    self.sandboxes.get(bus_name).map(String::as_str),
                    DesktopEntry::find,
                );
                if player.status == Status::Playing {
                    self.playing.insert(bus_name.to_owned(), player.position);
                    let _ = self.clock.send(CHECK_AFTER_CHANGE);
                }
                Event::Player(Box::new(player))
            }
            _ => Event::Gone(bus_name.to_owned()),
        };
        self.events.send(event).await.is_ok()
    }

    /// Reports the players that are not where they were thought to be.
    async fn check(&mut self) -> bool {
        for (bus_name, expected) in &mut self.playing {
            let Ok(playback) = get_all(&self.connection, bus_name, PLAYER).await else {
                continue;
            };
            let found = position(&playback, Status::Playing);
            let now = Instant::now();
            if as_expected(expected.at(now), found.at(now)) {
                continue;
            }
            *expected = found;
            let moved = Event::Moved(bus_name.clone(), found);
            if self.events.send(moved).await.is_err() {
                return false;
            }
        }
        if !self.playing.is_empty() {
            let _ = self.clock.send(CHECK_WHILE_PLAYING);
        }
        true
    }

    /// Does one piece of work; false once the shell has gone away.
    async fn work(&mut self, work: Work) -> bool {
        match work {
            Work::Appeared(bus_name) => {
                let owner: zbus::Result<String> = async {
                    self.connection
                        .call_method(
                            Some("org.freedesktop.DBus"),
                            "/org/freedesktop/DBus",
                            Some("org.freedesktop.DBus"),
                            "GetNameOwner",
                            &(bus_name.as_str()),
                        )
                        .await?
                        .body()
                        .deserialize()
                }
                .await;
                // Gone again already: its `Vanished` follows.
                let Ok(owner) = owner else {
                    return true;
                };
                let pid: zbus::Result<u32> = async {
                    self.connection
                        .call_method(
                            Some("org.freedesktop.DBus"),
                            "/org/freedesktop/DBus",
                            Some("org.freedesktop.DBus"),
                            "GetConnectionUnixProcessID",
                            &(owner.as_str()),
                        )
                        .await?
                        .body()
                        .deserialize()
                }
                .await;
                match pid.ok().and_then(process_app::sandboxed) {
                    Some(app) => self.sandboxes.insert(bus_name.clone(), app),
                    None => self.sandboxes.remove(&bus_name),
                };
                self.owners.retain(|_, name| *name != bus_name);
                self.owners.insert(owner, bus_name.clone());
                self.read(&bus_name).await
            }
            Work::Vanished(bus_name) => {
                self.owners.retain(|_, name| *name != bus_name);
                self.sandboxes.remove(&bus_name);
                self.playing.remove(&bus_name);
                self.events.send(Event::Gone(bus_name)).await.is_ok()
            }
            Work::Changed(owner) => match self.owners.get(&owner).cloned() {
                Some(bus_name) => self.read(&bus_name).await,
                None => true,
            },
            Work::Check => self.check().await,
            Work::Command(command) => {
                let (bus_name, interface, method) = match &command {
                    Command::PlayPause(bus_name) => (bus_name, PLAYER, "PlayPause"),
                    Command::Next(bus_name) => (bus_name, PLAYER, "Next"),
                    Command::Previous(bus_name) => (bus_name, PLAYER, "Previous"),
                    Command::Raise(bus_name) => (bus_name, ROOT, "Raise"),
                };
                let result = self
                    .connection
                    .call_method(Some(bus_name.as_str()), PATH, Some(interface), method, &())
                    .await;
                if let Err(error) = result {
                    eprintln!("gniri: mpris: {command:?} failed: {error}");
                    // Undo the shell's prediction.
                    return self.read(&bus_name.clone()).await;
                }
                true
            }
        }
    }
}

pub async fn run(
    connection: zbus::Connection,
    events: Sender<Event>,
    commands: Receiver<Command>,
) -> zbus::Result<()> {
    // Players coming and going.
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender("org.freedesktop.DBus")
        .interface("org.freedesktop.DBus")
        .member("NameOwnerChanged")
        .arg0ns(ROOT)
        .build()?;
    let names = zbus::MessageStream::for_match_rule(rule, &connection, None)
        .await?
        .filter_map(|message| {
            let message = message.ok()?;
            let (name, _old, new): (String, String, String) = message.body().deserialize().ok()?;
            if !name.starts_with(PREFIX) {
                return None;
            }
            Some(if new.is_empty() {
                Work::Vanished(name)
            } else {
                Work::Appeared(name)
            })
        });
    // Any player changing anything.
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(PROPERTIES)
        .member("PropertiesChanged")
        .path(PATH)
        .build()?;
    let changes = zbus::MessageStream::for_match_rule(rule, &connection, None)
        .await?
        .filter_map(|message| {
            let message = message.ok()?;
            let sender = message.header().sender()?.to_string();
            Some(Work::Changed(sender))
        });
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(PLAYER)
        .member("Seeked")
        .path(PATH)
        .build()?;
    let jumps = zbus::MessageStream::for_match_rule(rule, &connection, None)
        .await?
        .filter_map(|message| {
            let message = message.ok()?;
            let sender = message.header().sender()?.to_string();
            Some(Work::Changed(sender))
        });

    let (queue, queued) = async_channel::unbounded();
    // The players that are there already. Queued before any signal is read,
    // so a player that leaves right now is removed after it was added.
    let listed: Vec<String> = connection
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "ListNames",
            &(),
        )
        .await?
        .body()
        .deserialize()?;
    for name in listed {
        if name.starts_with(PREFIX) {
            let _ = queue.try_send(Work::Appeared(name));
        }
    }

    let clock = start_clock(queue.clone());
    let mut wakes = merge(vec![
        Box::pin(names) as Wakes<Work>,
        Box::pin(changes),
        Box::pin(jumps),
        Box::pin(commands.map(Work::Command)),
    ]);
    let pump = async {
        while let Some(work) = wakes.next().await {
            if queue.try_send(work).is_err() {
                break;
            }
        }
    };
    let mut worker = Worker {
        connection: connection.clone(),
        events,
        owners: HashMap::new(),
        sandboxes: HashMap::new(),
        playing: HashMap::new(),
        clock,
    };
    let work = async {
        while let Ok(first) = queued.recv().await {
            // A track that changes comes as several signals, and one look
            // at the player answers them all.
            let mut batch = vec![first];
            while let Ok(next) = queued.try_recv() {
                if !batch.iter().any(|earlier| earlier.repeats(&next)) {
                    batch.push(next);
                }
            }
            for work in batch {
                if !worker.work(work).await {
                    return; // The shell went away.
                }
            }
        }
    };
    futures_lite::future::or(pump, work).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use zbus::Variant as Value;

    use super::*;

    fn properties(entries: Vec<(&str, Value<'static>)>) -> Properties {
        entries
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value.try_into().unwrap()))
            .collect()
    }

    fn no_apps(_: &str) -> Option<DesktopEntry> {
        None
    }

    #[test]
    fn reads_a_well_behaved_player() {
        let metadata: HashMap<&str, Value<'_>> = HashMap::from([
            ("xesam:title", Value::from("A Song")),
            ("xesam:artist", Value::from(vec!["One", "Two"])),
            ("mpris:artUrl", Value::from("file:///tmp/cover%201.png")),
            ("mpris:length", Value::I64(200_000_000)),
            ("xesam:album", Value::from("An Album")),
        ]);
        let root = properties(vec![
            ("Identity", Value::from("Example Player")),
            ("DesktopEntry", Value::from("org.example.Player")),
            ("CanRaise", Value::Bool(true)),
        ]);
        let playback = properties(vec![
            ("PlaybackStatus", Value::from("Playing")),
            ("Metadata", Value::from(metadata)),
            ("Position", Value::I64(61_500_000)),
            ("CanPlay", Value::Bool(true)),
            ("CanGoNext", Value::Bool(true)),
            ("CanGoPrevious", Value::Bool(false)),
        ]);

        let plain = player(
            "org.mpris.MediaPlayer2.example",
            &root,
            &playback,
            None,
            no_apps,
        );
        assert_eq!(plain.name, "Example Player");
        assert_eq!(plain.app, None);
        assert_eq!(plain.status, Status::Playing);
        assert_eq!(plain.title, "A Song");
        assert_eq!(plain.artists, ["One", "Two"]);
        assert_eq!(plain.album.as_deref(), Some("An Album"));
        assert!(!plain.browser);
        assert_eq!(plain.cover, Some(Image::File("/tmp/cover 1.png".into())));
        assert!(plain.can_play && plain.can_go_next && !plain.can_go_previous);
        assert!(plain.can_raise);
        assert_eq!(plain.length, Some(Duration::from_secs(200)));
        let now = Instant::now();
        assert!(plain.position.runs());
        assert!(plain.position.at(now) >= Duration::from_millis(61_500));
        assert!(plain.position.at(now) < Duration::from_secs(70));

        let installed = player(
            "org.mpris.MediaPlayer2.example",
            &root,
            &playback,
            None,
            |id| {
                Some(DesktopEntry {
                    id: id.to_owned(),
                    name: "Music".to_owned(),
                    icon: Some("org.example.Player".to_owned()),
                    ..DesktopEntry::default()
                })
            },
        );
        assert_eq!(installed.name, "Music");
        assert_eq!(installed.app.as_deref(), Some("org.example.Player"));
        assert_eq!(
            installed.icon,
            Some(Image::Name("org.example.Player".to_owned()))
        );
    }

    #[test]
    fn knows_a_browser() {
        let installed = |kind: &str| DesktopEntry {
            categories: vec!["Network".to_owned(), kind.to_owned()],
            ..DesktopEntry::default()
        };
        assert!(is_browser(
            "org.mpris.MediaPlayer2.firefox.instance_1_42",
            None
        ));
        assert!(is_browser(
            "org.mpris.MediaPlayer2.Chromium.instance42",
            None
        ));
        assert!(!is_browser("org.mpris.MediaPlayer2.spotify", None));
        let unheard_of = "org.mpris.MediaPlayer2.somebrowser";
        assert!(is_browser(unheard_of, Some(&installed("WebBrowser"))));
        assert!(!is_browser(unheard_of, Some(&installed("Audio"))));
    }

    #[test]
    fn faulty_metadata_gets_gnomes_placeholders() {
        let metadata: HashMap<&str, Value<'_>> = HashMap::from([
            ("xesam:title", Value::U32(7)),
            ("xesam:artist", Value::from("not a list")),
            ("mpris:artUrl", Value::U32(3)),
            ("mpris:length", Value::I64(-1)),
        ]);
        let playback = properties(vec![("Metadata", Value::from(metadata))]);
        let player = player("x", &Properties::new(), &playback, None, no_apps);
        assert_eq!(player.title, "Unknown title");
        assert_eq!(player.artists, ["Unknown artist"]);
        assert_eq!(player.cover, None);
        assert_eq!(player.length, None);
        assert_eq!(player.position, Position::default());
        assert_eq!(player.status, Status::Stopped);
        assert!(!player.can_play);

        let empty = super::player("x", &Properties::new(), &Properties::new(), None, no_apps);
        assert_eq!(empty.title, "Unknown title");
    }

    #[test]
    fn times_come_in_any_type() {
        for length in [
            Value::I64(5_000_000),
            Value::U64(5_000_000),
            Value::F64(5_000_000.0),
        ] {
            let properties = properties(vec![("mpris:length", length)]);
            let length = time(&properties, "mpris:length");
            assert_eq!(length, Some(Duration::from_secs(5)));
        }
    }

    #[test]
    fn a_player_that_counts_whole_seconds_has_not_jumped() {
        let millis = Duration::from_millis;
        assert!(as_expected(millis(5_900), millis(5_000)));
        assert!(as_expected(millis(5_900), millis(5_950)));
        assert!(!as_expected(millis(5_900), millis(7_000)), "it is ahead");
        assert!(!as_expected(millis(5_900), millis(0)), "it started over");
    }

    #[test]
    fn a_cover_on_the_web_keeps_its_address() {
        let url = "https://i.scdn.co/image/ab67616d0000b273";
        let metadata: HashMap<&str, Value<'_>> =
            HashMap::from([("mpris:artUrl", Value::from(url))]);
        let playback = properties(vec![("Metadata", Value::from(metadata))]);
        let player = player("x", &Properties::new(), &playback, None, no_apps);
        assert_eq!(player.cover, Some(Image::Uri(url.to_owned())));
    }

    #[test]
    fn a_flatpak_is_known_by_its_sandbox() {
        let root = properties(vec![
            ("Identity", Value::from("Spotify")),
            ("DesktopEntry", Value::from("spotify")),
        ]);
        let installed = |id: &str| {
            (id == "com.spotify.Client").then(|| DesktopEntry {
                id: id.to_owned(),
                name: "Spotify".to_owned(),
                icon: Some("com.spotify.Client".to_owned()),
                ..DesktopEntry::default()
            })
        };
        let sandboxed = player(
            "org.mpris.MediaPlayer2.spotify",
            &root,
            &Properties::new(),
            Some("com.spotify.Client"),
            installed,
        );
        assert_eq!(sandboxed.app.as_deref(), Some("com.spotify.Client"));
        assert_eq!(
            sandboxed.icon,
            Some(Image::Name("com.spotify.Client".to_owned()))
        );

        let outside = player(
            "org.mpris.MediaPlayer2.spotify",
            &root,
            &Properties::new(),
            None,
            installed,
        );
        assert_eq!(outside.app, None);
        assert_eq!(outside.icon, None);
    }
}
