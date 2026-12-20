// SPDX-License-Identifier: GPL-3.0-or-later

//! What a button says in a [`Tooltip`] under it while the pointer rests on it.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use gtk4_layer_shell::{Layer, LayerShell};

use super::tooltip::Tooltip;
use crate::timer::Timer;
use crate::widgets::sliding;

/// How long the pointer rests on a button before what it says shows, and how
/// long after that has gone the next one's shows at once.
const HOVER_TIMEOUT: Duration = Duration::from_millis(300);

/// For the buttons of one window, which begins at its output's corner.
pub struct Tips {
    layer: Layer,
    tooltip: OnceCell<Rc<Tooltip>>,
    /// The widget the pointer is on.
    on: RefCell<Option<gtk::Widget>>,
    shows: Cell<bool>,
    wait: Timer,
    /// Set for as long as the next one shows at once.
    recent: Timer,
}

impl Tips {
    pub fn new(layer: Layer) -> Rc<Self> {
        Rc::new(Self {
            layer,
            tooltip: OnceCell::new(),
            on: RefCell::default(),
            shows: Cell::new(false),
            wait: Timer::default(),
            recent: Timer::default(),
        })
    }

    /// Names `widget` for the pointer and for a screen reader.
    pub fn name(self: &Rc<Self>, widget: &impl IsA<gtk::Widget>, text: &'static str) {
        widget
            .as_ref()
            .update_property(&[gtk::accessible::Property::Label(text)]);
        self.explain(widget, || Some(glib::markup_escape_text(text).into()));
    }

    /// Shows the markup `says` gives while the pointer rests on `widget`, and
    /// nothing while it gives `None`.
    pub fn explain(
        self: &Rc<Self>,
        widget: &impl IsA<gtk::Widget>,
        says: impl Fn() -> Option<String> + 'static,
    ) {
        let widget = widget.as_ref();
        let says = Rc::new(says);
        let motion = gtk::EventControllerMotion::new();
        motion.connect_enter({
            let tips = Rc::downgrade(self);
            move |motion, _, _| {
                if let (Some(tips), Some(widget)) = (tips.upgrade(), motion.widget()) {
                    tips.entered(widget, Rc::clone(&says));
                }
            }
        });
        let left = {
            let (tips, widget) = (Rc::downgrade(self), widget.downgrade());
            move || {
                if let (Some(tips), Some(widget)) = (tips.upgrade(), widget.upgrade()) {
                    tips.left(&widget);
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

    fn entered(
        self: &Rc<Self>,
        widget: gtk::Widget,
        says: Rc<impl Fn() -> Option<String> + 'static>,
    ) {
        self.hide();
        self.on.replace(Some(widget));
        if self.recent.is_set() {
            self.show(&*says);
            return;
        }
        let tips = Rc::downgrade(self);
        self.wait.set(HOVER_TIMEOUT, move || {
            if let Some(tips) = tips.upgrade() {
                tips.show(&*says);
            }
        });
    }

    fn show(&self, says: &dyn Fn() -> Option<String>) {
        let Some(widget) = self.on.borrow().clone() else {
            return;
        };
        let window = widget.root().and_downcast::<gtk::ApplicationWindow>();
        let (Some(window), Some(bounds)) = (window, sliding::at_rest(&widget)) else {
            return;
        };
        let app = window.application().and_downcast::<adw::Application>();
        let (Some(app), Some(monitor), Some(markup)) = (app, window.monitor(), says()) else {
            return;
        };
        self.shows.set(true);
        self.tooltip
            .get_or_init(|| Tooltip::new(&app, &monitor, self.layer))
            .show(
                &markup,
                bounds.center().x().round() as i32,
                (bounds.y() + bounds.height()).ceil() as i32,
            );
    }

    /// The pointer has left `widget`, or it has been clicked or goes.
    pub fn left(&self, widget: &gtk::Widget) {
        let on = self.on.borrow().as_ref() == Some(widget);
        if on {
            self.hide();
        }
    }

    pub fn hide(&self) {
        self.on.take();
        self.wait.cancel();
        if self.shows.take()
            && let Some(tooltip) = self.tooltip.get()
        {
            tooltip.hide();
            self.recent.set(HOVER_TIMEOUT, || {});
        }
    }
}
