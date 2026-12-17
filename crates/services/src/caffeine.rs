// SPDX-License-Identifier: GPL-3.0-or-later

//! Caffeine: keeping the screen awake for as long as the user wants, or for
//! a set time. After the GNOME extension of that name
//! (<https://github.com/eonpatapon/gnome-shell-extension-caffeine>).
//!
//! niri counts the idle time, and stops while a program asks it to; the
//! backend is such a program. While niri holds the idle time still the
//! screen neither dims, turns off nor locks by itself ([`crate::idle`]).
//!
//! There are two reasons to stay awake: the user said so ([`State::on`]),
//! or a window covers a whole screen ([`State::fullscreen`]). Neither counts
//! behind the lock screen ([`State::locked`]). The backend knows nothing of
//! time, windows or locks: the shell tells it when a timer has run out, when
//! a window covers a screen and when the session is locked.

pub mod backend;

use serde::{Deserialize, Serialize};

use crate::model::Model;

/// A set time to stay awake for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Timer {
    /// How long it was set to, in seconds: which of the menu's it is.
    pub length: u32,
    /// When it runs out, in seconds since the epoch. The time the machine
    /// sleeps counts.
    pub ends: i64,
}

impl Timer {
    pub fn starting(now: i64, length: u32) -> Self {
        Self {
            length,
            ends: now + i64::from(length),
        }
    }

    /// The seconds left at `now`; `None` once it has run out.
    pub fn left(&self, now: i64) -> Option<u32> {
        u32::try_from(self.ends - now).ok().filter(|left| *left > 0)
    }
}

/// That the user switched it on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct On {
    /// `None` until it is switched off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timer: Option<Timer>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct State {
    /// There is something that can be asked to hold the idle time still.
    pub available: bool,
    /// The user switched it on.
    pub on: Option<On>,
    /// A window covers a whole screen.
    pub fullscreen: bool,
    /// The user switched it off while one did: that is no reason to stay
    /// awake until no window does (the extension's `_ignoredReasons`).
    pub fullscreen_ignored: bool,
    /// The lock screen shows.
    pub locked: bool,
}

impl State {
    /// Whether the screen is to stay awake while it is not locked: what the
    /// toggle shows.
    pub fn active(&self) -> bool {
        self.on.is_some() || (self.fullscreen && !self.fullscreen_ignored)
    }

    /// Whether the idle time is to be held still now.
    pub fn inhibits(&self) -> bool {
        self.active() && !self.locked
    }

    /// The timer that is running.
    pub fn timer(&self) -> Option<Timer> {
        self.on.and_then(|on| on.timer)
    }

    /// What a click on the toggle does: off, whatever keeps the screen
    /// awake, or on until it is switched off.
    pub fn toggled(&self) -> Command {
        Command::Switch((!self.active()).then(On::default))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Available(bool),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// The user switches it on, or off with `None`.
    Switch(Option<On>),
    /// The timer has run out.
    TimerEnded,
    /// A window covers a whole screen, or none does any more.
    Fullscreen(bool),
    /// The session was locked or unlocked.
    Locked(bool),
}

impl Model for State {
    type Event = Event;
    type Command = Command;

    fn apply(&mut self, event: Event) {
        match event {
            Event::Available(available) => self.available = available,
        }
    }

