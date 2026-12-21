// SPDX-License-Identifier: GPL-3.0-or-later

//! The media player backend against stand-ins for a player: a python-dbusmock
//! object, and one the test serves itself, which needs only `dbus-daemon`.

mod common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{Follower, MockBus, TIMEOUT};
use futures_lite::future::block_on;
use gniri_services::Model;
use gniri_services::bus::{PATIENCE, within};
use gniri_services::mpris::{self, Command, Status};
use zbus::Variant;
use zbus::object_server::SignalEmitter;

const BUS_NAME: &str = "org.mpris.MediaPlayer2.example";
const PATH: &str = "/org/mpris/MediaPlayer2";
const ROOT: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const MOCK: &str = "org.freedesktop.DBus.Mock";

fn metadata(title: &str) -> Variant<'static> {
    let entries: HashMap<&str, Variant<'_>> = HashMap::from([
        ("xesam:title", Variant::from(title.to_owned())),
        ("xesam:artist", Variant::from(vec!["An Artist".to_owned()])),
    ]);
    Variant::from(entries).try_to_owned().unwrap().into()
}

/// Puts a player on the bus: paused on "First Song", able to play.
fn add_player(bus: &mut MockBus) {
    bus.object(BUS_NAME, PATH, ROOT);
    let root: HashMap<&str, Variant<'_>> = HashMap::from([
        ("Identity", Variant::from("Example Player")),
        ("CanRaise", Variant::Bool(true)),
    ]);
    bus.call(BUS_NAME, PATH, MOCK, "AddProperties", &(ROOT, root));
    let player: HashMap<&str, Variant<'_>> = HashMap::from([
        ("PlaybackStatus", Variant::from("Paused")),
        ("Metadata", metadata("First Song")),
        ("CanPlay", Variant::Bool(true)),
        ("CanGoNext", Variant::Bool(true)),
        ("CanGoPrevious", Variant::Bool(false)),
    ]);
    bus.call(BUS_NAME, PATH, MOCK, "AddProperties", &(PLAYER, player));
    for method in ["PlayPause", "Next", "Previous"] {
        bus.call(
            BUS_NAME,
            PATH,
            MOCK,
            "AddMethod",
            &(PLAYER, method, "", "", ""),
        );
    }
}

/// Waits until the mock has been called `method`.
fn wait_for_call(bus: &MockBus, method: &str) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let calls: Vec<(u64, Vec<zbus::OwnedVariant>)> = bus
            .call(BUS_NAME, PATH, MOCK, "GetMethodCalls", &(method))
            .body()
            .deserialize()
            .expect("the calls so far");
        if !calls.is_empty() {
            return;
        }
        assert!(Instant::now() < deadline, "{method} was never called");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_player_that_is_already_there() {
    let Some(mut bus) = MockBus::start() else {
        return;
    };
    add_player(&mut bus);

    let mut players: Follower<mpris::State> = Follower::new(bus.run(mpris::backend::run));
    players.wait("the player", |state| state.shown().count() == 1);
    let player = players.state.players[0].clone();
    assert_eq!(player.bus_name, BUS_NAME);
    assert_eq!(player.name, "Example Player");
    assert_eq!(player.status, Status::Paused);
    assert_eq!(player.title, "First Song");
    assert_eq!(player.artists, ["An Artist"]);
    assert!(player.can_go_next && !player.can_go_previous && player.can_raise);

    // The buttons call the player.
    players.send(Command::PlayPause(BUS_NAME.to_owned()));
    wait_for_call(&bus, "PlayPause");
    players.send(Command::Next(BUS_NAME.to_owned()));
    wait_for_call(&bus, "Next");

    // The player moves on and says so.
    let changed: HashMap<&str, Variant<'_>> = HashMap::from([
        ("PlaybackStatus", Variant::from("Playing")),
        ("Metadata", metadata("Second Song")),
        ("CanGoPrevious", Variant::Bool(true)),
    ]);
    bus.call(BUS_NAME, PATH, MOCK, "UpdateProperties", &(PLAYER, changed));
    players.wait("the next song", |state| {
        state
            .players
            .first()
            .is_some_and(|player| player.title == "Second Song")
    });
    let player = &players.state.players[0];
    assert_eq!(player.status, Status::Playing);
    assert!(player.can_go_previous);

    // It quits.
    bus.stop_templates();
    players.wait("the player to go", |state| state.players.is_empty());
}

