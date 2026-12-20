// SPDX-License-Identifier: GPL-3.0-or-later

//! BlueZ, over the system bus.
//!
//! GNOME goes through the gnome-bluetooth library; this talks to `org.bluez`
//! directly and ports the library's rules that `status/bluetooth.js` relies
//! on (`bluetooth-client.c`, `bluetooth-device.c`, `bluetooth-utils.c`).
//!
//! Nothing here waits for a reply in line. A connect takes seconds, and the
//! bus connection stops reading once a queue of unread signals is full, so a
//! reply awaited while signals pile up would never arrive. Every call runs
//! beside the loop instead ([`Calls`]).
//!
//! Switching Bluetooth on and off also sets its kill switch in
//! `/dev/rfkill`, as GNOME does: see [`set_power`].

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::{Context, Poll};

use async_channel::{Receiver, Sender};
use futures_lite::{Stream, StreamExt};
use zbus::{OwnedObjectPath, Variant};

use super::objects::{ADAPTER, Busy, DEVICE, Objects, Request};
use super::{Command, Event, State, Status};
use crate::bus::{self, PROPERTIES, Wakes, merge};
use crate::object_manager::{self, Change, Interfaces};
use crate::rfkill;

const BLUEZ: &str = "org.bluez";

/// What a call that ran beside the loop came back with.
enum Finished {
    /// BlueZ's objects, read from scratch.
    Loaded(HashMap<OwnedObjectPath, Interfaces>),
    Power {
        result: zbus::Result<()>,
    },
    Device {
        path: String,
        id: u64,
        result: zbus::Result<()>,
    },
}

/// The calls that are under way. As a stream it yields each one's result
/// and never ends: more calls can start.
#[derive(Default)]
struct Calls {
    running: Vec<Pin<Box<dyn Future<Output = Finished>>>>,
}

impl Calls {
    fn start(&mut self, call: impl Future<Output = Finished> + 'static) {
        self.running.push(Box::pin(call));
    }

    /// Gives up on every call. BlueZ still carries out what reached it.
    fn clear(&mut self) {
        self.running.clear();
    }
}

impl Stream for Calls {
    type Item = Finished;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Finished>> {
        for index in 0..self.running.len() {
            if let Poll::Ready(finished) = self.running[index].as_mut().poll(context) {
                drop(self.running.swap_remove(index));
                return Poll::Ready(Some(finished));
            }
        }
        // Nothing to wake for when there are no calls: whoever starts one
        // polls again.
        Poll::Pending
    }
}

/// Runs `work` on a thread of its own and waits for it without blocking the
/// bus thread.
async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> std::io::Result<T> {
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::Builder::new()
        .name("bluetooth-rfkill".to_owned())
        .spawn(move || {
            let _ = sender.send_blocking(work());
        })?;
    receiver
        .recv()
        .await
        .unwrap_or_else(|_| Err(std::io::Error::other("the thread stopped")))
}

/// Switches Bluetooth on or off. Port of `BtClient.toggleActive`:
///
/// ```js
/// this._proxy.BluetoothAirplaneMode = active;
/// if (!this._client.default_adapter_powered)
///     this._client.default_adapter_powered = true;
/// ```
///
/// Off, to GNOME, is the Bluetooth kill switch: it survives a reboot and
/// powers the radio down, and an adapter behind a blocked switch refuses to
/// be powered. So the switch is set first, as gnome-settings-daemon does for
/// `BluetoothAirplaneMode`, and that needs no adapter: on some laptops the
/// adapter is gone while its switch is off.
///
/// Then `Powered` is set, off as well as on, which GNOME leaves to the
/// switch: without a kill switch, or without the right to write to
/// `/dev/rfkill`, it is all there is, and BlueZ makes nothing of being told
/// what it already did.
async fn set_power(
    connection: zbus::Connection,
    adapter: Option<String>,
    rfkill: PathBuf,
    on: bool,
) -> zbus::Result<()> {
    let switched = off_thread(move || {
        rfkill::backend::set_blocked(&rfkill, rfkill::backend::TYPE_BLUETOOTH, !on)
    })
    .await;
    if let Err(error) = switched {
        eprintln!("gniri: bluetooth: cannot set the kill switch: {error}");
    }
    let Some(adapter) = adapter else {
        return Ok(());
    };
    connection
        .call_method(
            Some(BLUEZ),
            adapter.as_str(),
            Some(PROPERTIES),
            "Set",
            &(ADAPTER, "Powered", Variant::from(on)),
        )
        .await
        .map(drop)
}

