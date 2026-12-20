// SPDX-License-Identifier: GPL-3.0-or-later

//! What something says while the pointer rests on it: a bubble under it, as
//! the dash's label is over the dash (`Dash._syncLabel`), blurred as the
//! menus are.
//!
//! A small surface of its own, mapped only while it shows something, that
//! takes no input: the pointer goes on to whatever is under it. On the
//! surface of what it names, the compositor could not blur that behind it.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::gdk;
use gtk4_layer_shell::{Edge, Layer, LayerShell};

use super::layer::{self, Anchor, Zone};
use crate::widgets::frosted::{self, Frosted, Place};

/// The theme's transition on `.gniri-tooltip` lasts as long.
const HIDE_TIME: Duration = Duration::from_millis(100);
/// How far under the bar the bubble floats: as far as a menu does
/// (`.popup-menu-boxpointer { -arrow-rise }`).
pub const OFFSET: i32 = 6;

pub struct Tooltip {
    window: gtk::ApplicationWindow,
    bubble: Frosted,
    label: gtk::Label,
    monitor: gdk::Monitor,
    /// The surface's corner on its output.
    corner: Cell<(i32, i32)>,
}

impl Tooltip {
    pub fn new(app: &adw::Application, monitor: &gdk::Monitor, layer: Layer) -> Rc<Self> {
        // Placed from the output's corner, over what the bar keeps.
        let window = layer::window(
            app,
            monitor,
            "tooltip",
            layer,
            Anchor::TopLeft,
            Zone::Ignore,
        );
        layer::take_no_input(&window);

        let label = gtk::Label::builder()
            .justify(gtk::Justification::Center)
            .build();
        let bubble = Frosted::new(&["gniri-tooltip"], frosted::PILL);
        bubble.set_can_target(false);
        bubble.append(&label);
        frosted::prepare();
        let layers = gtk::Overlay::builder().child(&bubble).build();
        layers.add_overlay(&layer::ink());
        window.set_child(Some(&layers));

        Rc::new(Self {
            window,
            bubble,
            label,
            monitor: monitor.clone(),
            corner: Cell::default(),
        })
    }

    /// Shows `markup` centred under `centre`, `top` pixels from the
    /// output's top.
    pub fn show(&self, markup: &str, centre: i32, top: i32) {
        self.label.set_markup(markup);
        let (_, width, _, _) = self.bubble.measure(gtk::Orientation::Horizontal, -1);
        let screen = self.monitor.geometry().width();
        let left = (centre - width / 2).clamp(0, (screen - width).max(0));
        self.corner.set((left, top + OFFSET));
        self.window.set_margin(Edge::Left, left);
        self.window.set_margin(Edge::Top, top + OFFSET);
        self.bubble.present(&self.window);
    }

    pub fn hide(&self) {
        if !self.window.is_visible() {
            return;
        }
        let (x, y) = self.corner.get();
        let window = self.window.clone();
        self.bubble
            .fade_out(Place::At { x, y }, HIDE_TIME, move || {
                window.set_visible(false);
            });
    }
}

impl Drop for Tooltip {
    fn drop(&mut self) {
        self.window.destroy();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bubble_floats_as_far_under_the_bar_as_a_menu() {
        assert_eq!(
            gniri_theme::token("popup-arrow-rise"),
            Some(format!("{OFFSET}px").as_str())
        );
    }
}
