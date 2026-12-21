// SPDX-License-Identifier: GPL-3.0-or-later

//! The quick settings toggles that are a single on/off value: dark style,
//! night light and do not disturb. Their backends live with what they act on.

use serde::Deserialize;

use crate::model::Model;

/// What applications are asked to prefer (`org.gnome.desktop.interface
/// color-scheme`). The Dark Style toggle switches between the first two.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColorScheme {
    #[default]
    Default,
    PreferDark,
    PreferLight,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct State {
    /// Without it the toggle is hidden.
    pub available: bool,
    pub on: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    State(State),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Set(bool),
}

impl Model for State {
    type Event = Event;
    type Command = Command;

    fn apply(&mut self, event: Event) {
        match event {
            Event::State(state) => *self = state,
        }
    }

    fn predict(&mut self, command: &Command) {
        match command {
            Command::Set(on) => {
                if self.available {
                    self.on = *on;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_available_setting_changes() {
        let mut state = State::default();
        state.predict(&Command::Set(true));
        assert!(!state.on);
        state.apply(Event::State(State {
            available: true,
            on: false,
        }));
        state.predict(&Command::Set(true));
        assert!(state.on);
    }
}
