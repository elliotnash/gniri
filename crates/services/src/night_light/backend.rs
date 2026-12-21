// SPDX-License-Identifier: GPL-3.0-or-later

//! Night light through `wlr-gamma-control`, on a Wayland connection of its
//! own.
//!
//! Two threads share the connection. One reads the compositor's events:
//! outputs coming and going, the size of each output's gamma table, and a
//! control failing (another client owns the output's gamma, or the
//! compositor cannot set it, as when niri runs nested in a window). The
//! other waits for commands. Either may send a table, so what they share is
//! behind a lock.
//!
//! The compositor puts an output's own table back when the control that
//! changed it is destroyed, which is what happens when gniri exits.

use std::io::{Seek, Write};
use std::os::fd::AsFd;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_channel::Sender;
use futures_lite::future::block_on;
use wayland_client::protocol::{wl_output::WlOutput, wl_registry};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols_wlr::gamma_control::v1::client::{
    zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1,
    zwlr_gamma_control_v1::{self, ZwlrGammaControlV1},
};

use super::{gamma_table, white_point};
use crate::model::Link;
use crate::toggles::{Command, Event, State};
use crate::{bus, thread, wayland};

/// How often the outputs whose control failed are asked for again: the
/// program that had their gamma may have let go of it.
const RETRY: Duration = Duration::from_secs(60);

struct Output {
    /// The registry's name for it.
    name: u32,
    output: WlOutput,
    control: Option<ZwlrGammaControlV1>,
    /// Entries per channel in its gamma table, once the compositor said.
    size: Option<u32>,
}

struct Shared {
    on: bool,
    white: [f64; 3],
    manager: Option<ZwlrGammaControlManagerV1>,
    outputs: Vec<Output>,
    events: Sender<Event>,
}

impl Shared {
    /// Asks for the gamma control of every output that has none.
    fn take_controls(&mut self, queue: &QueueHandle<Client>) {
        let Some(manager) = &self.manager else {
            return;
        };
        for output in &mut self.outputs {
            if output.control.is_none() {
                output.control =
                    Some(manager.get_gamma_control(&output.output, queue, output.name));
            }
        }
    }

    /// Sends `output`'s table for the current setting.
    fn apply(&self, output: &Output) {
        let (Some(control), Some(size)) = (&output.control, output.size) else {
            return;
        };
        let white = if self.on { self.white } else { [1.0; 3] };
        match table_file(&gamma_table(size as usize, white)) {
            Ok(file) => control.set_gamma(file.as_fd()),
            Err(error) => eprintln!("gniri: night light: cannot write a gamma table: {error}"),
        }
    }

    fn report(&self) {
        let available = self
            .outputs
            .iter()
            .any(|output| output.control.is_some() && output.size.is_some());
        let _ = self.events.try_send(Event::State(State {
            available,
            on: self.on && available,
        }));
    }
}

/// The table as the protocol wants it: a file descriptor to read it from.
fn table_file(table: &[u16]) -> std::io::Result<std::fs::File> {
    let mut file = wayland::unnamed_file()?;
    let bytes: Vec<u8> = table.iter().flat_map(|entry| entry.to_ne_bytes()).collect();
    file.write_all(&bytes)?;
    file.rewind()?;
    Ok(file)
}

/// What the event thread dispatches into.
struct Client {
    shared: Arc<Mutex<Shared>>,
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
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "wl_output" => {
                    let output = registry.bind::<WlOutput, _, _>(name, version.min(4), queue, ());
                    let mut shared = client.shared.lock().expect("no thread panics holding it");
                    shared.outputs.push(Output {
                        name,
                        output,
                        control: None,
                        size: None,
                    });
                    shared.take_controls(queue);
                }
                "zwlr_gamma_control_manager_v1" => {
                    let mut shared = client.shared.lock().expect("no thread panics holding it");
                    shared.manager = Some(registry.bind(name, 1, queue, ()));
                    shared.take_controls(queue);
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                let mut shared = client.shared.lock().expect("no thread panics holding it");
                if let Some(index) = shared.outputs.iter().position(|output| output.name == name) {
                    let output = shared.outputs.remove(index);
                    if let Some(control) = output.control {
                        control.destroy();
                    }
                    shared.report();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrGammaControlV1, u32> for Client {
    fn event(
        client: &mut Self,
        control: &ZwlrGammaControlV1,
        event: zwlr_gamma_control_v1::Event,
        name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut shared = client.shared.lock().expect("no thread panics holding it");
        let Some(index) = shared
            .outputs
            .iter()
            .position(|output| output.name == *name)
        else {
            return;
        };
        match event {
            zwlr_gamma_control_v1::Event::GammaSize { size } => {
                shared.outputs[index].size = Some(size);
                // An output that appears while night light is on gets it too.
                if shared.on {
                    shared.apply(&shared.outputs[index]);
                }
            }
            zwlr_gamma_control_v1::Event::Failed => {
                control.destroy();
                shared.outputs[index].control = None;
                shared.outputs[index].size = None;
            }
            _ => {}
        }
        shared.report();
    }
}

delegate_noop!(Client: ignore WlOutput);
delegate_noop!(Client: ignore ZwlrGammaControlManagerV1);

/// Changes the colour temperature while the backend runs: the setting is
/// in the config file, which can change.
#[derive(Clone, Default)]
pub struct Tuner {
    /// Absent where there is no compositor to tell.
    target: Option<(Arc<Mutex<Shared>>, Connection)>,
}

impl Tuner {
    /// Sets the colour temperature, in kelvin, the screen has while night
    /// light is on, and shows it at once if it is.
    pub fn set_temperature(&self, temperature: u32) {
        let Some((shared, connection)) = &self.target else {
            return;
        };
        let mut shared = shared.lock().expect("no thread panics holding it");
        shared.white = white_point(temperature);
        if shared.on {
            for output in &shared.outputs {
                shared.apply(output);
            }
        }
        drop(shared);
        let _ = connection.flush();
    }
}

/// Starts the backend. `temperature` is the colour temperature, in kelvin,
/// the screen has while night light is on; the [`Tuner`] changes it later.
///
/// Without a Wayland display, or on a compositor without gamma control,
/// the state stays "not available" and the shell hides the toggle.
pub fn spawn(temperature: u32) -> (Link<State>, Tuner) {
    let (link, events, commands) = Link::<State>::new();
    let Some(connection) = wayland::connect("night light") else {
        return (link, Tuner::default());
    };
    let shared = Arc::new(Mutex::new(Shared {
        on: false,
        white: white_point(temperature),
        manager: None,
        outputs: Vec::new(),
        events,
    }));
    let tuner = Tuner {
        target: Some((Arc::clone(&shared), connection.clone())),
    };

    let queue = connection.new_event_queue();
    let handle = queue.handle();
    connection.display().get_registry(&handle, ());
    let client = Client {
        shared: Arc::clone(&shared),
    };
    if !wayland::dispatch("night-light", queue, client) {
        return (link, Tuner::default());
    }

    thread::spawn("night-light-commands", move || {
        loop {
            let command = block_on(bus::within(RETRY, commands.recv()));
            let mut shared = shared.lock().expect("no thread panics holding it");
            match command {
                Some(Ok(Command::Set(on))) => {
                    shared.on = on;
                    for output in &shared.outputs {
                        shared.apply(output);
                    }
                    shared.report();
                }
                Some(Err(_)) => break,
                None => shared.take_controls(&handle),
            }
            drop(shared);
            if connection.flush().is_err() {
                break;
            }
        }
    });
    (link, tuner)
}
