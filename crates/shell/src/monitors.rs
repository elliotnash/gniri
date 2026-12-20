// SPDX-License-Identifier: GPL-3.0-or-later

//! The outputs, as GTK has them.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::gdk;
use gtk::prelude::*;

type Changed = dyn Fn();

thread_local! {
    static UNPLUGGED: Cell<bool> = const { Cell::new(false) };
    static WATCHES: RefCell<Option<Vec<Weak<Changed>>>> = const { RefCell::new(None) };
}

/// Whether the compositor has said what `monitor` is. GTK lists an output
/// that is plugged in before that, and an output's connector name comes
/// before its geometry.
fn described(monitor: &gdk::Monitor) -> bool {
    let geometry = monitor.geometry();
    geometry.width() > 0 && geometry.height() > 0
}

pub fn present() -> Vec<gdk::Monitor> {
    let Some(display) = gdk::Display::default().filter(|_| !UNPLUGGED.get()) else {
        return Vec::new();
    };
    display
        .monitors()
        .iter::<gdk::Monitor>()
        .filter_map(Result::ok)
        .filter(described)
        .collect()
}

/// The output with the connector name `output`, or else the first.
pub fn named_or_first(output: Option<&str>) -> Option<gdk::Monitor> {
    let monitors = present();
    let named = monitors
        .iter()
        .find(|monitor| output.is_some() && monitor.connector().as_deref() == output);
    named.or(monitors.first()).cloned()
}

/// Runs something after outputs come, go, or change their size or place,
/// until it is dropped.
pub struct Watch {
    _changed: Rc<Changed>,
}

pub fn watch(changed: impl Fn() + 'static) -> Watch {
    let changed: Rc<Changed> = Rc::new(changed);
    WATCHES.with_borrow_mut(|watches| {
        watches
            .get_or_insert_with(|| {
                follow_gtk();
                Vec::new()
            })
            .push(Rc::downgrade(&changed));
    });
    Watch { _changed: changed }
}

fn follow_gtk() {
    let monitors = gdk::Display::default()
        .expect("GTK is initialised, so there is a display")
        .monitors();
    let follow = |monitor: gdk::Monitor| {
        monitor.connect_geometry_notify(|_| tell());
    };
    monitors.iter().filter_map(Result::ok).for_each(follow);
    monitors.connect_items_changed(move |monitors, position, _, added| {
        (position..position + added)
            .filter_map(|index| monitors.item(index).and_downcast())
            .for_each(follow);
        tell();
    });
}

fn tell() {
    let watches = WATCHES.with_borrow_mut(|watches| {
        let watches = watches.get_or_insert_default();
        watches.retain(|watch| watch.strong_count() > 0);
        watches.clone()
    });
    for changed in watches.iter().filter_map(Weak::upgrade) {
        changed();
    }
}

/// For tests, which have one output that cannot be unplugged: behaves as if
/// all had been, or were plugged in again.
pub fn set_unplugged(unplugged: bool) {
    UNPLUGGED.set(unplugged);
    tell();
}
