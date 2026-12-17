// SPDX-License-Identifier: GPL-3.0-or-later

//! What Caffeine does beside its toggle: it counts its timer down, stays on
//! while a window is fullscreen, rests while the screen is locked, and shows
//! on the on-screen display when it is switched on or off. Port of the
//! `Caffeine` and `InhibitorManager` classes in the GNOME extension's
//! `extension.js`.
//!
//! The service keeps the screen awake; this tells it when.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gniri_core::Subscription;
use gniri_services::caffeine::{self, Command, On, Timer};
use gtk::{gdk, glib};

use crate::ipc::Switch;
use crate::outputs::Outputs;
use crate::services::Services;
use crate::surfaces::osd::Content;

pub fn start(services: &Rc<Services>, outputs: &Rc<Outputs>) -> Vec<Subscription> {
    let mut subscriptions = follow_fullscreen(services);
    subscriptions.push(follow_lock(services));
    subscriptions.push(count_down(services));
    subscriptions.push(show_changes(services, outputs));
    subscriptions
}

/// Switches it on until it is switched off, or for `length` seconds.
pub fn switch_on(services: &Services, length: Option<u32>) {
    let timer = length.map(|length| Timer::starting(services.unix_now(), length));
    services.caffeine.send(Command::Switch(Some(On { timer })));
}

/// Answers `gniri msg caffeine`.
pub fn request(services: &Services, switch: Switch, length: Option<u32>) -> Result<(), String> {
    let (available, active) = services
        .caffeine
        .state
        .with(|state| (state.available, state.active()));
    if !available {
        return Err("niri does not offer to keep the screen awake".to_owned());
    }
    match switch {
        Switch::Toggle if active => services.caffeine.send(Command::Switch(None)),
        Switch::Off => services.caffeine.send(Command::Switch(None)),
        Switch::On | Switch::Toggle => switch_on(services, length),
    }
    Ok(())
}

/// Whether a window covers all of one of the outputs.
fn any_fullscreen(services: &Services) -> bool {
    let Some(display) = gdk::Display::default() else {
        return false;
    };
    services.niri.with(|niri| {
        display
            .monitors()
            .iter::<gdk::Monitor>()
            .flatten()
            .any(|monitor| {
                let size = monitor.geometry();
                monitor.connector().is_some_and(|output| {
                    niri.covers(&output, f64::from(size.width()), f64::from(size.height()))
                })
            })
    })
}

/// Tells the service when a window covers a screen, where the settings have
/// that keep the screen awake.
fn follow_fullscreen(services: &Rc<Services>) -> Vec<Subscription> {
    let update: Rc<dyn Fn()> = Rc::new({
        let services = Rc::downgrade(services);
        move || {
            let Some(services) = services.upgrade() else {
                return;
            };
            let fullscreen = services.config.with(|config| config.caffeine.fullscreen)
                && any_fullscreen(&services);
            if services
                .caffeine
                .state
                .with(|state| state.fullscreen != fullscreen)
            {
                services.caffeine.send(Command::Fullscreen(fullscreen));
            }
        }
    });
    // The size of an output is GTK's to say, and may arrive after niri has
    // said what size its window has.
    if let Some(display) = gdk::Display::default() {
        let follow = {
            let update = Rc::clone(&update);
            move |monitor: &gdk::Monitor| {
                let update = Rc::clone(&update);
                monitor.connect_geometry_notify(move |_| update());
            }
        };
        let monitors = display.monitors();
        monitors
            .iter::<gdk::Monitor>()
            .flatten()
            .for_each(|m| follow(&m));
        monitors.connect_items_changed({
            let update = Rc::clone(&update);
            move |monitors, position, _, added| {
                for index in position..position + added {
                    if let Some(monitor) = monitors.item(index).and_downcast::<gdk::Monitor>() {
                        follow(&monitor);
                    }
                }
                update();
            }
        });
    }
    vec![
        services.niri.select(|niri| niri.front.clone(), {
            let update = Rc::clone(&update);
            move |_| update()
        }),
        services
            .config
            .select(|config| config.caffeine.fullscreen, move |_| update()),
    ]
}

/// Tells the service when the screen is locked.
fn follow_lock(services: &Rc<Services>) -> Subscription {
    let services_then = Rc::downgrade(services);
    services.session.state.select(
        |session| session.locked,
        move |&locked| {
            if let Some(services) = services_then.upgrade()
                && services.caffeine.state.with(|state| state.locked != locked)
            {
                services.caffeine.send(Command::Locked(locked));
            }
        },
    )
}

/// Keeps `Services::caffeine_left` at what is left of the timer, and
/// switches it off once nothing is. A scene's clock stands still, and its
/// timer with it.
fn count_down(services: &Rc<Services>) -> Subscription {
    // Counts the timers: one that was replaced finds a newer number and
    // stops.
    let current: Rc<Cell<u64>> = Rc::default();
    let services_then = Rc::downgrade(services);
    services
        .caffeine
        .state
        .select(caffeine::State::timer, move |timer| {
            let generation = current.get() + 1;
            current.set(generation);
            let Some(services) = services_then.upgrade() else {
                return;
            };
            match *timer {
                Some(timer) => tick(&services, timer, Rc::clone(&current), generation),
                None => services.caffeine_left.update(|left| *left = None),
            }
        })
}

fn tick(services: &Rc<Services>, timer: Timer, current: Rc<Cell<u64>>, generation: u64) {
    // By the clock, not by counting seconds: the machine may have slept.
    let left = timer.left(services.unix_now());
    services.caffeine_left.update(|shown| *shown = left);
    if left.is_none() {
        services.caffeine.send(Command::TimerEnded);
        return;
    }
    if services.sandboxed {
        return;
    }
    let microsecond = glib::DateTime::now_utc().map_or(0, |now| now.microsecond());
    let until_next_second = Duration::from_micros(1_000_000 - microsecond.clamp(0, 999_999) as u64)
        // Land just after the second, never just before it.
        + Duration::from_millis(5);
    let services = Rc::downgrade(services);
    glib::timeout_add_local_once(until_next_second, move || {
        if current.get() == generation
            && let Some(services) = services.upgrade()
        {
            tick(&services, timer, current, generation);
        }
    });
}

/// Shows on the on-screen display that it is on or off when that changes,
/// where the settings want it. Not for a window that became fullscreen or
/// is no longer: nobody asked for that.
fn show_changes(services: &Rc<Services>, outputs: &Rc<Outputs>) -> Subscription {
    let before: Cell<Option<(bool, bool)>> = Cell::new(None);
    let (services_then, outputs) = (Rc::downgrade(services), Rc::downgrade(outputs));
    services.caffeine.state.select(
        |state| (state.active(), state.fullscreen),
        move |&(active, fullscreen)| {
            let switched = before
                .replace(Some((active, fullscreen)))
                .is_some_and(|(was, covered)| was != active && covered == fullscreen);
            let (Some(services), Some(outputs)) = (services_then.upgrade(), outputs.upgrade())
            else {
                return;
            };
            if switched
                && services.caffeine.state.with(|state| state.available)
                && services.config.with(|config| config.caffeine.popup)
            {
                outputs.show_osd(&osd(active));
            }
        },
    )
}

fn osd(active: bool) -> Content {
    let label = if active {
        "Caffeine enabled"
    } else {
        "Caffeine disabled"
    };
    Content {
        icon: caffeine::icon_name(active).to_owned(),
        label: Some(label.to_owned()),
        level: None,
    }
}
