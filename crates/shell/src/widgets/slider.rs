// SPDX-License-Identifier: GPL-3.0-or-later

//! A slider: a level bar with a round handle that can be dragged. Port of
//! `js/ui/slider.js`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use glib::clone::{Downgrade as _, Upgrade as _};
use gtk::prelude::*;
use gtk::{gdk, glib};

use super::canvas::Canvas;
use super::level::{self, Colours, Level, token_colour};

/// slider.js `SLIDER_SCROLL_STEP`.
const SCROLL_STEP: f64 = 0.02;
/// What the left and right arrow keys move by.
const KEY_STEP: f64 = 0.1;
/// `.slider { -barlevel-height }`
const BAR_HEIGHT: f64 = 4.0;

/// Called with the new value when the user moves the slider.
type Changed = Box<dyn Fn(f64)>;

struct Inner {
    level: Cell<Level>,
    dragging: Cell<bool>,
    changed: RefCell<Option<Changed>>,
}

#[derive(Clone, glib::Downgrade)]
pub struct Slider {
    pub widget: Canvas,
    inner: Rc<Inner>,
}

fn draw(widget: &Canvas, snapshot: &gtk::Snapshot, level: &Level) {
    let (width, height) = (f64::from(widget.width()), f64::from(widget.height()));
    let colours = Colours {
        trough: token_colour("slider-trough-color"),
        // `-st-accent-color`, which follows the system setting.
        active: adw::StyleManager::default().accent_color_rgba(),
        overdrive: token_colour("destructive-color"),
    };
    // The handle is drawn in the widget's CSS `color`, which is how the theme
    // brightens it on hover.
    let foreground = widget.color();
    level::draw(snapshot, width, height, level, &colours, &foreground);

    // `Slider.vfunc_repaint`: the handle, `-slider-handle-radius` (half the
    // slider's height) in radius.
    let left = (width - height) * (level.value / level.maximum);
    let round = (height / 2.0, height / 2.0);
    let across = (0.0, height);
    level::fill(snapshot, (left, left + height), across, round, &foreground);
}

impl Slider {
    pub fn new() -> Self {
        let inner = Rc::new(Inner {
            level: Cell::new(Level {
                value: 0.0,
                maximum: 1.0,
                overdrive_start: 1.0,
                bar_height: BAR_HEIGHT,
                separator_width: 1.0,
            }),
            dragging: Cell::new(false),
            changed: RefCell::new(None),
        });
        let widget = Canvas::new("slider", {
            let inner = Rc::clone(&inner);
            move |widget, snapshot| draw(widget, snapshot, &inner.level.get())
        });
        widget.set_hexpand(true);
        widget.set_focusable(true);
        let slider = Self { widget, inner };
        slider.set_up_input();
        slider
    }

    /// The user put the handle's centre at `x`. `_moveHandle`.
    fn move_to(&self, x: f64) {
        let width = f64::from(self.widget.width());
        let radius = f64::from(self.widget.height()) / 2.0;
        let span = width - 2.0 * radius;
        if span > 0.0 {
            let maximum = self.inner.level.get().maximum;
            self.change(((x - radius) / span).clamp(0.0, 1.0) * maximum);
        }
    }

    fn set_up_input(&self) {
        let drag = gtk::GestureDrag::new();
        drag.connect_drag_begin({
            let slider = self.downgrade();
            move |_, x, _| {
                if let Some(slider) = slider.upgrade() {
                    slider.inner.dragging.set(true);
                    slider.widget.grab_focus();
                    slider.move_to(x);
                }
            }
        });
        drag.connect_drag_update({
            let slider = self.downgrade();
            move |gesture, offset_x, _| {
                if let (Some(slider), Some((start_x, _))) =
                    (slider.upgrade(), gesture.start_point())
                {
                    slider.move_to(start_x + offset_x);
                }
            }
        });
        drag.connect_drag_end({
            let inner = Rc::clone(&self.inner);
            move |_, _, _| inner.dragging.set(false)
        });
        self.widget.add_controller(drag);

        let scroll = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::BOTH_AXES | gtk::EventControllerScrollFlags::DISCRETE,
        );
        scroll.connect_scroll({
            let slider = self.downgrade();
            move |_, dx, dy| {
                // Scrolling up or right raises the value.
                if let Some(slider) = slider.upgrade() {
                    slider.change(slider.value() + (dx - dy) * SCROLL_STEP);
                }
                glib::Propagation::Stop
            }
        });
        self.widget.add_controller(scroll);

        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed({
            let slider = self.downgrade();
            move |_, key, _, _| {
                let step = match key {
                    gdk::Key::Left => -KEY_STEP,
                    gdk::Key::Right => KEY_STEP,
                    _ => return glib::Propagation::Proceed,
                };
                if let Some(slider) = slider.upgrade() {
                    slider.change(slider.value() + step);
                }
                glib::Propagation::Stop
            }
        });
        self.widget.add_controller(keys);
    }

    pub fn value(&self) -> f64 {
        self.inner.level.get().value
    }

    /// The user moved the slider: show it and tell whoever listens.
    fn change(&self, value: f64) {
        let mut level = self.inner.level.get();
        let value = value.clamp(0.0, level.maximum);
        if value == level.value {
            return;
        }
        level.value = value;
        self.inner.level.set(level);
        self.widget.queue_draw();
        if let Some(changed) = &*self.inner.changed.borrow() {
            changed(value);
        }
    }

    /// Shows a value that came from the system. Ignored while the user is
    /// dragging the handle: the system's answers to the drag would otherwise
    /// pull the handle back under the pointer's past positions.
    pub fn set_value(&self, value: f64) {
        if self.inner.dragging.get() {
            return;
        }
        let mut level = self.inner.level.get();
        let value = value.clamp(0.0, level.maximum);
        if value == level.value {
            return;
        }
        level.value = value;
        self.inner.level.set(level);
        self.widget.queue_draw();
    }

    /// Calls `changed` with the new value whenever the user moves the
    /// slider.
    pub fn connect_changed(&self, changed: impl Fn(f64) + 'static) {
        *self.inner.changed.borrow_mut() = Some(Box::new(changed));
    }
}
