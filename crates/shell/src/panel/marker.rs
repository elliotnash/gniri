// SPDX-License-Identifier: GPL-3.0-or-later

//! What calls the user to a Claude Code session: a workspace's dot, an arrow
//! or the indicator's icon. It bounces while a session waits. After a
//! finished turn it bounces once, and then a dot or an arrow breathes.
//!
//! CSS could animate the same, but GTK then computes the style and places
//! the parent again at every frame, for as long as the session waits.

use std::cell::{Cell, OnceCell, RefCell};

use adw::prelude::*;
use adw::subclass::prelude::*;
use gniri_services::claude::Attention;
use gtk::{gdk, glib, graphene, gsk};

/// How long a bounce takes, in seconds: the flight, then the squash.
const HOP: f64 = 1.0;
const FLIGHT: f64 = 0.9;
const HOP_HEIGHT: f64 = 4.0;
/// How long one breath takes, in or out.
const BREATH: f64 = 0.8;
/// The glow at the end of a breath in.
const GLOW_OPACITY: f64 = 0.6;
const GLOW_BLUR: f64 = 5.0;
const GLOW_SPREAD: f64 = 2.0;

/// How much a marker changes its shape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vigour {
    /// How much wider and lower it is as it lands.
    pub squash: f64,
    /// How much larger a breath makes it. Without one it does not breathe.
    pub swell: Option<f64>,
}

/// A dot or an arrow.
pub const LIVELY: Vigour = Vigour {
    squash: 0.15,
    swell: Some(0.3),
};
/// The active workspace's pill.
pub const CALM: Vigour = Vigour {
    squash: 0.07,
    swell: Some(0.12),
};
/// The indicator's icon.
pub const ICON: Vigour = Vigour {
    squash: 0.07,
    swell: None,
};

/// How a pill is filled.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pill {
    /// The widget's own opacity would have GTK draw it into an image of its
    /// own first.
    pub opacity: f64,
    /// How much white is mixed in.
    pub white: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    lift: f64,
    /// How much of the squash there is, 0 to 1.
    squash: f64,
    /// How far in a breath is, 0 to 1, before it is eased.
    breath: f64,
}

impl Pose {
    const STILL: Self = Self {
        lift: 0.0,
        squash: 0.0,
        breath: 0.0,
    };

    fn hop(at: f64) -> Self {
        if at < FLIGHT {
            let t = at / FLIGHT;
            return Self {
                lift: 4.0 * HOP_HEIGHT * t * (1.0 - t),
                ..Self::STILL
            };
        }
        let half = (HOP - FLIGHT) / 2.0;
        Self {
            squash: 1.0 - ((at - FLIGHT) / half - 1.0).abs(),
            ..Self::STILL
        }
    }

    fn breath(since: f64) -> Self {
        let breaths = since / BREATH;
        let inward = (breaths as u64).is_multiple_of(2);
        let part = breaths.fract();
        Self {
            breath: if inward { part } else { 1.0 - part },
            ..Self::STILL
        }
    }

    /// The pose `since` seconds after the marker was marked, `None` once it
    /// stands still for good.
    fn at(since: f64, attention: Attention, breathes: bool) -> Option<Self> {
        match attention {
            Attention::None => None,
            Attention::Waiting => Some(Self::hop(since % HOP)),
            Attention::Finished if since < HOP => Some(Self::hop(since)),
            Attention::Finished => breathes.then(|| Self::breath(since - HOP)),
        }
    }
}

mod imp {
    use super::*;

    pub struct Marker {
        /// What it shows. Without it is a pill in the text colour.
        pub(super) icon: OnceCell<gtk::Image>,
        pub(super) pill: Cell<Pill>,
        pub(super) attention: Cell<Attention>,
        pub(super) vigour: Cell<Vigour>,
        pose: Cell<Pose>,
        started: Cell<Option<i64>>,
        tick: RefCell<Option<gtk::TickCallbackId>>,
    }

