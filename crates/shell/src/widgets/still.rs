// SPDX-License-Identifier: GPL-3.0-or-later

//! Pictures of what is slow to draw, to draw instead for as long as it stays
//! the same.

use std::cell::RefCell;

use gtk::prelude::*;
use gtk::{gdk, glib, graphene};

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

/// Draws a widget anew when its surface's scale changes. GTK would keep what it
/// drew, which is right for anything but a picture of one scale.
#[derive(Default)]
pub struct Rescaled(RefCell<Option<(gdk::Surface, glib::SignalHandlerId)>>);

impl Rescaled {
    /// From when `widget` is realized.
    pub fn follow(&self, widget: &impl IsA<gtk::Widget>) {
        self.forget();
        let surface = widget.native().and_then(|native| native.surface());
        self.0.replace(surface.map(|surface| {
            let widget = widget.downgrade();
            let handler = surface.connect_scale_notify(move |_| {
                if let Some(widget) = widget.upgrade() {
                    widget.queue_draw();
                }
            });
            (surface, handler)
        }));
    }

    /// Until it is unrealized.
    pub fn forget(&self) {
        if let Some((surface, handler)) = self.0.take() {
            surface.disconnect(handler);
        }
    }
}

/// Pictures `P` of something that looks the same while its `look` is.
pub struct Still<L, P> {
    look: RefCell<Option<L>>,
    pictures: RefCell<Option<P>>,
}

impl<L, P> Default for Still<L, P> {
    fn default() -> Self {
        Self {
            look: RefCell::new(None),
            pictures: RefCell::new(None),
        }
    }
}

impl<L: PartialEq, P: Clone> Still<L, P> {
    /// The pictures, taken once something has the same `look` for a second
    /// frame. Nothing while it changes, as a picture of each frame would
    /// only be more work, or where it has no look.
    pub fn pictures(&self, look: Option<L>, take: impl FnOnce() -> Option<P>) -> Option<P> {
        if look.is_none() || *self.look.borrow() != look {
            self.look.replace(look);
            self.pictures.take();
            return None;
        }
        self.at_once(look, take)
    }

    /// The pictures, taken as soon as something has a new `look`: for what is
    /// even slower to draw where it would be drawn itself.
    pub fn at_once(&self, look: Option<L>, take: impl FnOnce() -> Option<P>) -> Option<P> {
        let mut pictures = self.pictures.borrow_mut();
        if *self.look.borrow() != look {
            *pictures = None;
        }
        if look.is_some() && pictures.is_none() {
            *pictures = take();
        }
        self.look.replace(look);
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
