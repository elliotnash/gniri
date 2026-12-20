// SPDX-License-Identifier: GPL-3.0-or-later

//! Screen brightness.
//!
//! [`backend`] reads the kernel's backlight device and sets it through
//! logind, which needs no special permissions.

pub mod backend;

use serde::Deserialize;

use crate::model::Model;

/// One press of a brightness key moves the level a twentieth, but at least
/// one of the backlight's own steps, as in gnome-settings-daemon.
const STEPS: u32 = 20;

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct State {
    /// 0.0 to 1.0, or `None` when the screen's backlight cannot be set
    /// (a desktop monitor): GNOME hides the slider then.
    pub level: Option<f64>,
    /// The backlight's highest raw value. 0 when not known, as in a scene.
    #[serde(skip)]
    pub max: u32,
}

/// What the backend reports.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Level { level: Option<f64>, max: u32 },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Set(f64),
    /// Read the level again: something other than gniri may have changed it.
    Refresh,
}

impl State {
    /// The command a brightness key sends, or `None` without a backlight.
    pub fn step(&self, steps: i32) -> Option<Command> {
        let level = self.level?;
        let level = if self.max == 0 {
            level + f64::from(steps) / f64::from(STEPS)
        } else {
            let max = f64::from(self.max);
            let step = f64::from((self.max / STEPS).max(1));
            ((level * max).round() + f64::from(steps) * step) / max
        };
        Some(Command::Set(level.clamp(0.0, 1.0)))
    }
}

impl Model for State {
    type Event = Event;
    type Command = Command;

    fn apply(&mut self, event: Event) {
        match event {
            Event::Level { level, max } => {
                self.level = level;
                self.max = max;
            }
        }
    }

    fn predict(&mut self, command: &Command) {
        match command {
            Command::Set(level) => {
                if self.level.is_some() {
                    self.level = Some(level.clamp(0.0, 1.0));
                }
            }
            Command::Refresh => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_step_by_a_twentieth_and_stop_at_the_ends() {
        let mut state = State {
            level: Some(0.98),
            ..State::default()
        };
        assert_eq!(state.step(1), Some(Command::Set(1.0)));
        state.predict(&Command::Set(0.02));
        assert_eq!(state.step(-1), Some(Command::Set(0.0)));
        state.predict(&Command::Set(7.0));
        assert_eq!(state.level, Some(1.0));

        let mut none = State::default();
        assert_eq!(none.step(1), None);
        none.predict(&Command::Set(0.5));
        assert_eq!(none.level, None);
    }

    #[test]
    fn keys_move_a_backlight_with_few_levels() {
        let at = |raw: u32, max| State {
            level: Some(f64::from(raw) / f64::from(max)),
            max,
        };
        assert_eq!(at(3, 7).step(1), Some(Command::Set(4.0 / 7.0)));
        assert_eq!(at(3, 7).step(-1), Some(Command::Set(2.0 / 7.0)));
        assert_eq!(at(3, 10).step(1), Some(Command::Set(0.4)));
        assert_eq!(at(500, 1000).step(1), Some(Command::Set(0.55)));
        assert_eq!(at(7, 7).step(1), Some(Command::Set(1.0)));
    }
}
