// SPDX-License-Identifier: GPL-3.0-or-later

//! A cover with a ring around it that closes as the song goes on.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gniri_services::mpris::NO_COVER;
use gniri_services::notifications::Image;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib, graphene, gsk};

use super::accent::Accent;
use crate::widgets::motion::Eased;
use crate::widgets::picture;

const SIZE: f32 = 24.0;
const ART: f32 = 17.0;
const ART_RADIUS: f32 = 4.0;
const NOTE: f32 = 11.0;
const RING: f32 = 2.0;
const RING_RADIUS: f32 = 6.5;
/// How strongly the part of the ring that is left to go shows.
const TRACK: f32 = 0.28;
const FADE_MS: u32 = 450;
/// How many steps the ring closes in: each a quarter of a pixel.
pub const RING_STEPS: u32 = 320;
/// Around the picture of it all, for its edge to be smooth wherever between
/// two pixels it is.
const MARGIN: f32 = 1.0;
/// How much finer than the screen that picture is, for the same reason.
const FINENESS: f64 = 2.0;

#[derive(Clone, Default, PartialEq)]
struct Art {
    texture: Option<gdk::Texture>,
    accent: Option<Accent>,
}

/// All that a cover at rest looks like.
#[derive(Clone, PartialEq)]
struct Look {
    art: Art,
    foreground: gdk::RGBA,
    /// How many of its steps the ring has closed.
    steps: u32,
    /// The screen's.
    scale: f64,
}

/// The ring from the end of its top left corner, clockwise.
fn ring() -> gsk::Path {
    let (near, far, radius) = (RING / 2.0, SIZE - RING / 2.0, RING_RADIUS);
    let path = gsk::PathBuilder::new();
    path.move_to(near + radius, near);
    path.line_to(far - radius, near);
    path.arc_to(far, near, far, near + radius);
    path.line_to(far, far - radius);
    path.arc_to(far, far, far - radius, far);
    path.line_to(near + radius, far);
    path.arc_to(near, far, near, far - radius);
    path.line_to(near, near + radius);
    path.arc_to(near, near, near + radius, near);
    path.close();
    path.to_path()
}