    impl Default for Marker {
        fn default() -> Self {
            Self {
                icon: OnceCell::new(),
                pill: Cell::new(Pill {
                    opacity: 1.0,
                    white: 0.0,
                }),
                attention: Cell::new(Attention::None),
                vigour: Cell::new(LIVELY),
                pose: Cell::new(Pose::STILL),
                started: Cell::new(None),
                tick: RefCell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Marker {
        const NAME: &'static str = "GniriMarker";
        type Type = super::Marker;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_layout_manager_type::<gtk::BinLayout>();
        }
    }

    impl ObjectImpl for Marker {
        fn dispose(&self) {
            self.stop();
            if let Some(icon) = self.icon.get() {
                icon.unparent();
            }
        }
    }

    impl Marker {
        fn set_pose(&self, pose: Pose) {
            if self.pose.replace(pose) != pose {
                self.obj().queue_draw();
            }
        }

        fn stop(&self) {
            if let Some(tick) = self.tick.take() {
                tick.remove();
            }
        }

        /// Begins to move as it is marked, from the start.
        pub(super) fn start(&self) {
            self.started.set(None);
            let obj = self.obj();
            if self.attention.get() == Attention::None || !obj.is_mapped() {
                self.stop();
                self.set_pose(Pose::STILL);
                return;
            }
            if self.tick.borrow().is_some() {
                return;
            }
            let tick = obj.add_tick_callback(|marker, clock| marker.imp().step(clock));
            self.tick.replace(Some(tick));
        }

        fn step(&self, clock: &gdk::FrameClock) -> glib::ControlFlow {
            let now = clock.frame_time();
            let started = self.started.get().unwrap_or(now);
            self.started.set(Some(started));
            let since = (now - started) as f64 / 1_000_000.0;
            let pose = Some(self.obj().settings())
                .filter(|settings| settings.is_gtk_enable_animations())
                .and_then(|_| {
                    let breathes = self.vigour.get().swell.is_some();
                    Pose::at(since, self.attention.get(), breathes)
                });
            self.set_pose(pose.unwrap_or(Pose::STILL));
            if pose.is_some() {
                return glib::ControlFlow::Continue;
            }
            // GTK removes the callback itself.
            self.tick.take();
            glib::ControlFlow::Break
        }

        /// Draws the pill, `scale` times as large around the origin. Scaling
        /// the snapshot instead would leave the glow's size as it was.
        fn draw_pill(&self, snapshot: &gtk::Snapshot, scale: (f32, f32), breath: f64) {
            let obj = self.obj();
            let Pill { opacity, white } = self.pill.get();
            let (opacity, white) = (opacity as f32, white as f32);
            let (width, height) = (obj.width() as f32, obj.height() as f32);
            let radius = width.min(height) / 2.0;
            let corner = graphene::Size::new(radius * scale.0, radius * scale.1);
            let (width, height) = (width * scale.0, height * scale.1);
            let bounds = graphene::Rect::new(-width / 2.0, -height / 2.0, width, height);
            let shape = gsk::RoundedRect::new(bounds, corner, corner, corner, corner);
            let colour = obj.color();
            if breath > 0.0 {
                let alpha = (GLOW_OPACITY * breath) as f32 * opacity;
                snapshot.append_outset_shadow(
                    &shape,
                    &colour.with_alpha(colour.alpha() * alpha),
                    0.0,
                    0.0,
                    (GLOW_SPREAD * breath) as f32 * scale.0,
                    (GLOW_BLUR * breath) as f32 * scale.0,
                );
            }
            let lighter = |part: f32| part + (1.0 - part) * white;
            let fill = gdk::RGBA::new(
                lighter(colour.red()),
                lighter(colour.green()),
                lighter(colour.blue()),
                colour.alpha() * opacity,
            );
            snapshot.push_rounded_clip(&shape);
            snapshot.append_color(&fill, &bounds);
            snapshot.pop();
        }

        /// An arrow is thinner than a dot and its shadow has no spread: two
        /// on top of each other glow as a dot's does.
        fn draw_icon(&self, icon: &gtk::Image, snapshot: &gtk::Snapshot, breath: f64) {
            if breath > 0.0 {
                let colour = self.obj().color();
                let glow = gsk::Shadow::new(
                    colour.with_alpha(colour.alpha() * breath as f32),
                    0.0,
                    0.0,
                    (GLOW_BLUR * breath) as f32,
                );
                snapshot.push_shadow(&[glow, glow]);
            }
            self.obj().snapshot_child(icon, snapshot);
            if breath > 0.0 {
                snapshot.pop();
            }
        }
    }

    impl WidgetImpl for Marker {
        fn map(&self) {
            self.parent_map();
            self.start();
        }

        fn unmap(&self) {
            self.parent_unmap();
            self.stop();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let (pose, vigour) = (self.pose.get(), self.vigour.get());
            let breath = match pose.breath {
                0.0 => 0.0,
                breath => adw::Easing::EaseInOut.ease(breath),
            };
            let swell = 1.0 + vigour.swell.unwrap_or(0.0) * breath;
            let squash = vigour.squash * pose.squash;
            let scale = ((swell + squash) as f32, (swell - squash) as f32);
            let (x, y) = (obj.width() as f32 / 2.0, obj.height() as f32 / 2.0);
            snapshot.save();
            snapshot.translate(&graphene::Point::new(x, y - pose.lift as f32));
            if let Some(icon) = self.icon.get() {
                snapshot.scale(scale.0, scale.1);
                snapshot.translate(&graphene::Point::new(-x, -y));
                self.draw_icon(icon, snapshot, breath);
            } else {
                self.draw_pill(snapshot, scale, breath);
            }
            snapshot.restore();
        }
    }
}

glib::wrapper! {
    pub struct Marker(ObjectSubclass<imp::Marker>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Marker {
    /// A pill as large as it is asked to be, in the colour the theme gives
    /// its text.
    pub fn pill(classes: &[&str]) -> Self {
        glib::Object::builder()
            .property("css-classes", classes)
            .build()
    }

    pub fn icon(icon: gtk::Image, classes: &[&str], vigour: Vigour) -> Self {
        let marker = Self::pill(classes);
        icon.set_parent(&marker);
        marker.imp().vigour.set(vigour);
        let _ = marker.imp().icon.set(icon);
        marker
    }

    pub fn attention(&self) -> Attention {
        self.imp().attention.get()
    }

    /// Marks it with the theme's colour for `attention` and has it move so.
    pub fn set_attention(&self, attention: Attention) {
        if self.imp().attention.replace(attention) != attention {
            super::mark(self, attention);
            self.imp().start();
        }
    }

    /// Changes how much it moves, from the start.
    pub fn set_vigour(&self, vigour: Vigour) {
        if self.imp().vigour.replace(vigour) != vigour {
            self.imp().start();
        }
    }

    pub fn set_pill(&self, pill: Pill) {
        // The end of an ease moves by less than a screen shows.
        let visible = |part: f64| (part * 255.0).round() / 255.0;
        let pill = Pill {
            opacity: visible(pill.opacity),
            white: visible(pill.white),
        };
        if self.imp().pill.replace(pill) != pill {
            self.queue_draw();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(since: f64, attention: Attention) -> [f64; 3] {
        let pose = Pose::at(since, attention, true).expect("it moves");
        [pose.lift, pose.squash, pose.breath].map(|value| (value * 100.0).round() / 100.0)
    }

    #[test]
    fn a_waiting_marker_keeps_bouncing() {
        for second in [0.0, 1.0, 7.0] {
            assert_eq!(at(second, Attention::Waiting), [0.0, 0.0, 0.0]);
            assert_eq!(at(second + 0.45, Attention::Waiting), [4.0, 0.0, 0.0]);
            assert_eq!(at(second + 0.95, Attention::Waiting), [0.0, 1.0, 0.0]);
        }
    }

    #[test]
    fn a_finished_one_bounces_once_and_then_breathes() {
        assert_eq!(at(0.45, Attention::Finished), [4.0, 0.0, 0.0]);
        assert_eq!(at(1.0, Attention::Finished), [0.0, 0.0, 0.0]);
        assert_eq!(at(1.4, Attention::Finished), [0.0, 0.0, 0.5]);
        assert_eq!(at(1.8, Attention::Finished), [0.0, 0.0, 1.0]);
        assert_eq!(at(2.4, Attention::Finished), [0.0, 0.0, 0.25]);
        assert_eq!(Pose::at(1.5, Attention::Finished, false), None);
    }
}
