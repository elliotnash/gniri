// SPDX-License-Identifier: GPL-3.0-or-later

//! What the card and the finished turns share: their surface under the Claude
//! indicator, and the header that names the session.

use std::time::Duration;

use adw::prelude::*;
use gniri_services::claude::Session;
use gtk::cairo;
use gtk4_layer_shell::{Edge, Layer, LayerShell};

use super::{age, two_lines};
use crate::outputs::ClaudeSpot;
use crate::services::Services;
use crate::style::pixels;
use crate::surfaces::layer::{self, Anchor, Zone};

/// As long as a notification banner's.
pub const ANIMATION_TIME: Duration = Duration::from_millis(200);
const MAX_WIDTH: i32 = 440;

/// A surface on the overlay layer under the indicator of `spot`, at its left,
/// with `content` in it, and where its corner is on the output. Around
/// `content` is room for its shadow, which takes no input.
pub fn window(
    app: &adw::Application,
    spot: &ClaudeSpot,
    name: &str,
    content: &impl IsA<gtk::Widget>,
) -> (gtk::ApplicationWindow, (i32, i32)) {
    let room = pixels("claude-card-room");
    let gap = pixels("claude-card-gap");
    let window = layer::window(
        app,
        &spot.monitor,
        name,
        Layer::Overlay,
        Anchor::TopLeft,
        Zone::Respect,
    );
    let corner = corner(spot);
    window.set_margin(Edge::Left, corner.0);
    layer::take_input_in(&window, move |width, height| {
        cairo::RectangleInt::new(room, gap, width - 2 * room, height - room - gap)
    });
    let area = gtk::Box::builder()
        .css_classes(["claude-card-area"])
        .build();
    area.append(content);
    let layers = gtk::Overlay::builder().child(&area).build();
    layers.add_overlay(&layer::ink());
    window.set_child(Some(&layers));
    (window, corner)
}

/// No wider than the card gets.
pub fn clamp(child: &impl IsA<gtk::Widget>) -> adw::Clamp {
    adw::Clamp::builder()
        .maximum_size(MAX_WIDTH)
        .tightening_threshold(MAX_WIDTH)
        .child(child)
        .build()
}

/// Whether `output` went away. One without a name cannot be told.
pub fn is_gone(services: &Services, output: Option<&str>) -> bool {
    output.is_some_and(|output| {
        services
            .screens
            .with(|screens| !screens.iter().any(|screen| screen.name == output))
    })
}

pub fn corner(spot: &ClaudeSpot) -> (i32, i32) {
    let left = spot.indicator.x - pixels("claude-card-room");
    (left.max(0), spot.panel_height)
}

pub struct Header {
    pub widget: gtk::Box,
    title: gtk::Label,
    subtitle: gtk::Label,
}

impl Header {
    /// The session's icon and name, then `after`.
    pub fn new(after: &[&gtk::Widget]) -> Self {
        let icon = gtk::Image::builder()
            .icon_name("claude-symbolic")
            .css_classes(["claude-card-icon"])
            .valign(gtk::Align::Center)
            .build();
        let (titles, title, subtitle) = two_lines("claude-card-title", "claude-card-subtitle");
        let widget = gtk::Box::builder()
            .css_classes(["claude-card-header"])
            .build();
        widget.append(&icon);
        widget.append(&titles);
        for child in after {
            widget.append(*child);
        }
        Self {
            widget,
            title,
            subtitle,
        }
    }

    /// Names `session`, with how long before `now` it was `since` (in
    /// milliseconds).
    pub fn show(&self, session: &Session, since: i64, now: i64) {
        self.title.set_label(&session.name);
        self.subtitle
            .set_label(&format!("{} · {}", session.folder(), age(since, now)));
    }
}

pub fn button(icon: &str, tooltip: &str, class: &str) -> gtk::Button {
    gtk::Button::builder()
        .css_classes(["claude-card-button", class])
        .icon_name(icon)
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .build()
}

pub fn terminal_button() -> gtk::Button {
    button(
        "utilities-terminal-symbolic",
        "Open Terminal",
        "claude-card-terminal",
    )
}
