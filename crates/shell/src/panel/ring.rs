// SPDX-License-Identifier: GPL-3.0-or-later

//! The ring round the Claude indicator's icon, which shows how much of the
//! plan's limits is used ([`Ring`]).

use std::cell::{Cell, OnceCell, RefCell};
use std::f32::consts::TAU;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

use crate::claude::usage::{Level, Ring, Shade};
use crate::style::colour;
use crate::widgets::set_class;
use crate::widgets::still::{Picture, Rescaled, Still};

/// How thick the ring is, for how wide.
const THICKNESS: f32 = 0.1;
/// The break between the two limits.
const GAP: f32 = 1.0;
/// How far the accent goes toward the text colour, for a limit far from its
/// end: as far as the colours of one near it, and further from a pale shade.
const ACCENT_TOWARD_TEXT: f32 = 0.25;
/// How far a pale shade goes toward the text colour.
const PALE: f32 = 0.7;
/// How strongly the part that is not used shows.
const TRACK: f32 = 0.1;
/// How much finer than the screen the picture of the ring is, and how much
/// room it leaves round it: its edge is to be smooth wherever between two
/// pixels it ends up.
const FINENESS: f64 = 2.0;
const MARGIN: f32 = 1.0;

/// All that the ring looks like.
#[derive(Clone, PartialEq)]
struct Look {
    /// From and to, in turns, and the colour.
    spans: Vec<(f32, f32, gdk::RGBA)>,
    track: gdk::RGBA,
    width: f32,
    radius: f32,
    /// The screen's.
    scale: f64,
}

fn mix(one: &gdk::RGBA, other: &gdk::RGBA, part: f32) -> gdk::RGBA {
    let toward = |from: f32, to: f32| from + (to - from) * part;
    gdk::RGBA::new(
        toward(one.red(), other.red()),
        toward(one.green(), other.green()),
        toward(one.blue(), other.blue()),
        one.alpha(),
    )
}

fn colour_of(level: Level, shade: Shade, text: &gdk::RGBA) -> gdk::RGBA {
    let full = match level {
        Level::Normal => {
            let accent = adw::StyleManager::default().accent_color_rgba();
            mix(&accent, text, ACCENT_TOWARD_TEXT)
        }
        Level::Warning => colour("claude-usage-warning-color"),
        Level::Critical => colour("claude-usage-critical-color"),
    };
    match shade {
        Shade::Full => full,
        Shade::Pale => mix(&full, text, PALE),
    }
}

/// The circle round `centre` from `from` to `to` turns, clockwise from the top.
fn arc(centre: &graphene::Point, radius: f32, from: f32, to: f32) -> gsk::Path {
    let path = gsk::PathBuilder::new();
    if to - from >= 0.999 {
        path.add_circle(centre, radius);
        return path.to_path();
    }
    let at = |turns: f32| {
        let angle = turns * TAU;
        (
            centre.x() + radius * angle.sin(),
            centre.y() - radius * angle.cos(),
        )
    };
    let (x, y) = at(from);
    path.move_to(x, y);
    let (x, y) = at(to);
    path.svg_arc_to(radius, radius, 0.0, to - from > 0.5, true, x, y);
    path.to_path()
}

