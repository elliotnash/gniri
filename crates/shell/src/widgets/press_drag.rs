// SPDX-License-Identifier: GPL-3.0-or-later

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::gdk;
use gtk::prelude::*;

/// Has a press on `widget` become a drag, and no longer be a click, once the
/// pointer has gone further than GTK's threshold. `pressed` says what is at a
/// point of `widget`, if it can be dragged. `moved` then hears of each point the
/// pointer gets to, and `ended` whether it was let go of or the drag given up.
pub fn press_to_drag<T: Clone + 'static>(
    widget: &impl IsA<gtk::Widget>,
    pressed: impl Fn((f64, f64)) -> Option<T> + 'static,
    moved: impl Fn(&T, (f64, f64)) + 'static,
    ended: impl Fn(&T, bool) + 'static,
) {
    let held: Rc<RefCell<Option<T>>> = Rc::default();
    let dragged = Rc::new(Cell::new(false));
    let gesture = gtk::GestureDrag::builder()
        .button(gdk::BUTTON_PRIMARY)
        .propagation_phase(gtk::PropagationPhase::Capture)
        .build();
    gesture.connect_drag_begin({
        let (held, dragged) = (Rc::clone(&held), Rc::clone(&dragged));
        move |gesture, x, y| {
            let what = pressed((x, y));
            if what.is_none() {
                gesture.set_state(gtk::EventSequenceState::Denied);
            }
            held.replace(what);
            dragged.set(false);
        }
    });
    gesture.connect_drag_update({
        let (held, dragged) = (Rc::clone(&held), Rc::clone(&dragged));
        move |gesture, dx, dy| {
            let what = held.borrow().clone();
            let (Some(what), Some((x, y))) = (what, gesture.start_point()) else {
                return;
            };
            if !dragged.get() {
                let threshold = gtk::Settings::default()
                    .map_or(8, |settings| settings.gtk_dnd_drag_threshold());
                if dx.abs().max(dy.abs()) <= f64::from(threshold) {
                    return;
                }
                dragged.set(true);
                gesture.set_state(gtk::EventSequenceState::Claimed);
            }
            moved(&what, (x + dx, y + dy));
        }
    });
    let end = Rc::new(move |let_go: bool| {
        let what = held.take();
        if let Some(what) = what.filter(|_| dragged.get()) {
            ended(&what, let_go);
        }
    });
    gesture.connect_drag_end({
        let end = Rc::clone(&end);
        move |_, _, _| end(true)
    });
    // GTK says this first, and then that the drag has ended.
    gesture.connect_cancel(move |_, _| end(false));
    widget.add_controller(gesture);
}
