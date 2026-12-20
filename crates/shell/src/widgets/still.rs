// SPDX-License-Identifier: GPL-3.0-or-later

//! Pictures of what is slow to draw, to draw instead for as long as it stays
//! the same.

use std::cell::{Cell, RefCell};

use gtk::prelude::*;
use gtk::{gdk, graphene};

/// A picture of a part of a widget, and where it goes there.
#[derive(Clone)]
pub struct Picture {
    texture: gdk::Texture,
    bounds: graphene::Rect,
}

impl Picture {
    /// What `draw` draws in `area` of `widget`, in the pixels of a surface
    /// with this `scale`.
    pub fn take(
        widget: &impl IsA<gtk::Widget>,
        area: &graphene::Rect,
        scale: f64,
        draw: impl FnOnce(&gtk::Snapshot),
    ) -> Option<Self> {
        let scale = scale as f32;
        let left = (area.x() * scale).floor();
        let top = (area.y() * scale).floor();
        let width = ((area.x() + area.width()) * scale).ceil() - left;
        let height = ((area.y() + area.height()) * scale).ceil() - top;
        let snapshot = gtk::Snapshot::new();
        snapshot.scale(scale, scale);
        draw(&snapshot);
        let pixels = graphene::Rect::new(left, top, width, height);
        let renderer = widget.as_ref().native()?.renderer()?;
        Some(Self {
            texture: renderer.render_texture(snapshot.to_node()?, Some(&pixels)),
            bounds: graphene::Rect::new(left / scale, top / scale, width / scale, height / scale),
        })
    }

    pub fn draw(&self, snapshot: &gtk::Snapshot) {
        snapshot.append_texture(&self.texture, &self.bounds);
    }
}

/// The scale of the surface `widget` is on.
pub fn scale(widget: &impl IsA<gtk::Widget>) -> Option<f64> {
    Some(widget.as_ref().native()?.surface()?.scale())
}

/// Pictures `P` of something that looks the same while its `look` is.
pub struct Still<L, P> {
    look: Cell<Option<L>>,
    pictures: RefCell<Option<P>>,
}

impl<L, P> Default for Still<L, P> {
    fn default() -> Self {
        Self {
            look: Cell::new(None),
            pictures: RefCell::new(None),
        }
    }
}

impl<L: Copy + PartialEq, P: Clone> Still<L, P> {
    /// The pictures, taken once something has the same `look` for a second
    /// frame. Nothing while it changes, as a picture of each frame would
    /// only be more work, or where it has no look.
    pub fn pictures(&self, look: Option<L>, take: impl FnOnce() -> Option<P>) -> Option<P> {
        if look.is_none() || self.look.replace(look) != look {
            self.look.set(look);
            self.pictures.take();
            return None;
        }
        self.at_once(look, take)
    }

    /// The pictures, taken as soon as something has a new `look`: for what is
    /// even slower to draw where it would be drawn itself.
    pub fn at_once(&self, look: Option<L>, take: impl FnOnce() -> Option<P>) -> Option<P> {
        let mut pictures = self.pictures.borrow_mut();
        if self.look.replace(look) != look {
            *pictures = None;
        }
        self.look.set(look);
        if look.is_some() && pictures.is_none() {
            *pictures = take();
        }
        pictures.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_taken_once_nothing_changes() {
        let still = Still::default();
        assert_eq!(still.pictures(Some(1), || Some("one")), None);
        assert_eq!(still.pictures(Some(1), || Some("one")), Some("one"));
        assert_eq!(still.pictures(Some(1), || unreachable!()), Some("one"));
        assert_eq!(still.pictures(Some(2), || Some("two")), None);
        assert_eq!(still.pictures(Some(2), || Some("two")), Some("two"));
        assert_eq!(still.pictures(None, || unreachable!()), None);
        assert_eq!(still.pictures(Some(2), || unreachable!()), None);
    }

    #[test]
    fn a_picture_can_be_taken_at_once() {
        let still = Still::default();
        assert_eq!(still.at_once(Some(1), || Some("one")), Some("one"));
        assert_eq!(still.at_once(Some(1), || unreachable!()), Some("one"));
        assert_eq!(still.at_once(Some(2), || Some("two")), Some("two"));
        assert_eq!(still.at_once(None, || unreachable!()), None);
    }
}
