// SPDX-License-Identifier: GPL-3.0-or-later

//! Common setup for layer-shell windows.

use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use gtk::prelude::*;
use gtk::{cairo, gdk};
use gtk4_layer_shell::{Edge, Layer, LayerShell};

/// Set by `--no-pointer`: no surface takes pointer input.
static POINTER_IGNORED: AtomicBool = AtomicBool::new(false);

/// Makes every surface ignore the pointer from now on.
///
/// A screenshot of a nested session must not depend on where the pointer of
/// the session around it happens to be: a widget under it would be drawn
/// hovered.
pub fn ignore_pointer() {
    POINTER_IGNORED.store(true, Ordering::Relaxed);
}

pub fn pointer_ignored() -> bool {
    POINTER_IGNORED.load(Ordering::Relaxed)
}

/// Has `surface` take input in `region` alone, until GTK lays it out again.
pub fn set_input_region(surface: &gdk::Surface, region: &cairo::Region) {
    if pointer_ignored() {
        surface.set_input_region(Some(&cairo::Region::create()));
    } else {
        surface.set_input_region(Some(region));
    }
}

/// Has `window` take input in one part of its surface alone: what `part`
/// says for the surface's width and height.
pub fn take_input_in(
    window: &gtk::ApplicationWindow,
    part: impl Fn(i32, i32) -> cairo::RectangleInt + 'static,
) {
    let update = Rc::new(move |surface: &gdk::Surface| {
        let part = part(surface.width(), surface.height());
        let part = cairo::RectangleInt::new(
            part.x(),
            part.y(),
            part.width().max(0),
            part.height().max(0),
        );
        set_input_region(surface, &cairo::Region::create_rectangle(&part));
    });
    window.connect_map({
        let update = Rc::clone(&update);
        move |window| {
            if let Some(surface) = window.surface() {
                update(&surface);
            }
        }
    });
    // GTK may replace the region as it lays the surface out.
    window.connect_realize(move |window| {
        if let Some(surface) = window.surface() {
            let update = Rc::clone(&update);
            surface.connect_layout(move |surface, _, _| update(surface));
        }
    });
}

pub fn take_no_input(window: &gtk::ApplicationWindow) {
    take_input_in(window, |_, _| cairo::RectangleInt::new(0, 0, 0, 0));
}

/// One pixel that is always drawn, for the corner of a surface that can have
/// nothing else to draw as it is mapped. A frame with nothing in it is never
/// committed: the compositor then never maps the surface, and GTK waits for
/// ever to be told the frame was shown (docs/DECISIONS.md, S3).
pub fn ink() -> gtk::Box {
    gtk::Box::builder()
        .css_classes(["stage-ink"])
        .width_request(1)
        .height_request(1)
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Start)
        .can_target(false)
        .build()
}

/// Which screen edges a surface is attached to. It is centred between those
/// it is not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    Top,
    /// Top edge, full width.
    TopBar,
    TopLeft,
    Bottom,
    /// All four edges: covers the output.
    Fill,
}

/// How a surface interacts with the space reserved by other surfaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// Reserve the surface's own size, pushing windows away (the panel).
    Reserve,
    /// Ignore reserved space and extend under it (wallpaper, stage).
    Ignore,
    /// Reserve nothing, and stay out of what others reserve: the surface
    /// starts under the panel (the overview).
    Respect,
}

/// Creates an unmapped, transparent layer-shell window on `monitor`.
///
/// `name` becomes the namespace `gniri-<name>`, which niri layer rules in
/// `data/niri/gniri.kdl` match on.
pub fn window(
    app: &adw::Application,
    monitor: &gdk::Monitor,
    name: &str,
    layer: Layer,
    anchor: Anchor,
    zone: Zone,
) -> gtk::ApplicationWindow {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .css_classes(["gniri-layer", &format!("gniri-{name}-window")])
        .build();

    window.init_layer_shell();
    window.set_namespace(Some(&format!("gniri-{name}")));
    window.set_layer(layer);
    window.set_monitor(Some(monitor));

    let edges: &[Edge] = match anchor {
        Anchor::Top => &[Edge::Top],
        Anchor::TopBar => &[Edge::Top, Edge::Left, Edge::Right],
        Anchor::TopLeft => &[Edge::Top, Edge::Left],
        Anchor::Bottom => &[Edge::Bottom],
        Anchor::Fill => &[Edge::Top, Edge::Bottom, Edge::Left, Edge::Right],
    };
    for edge in edges {
        window.set_anchor(*edge, true);
    }

    match zone {
        Zone::Reserve => window.auto_exclusive_zone_enable(),
        Zone::Ignore => window.set_exclusive_zone(-1),
        Zone::Respect => window.set_exclusive_zone(0),
    }
    if pointer_ignored() {
        take_no_input(&window);
    }
    window
}