#[test]
fn a_player_that_starts_later() {
    let Some(mut bus) = MockBus::start() else {
        return;
    };
    let mut players: Follower<mpris::State> = Follower::new(bus.run(mpris::backend::run));
    // Give the backend time to find the bus empty.
    std::thread::sleep(Duration::from_millis(200));
    assert!(players.state.players.is_empty());

    // The mock claims its name before it has any properties, which no real
    // player does; the change it announces afterwards is what a player
    // sends once it has something to play.
    add_player(&mut bus);
    let changed: HashMap<&str, Variant<'_>> =
        HashMap::from([("PlaybackStatus", Variant::from("Playing"))]);
    bus.call(BUS_NAME, PATH, MOCK, "UpdateProperties", &(PLAYER, changed));
    players.wait("the player", |state| {
        state
            .players
            .first()
            .is_some_and(|player| player.status == Status::Playing)
    });
    assert_eq!(players.state.shown().count(), 1);
    assert_eq!(players.state.players[0].title, "First Song");

    // It has no `Position`, so nothing says it has started over.
    while players.link.events.try_recv().is_ok() {}
    let moved = block_on(within(
        Duration::from_millis(1500),
        players.link.events.recv(),
    ));
    assert_eq!(moved, None);
}

/// A player that plays, `micros` into its track each time it is asked.
#[derive(Clone)]
struct Jumpy {
    micros: Arc<AtomicI64>,
    status: Arc<Mutex<&'static str>>,
    /// It no longer answers.
    hangs: Arc<AtomicBool>,
}

impl Jumpy {
    fn playing() -> Self {
        Self {
            micros: Arc::new(AtomicI64::new(60_000_000)),
            status: Arc::new(Mutex::new("Playing")),
            hangs: Arc::default(),
        }
    }

    fn start(&self, bus: &MockBus) -> zbus::Connection {
        self.start_as(bus, BUS_NAME)
    }

    fn start_as(&self, bus: &MockBus, bus_name: &str) -> zbus::Connection {
        let connection = bus.connection();
        block_on(async {
            let player = self.clone();
            connection.object_server().at(PATH, Root).await.unwrap();
            connection.object_server().at(PATH, player).await.unwrap();
            connection.request_name(bus_name).await.unwrap();
        });
        connection
    }

    /// Says that its playback status changed.
    fn announce(connection: &zbus::Connection) {
        block_on(async {
            let player = connection
                .object_server()
                .interface::<_, Jumpy>(PATH)
                .await
                .unwrap();
            let emitter = player.signal_emitter().clone();
            player
                .get()
                .await
                .playback_status_changed(&emitter)
                .await
                .unwrap();
        });
    }

