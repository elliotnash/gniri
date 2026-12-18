// SPDX-License-Identifier: GPL-3.0-or-later

//! Activation tokens that only ask for attention, on a Wayland connection of
//! our own (never GTK's: docs/DECISIONS.md).
//!
//! niri marks a window urgent, rather than focusing it, when the token it
//! presents with was made without an input serial. Handing one to an
//! application that presents one of its windows therefore tells us, through
//! niri's `WindowUrgencyChanged`, which window that is.

use std::time::{Duration, Instant};

use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::xdg::activation::v1::client::{
    xdg_activation_token_v1::{self, XdgActivationTokenV1},
    xdg_activation_v1::XdgActivationV1,
};

const PATIENCE: Duration = Duration::from_secs(2);

#[derive(Default)]
struct Asker {
    activation: Option<XdgActivationV1>,
    token: Option<String>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Asker {
    fn event(
        asker: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
            && interface == "xdg_activation_v1"
        {
            asker.activation = Some(registry.bind(name, 1, queue, ()));
        }
    }
}

impl Dispatch<XdgActivationV1, ()> for Asker {
    fn event(
        _: &mut Self,
        _: &XdgActivationV1,
        _: <XdgActivationV1 as wayland_client::Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<XdgActivationTokenV1, ()> for Asker {
    fn event(
        asker: &mut Self,
        _: &XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            asker.token = Some(token);
        }
    }
}

/// A token with no serial and no surface, which niri honours by marking
/// the window urgent. `None` without a compositor that makes tokens.
pub fn urgent_token() -> Option<String> {
    let connection = Connection::connect_to_env().ok()?;
    let mut queue = connection.new_event_queue::<Asker>();
    let handle = queue.handle();
    connection.display().get_registry(&handle, ());
    let mut asker = Asker::default();
    queue.roundtrip(&mut asker).ok()?;
    let activation = asker.activation.clone()?;
    let token = activation.get_activation_token(&handle, ());
    token.commit();
    let started = Instant::now();
    while asker.token.is_none() && started.elapsed() < PATIENCE {
        queue.roundtrip(&mut asker).ok()?;
    }
    token.destroy();
    activation.destroy();
    let _ = connection.flush();
    asker.token
}
