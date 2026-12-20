// SPDX-License-Identifier: GPL-3.0-or-later

use std::cell::Cell;
use std::os::fd::{AsRawFd, OwnedFd};
use std::rc::Rc;
use std::time::Duration;

use gniri_core::{Clock, LocalTime, Store};
use gtk::glib;
use rustix::io::Errno;
use rustix::time::{
    Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec, timerfd_create,
    timerfd_settime,
};

/// The system's local time.
pub struct SystemClock;

impl SystemClock {
    /// Seconds since the epoch of a local time.
    pub fn unix_of(time: &LocalTime) -> i64 {
        glib::DateTime::from_local(
            time.year,
            i32::from(time.month),
            i32::from(time.day),
            i32::from(time.hour),
            i32::from(time.minute),
            f64::from(time.second),
        )
        .map_or(0, |time| time.to_unix())
    }

    /// The local time of seconds since the epoch.
    pub fn local_of(unix: i64) -> LocalTime {
        let time = glib::DateTime::from_unix_local(unix)
            .or_else(|_| glib::DateTime::now_local())
            .expect("the local time is representable");
        local_time(&time)
    }

    /// How long it is until just after the clock's next second.
    pub fn until_next_second() -> Duration {
        let into = glib::real_time().rem_euclid(1_000_000) as u64;
        Duration::from_micros(1_000_000 - into) + Duration::from_millis(5)
    }
}

fn local_time(time: &glib::DateTime) -> LocalTime {
    LocalTime {
        year: time.year(),
        month: time.month() as u8,
        day: time.day_of_month() as u8,
        hour: time.hour() as u8,
        minute: time.minute() as u8,
        second: time.second() as u8,
    }
}

impl Clock for SystemClock {
    fn now(&self) -> LocalTime {
        local_time(&glib::DateTime::now_local().expect("the local time is representable"))
    }
}

/// Keeps a clock's time current.
pub struct Ticker {
    tick: Rc<Tick>,
    source: Option<glib::SourceId>,
}

/// By an alarm of the system's clock. A timeout of the main loop's would
/// stand still while the machine sleeps, and not hear of a clock that is set:
/// the alarm rings for both, as well as on time.
struct Tick {
    time: Store<LocalTime>,
    every_second: Cell<bool>,
    alarm: OwnedFd,
}

impl Ticker {
    /// Updates `time` at each minute boundary, or at each second's with
    /// `every_second`: when what the clock shows would change.
    pub fn start(time: Store<LocalTime>, every_second: bool) -> Self {
        let alarm = timerfd_create(
            TimerfdClockId::Realtime,
            TimerfdFlags::CLOEXEC | TimerfdFlags::NONBLOCK,
        )
        .expect("the system has timers");
        let descriptor = alarm.as_raw_fd();
        let tick = Rc::new(Tick {
            time,
            every_second: Cell::new(every_second),
            alarm,
        });
        tick.run();
        let source = glib_unix::unix_fd_add_local(descriptor, glib::IOCondition::IN, {
            let tick = Rc::clone(&tick);
            move |_, _| tick.run()
        });
        Self {
            tick,
            source: Some(source),
        }
    }

    /// Goes on at the other pace.
    pub fn set_pace(&self, every_second: bool) {
        self.tick.every_second.set(every_second);
        self.tick.run();
    }
}

impl Drop for Ticker {
    fn drop(&mut self) {
        // Gone already where the alarm could not be set.
        if let Some(source) = self.source.take()
            && glib::MainContext::default()
                .find_source_by_id(&source)
                .is_some()
        {
            source.remove();
        }
    }
}

impl Tick {
    /// Takes the time, and sets the alarm for when it next changes. That also
    /// silences an alarm that rings.
    fn run(&self) -> glib::ControlFlow {
        loop {
            let now = glib::DateTime::now_local().expect("the local time is representable");
            self.time.set(local_time(&now));
            let left = if self.every_second.get() {
                1
            } else {
                60 - now.second()
            };
            let at = Itimerspec {
                it_interval: Timespec::default(),
                it_value: Timespec {
                    tv_sec: now.to_unix() + i64::from(left),
                    tv_nsec: 0,
                },
            };
            let flags = TimerfdTimerFlags::ABSTIME | TimerfdTimerFlags::CANCEL_ON_SET;
            match timerfd_settime(&self.alarm, flags, &at) {
                Ok(_) => return glib::ControlFlow::Continue,
                // The clock was set since it was read.
                Err(Errno::CANCELED) => {}
                Err(error) => {
                    eprintln!("gniri: the clock stands still: {error}");
                    return glib::ControlFlow::Break;
                }
            }
        }
    }
}
