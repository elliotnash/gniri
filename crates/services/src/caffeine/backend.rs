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
use crate::bus::{Wakes, merge};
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

/// Who has the name at the start. Nobody is started for it.
async fn owner(connection: &zbus::Connection) -> Option<String> {
    let reply = connection
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetNameOwner",
            &(NAME,),
        )
        .await
        .ok()?;
    reply.body().deserialize().ok()
}

pub async fn run(
    connection: zbus::Connection,
    events: Sender<Event>,
    commands: Receiver<Command>,
) -> zbus::Result<()> {
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender("org.freedesktop.DBus")
        .interface("org.freedesktop.DBus")
        .member("NameOwnerChanged")
        .arg(0, NAME)
        .build()?;
    let owners = zbus::MessageStream::for_match_rule(rule, &connection, None)
        .await?
        .filter_map(|message| {
            let message = message.ok()?;
            let (_, _, new): (String, String, String) = message.body().deserialize().ok()?;
            Some(Work::Owner(Some(new).filter(|new| !new.is_empty())))
        });

    let (queue, queued) = async_channel::unbounded();
    let mut wakes = merge(vec![
        Box::pin(owners) as Wakes<Work>,
        Box::pin(commands.map(Work::Command)),
    ]);
    // Moves what arrives into the queue, so that no signal waits while a
    // call is answered (docs/DECISIONS.md, M2).
    let pump = async {
        while let Some(work) = wakes.next().await {
            if queue.try_send(work).is_err() {
                break;
            }
        }
    };
    let work = async {
        let mut state = State::default();
        // Who is asked, and what it answered to the last `Inhibit`.
        let mut asked: Option<String> = None;
        let mut cookie: Option<u32> = None;
        let mut next = Work::Owner(owner(&connection).await);
        loop {
            match next {
                Work::Owner(owner) => {
                    if owner != asked {
                        // Another one knows nothing of it.
                        cookie = None;
                        asked = owner;
                    }
                    state.available = asked.is_some();
                    if events
                        .send(Event::Available(state.available))
                        .await
                        .is_err()
                    {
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
            next = match queued.recv().await {
                Ok(work) => work,
                Err(_) => return,
            };
        }
    };
    futures_lite::future::or(pump, work).await;
    Ok(())
}
