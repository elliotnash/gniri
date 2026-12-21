// SPDX-License-Identifier: GPL-3.0-or-later

//! What gniri hears from niri and asks of it.

use gniri_core::Store;
use gniri_services::niri;
use gtk::glib;

use super::Services;

impl Services {
    /// Gives a window the keyboard focus, on whatever workspace it is.
    pub fn focus_window(&self, id: u64) {
        self.commands
            .push("niri", &format_args!("FocusWindow({id})"));
        if let Some(client) = &self.niri_client
            && let Err(error) = client.focus_window(id)
        {
            eprintln!("gniri: cannot focus a window: {error}");
        }
    }

    /// Shows a workspace, on whatever output it is.
    pub fn focus_workspace(&self, id: u64) {
        self.commands
            .push("niri", &format_args!("FocusWorkspace({id})"));
        if let Some(client) = &self.niri_client
            && let Err(error) = client.focus_workspace(id)
        {
            eprintln!("gniri: cannot switch workspace: {error}");
        }
    }

    /// Marks a window as wanting the user in niri, or no longer.
    pub fn set_window_urgent(&self, id: u64, urgent: bool) {
        let action = if urgent {
            niri_ipc::Action::SetWindowUrgent { id }
        } else {
            niri_ipc::Action::UnsetWindowUrgent { id }
        };
        self.commands.push("niri", &action);
        self.niri_action(action);
    }

    /// Asks a window to close, as its own close button would.
    pub fn close_window(&self, id: u64) {
        self.commands
            .push("niri", &format_args!("CloseWindow({id})"));
        self.niri_action(niri_ipc::Action::CloseWindow { id: Some(id) });
    }

    /// Closes niri's overview, and with it everything gniri shows on it.
    pub fn close_overview(&self) {
        self.niri_action(niri_ipc::Action::CloseOverview {});
    }

    /// Sends an action to niri, reporting a failure on stderr.
    pub fn niri_action(&self, action: niri_ipc::Action) {
        if let Some(client) = &self.niri_client
            && let Err(error) = client.action(action)
        {
            eprintln!("gniri: niri refused an action: {error}");
        }
    }

    /// An action that would end or blank a test's own session: under a
    /// fixture it is only logged.
    fn drastic_niri_action(&self, action: niri_ipc::Action) {
        self.commands.push("niri", &action);
        if !self.sandboxed {
            self.niri_action(action);
        }
    }

    /// Ends the session: niri quits, and with it everything it started.
    pub fn log_out(&self) {
        self.drastic_niri_action(niri_ipc::Action::Quit {
            skip_confirmation: true,
        });
    }

    /// Turns every screen off until the next input.
    pub fn power_off_monitors(&self) {
        self.drastic_niri_action(niri_ipc::Action::PowerOffMonitors {});
    }

    /// Turns the screens back on.
    pub fn power_on_monitors(&self) {
        self.drastic_niri_action(niri_ipc::Action::PowerOnMonitors {});
    }
}

pub(super) fn follow_niri(
    store: Store<niri::State>,
    messages: async_channel::Receiver<niri::Message>,
    others: Vec<niri::OtherScreen>,
    lost: impl FnOnce() + 'static,
) {
    glib::spawn_future_local(async move {
        let mut tracker = niri::Tracker::default();
        while let Ok(first) = messages.recv().await {
            // One change in niri is often several events.
            let queued = std::iter::from_fn(|| messages.try_recv().ok());
            let mut disconnected = None;
            for message in std::iter::once(first).chain(queued) {
                match message {
                    niri::Message::Event(event) => tracker.apply(event),
                    niri::Message::Disconnected(reason) => disconnected = Some(reason),
                }
            }
            let mut state = tracker.state();
            niri::OtherScreen::add(&others, &mut state);
            state.connected = disconnected.is_none();
            store.set(state);
            if let Some(reason) = disconnected {
                eprintln!("gniri: lost the niri event stream: {reason}");
                lost();
                break;
            }
        }
    });
}