    fn predict(&mut self, command: &Command) {
        match command {
            Command::Switch(on) => {
                self.on = *on;
                // On, it stays awake for that; switched off again, the
                // window is to be ignored again.
                self.fullscreen_ignored = on.is_none() && self.fullscreen;
            }
            // A window that covers the screen still keeps it awake.
            Command::TimerEnded => {
                if self.timer().is_some() {
                    self.on = None;
                }
            }
            Command::Fullscreen(fullscreen) => {
                self.fullscreen = *fullscreen;
                self.fullscreen_ignored &= *fullscreen;
            }
            Command::Locked(locked) => self.locked = *locked,
        }
    }
}

/// A length of time in words, such as "1 hour 30 minutes", to the minute.
pub fn length_label(seconds: u32) -> String {
    let some = |count: u32, one: &str, many: &str| {
        (count > 0).then(|| format!("{count} {}", if count == 1 { one } else { many }))
    };
    let (hours, minutes) = (seconds / 3600, seconds % 3600 / 60);
    [
        some(hours, "hour", "hours"),
        some(minutes, "minute", "minutes"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" ")
}

/// What is left of a timer: "14:32", or "01:14:32" from an hour up
/// (`_printTimer`).
pub fn left_label(seconds: u32) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds % 3600 / 60, seconds % 60);
    if hours > 0 {
        format!("{hours:02}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

/// The icon of the timer at `index` of the menu's `count`: the longer, the
/// fuller.
pub fn timer_icon_name(index: usize, count: usize) -> &'static str {
    if index == 0 {
        "caffeine-short-timer-symbolic"
    } else if index + 1 == count {
        "caffeine-long-timer-symbolic"
    } else {
        "caffeine-medium-timer-symbolic"
    }
}

/// A cup, full while it keeps the screen awake.
pub fn icon_name(active: bool) -> &'static str {
    if active {
        "my-caffeine-on-symbolic"
    } else {
        "my-caffeine-off-symbolic"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(commands: &[Command]) -> State {
        let mut state = State::default();
        for command in commands {
            state.predict(command);
        }
        state
    }

    const TIMER: Timer = Timer {
        length: 900,
        ends: 1900,
    };
    const TIMED: Command = Command::Switch(Some(On { timer: Some(TIMER) }));
    const ON: Command = Command::Switch(Some(On { timer: None }));
    const OFF: Command = Command::Switch(None);

    #[test]
    fn a_click_turns_it_on_for_good_and_off_again() {
        let off = State::default();
        assert!(!off.active());
        assert_eq!(off.toggled(), ON);
        assert_eq!(after(&[ON]).timer(), None);
        assert_eq!(after(&[ON]).toggled(), OFF);
        assert_eq!(after(&[TIMED]).toggled(), OFF);
        assert!(!after(&[TIMED, OFF]).active());
        // Not a timer left over from the last time.
        assert_eq!(after(&[TIMED, OFF]).toggled(), ON);
    }

    #[test]
    fn a_timer_runs_out() {
        assert_eq!(Timer::starting(1000, 900), TIMER);
        assert_eq!(TIMER.left(1000), Some(900));
        assert_eq!(TIMER.left(1899), Some(1));
        assert_eq!(TIMER.left(1900), None);
        assert_eq!(TIMER.left(90_000), None);
        assert_eq!(after(&[TIMED]).timer(), Some(TIMER));
        assert!(!after(&[TIMED, Command::TimerEnded]).active());
        // One that was replaced by "on" in the meantime ends nothing.
        assert!(after(&[TIMED, ON, Command::TimerEnded]).active());
    }

    #[test]
    fn a_fullscreen_window_keeps_awake_until_it_is_switched_off() {
        const COVERED: Command = Command::Fullscreen(true);
        const UNCOVERED: Command = Command::Fullscreen(false);
        let covered = after(&[COVERED]);
        assert!(covered.active() && covered.on.is_none());
        assert_eq!(covered.toggled(), OFF);

        let ignored = after(&[COVERED, OFF]);
        assert!(!ignored.active());
        assert_eq!(ignored.toggled(), ON);
        // The same window again changes nothing; the next one counts.
        assert!(!after(&[COVERED, OFF, COVERED]).active());
        assert!(after(&[COVERED, OFF, UNCOVERED, COVERED]).active());
        // Switched on and off over the window: still off.
        assert!(!after(&[COVERED, OFF, ON, OFF]).active());

        // A timer that runs out, or a window that goes, leaves the other
        // reason.
        assert!(after(&[COVERED, TIMED, Command::TimerEnded]).active());
        assert!(after(&[COVERED, ON, UNCOVERED]).active());
        assert!(!after(&[COVERED, UNCOVERED]).active());
    }

    #[test]
    fn it_holds_nothing_behind_the_lock_screen_and_goes_on_after() {
        const LOCKED: Command = Command::Locked(true);
        const UNLOCKED: Command = Command::Locked(false);
        for reason in [ON, TIMED, Command::Fullscreen(true)] {
            assert!(after(std::slice::from_ref(&reason)).inhibits());
            let locked = after(&[reason.clone(), LOCKED]);
            assert!(locked.active() && !locked.inhibits());
            assert!(after(&[reason, LOCKED, UNLOCKED]).inhibits());
        }
        assert!(!after(&[TIMED, LOCKED, Command::TimerEnded, UNLOCKED]).inhibits());
        assert!(!after(&[LOCKED, ON]).inhibits());
        assert!(!after(&[LOCKED, UNLOCKED]).inhibits());
    }

    #[test]
    fn lengths_and_what_is_left_of_them() {
        assert_eq!(length_label(900), "15 minutes");
        assert_eq!(length_label(60), "1 minute");
        assert_eq!(length_label(3600), "1 hour");
        assert_eq!(length_label(5400), "1 hour 30 minutes");
        assert_eq!(length_label(7260), "2 hours 1 minute");
        assert_eq!(left_label(900), "15:00");
        assert_eq!(left_label(59), "00:59");
        assert_eq!(left_label(3600), "01:00:00");
        assert_eq!(left_label(36_061), "10:01:01");
    }

    #[test]
    fn longer_timers_have_fuller_icons() {
        let icons = |count| -> Vec<&str> {
            (0..count)
                .map(|index| {
                    timer_icon_name(index, count)
                        .trim_start_matches("caffeine-")
                        .trim_end_matches("-timer-symbolic")
                })
                .collect()
        };
        assert_eq!(icons(1), ["short"]);
        assert_eq!(icons(2), ["short", "long"]);
        assert_eq!(icons(3), ["short", "medium", "long"]);
        assert_eq!(icons(4), ["short", "medium", "medium", "long"]);
    }
}
