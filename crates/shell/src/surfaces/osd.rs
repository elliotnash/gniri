// SPDX-License-Identifier: GPL-3.0-or-later

//! The on-screen display for volume and brightness keys. Port of
//! `js/ui/osdWindow.js`.
//!
//! A small overlay surface at the bottom centre of each output, mapped only
//! while it shows something. It fades out as a picture of itself, which
//! takes the blur behind it along ([`Frosted`]).

use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::gdk;
use gtk4_layer_shell::Layer;

use super::layer::{self, Anchor, Zone};
use crate::style::pixels;
use crate::timer::Timer;
use crate::widgets::frosted::{self, Frosted, Place};
use crate::widgets::level::{Colours, LevelBar, token_colour};

/// osdWindow.js `HIDE_TIMEOUT`.
const HIDE_TIMEOUT: Duration = Duration::from_millis(1500);
/// osdWindow.js `FADE_TIME`. The theme's transition on `.osd-window` lasts
/// as long.
const FADE_TIME: Duration = Duration::from_millis(100);
/// `.osd-window .level { -barlevel-height }`
const LEVEL_HEIGHT: f64 = 6.0;
/// `.osd-window .level { -barlevel-overdrive-separator-width }`
const SEPARATOR_WIDTH: f64 = 3.0;

/// What one press of a key shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Content {
    pub icon: String,
    pub label: Option<String>,
    /// The bar's value and its right end (above 1.0 with over-amplification).
    pub level: Option<(f64, f64)>,
}

struct Inner {
    window: gtk::ApplicationWindow,
    bubble: Frosted,
    icon: gtk::Image,
    label: gtk::Label,
    level: LevelBar,
    hide_timer: Timer,
}

#[derive(Clone)]
pub struct Osd {
    pub window: gtk::ApplicationWindow,
    inner: Rc<Inner>,
}

pub fn build(app: &adw::Application, monitor: &gdk::Monitor) -> Osd {
    // Above windows that reach the screen edge, not pushed up by them.
    let window = layer::window(
        app,
        monitor,
        "osd",
        Layer::Overlay,
        Anchor::Bottom,
        Zone::Ignore,
    );
    layer::take_no_input(&window);

    let icon = gtk::Image::new();
    let label = gtk::Label::builder().visible(false).build();
    let level = LevelBar::new(LEVEL_HEIGHT, SEPARATOR_WIDTH, || Colours {
        trough: token_colour("osd-level-trough-color"),
        active: token_colour("osd-level-active-color"),
        overdrive: token_colour("destructive-color"),
    });
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .valign(gtk::Align::Center)
        .build();
    column.append(&label);
    column.append(&level.widget);

    let bubble = Frosted::new(&["osd-window"], pixels("bms-osd-radius"));
    bubble.append(&icon);
    bubble.append(&column);
    window.set_child(Some(&bubble));

    frosted::prepare();

    Osd {
        window: window.clone(),
        inner: Rc::new(Inner {
            window,
            bubble,
            icon,
            label,
            level,
            hide_timer: Timer::default(),
        }),
    }
}

impl Osd {
    /// Shows `content` and (re)starts the timer that hides it.
    /// `OsdWindow.show`.
    pub fn show(&self, content: &Content) {
        let inner = &self.inner;
        inner.icon.set_icon_name(Some(&content.icon));
        inner.label.set_visible(content.label.is_some());
        inner
            .label
            .set_label(content.label.as_deref().unwrap_or_default());
        inner.level.widget.set_visible(content.level.is_some());
        if let Some((value, maximum)) = content.level {
            if inner.window.is_visible() {
                inner.level.glide(value, maximum);
            } else {
                inner.level.set(value, maximum);
            }
        }

        inner.bubble.present(&inner.window);
        let inner = Rc::clone(inner);
        self.inner.hide_timer.set(HIDE_TIMEOUT, move || {
            let window = inner.window.clone();
            inner
                .bubble
                .fade_out(Place::Bottom, FADE_TIME, move || window.set_visible(false));
        });
    }
}
