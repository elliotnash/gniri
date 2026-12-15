// SPDX-License-Identifier: GPL-3.0-or-later

//! What an application's indicator in the bar says while the pointer rests
//! on it: a label under the bar, as the dash's label is over the dash
//! (`.dash-label`, `Dash._syncLabel`).
//!
//! A small surface on the top layer of its output, mapped only while it
//! shows something, that takes no input: the pointer goes on to whatever
//! is under it. It is not blurred, as the dash's label is not.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use super::layer;

/// dash.js `DASH_ITEM_LABEL_HIDE_TIME`; the theme's transition lasts as
/// long.
const HIDE_TIME: Duration = Duration::from_millis(100);
/// How far under the bar the label floats: as far as a menu does
/// (`.popup-menu-boxpointer { -arrow-rise }`).
pub const OFFSET: i32 = 6;

pub struct Tooltip {
    window: gtk::ApplicationWindow,
    label: gtk::Label,
    monitor: gdk::Monitor,
    /// Counts shows and hides, so a hide overtaken by a show does not
    /// unmap.
    generation: Cell<u64>,
}

impl Tooltip {
    pub fn new(app: &adw::Application, monitor: &gdk::Monitor) -> Rc<Self> {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .css_classes(["gniri-layer", "gniri-tooltip-window"])
            .build();
        window.init_layer_shell();
        window.set_namespace(Some("gniri-tooltip"));
        window.set_layer(Layer::Top);
        window.set_monitor(Some(monitor));
        window.set_anchor(Edge::Top, true);
        window.set_anchor(Edge::Left, true);
        // Placed from the output's corner, over what the bar keeps.
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::None);
        layer::take_no_input(&window);

        let label = gtk::Label::builder()
            .css_classes(["dash-label", "tray-tooltip"])
            .justify(gtk::Justification::Center)
            .can_target(false)
            .build();
        // A label in its hidden look is not drawn, and a first frame with
        // nothing in it never maps the surface (docs/DECISIONS.md, "What
        // the app menus taught"): one pixel is always drawn.
        let ink = gtk::Box::builder()
            .css_classes(["stage-ink"])
            .width_request(1)
            .height_request(1)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .can_target(false)
            .build();
        let layers = gtk::Overlay::builder().child(&label).build();
        layers.add_overlay(&ink);
        window.set_child(Some(&layers));

        Rc::new(Self {
            window,
            label,
            monitor: monitor.clone(),
            generation: Cell::new(0),
        })
    }

    /// Shows `markup` centred under `centre`, `top` pixels from the
    /// output's top.
    pub fn show(self: &Rc<Self>, markup: &str, centre: i32, top: i32) {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        self.label.set_markup(markup);
        let (_, width, _, _) = self.label.measure(gtk::Orientation::Horizontal, -1);
        let screen = self.monitor.geometry().width();
        let left = (centre - width / 2).clamp(0, (screen - width).max(0));
        self.window.set_margin(Edge::Left, left);
        self.window.set_margin(Edge::Top, top + OFFSET);
        if self.label.has_css_class("shown") && self.window.is_visible() {
            return;
        }
        self.window.present();
        // The surface is on screen in the hidden look before the class
        // that fades it in is added.
        glib::idle_add_local_once({
            let tooltip = Rc::clone(self);
            move || {
                if tooltip.generation.get() == generation {
                    tooltip.label.add_css_class("shown");
                }
            }
        });
    }

    /// Fades the label out, and takes the surface away once it has.
    pub fn hide(self: &Rc<Self>) {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        self.label.remove_css_class("shown");
        if !self.window.is_visible() {
            return;
        }
        let unmap = {
            let tooltip = Rc::clone(self);
            move || {
                if tooltip.generation.get() == generation {
                    tooltip.window.set_visible(false);
                }
            }
        };
        let animated =
            gtk::Settings::default().is_some_and(|settings| settings.is_gtk_enable_animations());
        if animated {
            glib::timeout_add_local_once(HIDE_TIME, unmap);
        } else {
            unmap();
        }
    }

    /// What it shows now, if it shows anything.
    pub fn text(&self) -> Option<String> {
        (self.window.is_visible() && self.label.has_css_class("shown"))
            .then(|| self.label.text().into())
    }

    pub fn destroy(&self) {
        self.window.destroy();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_label_floats_as_far_under_the_bar_as_a_menu() {
        assert_eq!(
            gniri_theme::token("popup-arrow-rise"),
            Some(format!("{OFFSET}px").as_str())
        );
    }
}