enum Wake {
    /// The `org.bluez` name changed hands; the new owner, if any.
    Owner(Option<String>),
    Signal(zbus::Message),
    Command(Command),
}

struct Backend {
    connection: zbus::Connection,
    rfkill: PathBuf,
    events: Sender<Event>,

    objects: Objects,
    busy: Busy,
    calls: Calls,
    /// The connection that is BlueZ. Signals of anyone else are from a
    /// BlueZ that is gone.
    owner: Option<String>,
    /// While the objects are being read: the signals that arrived
    /// meanwhile, to be applied on top of what comes back. Before the
    /// reply they would be overwritten by it, though some are newer.
    held: Option<Vec<zbus::Message>>,
    /// The power state asked for while another request was under way.
    wanted: Option<bool>,
    next_id: u64,
    reported: Option<State>,
}

impl Backend {
    /// Reads everything `owner` has, beside the loop.
    fn load(&mut self, owner: String) {
        self.held = Some(Vec::new());
        let connection = self.connection.clone();
        self.calls.start(async move {
            let objects = object_manager::objects(&connection, &owner, "/").await;
            Finished::Loaded(objects.unwrap_or_else(|error| {
                eprintln!("gniri: bluetooth: cannot list BlueZ's objects: {error}");
                HashMap::new()
            }))
        });
    }

    /// Forgets everything about a BlueZ that is gone.
    fn forget(&mut self) {
        self.objects.clear();
        self.busy = Busy::default();
        self.calls.clear();
        self.held = None;
        self.wanted = None;
    }

    fn signal(&mut self, message: &zbus::Message) {
        if !bus::is_from(message, self.owner.as_deref()) {
            return;
        }
        match object_manager::change(message) {
            Some(Change::Added { path, interfaces }) => self.objects.add_all(&path, &interfaces),
            Some(Change::Removed { path, interfaces }) => {
                for interface in &interfaces {
                    self.objects.remove(&path, interface);
                }
            }
            Some(Change::Properties {
                path,
                interface,
                properties,
            }) => self.objects.change(&path, &interface, &properties),
            None => {}
        }
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::SetPowered(on) => {
                // One at a time: two would race each other to the switch.
                if self.busy.power.is_some() {
                    self.wanted = Some(on);
                } else {
                    self.power(on);
                }
            }
            Command::Connect(address) => self.request(&address, "Connect", Status::Connecting),
            Command::Disconnect(address) => {
                self.request(&address, "Disconnect", Status::Disconnecting);
            }
        }
    }

    fn power(&mut self, on: bool) {
        self.busy.power = Some(on);
        let adapter = self.objects.default_adapter_path().map(str::to_owned);
        let call = set_power(self.connection.clone(), adapter, self.rfkill.clone(), on);
        self.calls
            .start(async move { Finished::Power { result: call.await } });
    }

    /// Port of `bluetooth_client_connect_service`: `Connect` and
    /// `Disconnect` on the device, which BlueZ answers once it is done or
    /// has given up.
    fn request(&mut self, address: &str, method: &'static str, status: Status) {
        let Some(path) = self.objects.device_path(address).map(str::to_owned) else {
            return;
        };
        let id = self.next_id;
        self.next_id += 1;
        self.busy
            .devices
            .insert(path.clone(), Request { id, status });
        let connection = self.connection.clone();
        self.calls.start(async move {
            let result = connection
                .call_method(Some(BLUEZ), path.as_str(), Some(DEVICE), method, &())
                .await
                .map(drop);
            Finished::Device { path, id, result }
        });
    }

    fn finished(&mut self, finished: Finished) {
        match finished {
            Finished::Loaded(objects) => {
                self.objects.clear();
                for (path, interfaces) in &objects {
                    self.objects.add_all(path.as_str(), interfaces);
                }
                for message in self.held.take().unwrap_or_default() {
                    self.signal(&message);
                }
            }
            Finished::Power { result } => {
                let done = self.busy.power.take();
                if let Err(error) = result {
                    eprintln!("gniri: bluetooth: cannot switch the adapter: {error}");
                }
                if let Some(on) = self.wanted.take()
                    && Some(on) != done
                {
                    self.power(on);
                }
            }
            Finished::Device { path, id, result } => {
                // Unless a newer request took the device over.
                if self.busy.devices.get(&path).map(|request| request.id) == Some(id) {
                    self.busy.devices.remove(&path);
                }
                if let Err(error) = result {
                    // By name, as GNOME logs it.
                    let name = self.objects.alias(&path).unwrap_or("a device that is gone");
                    eprintln!("gniri: bluetooth: request to {name} failed: {error}");
                }
            }
        }
    }

    /// Sends the state if it changed, or in any case when `always`: after
    /// a command, to undo a prediction that did not come true.
    async fn report(&mut self, always: bool) -> bool {
        let state = self.objects.state(&self.busy);
        if !always && self.reported.as_ref() == Some(&state) {
            return true;
        }
        self.reported = Some(state.clone());
        self.events.send(Event::State(state)).await.is_ok()
    }
}

