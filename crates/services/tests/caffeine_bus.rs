// SPDX-License-Identifier: GPL-3.0-or-later

//! The caffeine backend against a stand-in for niri: the test owns
//! `org.freedesktop.ScreenSaver` on a private bus and counts who asked it
//! to hold the idle time still.

mod common;

use std::time::Duration;

use async_channel::{Receiver, Sender};
use common::{Follower, MockBus};
use futures_lite::future::block_on;
use gniri_services::caffeine::{self, Command, On, Timer, backend};

const NAME: &str = "org.freedesktop.ScreenSaver";
const PATH: &str = "/org/freedesktop/ScreenSaver";

#[derive(Debug, PartialEq)]
enum Asked {
    Inhibit(u32),
    UnInhibit(u32),
}

/// niri's side, as far as gniri uses it.
struct ScreenSaver {
    asked: Sender<Asked>,
    next: u32,
}

#[zbus::interface(name = "org.freedesktop.ScreenSaver")]
impl ScreenSaver {
    async fn inhibit(&mut self, _application: &str, _reason: &str) -> u32 {
        self.next += 1;
        let _ = self.asked.send(Asked::Inhibit(self.next)).await;
        self.next
    }

    #[zbus(name = "UnInhibit")]
    async fn un_inhibit(&self, cookie: u32) {
        let _ = self.asked.send(Asked::UnInhibit(cookie)).await;
    }
}

/// A connection that is niri. Its cookies come after `first`.
fn niri(bus: &MockBus, first: u32) -> (zbus::Connection, Receiver<Asked>) {
    let (asked, asks) = async_channel::unbounded();
    let connection = bus.connection();
    block_on(async {
        connection
            .object_server()
            .at(PATH, ScreenSaver { asked, next: first })
            .await
            .unwrap();
        connection.request_name(NAME).await.unwrap();
    });
    (connection, asks)
}

/// The next thing niri was asked, or `None` after a while without.
fn next(asks: &Receiver<Asked>) -> Option<Asked> {
    for _ in 0..100 {
        if let Ok(asked) = asks.try_recv() {
            return Some(asked);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

#[test]
fn niri_is_asked_to_stay_awake_while_it_is_on() {
    let Some(bus) = MockBus::start_empty() else {
        return;
    };
    let link: gniri_services::Link<caffeine::State> = bus.run(backend::run);
    let mut caffeine = Follower::new(link);
    // Switched on before there is anybody to ask, as at the start of a
    // session that was left with it on.
    caffeine.send(Command::Switch(Some(On::default())));
    let (first, asks) = niri(&bus, 10);
    caffeine.wait("niri to be there", |state| state.available);
    assert_eq!(next(&asks), Some(Asked::Inhibit(11)));

    // A timer instead: awake all along, and nothing to ask.
    caffeine.send(Command::Switch(Some(On {
        timer: Some(Timer::starting(0, 60)),
    })));
    caffeine.send(Command::TimerEnded);
    assert_eq!(next(&asks), Some(Asked::UnInhibit(11)));

    // Two reasons are one request.
    caffeine.send(Command::Fullscreen(true));
    caffeine.send(Command::Switch(Some(On::default())));
    caffeine.send(Command::Fullscreen(false));
    caffeine.send(Command::Switch(None));
    assert_eq!(next(&asks), Some(Asked::Inhibit(12)));
    assert_eq!(next(&asks), Some(Asked::UnInhibit(12)));
    assert_eq!(next(&asks), None);

    // Given back for as long as the screen is locked.
    caffeine.send(Command::Switch(Some(On::default())));
    assert_eq!(next(&asks), Some(Asked::Inhibit(13)));
    caffeine.send(Command::Locked(true));
    assert_eq!(next(&asks), Some(Asked::UnInhibit(13)));
    caffeine.send(Command::Locked(false));
    assert_eq!(next(&asks), Some(Asked::Inhibit(14)));

    // niri goes while it is on, and another comes: that one is asked too.
    block_on(first.release_name(NAME)).unwrap();
    caffeine.wait("niri to be gone", |state| !state.available);
    let (_second, asks) = niri(&bus, 20);
    caffeine.wait("niri to be back", |state| state.available);
    assert_eq!(next(&asks), Some(Asked::Inhibit(21)));
    caffeine.send(Command::Switch(None));
    assert_eq!(next(&asks), Some(Asked::UnInhibit(21)));
}
