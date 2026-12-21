// SPDX-License-Identifier: GPL-3.0-or-later

//! How long the user has been away, as the compositor says
//! (`ext-idle-notify`), and what follows from it: the screen dims, then turns
//! off, and the session locks.

pub mod backend;

use std::time::Duration;

use serde::Deserialize;

use crate::model::Model;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Timer {
    Dim,
    Blank,
    Lock,
    /// The screens turn off while the lock screen shows.
    BlankLocked,
}

impl Timer {
    /// Counts only input: nobody watches a locked screen, whatever a
    /// program asks for.
    pub fn ignores_inhibitors(self) -> bool {
        matches!(self, Self::BlankLocked)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct State {
    pub available: bool,
    /// The timers the idle time has passed, in order. Empty while the user
    /// is there.
    pub passed: Vec<Timer>,
}

impl State {
    pub fn has_passed(&self, timer: Timer) -> bool {
        self.passed.contains(&timer)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Available(bool),
    /// No input for as long as this timer is.
    Idle(Timer),
    /// Input again, after this timer had passed.
    Resumed(Timer),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// From [`timers`].
    SetTimers(Vec<(Timer, Duration)>),
}

impl Model for State {
    type Event = Event;
    type Command = Command;

    fn apply(&mut self, event: Event) {
        match event {
            Event::Available(available) => {
                self.available = available;
                // New timers count from nothing, and the old ones that
                // passed will never say that they resumed.
                self.passed.clear();
            }
            Event::Idle(timer) => {
                if !self.has_passed(timer) {
                    self.passed.push(timer);
                    self.passed.sort_unstable();
                }
            }
            Event::Resumed(timer) => self.passed.retain(|passed| *passed != timer),
        }
    }

    fn predict(&mut self, command: &Command) {
        match command {
            // The new timers start counting now, and whoever changed the
            // settings is there.
            Command::SetTimers(_) => self.passed.clear(),
        }
    }
}

/// The config file's `[idle]` and `[lock]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Idle time after which the screens turn off. `None` for never.
    pub blank_after: Option<Duration>,
    /// Dim the screen for the last part of that time.
    pub dim: bool,
    pub lock: bool,
    /// After the screens turned off.
    pub lock_delay: Duration,
}

/// After the last input, while the screen is locked.
pub const BLANK_LOCKED_AFTER: Duration = Duration::from_secs(15);
/// Of the time until the screens turn off.
const DIM_SHARE: (u32, u32) = (4, 5);
/// With a shorter delay the screen is not dimmed first.
const MINIMUM_DIM_DELAY: Duration = Duration::from_secs(10);
/// When the session goes idle the screens fade to black for this long before
/// they turn off, and the session locks no sooner.
pub const FADE_TIME: Duration = Duration::from_secs(10);
/// The `idle-brightness` setting's default: the share of full brightness
/// a dimmed screen has. A screen that is darker already is left alone.
pub const DIM_BRIGHTNESS: f64 = 0.3;

/// The timers to ask the compositor for, as gnome-settings-daemon has them.
pub fn timers(settings: &Settings) -> Vec<(Timer, Duration)> {
    let mut timers = vec![(Timer::BlankLocked, BLANK_LOCKED_AFTER)];
    let Some(blank_after) = settings.blank_after else {
        return timers;
    };
    let dim_after = blank_after * DIM_SHARE.0 / DIM_SHARE.1;
    if settings.dim && dim_after >= MINIMUM_DIM_DELAY {
        timers.push((Timer::Dim, dim_after));
    }
    timers.push((Timer::Blank, blank_after));
    if settings.lock {
        timers.push((
            Timer::Lock,
            blank_after + settings.lock_delay.max(FADE_TIME),
        ));
    }
    timers.sort_by_key(|(timer, after)| (*after, *timer));
    timers
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(blank_after: u64) -> Settings {
        Settings {
            blank_after: Some(Duration::from_secs(blank_after)),
            dim: true,
            lock: true,
            lock_delay: Duration::ZERO,
        }
    }

    fn seconds(timers: &[(Timer, Duration)]) -> Vec<(Timer, u64)> {
        timers
            .iter()
            .map(|(timer, after)| (*timer, after.as_secs()))
            .collect()
    }

    #[test]
    fn gnome_defaults_dim_at_four_minutes_and_fade_out_and_lock_after_five() {
        assert_eq!(
            seconds(&timers(&settings(300))),
            [
                (Timer::BlankLocked, 15),
                (Timer::Dim, 240),
                (Timer::Blank, 300),
                (Timer::Lock, 310),
            ]
        );
    }

    #[test]
    fn settings_change_the_chain() {
        let delayed = Settings {
            lock_delay: Duration::from_secs(30),
            ..settings(60)
        };
        assert_eq!(
            seconds(&timers(&delayed)),
            [
                (Timer::BlankLocked, 15),
                (Timer::Dim, 48),
                (Timer::Blank, 60),
                (Timer::Lock, 90),
            ]
        );

        // Too short to dim first.
        assert_eq!(
            seconds(&timers(&settings(10))),
            [
                (Timer::Blank, 10),
                (Timer::BlankLocked, 15),
                (Timer::Lock, 20),
            ]
        );

        let plain = Settings {
            dim: false,
            lock: false,
            ..settings(300)
        };
        assert_eq!(
            seconds(&timers(&plain)),
            [(Timer::BlankLocked, 15), (Timer::Blank, 300)]
        );

        // Never blanking still blanks a locked screen.
        let never = Settings {
            blank_after: None,
            ..settings(0)
        };
        assert_eq!(seconds(&timers(&never)), [(Timer::BlankLocked, 15)]);
    }

    #[test]
    fn only_a_locked_screen_turns_off_whatever_holds_idleness_off() {
        let held = [Timer::Dim, Timer::Blank, Timer::Lock];
        assert!(held.iter().all(|timer| !timer.ignores_inhibitors()));
        assert!(Timer::BlankLocked.ignores_inhibitors());
    }

    #[test]
    fn timers_pass_and_come_back() {
        let mut state = State::default();
        state.apply(Event::Available(true));
        state.apply(Event::Idle(Timer::Blank));
        state.apply(Event::Idle(Timer::Dim));
        state.apply(Event::Idle(Timer::Dim));
        assert_eq!(state.passed, [Timer::Dim, Timer::Blank]);
        assert!(state.has_passed(Timer::Dim));
        state.apply(Event::Resumed(Timer::Dim));
        assert_eq!(state.passed, [Timer::Blank]);
        state.apply(Event::Available(false));
        assert_eq!(state, State::default());
    }

    #[test]
    fn new_timers_start_from_nothing_passed() {
        let mut state = State::default();
        state.apply(Event::Available(true));
        state.apply(Event::Idle(Timer::Dim));
        state.predict(&Command::SetTimers(timers(&settings(60))));
        assert!(state.available);
        assert!(state.passed.is_empty());
        // An old timer passed just before the new ones replaced it.
        state.apply(Event::Idle(Timer::Dim));
        state.apply(Event::Available(true));
        assert!(state.passed.is_empty());
    }
}
