// SPDX-License-Identifier: GPL-3.0-or-later

use std::fmt::Debug;

/// A service's state. Events are what its backend reports, commands what the
/// shell asks of it.
pub trait Model: Clone + PartialEq + 'static {
    type Event: Debug + Send + 'static;
    type Command: Clone + Debug + Send + 'static;

    fn apply(&mut self, event: Self::Event);

    /// Changes the state the way `command` is expected to change the system,
    /// so that the shell responds at once, until the backend's next event. In
    /// a scene this is the whole backend.
    fn predict(&mut self, command: &Self::Command);
}

/// The two ends the shell holds of a running backend.
pub struct Link<M: Model> {
    pub events: async_channel::Receiver<M::Event>,
    pub commands: async_channel::Sender<M::Command>,
}

impl<M: Model> Link<M> {
    /// A link and the ends the backend holds.
    pub fn new() -> (
        Self,
        async_channel::Sender<M::Event>,
        async_channel::Receiver<M::Command>,
    ) {
        let (event_sender, events) = async_channel::unbounded();
        let (commands, command_receiver) = async_channel::unbounded();
        (Self { events, commands }, event_sender, command_receiver)
    }
}
