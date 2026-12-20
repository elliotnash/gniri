// SPDX-License-Identifier: GPL-3.0-or-later

//! A pointer of the harness's own in the nested session, for what `wlrctl`
//! cannot do: hold a button down while the pointer moves, as a drag does,
//! and go to a place on the output rather than by an offset.
//!
//! It is a client of the nested compositor's `wlr-virtual-pointer`, the
//! protocol `wlrctl` uses too.

use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

/// linux/input-event-codes.h `BTN_LEFT` and `BTN_RIGHT`.
const BUTTON_LEFT: u32 = 0x110;
const BUTTON_RIGHT: u32 = 0x111;
const BUTTON_MIDDLE: u32 = 0x112;

#[derive(Default)]
struct Globals {
    manager: Option<ZwlrVirtualPointerManagerV1>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Globals {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
            && interface == "zwlr_virtual_pointer_manager_v1"
        {
            state.manager = Some(registry.bind(name, version.min(2), queue, ()));
        }
    }
}

delegate_noop!(Globals: ignore ZwlrVirtualPointerManagerV1);
delegate_noop!(Globals: ignore ZwlrVirtualPointerV1);

/// A pointer on an output of `size` logical pixels.
pub struct Pointer {
    connection: Connection,
    pointer: ZwlrVirtualPointerV1,
    size: (u32, u32),
    started: Instant,
    at: (f64, f64),
}

impl Pointer {
    /// Connects to the compositor that listens on the Wayland socket
    /// `socket`, whose one output is `size` large.
    pub fn connect(socket: &Path, size: (u32, u32)) -> Result<Self> {
        let stream = UnixStream::connect(socket)
            .with_context(|| format!("connecting to {}", socket.display()))?;
        let connection = Connection::from_socket(stream)?;
        let mut queue = connection.new_event_queue();
        let handle = queue.handle();
        connection.display().get_registry(&handle, ());
        let mut globals = Globals::default();
        queue.roundtrip(&mut globals)?;
        let manager = globals
            .manager
            .clone()
            .ok_or_else(|| anyhow!("the compositor offers no virtual pointer"))?;
        let pointer = manager.create_virtual_pointer(None, &handle, ());
        queue.roundtrip(&mut globals)?;
        Ok(Self {
            connection,
            pointer,
            size,
            started: Instant::now(),
            at: (0.0, 0.0),
        })
    }

    fn time(&self) -> u32 {
        self.started.elapsed().as_millis() as u32
    }

    fn flush(&self) -> Result<()> {
        self.pointer.frame();
        self.connection.flush().context("talking to the compositor")
    }

    /// Puts the pointer at `(x, y)`, in logical pixels of the output.
    pub fn move_to(&mut self, (x, y): (f64, f64)) -> Result<()> {
        let (width, height) = self.size;
        let clamp =
            |value: f64, extent: u32| value.round().clamp(0.0, f64::from(extent - 1)) as u32;
        self.pointer.motion_absolute(
            self.time(),
            clamp(x, width),
            clamp(y, height),
            width,
            height,
        );
        self.at = (x, y);
        self.flush()
    }

    pub fn press(&self) -> Result<()> {
        self.pointer.button(
            self.time(),
            BUTTON_LEFT,
            wayland_client::protocol::wl_pointer::ButtonState::Pressed,
        );
        self.flush()
    }

    pub fn release(&self) -> Result<()> {
        self.pointer.button(
            self.time(),
            BUTTON_LEFT,
            wayland_client::protocol::wl_pointer::ButtonState::Released,
        );
        self.flush()
    }

    /// Scrolls by `amount` logical pixels, as fingers on a touchpad do.
    pub fn scroll(&self, amount: f64) -> Result<()> {
        use wayland_client::protocol::wl_pointer::{Axis, AxisSource};
        self.pointer.axis_source(AxisSource::Finger);
        self.pointer.axis(self.time(), Axis::VerticalScroll, amount);
        self.flush()
    }

    fn click_button(&mut self, button: u32, spot: (f64, f64)) -> Result<()> {
        self.move_to(spot)?;
        std::thread::sleep(Duration::from_millis(60));
        let state = |state| {
            self.pointer.button(self.time(), button, state);
            self.flush()
        };
        state(wayland_client::protocol::wl_pointer::ButtonState::Pressed)?;
        std::thread::sleep(Duration::from_millis(30));
        state(wayland_client::protocol::wl_pointer::ButtonState::Released)
    }

    /// Goes to `spot` and clicks there.
    pub fn click(&mut self, spot: (f64, f64)) -> Result<()> {
        self.click_button(BUTTON_LEFT, spot)
    }

    /// Goes to `spot` and clicks there with the secondary button.
    pub fn right_click(&mut self, spot: (f64, f64)) -> Result<()> {
        self.click_button(BUTTON_RIGHT, spot)
    }

    /// Goes to `spot` and clicks there with the middle button.
    pub fn middle_click(&mut self, spot: (f64, f64)) -> Result<()> {
        self.click_button(BUTTON_MIDDLE, spot)
    }

    /// Moves to `to` in small steps, as a hand would, a few milliseconds
    /// apart.
    pub fn glide_to(&mut self, to: (f64, f64)) -> Result<()> {
        let from = self.at;
        let distance = ((to.0 - from.0).powi(2) + (to.1 - from.1).powi(2)).sqrt();
        let steps = (distance / 12.0).ceil().max(1.0) as u32;
        for step in 1..=steps {
            let progress = f64::from(step) / f64::from(steps);
            self.move_to((
                from.0 + (to.0 - from.0) * progress,
                from.1 + (to.1 - from.1) * progress,
            ))?;
            std::thread::sleep(Duration::from_millis(8));
        }
        Ok(())
    }

    /// Presses at `from`, moves to `to`, rests there for `rest`, and lets
    /// go.
    pub fn drag(&mut self, from: (f64, f64), to: (f64, f64), rest: Duration) -> Result<()> {
        self.move_to(from)?;
        std::thread::sleep(Duration::from_millis(50));
        self.press()?;
        std::thread::sleep(Duration::from_millis(50));
        self.glide_to(to)?;
        std::thread::sleep(rest);
        self.release()
    }
}

impl Drop for Pointer {
    fn drop(&mut self) {
        self.pointer.destroy();
        let _ = self.connection.flush();
    }
}