enum Next {
    Wake(Option<Wake>),
    Finished(Finished),
}

pub async fn run(
    connection: zbus::Connection,
    events: Sender<Event>,
    commands: Receiver<Command>,
) -> zbus::Result<()> {
    run_with(
        connection,
        events,
        commands,
        Path::new(rfkill::backend::DEVICE),
    )
    .await
}

/// [`run`] with the kill switches somewhere else than `/dev/rfkill`.
///
/// Tests must come here and never to [`run`]: switching Bluetooth off
/// writes to that device, and the real one would take the machine's
/// Bluetooth with it.
pub async fn run_with(
    connection: zbus::Connection,
    events: Sender<Event>,
    commands: Receiver<Command>,
    rfkill: &Path,
) -> zbus::Result<()> {
    let owners = bus::follow_owner(&connection, BLUEZ).await?;
    // One stream for all of BlueZ's signals keeps them in the order BlueZ
    // sent them: a device removed and added again must not arrive as added
    // and then removed.
    let signals = bus::receive(&connection, bus::signals().sender(BLUEZ)).await?;

    let streams: Vec<Wakes<Wake>> = vec![
        Box::pin(owners.map(Wake::Owner)),
        Box::pin(signals.map(Wake::Signal)),
        Box::pin(commands.map(Wake::Command)),
    ];
    let mut wakes = merge(streams);

    let mut backend = Backend {
        connection,
        rfkill: rfkill.to_owned(),
        events,
        objects: Objects::default(),
        busy: Busy::default(),
        calls: Calls::default(),
        owner: None,
        held: None,
        wanted: None,
        next_id: 0,
        reported: None,
    };

    loop {
        let next = futures_lite::future::or(async { Next::Wake(wakes.next().await) }, async {
            match backend.calls.next().await {
                Some(finished) => Next::Finished(finished),
                None => std::future::pending().await,
            }
        })
        .await;
        let always = match next {
            // The bus went away.
            Next::Wake(None) => break,
            Next::Wake(Some(Wake::Owner(owner))) => {
                backend.forget();
                backend.owner = owner.clone();
                // No BlueZ is an ordinary answer: it is not installed, or is
                // only started when an adapter appears.
                if let Some(owner) = owner {
                    backend.load(owner);
                }
                false
            }
            Next::Wake(Some(Wake::Signal(message))) => {
                match &mut backend.held {
                    Some(held) => held.push(message),
                    None => backend.signal(&message),
                }
                false
            }
            Next::Wake(Some(Wake::Command(command))) => {
                backend.command(command);
                true
            }
            Next::Finished(finished) => {
                // A request that failed leaves the state as it was, which
                // is not what the shell predicted.
                let always = !matches!(finished, Finished::Loaded(_));
                backend.finished(finished);
                always
            }
        };
        // Nothing is known until the first read is back.
        if backend.held.is_some() && backend.reported.is_none() {
            continue;
        }
        if !backend.report(always).await {
            break; // The shell went away.
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_finish_in_any_order_and_never_end() {
        use futures_lite::future::{block_on, poll_once};

        let (first_sender, first) = async_channel::bounded::<()>(1);
        let (second_sender, second) = async_channel::bounded::<()>(1);
        let mut calls = Calls::default();
        block_on(async {
            // No calls: nothing yet, rather than the end.
            assert!(poll_once(calls.next()).await.is_none());

            let call = |receiver: Receiver<()>, id| async move {
                let _ = receiver.recv().await;
                Finished::Device {
                    path: String::new(),
                    id,
                    result: Ok(()),
                }
            };
            calls.start(call(first, 1));
            calls.start(call(second, 2));
            assert!(poll_once(calls.next()).await.is_none());

            // The call started last finishes first.
            second_sender.send(()).await.unwrap();
            assert!(matches!(
                calls.next().await,
                Some(Finished::Device { id: 2, .. })
            ));
            assert!(poll_once(calls.next()).await.is_none());
            first_sender.send(()).await.unwrap();
            assert!(matches!(
                calls.next().await,
                Some(Finished::Device { id: 1, .. })
            ));
            assert!(poll_once(calls.next()).await.is_none());
        });
    }
}
