// SPDX-License-Identifier: GPL-3.0-or-later

//! What the buttons that are only an icon do, in a [`Tooltip`] under the one
//! the pointer rests on.

use std::cell::{OnceCell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, glib};
use gtk4_layer_shell::Layer;

use super::tooltip::Tooltip;
use crate::timer::Timer;

/// dash.js `DASH_ITEM_HOVER_TIMEOUT`.
const HOVER_TIMEOUT: Duration = Duration::from_millis(300);

pub struct Tips {
    /// The window the buttons are on, which covers its output.
    window: gtk::ApplicationWindow,
    monitor: gdk::Monitor,
    tooltip: OnceCell<Rc<Tooltip>>,
    /// The widget the pointer is on.
    on: RefCell<Option<gtk::Widget>>,
    timer: Timer,
}

impl Tips {
    pub fn new(window: &gtk::ApplicationWindow, monitor: &gdk::Monitor) -> Rc<Self> {
        Rc::new(Self {
            window: window.clone(),
            monitor: monitor.clone(),
            tooltip: OnceCell::new(),
            on: RefCell::default(),
            timer: Timer::default(),
        })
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
        self.timer.set(HOVER_TIMEOUT, move || {
            if let Some(tips) = tips.upgrade() {
                tips.show(text);
            }
        });
    }

    fn show(&self, text: &str) {
        let bounds = self
            .on
            .borrow()
            .as_ref()
            .and_then(|widget| widget.compute_bounds(&self.window));
        let app = self.window.application().and_downcast::<adw::Application>();
        let (Some(bounds), Some(app)) = (bounds, app) else {
            return;
        };
        self.tooltip
            .get_or_init(|| Tooltip::new(&app, &self.monitor, Layer::Overlay))
            .show(
                &glib::markup_escape_text(text),
                bounds.center().x().round() as i32,
                (bounds.y() + bounds.height()).ceil() as i32,
            );
    }

    pub fn hide(&self) {
        self.on.take();
        self.timer.cancel();
        if let Some(tooltip) = self.tooltip.get() {
            tooltip.hide();
        }
    }
}