    fn jump(&self, connection: &zbus::Connection, micros: i64) {
        self.micros.store(micros, Ordering::Relaxed);
        let emitter = SignalEmitter::new(connection, PATH).unwrap();
        block_on(Self::seeked(&emitter, micros)).unwrap();
    }
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl Jumpy {
    #[zbus(property)]
    async fn playback_status(&self) -> String {
        if self.hangs.load(Ordering::Relaxed) {
            std::future::pending::<()>().await;
        }
        (*self.status.lock().unwrap()).to_owned()
    }

    #[zbus(property)]
    fn can_play(&self) -> bool {
        true
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        self.micros.load(Ordering::Relaxed)
    }

    /// Does nothing, and says nothing of it.
    fn play_pause(&self) {}

    #[zbus(signal)]
    async fn seeked(emitter: &SignalEmitter<'_>, position: i64) -> zbus::Result<()>;
}

struct Root;

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    #[zbus(property)]
    fn identity(&self) -> String {
        "Jumpy".to_owned()
    }
}

#[test]
fn a_player_that_jumps() {
    let Some(bus) = MockBus::start_empty() else {
        return;
    };
    let jumpy = Jumpy::playing();
    let connection = jumpy.start(&bus);
    let at = |state: &mpris::State| {
        state
            .current()
            .map(|player| player.position.at(Instant::now()).as_secs())
    };

    let mut players: Follower<mpris::State> = Follower::new(bus.run(mpris::backend::run));
    players.wait("the player", |state| at(state) == Some(60));
    assert!(players.state.players[0].position.runs());

    jumpy.jump(&connection, 90_000_000);
    players.wait("the jump", |state| at(state) == Some(90));

    jumpy.micros.store(30_000_000, Ordering::Relaxed);
    players.wait("the jump it did not mention", |state| {
        at(state).is_some_and(|at| at < 60)
    });

    *jumpy.status.lock().unwrap() = "Paused";
    Jumpy::announce(&connection);
    players.wait("the pause", |state| {
        state
            .current()
            .is_some_and(|player| !player.position.runs())
    });
}

#[test]
fn a_player_that_keeps_changing_does_not_put_off_the_others() {
    let Some(bus) = MockBus::start_empty() else {
        return;
    };
    let jumpy = Jumpy::playing();
    let _connection = jumpy.start(&bus);
    let busy = Jumpy::playing().start_as(&bus, "org.mpris.MediaPlayer2.busy");
    let at = |state: &mpris::State| {
        let player = state
            .players
            .iter()
            .find(|player| player.bus_name == BUS_NAME);
        player.map(|player| player.position.at(Instant::now()).as_secs())
    };
    let mut players: Follower<mpris::State> = Follower::new(bus.run(mpris::backend::run));
    players.wait("both players", |state| {
        state.players.len() == 2 && at(state) == Some(60)
    });

    let done = Arc::new(AtomicBool::new(false));
    let changes = std::thread::spawn({
        let done = done.clone();
        move || {
            while !done.load(Ordering::Relaxed) {
                Jumpy::announce(&busy);
                std::thread::sleep(Duration::from_millis(300));
            }
        }
    });
    jumpy.micros.store(30_000_000, Ordering::Relaxed);
    players.wait("the jump it did not mention", |state| {
        at(state).is_some_and(|at| at < 60)
    });
    done.store(true, Ordering::Relaxed);
    changes.join().unwrap();
}

#[test]
fn a_play_button_that_does_nothing_is_put_right() {
    let Some(bus) = MockBus::start_empty() else {
        return;
    };
    let _connection = Jumpy::playing().start(&bus);
    let mut players: Follower<mpris::State> = Follower::new(bus.run(mpris::backend::run));
    players.wait("the player", |state| !state.players.is_empty());
    let command = Command::PlayPause(BUS_NAME.to_owned());
    players.state.predict(&command);
    assert_eq!(players.state.players[0].status, Status::Paused);
    players.send(command);
    players.wait("what the player really does", |state| {
        state.players[0].status == Status::Playing
    });
}

#[test]
fn two_players_on_one_connection_both_follow_it() {
    let Some(bus) = MockBus::start_empty() else {
        return;
    };
    let jumpy = Jumpy::playing();
    let connection = jumpy.start(&bus);
    block_on(connection.request_name("org.mpris.MediaPlayer2.other")).unwrap();
    let mut players: Follower<mpris::State> = Follower::new(bus.run(mpris::backend::run));
    let all_at = |seconds: u64| {
        move |state: &mpris::State| {
            state.players.len() == 2
                && state
                    .players
                    .iter()
                    .all(|player| player.position.at(Instant::now()).as_secs() == seconds)
        }
    };
    players.wait("both players", all_at(60));
    jumpy.jump(&connection, 90_000_000);
    players.wait("the jump of both", all_at(90));
}

#[test]
fn a_player_that_never_answers_does_not_stop_the_others() {
    let Some(bus) = MockBus::start_empty() else {
        return;
    };
    // A connection without an object server answers nothing.
    let hung = bus.connection();
    block_on(hung.request_name("org.mpris.MediaPlayer2.hung")).unwrap();
    let mut players: Follower<mpris::State> = Follower::new(bus.run(mpris::backend::run));
    // It is being asked by now.
    std::thread::sleep(Duration::from_millis(200));

    let _connection = Jumpy::playing().start(&bus);
    players.wait("the player that answers", |state| {
        state
            .players
            .iter()
            .any(|player| player.bus_name == BUS_NAME)
    });
}

#[test]
fn a_player_is_gone_once_it_twice_does_not_answer() {
    let Some(bus) = MockBus::start_empty() else {
        return;
    };
    let jumpy = Jumpy::playing();
    let connection = jumpy.start(&bus);
    let mut players: Follower<mpris::State> = Follower::new(bus.run(mpris::backend::run));
    players.wait("the player", |state| !state.players.is_empty());

    jumpy.hangs.store(true, Ordering::Relaxed);
    let hung = Instant::now();
    jumpy.jump(&connection, 90_000_000);
    std::thread::sleep(Duration::from_millis(200));
    jumpy.jump(&connection, 120_000_000);
    players.wait("the player to go", |state| state.players.is_empty());
    assert!(hung.elapsed() >= 2 * PATIENCE, "it was asked twice");

    jumpy.hangs.store(false, Ordering::Relaxed);
    jumpy.jump(&connection, 150_000_000);
    players.wait("the player to be back", |state| !state.players.is_empty());
}
