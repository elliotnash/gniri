// SPDX-License-Identifier: GPL-3.0-or-later

//! Suspending, restarting, powering off and locking, through logind. The
//! backend answers logind's `Lock` signal by starting the screen [`locker`],
//! and holds sleep back until it has covered the screen.

pub mod backend;
pub mod locker;

use serde::Deserialize;

use crate::model::Model;

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct State {
    pub can_suspend: bool,
    pub can_restart: bool,
    pub can_power_off: bool,
    /// The screen locker has the screen.
    pub locked: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Abilities {
        suspend: bool,
        restart: bool,
        power_off: bool,
    },
    Locked(bool),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Suspend,
    Restart,
    PowerOff,
    /// Asks logind to lock this session. The backend hears logind's `Lock`
    /// signal like any other screen locker would and starts the locker.
    Lock,
    SetLockOnSuspend(bool),
}

impl Model for State {
    type Event = Event;
    type Command = Command;

    fn apply(&mut self, event: Event) {
        match event {
            Event::Abilities {
                suspend,
                restart,
                power_off,
            } => {
                self.can_suspend = suspend;
                self.can_restart = restart;
                self.can_power_off = power_off;
            }
            Event::Locked(locked) => self.locked = locked,
        }
    }

    /// No command changes anything the shell shows: `locked` only turns
    /// true once the locker says the screen is covered.
    fn predict(&mut self, _command: &Command) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_fold_in_and_commands_predict_nothing() {
        let mut state = State::default();
        state.apply(Event::Abilities {
            suspend: true,
            restart: false,
            power_off: true,
        });
        state.apply(Event::Locked(true));
        assert_eq!(
            state,
            State {
                can_suspend: true,
                can_restart: false,
                can_power_off: true,
                locked: true,
            }
        );
        let before = state.clone();
        state.predict(&Command::Lock);
        state.predict(&Command::PowerOff);
        assert_eq!(state, before);
    }
}
