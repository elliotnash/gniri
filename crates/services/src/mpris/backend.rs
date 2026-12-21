// SPDX-License-Identifier: GPL-3.0-or-later

//! MPRIS players, over the session bus.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use futures_lite::future::or;
use futures_lite::stream::{self, StreamExt};
use gniri_core::tr;
use zbus::Variant;

use super::{Command, Event, Image, PREFIX, Player, Position, Status};
use crate::bus::{self, PATIENCE, PROPERTIES, Wakes};
use crate::desktop_entry::DesktopEntry;
use crate::process_app;
use crate::values::{Properties, flag, integer, non_empty, plain, read};

const PATH: &str = "/org/mpris/MediaPlayer2";
const ROOT: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

/// Many players announce a new track before their position is the new one's.
const CHECK_AFTER_CHANGE: Duration = Duration::from_secs(1);
/// Not every player says when it jumps.
const CHECK_WHILE_PLAYING: Duration = Duration::from_secs(5);

enum Work {
    /// A player's bus name has an owner.
    Appeared(String),
    Vanished(String),
    /// The connection with this unique name changed a property.
    Changed(String),
    /// [`Worker::check`]
    Check,
    Command(Command),
}

impl Work {
    /// Whether `self` does what `other` does, so one of them can be left out.
    fn repeats(&self, other: &Self) -> bool {
        matches!((self, other), (Self::Changed(owner), Self::Changed(other)) if owner == other)
    }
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

/// A time in microseconds, which players do not agree on the type of.
fn time(properties: &Properties, name: &str) -> Option<Duration> {
    let value = properties.get(name)?;
    let micros = match plain(value) {
        Variant::F64(micros) => *micros as u64,
        _ => integer(value)?.try_into().ok()?,
    };
    Some(Duration::from_micros(micros))
}

fn position(playback: &Properties, status: Status) -> Position {
    let at = time(playback, "Position").unwrap_or_default();
    if status != Status::Playing {
        return Position::resting(at);
    }
    let rate = read::<f64>(playback, "Rate")
        .filter(|rate| *rate > 0.0)
        .unwrap_or(1.0);
    Position::running(at, Instant::now(), rate)
}

/// A player from the properties of its two interfaces, and the Flatpak it
/// runs in, if any.
pub fn player(
    bus_name: &str,
    root: &Properties,
    playback: &Properties,
    sandbox: Option<&str>,
    find_app: impl Fn(&str) -> Option<DesktopEntry>,
) -> Player {
    let metadata: Properties = read(playback, "Metadata").unwrap_or_default();
    let artists = read(&metadata, "xesam:artist").unwrap_or_else(|| vec![tr("Unknown artist")]);
    let title = read::<String>(&metadata, "xesam:title").unwrap_or_else(|| tr("Unknown title"));
    let cover = non_empty(&metadata, "mpris:artUrl").and_then(|url| {
        if url.starts_with("file://") {
            Image::from_hint(&url)
        } else {
            Some(Image::Uri(url))
        }
    });

    let app = sandbox
        .and_then(&find_app)
        .or_else(|| non_empty(root, "DesktopEntry").and_then(|id| find_app(&id)));
    let browser = is_browser(bus_name, app.as_ref());
    let (name, icon, app) = match app {
        Some(app) => (
            app.name,
            app.icon.as_deref().and_then(Image::from_hint),
            Some(app.id),
        ),
        None => (
            read::<String>(root, "Identity").unwrap_or_default(),
            None,
            None,
        ),
    };

    let status = read::<String>(playback, "PlaybackStatus")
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
        album: read::<String>(&metadata, "xesam:album").filter(|album| !album.trim().is_empty()),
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

struct Worker {
    connection: zbus::Connection,
    events: Sender<Event>,
    /// The unique name that owns each known player, by bus name. One
    /// connection may own several.
    owners: HashMap<String, String>,
    /// The Flatpak each sandboxed player runs in, by bus name.
    sandboxes: HashMap<String, String>,
    /// Where each player that plays, and says where it is, is thought to be,
    /// by bus name.
    playing: HashMap<String, Position>,
    /// The players that did not answer in time, by bus name.
    late: HashSet<String>,
    /// The players whose play button was pressed, by bus name. One that did
    /// nothing says nothing, and the shell has shown what it guessed.
    commanded: HashSet<String>,
    /// When to look at the three above again.
    check_at: Option<Instant>,
    /// A second after the last change, when a check is due too.
    settles_at: Option<Instant>,
}

impl Worker {
    /// Reads a player and reports it. One that answers with an error is
    /// reported gone, and so is one that twice does not answer in time.
    async fn read(&mut self, bus_name: &str) -> bool {
        let found = self.properties(bus_name).await;
        let was_late = self.late.remove(bus_name);
        if let Err(error) = &found
            && bus::timed_out(error)
            && !was_late
        {
            self.late.insert(bus_name.to_owned());
            self.check_while_playing();
            return true;
        }
        self.playing.remove(bus_name);
        let event = match found {
            Ok((root, playback)) => {
                let player = player(
                    bus_name,
                    &root,
                    &playback,
                    self.sandboxes.get(bus_name).map(String::as_str),
                    DesktopEntry::find,
                );
                // One that never says where it is has only its start to go by.
                if player.status == Status::Playing && time(&playback, "Position").is_some() {
                    self.playing.insert(bus_name.to_owned(), player.position);
                    self.check_after_change();
                }
                Event::Player(Box::new(player))
            }
            Err(_) => Event::Gone(bus_name.to_owned()),
        };
        self.events.send(event).await.is_ok()
    }

    /// The properties of a player's two interfaces.
    async fn properties(&self, bus_name: &str) -> zbus::Result<(Properties, Properties)> {
        let root = bus::properties(&self.connection, (bus_name, PATH, ROOT)).await?;
        let playback = bus::properties(&self.connection, (bus_name, PATH, PLAYER)).await?;
        Ok((root, playback))
    }

    fn check_after_change(&mut self) {
        let at = Instant::now() + CHECK_AFTER_CHANGE;
        self.settles_at = Some(at);
        self.check_by(at);
    }

    fn check_while_playing(&mut self) {
        self.check_by(Instant::now() + CHECK_WHILE_PLAYING);
    }

    /// Unless a check is due sooner: a player that keeps changing must not
    /// keep putting the others' off.
    fn check_by(&mut self, at: Instant) {
        self.check_at = Some(self.check_at.map_or(at, |due| due.min(at)));
    }

    /// Reads the late and the commanded players once more, and reports those
    /// that play and are not where they were thought to be.
    async fn check(&mut self) -> bool {
        self.check_at = self.settles_at.take().filter(|at| *at > Instant::now());
        let mut again = std::mem::take(&mut self.commanded);
        again.extend(self.late.iter().cloned());
        for bus_name in again {
            if !self.read(&bus_name).await {
                return false;
            }
        }
        let mut hung = Vec::new();
        for (bus_name, expected) in &mut self.playing {
            let player = (bus_name.as_str(), PATH, PLAYER);
            let playback = match bus::properties(&self.connection, player).await {
                Ok(playback) => playback,
                Err(error) => {
                    if bus::timed_out(&error) {
                        hung.push(bus_name.clone());
                    }
                    continue;
                }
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
        // Every look at one costs the others the time it is waited for:
        // none until it says something again.
        self.playing.retain(|bus_name, _| !hung.contains(bus_name));
        if !self.playing.is_empty() {
            self.check_while_playing();
        }
        true
    }

    /// Does one piece of work; false once the shell has gone away.
    async fn work(&mut self, work: Work) -> bool {
        match work {
            Work::Appeared(bus_name) => {
                // Gone again already: its `Vanished` follows.
                let Some(owner) = bus::owner(&self.connection, &bus_name).await else {
                    return true;
                };
                let pid = bus::process_id(&self.connection, &owner).await;
                match pid.and_then(process_app::sandboxed) {
                    Some(app) => self.sandboxes.insert(bus_name.clone(), app),
                    None => self.sandboxes.remove(&bus_name),
                };
                self.owners.insert(bus_name.clone(), owner);
                self.read(&bus_name).await
            }
            Work::Vanished(bus_name) => {
                self.owners.remove(&bus_name);
                self.sandboxes.remove(&bus_name);
                self.playing.remove(&bus_name);
                self.late.remove(&bus_name);
                self.commanded.remove(&bus_name);
                self.events.send(Event::Gone(bus_name)).await.is_ok()
            }
            Work::Changed(owner) => {
                let owned = self.owners.iter().filter(|(_, other)| **other == owner);
                let players: Vec<String> = owned.map(|(name, _)| name.clone()).collect();
                for bus_name in players {
                    if !self.read(&bus_name).await {
                        return false;
                    }
                }
                true
            }
            Work::Check => self.check().await,
            Work::Command(command) => {
                let (bus_name, interface, method) = match &command {
                    Command::PlayPause(bus_name) => (bus_name, PLAYER, "PlayPause"),
                    Command::Next(bus_name) => (bus_name, PLAYER, "Next"),
                    Command::Previous(bus_name) => (bus_name, PLAYER, "Previous"),
                    Command::Raise(bus_name) => (bus_name, ROOT, "Raise"),
                };
                let player = (bus_name.as_str(), PATH, interface);
                let result = bus::call(&self.connection, player, method, &(), PATIENCE).await;
                if let Err(error) = result {
                    eprintln!("gniri: mpris: {command:?} failed: {error}");
                    // Undo the shell's prediction.
                    return self.read(&bus_name.clone()).await;
                }
                if matches!(command, Command::PlayPause(_)) {
                    self.commanded.insert(bus_name.clone());
                    self.check_after_change();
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
    let names = bus::owner_changes(&connection, bus::signals().arg0ns(ROOT))
        .await?
        .filter(|(name, _)| name.starts_with(PREFIX));
    let rule = bus::signals()
        .interface(PROPERTIES)
        .member("PropertiesChanged")
        .path(PATH);
    let changes = bus::receive(&connection, rule).await?;
    let rule = bus::signals().interface(PLAYER).member("Seeked").path(PATH);
    let jumps = bus::receive(&connection, rule).await?;
    let changed = |message: zbus::Message| {
        let sender = message.header().sender()?.to_string();
        Some(Work::Changed(sender))
    };
    // The players that are there already. Ahead of every signal, so a player
    // that leaves right now is removed after it was added.
    let there = bus::names(&connection)
        .await?
        .into_iter()
        .filter(|name| name.starts_with(PREFIX))
        .map(Work::Appeared);
    let streams: Vec<Wakes<Work>> = vec![
        Box::pin(
            stream::iter(there).chain(names.map(|(name, owner)| match owner {
                Some(_) => Work::Appeared(name),
                None => Work::Vanished(name),
            })),
        ),
        Box::pin(changes.filter_map(changed)),
        Box::pin(jumps.filter_map(changed)),
        Box::pin(commands.map(Work::Command)),
    ];
    let mut worker = Worker {
        connection,
        events,
        owners: HashMap::new(),
        sandboxes: HashMap::new(),
        playing: HashMap::new(),
        late: HashSet::new(),
        commanded: HashSet::new(),
        check_at: None,
        settles_at: None,
    };
    bus::queued(streams, async |queue| {
        loop {
            let check = async {
                bus::until(worker.check_at).await;
                Some(vec![Work::Check])
            };
            // A track that changes comes as several signals, and one look
            // at the player answers them all.
            let Some(batch) = or(check, bus::batch(&queue, Work::repeats)).await else {
                return;
            };
            for work in batch {
                if !worker.work(work).await {
                    return; // The shell went away.
                }
            }
        }
    })
    .await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::Variant as Value;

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
