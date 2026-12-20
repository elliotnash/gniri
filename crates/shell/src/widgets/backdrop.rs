// SPDX-License-Identifier: GPL-3.0-or-later

//! Has the compositor blur what is behind a surface.
//!
//! GTK has no call for it. It looks through what is drawn for copies of the
//! background that are pasted back blurred, and tells the compositor where.
//! The theme's `backdrop-filter` draws such a copy, but GTK then blurs the
//! nothing that is behind the surface as well, and follows everything in the
//! widget for every frame. Here the copy is in a composite node that keeps
//! what is already there, which GTK looks through but does not draw
//! (docs/DECISIONS.md, "Drawing").

use gtk::prelude::*;
use gtk::{gdk, graphene, gsk};

/// The least blur that GTK passes on. The compositor sets the real strength.
const RADIUS: f64 = 20.0;

/// Corners as round as they get.
pub const PILL: i32 = i32::MAX;

/// Blurs behind `bounds`, whose corners have the radius `corner`.
pub fn blur(snapshot: &gtk::Snapshot, bounds: &graphene::Rect, corner: i32) {
    let (x, y, width, height) = (bounds.x(), bounds.y(), bounds.width(), bounds.height());
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    snapshot.push_copy();
    snapshot.push_composite(gsk::PorterDuff::Dest);
    snapshot.append_color(&gdk::RGBA::BLACK, bounds);
    snapshot.pop();
    snapshot.push_blur(RADIUS);

    // GTK traces a round clip pixel by pixel, so only the ends have one.
    let corner = (corner as f32).min(width / 2.0).min(height / 2.0);
    if corner > 0.0 {
        let round = graphene::Size::new(corner, corner);
        let square = graphene::Size::zero();
        let top = graphene::Rect::new(x, y, width, corner);
        let bottom = graphene::Rect::new(x, y + height - corner, width, corner);
        for clip in [
            gsk::RoundedRect::new(top, round, round, square, square),
            gsk::RoundedRect::new(bottom, square, square, round, round),
        ] {
            snapshot.push_rounded_clip(&clip);
            snapshot.append_paste(clip.bounds(), 0);
            snapshot.pop();
        }
    }
    let middle = height - 2.0 * corner;
    if middle > 0.0 {
        snapshot.save();
        let round = gsk::SnapDirection::Round;
        snapshot.set_snap(gsk::RectSnap::new(round, round, round, round));
        snapshot.append_paste(&graphene::Rect::new(x, y + corner, width, middle), 0);
        snapshot.restore();
    }

    snapshot.pop();
    snapshot.pop();
    snapshot.pop();
}
