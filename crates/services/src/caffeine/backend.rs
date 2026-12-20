// SPDX-License-Identifier: GPL-3.0-or-later

//! Asks niri to hold the idle time still, over D-Bus: niri owns
//! `org.freedesktop.ScreenSaver` on the session bus, and while a client has
//! an `Inhibit` there nobody is idle.
//!
//! The Wayland protocol for the same (`idle-inhibit`) belongs to a surface
//! and counts only while that is on a screen; this needs none. niri drops
//! what a client asked for when it leaves the bus, so nothing stays behind
//! when gniri ends, however it does.

use async_channel::{Receiver, Sender};
use futures_lite::stream::StreamExt;

use super::{Command, Event, State};
use crate::bus::{self, Wakes};
use crate::model::Model;

const NAME: &str = "org.freedesktop.ScreenSaver";
const PATH: &str = "/org/freedesktop/ScreenSaver";
const INTERFACE: &str = "org.freedesktop.ScreenSaver";

/// What the backend has to do next.
enum Work {
    /// Who has the name now: a connection, or nobody.
    Owner(Option<String>),
    Command(Command),
}

/// Asks for the idle time to be held still. Answers with what gives it
/// back.
async fn inhibit(connection: &zbus::Connection) -> zbus::Result<u32> {
    connection
        .call_method(
            Some(NAME),
            PATH,
            Some(INTERFACE),
            "Inhibit",
            &("gniri", "Caffeine is on"),
        )
        .await?
        .body()
        .deserialize()
}

async fn uninhibit(connection: &zbus::Connection, cookie: u32) -> zbus::Result<()> {
    connection
        .call_method(Some(NAME), PATH, Some(INTERFACE), "UnInhibit", &(cookie,))
        .await
        .map(|_| ())
}

pub async fn run(
    connection: zbus::Connection,
    events: Sender<Event>,
    commands: Receiver<Command>,
) -> zbus::Result<()> {
    let owners = bus::follow_owner(&connection, NAME).await?;
    let streams: Vec<Wakes<Work>> = vec![
        Box::pin(owners.map(Work::Owner)),
        Box::pin(commands.map(Work::Command)),
    ];
    bus::queued(streams, async |queue| {
        let mut state = State::default();
        // What the name's owner answered to the last `Inhibit`.
        let mut cookie: Option<u32> = None;
        while let Ok(work) = queue.recv().await {
            match work {
                Work::Owner(owner) => {
                    // Another one knows nothing of it.
                    cookie = None;
                    state.available = owner.is_some();
                    let available = Event::Available(state.available);
                    if events.send(available).await.is_err() {
                        return;
                    }
                }
                Work::Command(command) => state.predict(&command),
            }
            let wanted = state.available && state.inhibits();
            let done = match cookie {
                None if wanted => inhibit(&connection).await.map(Some),
                Some(held) if !wanted => uninhibit(&connection, held).await.map(|()| None),
                unchanged => Ok(unchanged),
            };
            match done {
                Ok(held) => cookie = held,
                // It does not do what its name says: as good as nobody.
                Err(error) => {
                    eprintln!("gniri: caffeine: {NAME}: {error}");
                    cookie = None;
                    state.available = false;
                    if events.send(Event::Available(false)).await.is_err() {
                        return;
                    }
                }
            }
        }
    })
    .await;
    Ok(())
}
