// SPDX-License-Identifier: GPL-3.0-or-later

//! The screen's own pixels, which are not GTK's where the output has a scale.

use gtk::prelude::*;
use gtk::{graphene, gsk};

/// The scale of the surface `widget` is on.
pub fn scale(widget: &impl IsA<gtk::Widget>) -> Option<f64> {
    Some(widget.as_ref().native()?.surface()?.scale())
}

/// `distance` in whole pixels of the screen. GTK rasterises icons and letters
/// anew for each part of a pixel they are drawn at, so what moves this far from
/// where it comes to rest is rasterised once.
pub fn whole(distance: f64, scale: f64) -> f64 {
    (distance * scale).round() / scale
}

/// `bounds` grown to whole pixels of the screen and a size that is whole in
/// GTK's as well, for a widget. GTK draws what it needs a copy of at a scale a
/// little off the screen's where the copy would end within a pixel. Where no
/// small size is whole in both, it is `bounds` but for GTK's own pixels.
pub fn grown(bounds: &graphene::Rect, scale: f64) -> graphene::Rect {
    let unit = (1..=8).find(|unit| (f64::from(*unit) * scale).fract() == 0.0);
    let unit = f64::from(unit.unwrap_or(1));
    let grow = |start: f32, length: f32| {
        let end = f64::from(start + length);
        let start = (f64::from(start) * scale).floor() / scale;
        (start as f32, (((end - start) / unit).ceil() * unit) as f32)
    };
    let (x, width) = grow(bounds.x(), bounds.width());
    let (y, height) = grow(bounds.y(), bounds.height());
    graphene::Rect::new(x, y, width, height)
}

/// A move by `(x, y)`.
pub fn shift(x: f64, y: f64) -> gsk::Transform {
    gsk::Transform::new().translate(&graphene::Point::new(x as f32, y as f32))
}

#[cfg(test)]
mod tests {
    use super::{graphene, grown, whole};

    #[test]
    fn a_distance_is_rounded_to_the_screens_pixels() {
        assert_eq!(whole(10.4, 1.0), 10.0);
        assert_eq!(whole(10.4, 2.0), 10.5);
        assert_eq!(whole(10.4, 1.25), 10.4);
        assert_eq!(whole(-3.0, 1.25), -3.2);
    }

    #[test]
    fn bounds_grow_to_whole_pixels() {
        let bounds = graphene::Rect::new(10.0, 4.0, 401.0, 56.0);
        assert_eq!(grown(&bounds, 1.0), bounds);
        assert_eq!(grown(&bounds, 2.0), bounds);
        let larger = graphene::Rect::new(9.6, 4.0, 404.0, 56.0);
        assert_eq!(grown(&bounds, 1.25), larger);
    }
}
