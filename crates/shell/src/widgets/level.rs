// SPDX-License-Identifier: GPL-3.0-or-later

//! A level bar: a rounded trough filled up to a value. Port of
//! `js/ui/barLevel.js`.
//!
//! St draws these from `-barlevel-*` style properties, which GTK CSS does
//! not have, so the colours come from the theme's token table instead.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, graphene, gsk};

use super::canvas::Canvas;

/// A colour from the token table of the theme in use
/// (crates/theme/scss/_tokens.scss). Looked up when something is drawn:
/// the theme can change under a widget.
pub fn token_colour(name: &str) -> gdk::RGBA {
    crate::style::token(name)
        .and_then(|value| gdk::RGBA::parse(value).ok())
        .unwrap_or_else(|| {
            eprintln!("gniri: the theme has no colour token {name:?}");
            gdk::RGBA::WHITE
        })
}

#[derive(Clone, Copy)]
pub struct Colours {
    /// `-barlevel-background-color`
    pub trough: gdk::RGBA,
    /// `-barlevel-active-background-color`
    pub active: gdk::RGBA,
    /// `-barlevel-overdrive-color`
    pub overdrive: gdk::RGBA,
}

/// What `draw` needs to know.
#[derive(Clone, Copy)]
pub struct Level {
    pub value: f64,
    /// The value at the right end.
    pub maximum: f64,
    /// Values above this are drawn in the overdrive colour; equal to
    /// `maximum` for none.
    pub overdrive_start: f64,
    /// `-barlevel-height`
    pub bar_height: f64,
    /// `-barlevel-overdrive-separator-width`
    pub separator_width: f64,
}

/// Fills from `left` to `right`, with round corners of the radius `round.0` on
/// the left and `round.1` on the right.
pub fn fill(
    snapshot: &gtk::Snapshot,
    (left, right): (f64, f64),
    (top, bottom): (f64, f64),
    round: (f64, f64),
    colour: &gdk::RGBA,
) {
    if right <= left || bottom <= top {
        return;
    }
    let (x, y) = (left as f32, top as f32);
    let bounds = graphene::Rect::new(x, y, (right - left) as f32, (bottom - top) as f32);
    let corner = |radius: f64| graphene::Size::new(radius as f32, radius as f32);
    let (starts, ends) = (corner(round.0), corner(round.1));
    let shape = gsk::RoundedRect::new(bounds, starts, ends, ends, starts);
    snapshot.push_rounded_clip(&shape);
    snapshot.append_color(colour, &bounds);
    snapshot.pop();
}

/// Draws the bar across `width`, centred in `height`. Port of
/// `BarLevel.vfunc_repaint` (left-to-right only).
pub fn draw(
    snapshot: &gtk::Snapshot,
    width: f64,
    height: f64,
    level: &Level,
    colours: &Colours,
    foreground: &gdk::RGBA,
) {
    let bar = level.bar_height;
    let radius = width.min(bar) / 2.0;
    let across = ((height - bar) / 2.0, (height + bar) / 2.0);
    let span = width - 2.0 * radius;

    let end_x = if level.maximum > 0.0 {
        radius + span * (level.value / level.maximum).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let overdrive_active = level.overdrive_start < level.maximum;
    let separator_x = radius + span * (level.overdrive_start / level.maximum.max(f64::EPSILON));
    let separator = if overdrive_active {
        level.separator_width
    } else {
        0.0
    };

    // The trough, from the value to the right end.
    fill(
        snapshot,
        (end_x, width),
        across,
        (0.0, radius),
        &colours.trough,
    );

    // The filled part, from the left end to the value.
    let x = end_x.min(separator_x - separator / 2.0);
    let filled = if level.value > 0.0 {
        &colours.active
    } else {
        &colours.trough
    };
    fill(snapshot, (0.0, x), across, (radius, 0.0), filled);

    // The part past the overdrive mark.
    let overdriven = level.value > level.overdrive_start;
    if overdriven {
        let x = end_x.min(separator_x) + separator / 2.0;
        fill(snapshot, (x, end_x), across, (0.0, 0.0), &colours.overdrive);
    }

    // The rounded end of the filled part.
    if level.value > 0.0 {
        let colour = if overdriven {
            &colours.overdrive
        } else {
            &colours.active
        };
        let end = (end_x.floor(), end_x + radius);
        fill(snapshot, end, across, (0.0, radius), colour);
    }

    if overdrive_active {
        let half = separator / 2.0;
        let colour = if overdriven {
            &colours.trough
        } else {
            foreground
        };
        let mark = (separator_x - half, separator_x + half);
        fill(snapshot, mark, across, (0.0, 0.0), colour);
    }
}

/// osdWindow.js `LEVEL_ANIMATION_TIME`
const LEVEL_ANIMATION_TIME: u32 = 100;

/// A level bar that only shows a value: the OSD's `.level`.
#[derive(Clone)]
pub struct LevelBar {
    pub widget: Canvas,
    level: Rc<Cell<Level>>,
    value: Rc<super::motion::Eased>,
}

impl LevelBar {
    /// `colours` is asked each time the bar is drawn.
    pub fn new(
        bar_height: f64,
        separator_width: f64,
        colours: impl Fn() -> Colours + 'static,
    ) -> Self {
        let level = Rc::new(Cell::new(Level {
            value: 0.0,
            maximum: 1.0,
            overdrive_start: 1.0,
            bar_height,
            separator_width,
        }));
        let widget = Canvas::new("level", {
            let level = Rc::clone(&level);
            move |widget, snapshot| {
                draw(
                    snapshot,
                    f64::from(widget.width()),
                    f64::from(widget.height()),
                    &level.get(),
                    &colours(),
                    &widget.color(),
                );
            }
        });
        let value = Rc::new(super::motion::Eased::new(&widget, 0.0, {
            let (level, widget) = (Rc::clone(&level), widget.downgrade());
            move |value| {
                let mut now = level.get();
                now.value = value;
                level.set(now);
                if let Some(widget) = widget.upgrade() {
                    widget.queue_draw();
                }
            }
        }));
        Self {
            widget,
            level,
            value,
        }
    }

    fn set_maximum(&self, maximum: f64) {
        let mut level = self.level.get();
        level.maximum = maximum;
        level.overdrive_start = maximum.min(1.0);
        self.level.set(level);
    }

    /// Shows `value` out of `maximum` at once; anything above 1.0 is
    /// overdrive.
    pub fn set(&self, value: f64, maximum: f64) {
        self.set_maximum(maximum);
        self.value.jump(value);
    }

    /// The same, the bar gliding there (`OsdWindow.setLevel` while it
    /// shows).
    pub fn glide(&self, value: f64, maximum: f64) {
        self.set_maximum(maximum);
        self.value
            .ease(value, LEVEL_ANIMATION_TIME, adw::Easing::EaseOutQuad, || {});
    }
}
