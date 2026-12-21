// SPDX-License-Identifier: GPL-3.0-or-later

//! On a Wayland connection of its own (docs/DECISIONS.md). One thread reads
//! the compositor's events, a notification per timer; another asks for other
//! timers when the settings change.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_channel::Sender;
use wayland_client::protocol::{wl_registry, wl_seat::WlSeat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1::{self, ExtIdleNotificationV1},
    ext_idle_notifier_v1::ExtIdleNotifierV1,
};

use super::{Command, Event, State, Timer};
use crate::model::Link;
use crate::{thread, wayland};

struct Shared {
    timers: Vec<(Timer, Duration)>,
    events: Sender<Event>,
    notifier: Option<ExtIdleNotifierV1>,
    seat: Option<WlSeat>,
    /// Kept so the compositor keeps them.
    notifications: Vec<ExtIdleNotificationV1>,
}

impl Shared {
    /// Once both the notifier and a seat are known.
    fn subscribe(&mut self, queue: &QueueHandle<Client>) {
        let (Some(notifier), Some(seat)) = (&self.notifier, &self.seat) else {
            return;
        };
        if !self.notifications.is_empty() {
            return;
        }
        for (timer, after) in &self.timers {
            let milliseconds = u32::try_from(after.as_millis()).unwrap_or(u32::MAX);
            // Version 1 has only timers that programs can hold off.
            let notification = if timer.ignores_inhibitors() && notifier.version() >= 2 {
                notifier.get_input_idle_notification(milliseconds, seat, queue, *timer)
            } else {
                notifier.get_idle_notification(milliseconds, seat, queue, *timer)
            };
            self.notifications.push(notification);
        }
        let _ = self.events.try_send(Event::Available(true));
    }

    fn replace(&mut self, timers: Vec<(Timer, Duration)>, queue: &QueueHandle<Client>) {
        for notification in self.notifications.drain(..) {
            notification.destroy();
        }
        self.timers = timers;
        self.subscribe(queue);
    }
}

struct Client {
    shared: Arc<Mutex<Shared>>,
}

impl Client {
    fn shared(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().expect("no thread panics holding it")
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for Client {
    fn event(
        client: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        match interface.as_str() {
            // The first seat: input on any other is not looked at.
            "wl_seat" if client.shared().seat.is_none() => {
                let seat = registry.bind(name, 1, queue, ());
                let mut shared = client.shared();
                shared.seat = Some(seat);
                shared.subscribe(queue);
            }
            "ext_idle_notifier_v1" => {
                let notifier = registry.bind(name, version.min(2), queue, ());
                let mut shared = client.shared();
                shared.notifier = Some(notifier);
                shared.subscribe(queue);
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtIdleNotificationV1, Timer> for Client {
    fn event(
        client: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        timer: &Timer,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let event = match event {
            ext_idle_notification_v1::Event::Idled => Event::Idle(*timer),
            ext_idle_notification_v1::Event::Resumed => Event::Resumed(*timer),
            _ => return,
        };
        let _ = client.shared().events.try_send(event);
    }
}

delegate_noop!(Client: ignore WlSeat);
delegate_noop!(Client: ignore ExtIdleNotifierV1);

/// Starts the backend with the timers from [`super::timers`]. Without a
/// compositor that has idle notifications nothing ever passes.
pub fn spawn(timers: Vec<(Timer, Duration)>) -> Link<State> {
    let (link, events, commands) = Link::<State>::new();
    let Some(connection) = wayland::connect("idle") else {
        return link;
    };
    let shared = Arc::new(Mutex::new(Shared {
        timers,
        events,
        notifier: None,
        seat: None,
        notifications: Vec::new(),
    }));
    // Made here so that both threads have its handle: a notification
    // asked for by either reports to the thread that reads.
    let queue = connection.new_event_queue::<Client>();
    let handle = queue.handle();
    connection.display().get_registry(&handle, ());
    let client = Client {
        shared: Arc::clone(&shared),
    };
    if !wayland::dispatch("idle", queue, client) {
        return link;
    }

    thread::spawn("idle-commands", move || {
        while let Ok(Command::SetTimers(timers)) = commands.recv_blocking() {
            shared
                .lock()
                .expect("no thread panics holding it")
                .replace(timers, &handle);
            if connection.flush().is_err() {
                break;
            }
        }
    });
    link
}