/// `path` up to `part` of its length.
fn start_of(path: &gsk::Path, part: f64) -> Option<gsk::Path> {
    let measure = gsk::PathMeasure::new(path);
    let from = path.start_point()?;
    let to = measure.point(measure.length() * part as f32)?;
    let segment = gsk::PathBuilder::new();
    segment.add_segment(path, &from, &to);
    Some(segment.to_path())
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Ringed {
        pub(super) art: RefCell<Art>,
        pub(super) before: RefCell<Art>,
        /// How much of `art` shows over `before`.
        pub(super) fade: Cell<f64>,
        pub(super) steps: Cell<u32>,
        /// GTK would draw the ring and the round corners anew, and without
        /// the GPU, for every frame in which something beside them moves.
        drawn: RefCell<Option<(Look, gdk::Texture)>>,
        rescaled: RefCell<Option<(gdk::Surface, glib::SignalHandlerId)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Ringed {
        const NAME: &'static str = "GniriMediaCover";
        type Type = super::Ringed;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Ringed {}

    impl WidgetImpl for Ringed {
        fn realize(&self) {
            self.parent_realize();
            let widget = self.obj();
            let surface = widget.native().and_then(|native| native.surface());
            self.rescaled.replace(surface.map(|surface| {
                let widget = widget.downgrade();
                let handler = surface.connect_scale_notify(move |_| {
                    if let Some(widget) = widget.upgrade() {
                        widget.queue_draw();
                    }
                });
                (surface, handler)
            }));
        }

        fn unrealize(&self) {
            if let Some((surface, handler)) = self.rescaled.take() {
                surface.disconnect(handler);
            }
            self.drawn.take();
            self.parent_unrealize();
        }

        fn measure(&self, _orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            (SIZE as i32, SIZE as i32, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let look = Look {
                art: self.art.borrow().clone(),
                foreground: widget.color(),
                steps: self.steps.get(),
                scale: widget
                    .native()
                    .and_then(|native| native.surface())
                    .map_or(1.0, |surface| surface.scale()),
            };
            snapshot.save();
            snapshot.translate(&graphene::Point::new(
                (widget.width() as f32 - SIZE) / 2.0,
                (widget.height() as f32 - SIZE) / 2.0,
            ));
            if self.fade.get() < 1.0 || !self.draw_kept(snapshot, &look) {
                self.draw(snapshot, &look);
            }
            snapshot.restore();
        }
    }

    impl Ringed {
        /// Draws the picture there is of `look`, after making one if need
        /// be. Returns whether it could.
        fn draw_kept(&self, snapshot: &gtk::Snapshot, look: &Look) -> bool {
            let fineness = (look.scale * FINENESS) as f32;
            let pixels = ((SIZE + 2.0 * MARGIN) * fineness).ceil();
            let mut drawn = self.drawn.borrow_mut();
            if drawn.as_ref().is_none_or(|(of, _)| of != look) {
                let widget = self.obj();
                let picture = gtk::Snapshot::new();
                picture.scale(fineness, fineness);
                picture.translate(&graphene::Point::new(MARGIN, MARGIN));
                self.draw(&picture, look);
                let texture = widget
                    .native()
                    .and_then(|native| native.renderer())
                    .zip(picture.to_node())
                    .map(|(renderer, node)| {
                        let bounds = graphene::Rect::new(0.0, 0.0, pixels, pixels);
                        renderer.render_texture(node, Some(&bounds))
                    });
                *drawn = texture.map(|texture| (look.clone(), texture));
            }
            let Some((_, texture)) = &*drawn else {
                return false;
            };
            let size = pixels / fineness;
            snapshot.append_texture(texture, &graphene::Rect::new(-MARGIN, -MARGIN, size, size));
            true
        }

        fn draw(&self, snapshot: &gtk::Snapshot, look: &Look) {
            let (art, foreground) = (&look.art, look.foreground);
            let fade = self.fade.get();
            if fade < 1.0 {
                self.draw_art(snapshot, &self.before.borrow(), &foreground);
            }
            snapshot.push_opacity(fade);
            self.draw_art(snapshot, art, &foreground);
            snapshot.pop();

            let dark = foreground.red() + foreground.green() + foreground.blue() > 1.5;
            let colour = art.accent.map_or(foreground, |accent| {
                if dark {
                    accent.on_dark()
                } else {
                    accent.on_light()
                }
            });
            let ring = ring();
            let stroke = gsk::Stroke::new(RING);
            stroke.set_line_cap(gsk::LineCap::Round);
            snapshot.append_stroke(&ring, &stroke, &colour.with_alpha(TRACK));
            if look.steps >= RING_STEPS {
                snapshot.append_stroke(&ring, &stroke, &colour);
            } else if look.steps > 0
                && let Some(done) = start_of(&ring, f64::from(look.steps) / f64::from(RING_STEPS))
            {
                snapshot.append_stroke(&done, &stroke, &colour);
            }
        }

        fn draw_art(&self, snapshot: &gtk::Snapshot, art: &Art, foreground: &gdk::RGBA) {
            let start = (SIZE - ART) / 2.0;
            let place = graphene::Rect::new(start, start, ART, ART);
            snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(place, ART_RADIUS));
            if let Some(texture) = &art.texture {
                let (width, height) = (texture.width() as f32, texture.height() as f32);
                let scale = ART / width.min(height).max(1.0);
                let (width, height) = (width * scale, height * scale);
                snapshot.append_scaled_texture(
                    texture,
                    gsk::ScalingFilter::Trilinear,
                    &graphene::Rect::new(
                        start + (ART - width) / 2.0,
                        start + (ART - height) / 2.0,
                        width,
                        height,
                    ),
                );
            } else {
                let widget = self.obj();
                snapshot.append_color(&foreground.with_alpha(0.15), &place);
                let note = gtk::IconTheme::for_display(&widget.display()).lookup_icon(
                    NO_COVER,
                    &[],
                    NOTE as i32,
                    widget.scale_factor(),
                    widget.direction(),
                    gtk::IconLookupFlags::empty(),
                );
                let inset = (SIZE - NOTE) / 2.0;
                snapshot.save();
                snapshot.translate(&graphene::Point::new(inset, inset));
                note.snapshot_symbolic(
                    snapshot.upcast_ref::<gdk::Snapshot>(),
                    f64::from(NOTE),
                    f64::from(NOTE),
                    &[*foreground],
                );
                snapshot.restore();
            }
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct Ringed(ObjectSubclass<imp::Ringed>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

pub struct Cover {
    pub widget: Ringed,
    fade: Rc<Eased>,
    /// Counts the covers asked for, so that a slow one does not replace a
    /// later one.
    asked: Rc<Cell<u64>>,
}

impl Cover {
    pub fn new() -> Self {
        let widget: Ringed = glib::Object::new();
        widget.set_valign(gtk::Align::Center);
        let fade = Eased::new(&widget, 1.0, {
            let widget = widget.clone();
            move |fade| {
                widget.imp().fade.set(fade);
                widget.queue_draw();
            }
        });
        fade.jump(1.0);
        Self {
            widget,
            fade: Rc::new(fade),
            asked: Rc::default(),
        }
    }

    /// Shows `cover`, or a note without one. What shows stays until it is
    /// read.
    pub fn set_cover(&self, cover: Option<&Image>) {
        let asked = self.asked.get() + 1;
        self.asked.set(asked);
        let show = {
            let (widget, fade, now) = (
                self.widget.clone(),
                Rc::clone(&self.fade),
                Rc::clone(&self.asked),
            );
            move |art: Art| {
                let imp = widget.imp();
                if now.get() != asked || *imp.art.borrow() == art {
                    return;
                }
                let before = imp.art.replace(art);
                imp.before.replace(before);
                fade.jump(0.0);
                fade.ease(1.0, FADE_MS, adw::Easing::EaseOutCubic, move || {
                    widget.imp().before.take();
                });
            }
        };
        let Some(cover) = cover else {
            show(Art::default());
            return;
        };
        picture::read(cover, move |texture| {
            let Some(texture) = texture else {
                show(Art::default());
                return;
            };
            glib::spawn_future_local(async move {
                let sampled = texture.clone();
                let accent = gio::spawn_blocking(move || Accent::of(&sampled)).await;
                show(Art {
                    texture: Some(texture),
                    accent: accent.ok().flatten(),
                });
            });
        });
    }

    /// Whether the note shows.
    pub fn is_bare(&self) -> bool {
        self.widget.imp().art.borrow().texture.is_none()
    }

    /// Goes back to the note at once.
    pub fn clear(&self) {
        self.asked.set(self.asked.get() + 1);
        self.widget.imp().art.take();
        self.fade.jump(1.0);
    }

    /// How many of [`RING_STEPS`] the ring has closed.
    pub fn set_steps(&self, steps: u32) {
        if self.widget.imp().steps.replace(steps) != steps {
            self.widget.queue_draw();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_closes_from_its_top_left_corner() {
        let ring = ring();
        let whole = gsk::PathMeasure::new(&ring).length();
        let start = ring.start_point().unwrap().position(&ring);
        assert_eq!((start.x(), start.y()), (7.5, 1.0));
        for part in [0.1, 0.5, 0.9] {
            let done = start_of(&ring, part).unwrap();
            let length = gsk::PathMeasure::new(&done).length();
            // GSK measures a corner to about a tenth of a pixel.
            assert!((length - whole * part as f32).abs() < 0.25, "{part}");
        }
    }
}