fn draw(snapshot: &gtk::Snapshot, look: &Look) {
    let centre = graphene::Point::new(
        look.radius + look.width / 2.0,
        look.radius + look.width / 2.0,
    );
    let stroke = gsk::Stroke::new(look.width);
    snapshot.append_stroke(&arc(&centre, look.radius, 0.0, 1.0), &stroke, &look.track);
    for (from, to, colour) in &look.spans {
        snapshot.append_stroke(&arc(&centre, look.radius, *from, *to), &stroke, colour);
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct UsageRing {
        pub(super) ring: Cell<Ring>,
        pub(super) icon: OnceCell<gtk::Widget>,
        /// GTK would draw the ring anew, and without the GPU, for every frame
        /// of the icon's bounce.
        drawn: Still<Look, Picture>,
        rescaled: Rescaled,
        accent: RefCell<Option<glib::SignalHandlerId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for UsageRing {
        const NAME: &'static str = "GniriUsageRing";
        type Type = super::UsageRing;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_layout_manager_type::<gtk::BinLayout>();
        }
    }

    impl ObjectImpl for UsageRing {
        fn dispose(&self) {
            if let Some(icon) = self.icon.get() {
                icon.unparent();
            }
        }
    }

    impl WidgetImpl for UsageRing {
        fn realize(&self) {
            self.parent_realize();
            let widget = self.obj();
            self.rescaled.follow(&*widget);
            let weak = widget.downgrade();
            let handler = adw::StyleManager::default().connect_accent_color_notify(move |_| {
                if let Some(widget) = weak.upgrade() {
                    widget.queue_draw();
                }
            });
            self.accent.replace(Some(handler));
        }

        fn unrealize(&self) {
            self.rescaled.forget();
            if let Some(handler) = self.accent.take() {
                adw::StyleManager::default().disconnect(handler);
            }
            // It is the renderer's, which goes with the window.
            self.drawn.at_once(None, || None);
            self.parent_unrealize();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let look = self.look();
            let picture = self.drawn.at_once(look.clone(), || {
                let look = look.as_ref()?;
                let size = 2.0 * (look.radius + look.width / 2.0 + MARGIN);
                let area = graphene::Rect::new(-MARGIN, -MARGIN, size, size);
                Picture::take(&*widget, &area, look.scale * FINENESS, |picture| {
                    draw(picture, look);
                })
            });
            if let (Some(picture), Some(look)) = (picture, look) {
                let size = 2.0 * look.radius + look.width;
                snapshot.save();
                snapshot.translate(&graphene::Point::new(
                    (widget.width() as f32 - size) / 2.0,
                    (widget.height() as f32 - size) / 2.0,
                ));
                picture.draw(snapshot);
                snapshot.restore();
            }
            if let Some(icon) = self.icon.get() {
                widget.snapshot_child(icon, snapshot);
            }
        }
    }

    impl UsageRing {
        fn look(&self) -> Option<Look> {
            let ring = self.ring.get();
            if ring.is_empty() {
                return None;
            }
            let widget = self.obj();
            let size = widget.width().min(widget.height()) as f32;
            let width = (size * THICKNESS).round().max(1.0);
            let radius = (size - width) / 2.0;
            let text = widget.color();
            let gap = f64::from(GAP / (TAU * radius));
            let spans = ring
                .spans(gap)
                .into_iter()
                .map(|span| {
                    let colour = colour_of(span.level, span.shade, &text);
                    (span.from as f32, span.to as f32, colour)
                })
                .collect();
            Some(Look {
                spans,
                track: text.with_alpha(text.alpha() * TRACK),
                width,
                radius,
                scale: widget
                    .native()
                    .and_then(|native| native.surface())
                    .map_or(1.0, |surface| surface.scale()),
            })
        }
    }
}

glib::wrapper! {
    pub struct UsageRing(ObjectSubclass<imp::UsageRing>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl UsageRing {
    /// A ring round `icon`, which it makes room for while it shows: its CSS
    /// gives it a size then.
    pub fn new(icon: &impl IsA<gtk::Widget>) -> Self {
        let ring: Self = glib::Object::builder()
            .property("css-classes", ["claude-usage-ring"].as_slice())
            .property("halign", gtk::Align::Center)
            .property("valign", gtk::Align::Center)
            .build();
        icon.set_parent(&ring);
        let _ = ring.imp().icon.set(icon.clone().upcast());
        ring
    }

    pub fn set_ring(&self, ring: Ring) {
        if self.imp().ring.replace(ring) != ring {
            set_class(self, "drawn", !ring.is_empty());
            self.queue_draw();
        }
    }
}
