// SPDX-License-Identifier: GPL-3.0-or-later

//! What the buttons that are only an icon do, shown under the one the
//! pointer rests on, in the dash's label (`.dash-label`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, glib};

/// dash.js `DASH_ITEM_HOVER_TIMEOUT`.
const HOVER_TIMEOUT: Duration = Duration::from_millis(300);
/// dash.js `DASH_ITEM_LABEL_HIDE_TIME`.
const HIDE_TIME: Duration = Duration::from_millis(100);
const OFFSET: i32 = 6;

pub struct Tips {
    /// Holds what the tips are over, and is as large as they may go.
    pub widget: gtk::Overlay,
    label: gtk::Label,
    /// The widget the pointer is on.
    on: RefCell<Option<gtk::Widget>>,
    timer: RefCell<Option<glib::SourceId>>,
    /// The middle of the label's top edge.
    place: Cell<(i32, i32)>,
    /// Counts shows and hides, so that a show overtakes a hide.
    generation: Cell<u64>,
}

impl Tips {
    pub fn new(child: &impl IsA<gtk::Widget>) -> Rc<Self> {
        let label = gtk::Label::builder()
            .css_classes(["dash-label"])
            .can_target(false)
            .visible(false)
            .build();
        let widget = gtk::Overlay::builder().child(child).build();
        widget.add_overlay(&label);
        let tips = Rc::new(Self {
            widget,
            label,
            on: RefCell::default(),
            timer: RefCell::default(),
            place: Cell::default(),
            generation: Cell::default(),
        });
        tips.widget.connect_get_child_position({
            let tips = Rc::downgrade(&tips);
            move |overlay, label| {
                let (centre, top) = tips.upgrade()?.place.get();
                let (_, width, _, _) = label.measure(gtk::Orientation::Horizontal, -1);
                let (_, height, _, _) = label.measure(gtk::Orientation::Vertical, width);
                let left = left(centre, width, overlay.width());
                Some(gdk::Rectangle::new(left, top, width, height))
            }
        });
        tips
    }

    /// Names `widget` for the pointer and for a screen reader.
    pub fn name(self: &Rc<Self>, widget: &impl IsA<gtk::Widget>, text: &'static str) {
        let widget = widget.as_ref();
        widget.update_property(&[gtk::accessible::Property::Label(text)]);
        let motion = gtk::EventControllerMotion::new();
        motion.connect_enter({
            let (tips, widget) = (Rc::downgrade(self), widget.downgrade());
            move |_, _, _| {
                if let (Some(tips), Some(widget)) = (tips.upgrade(), widget.upgrade()) {
                    tips.entered(widget, text);
                }
            }
        });
        let left = {
            let (tips, widget) = (Rc::downgrade(self), widget.downgrade());
            move || {
                if let Some(tips) = tips.upgrade()
                    && *tips.on.borrow() == widget.upgrade()
                {
                    tips.hide();
                }
            }
        };
        motion.connect_leave({
            let left = left.clone();
            move |_| left()
        });
        widget.add_controller(motion);
        if let Some(button) = widget.downcast_ref::<gtk::Button>() {
            let left = left.clone();
            button.connect_clicked(move |_| left());
        }
        widget.connect_unmap(move |_| left());
    }

    fn entered(self: &Rc<Self>, widget: gtk::Widget, text: &'static str) {
        self.hide();
        self.on.replace(Some(widget));
        let tips = Rc::downgrade(self);
        let timer = glib::timeout_add_local_once(HOVER_TIMEOUT, move || {
            if let Some(tips) = tips.upgrade() {
                tips.timer.take();
                tips.show(text);
            }
        });
        self.timer.replace(Some(timer));
    }

    fn show(&self, text: &str) {
        let Some(bounds) = self
            .on
            .borrow()
            .as_ref()
            .and_then(|widget| widget.compute_bounds(&self.widget))
        else {
            return;
        };
        self.generation.set(self.generation.get() + 1);
        self.place.set((
            bounds.center().x().round() as i32,
            (bounds.y() + bounds.height()).ceil() as i32 + OFFSET,
        ));
        self.label.set_label(text);
        self.label.set_visible(true);
        self.label.add_css_class("shown");
        self.widget.queue_allocate();
    }

    pub fn hide(self: &Rc<Self>) {
        self.on.take();
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
        if !self.label.has_css_class("shown") {
            return;
        }
        self.label.remove_css_class("shown");
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let tips = Rc::downgrade(self);
        glib::timeout_add_local_once(HIDE_TIME, move || {
            if let Some(tips) = tips.upgrade()
                && tips.generation.get() == generation
            {
                tips.label.set_visible(false);
            }
        });
    }
}

impl Drop for Tips {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
    }
}

/// Where a label `width` wide starts to be centred on `centre` without
/// leaving the `room` there is.
fn left(centre: i32, width: i32, room: i32) -> i32 {
    (centre - width / 2).clamp(0, (room - width).max(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_is_centred_but_stays_on_the_output() {
        assert_eq!(left(500, 100, 1000), 450);
        assert_eq!(left(20, 100, 1000), 0);
        assert_eq!(left(990, 100, 1000), 900);
        assert_eq!(left(50, 200, 100), 0);
    }
}
