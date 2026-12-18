// SPDX-License-Identifier: GPL-3.0-or-later

//! What a scrolled window scrolls, faded out toward an edge that has more
//! beyond it. Port of `StScrollViewFade` (st-scroll-view-fade.c), which
//! St's `-st-vfade-offset` sets: the fade is as long as the offset, or as
//! what is left to scroll that way if that is less.
//!
//! It sits in the viewport, under the scrollbar, which is not faded.

use std::cell::{Cell, RefCell};

use adw::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

/// `ensureActorVisibleInScrollView`'s `SCROLL_TIME`.
const SCROLL_TIME_MS: u32 = 100;
/// Straight pieces a smooth fade is drawn with.
const SMOOTH_STEPS: u16 = 8;

/// How the content comes in over the length of the fade.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Curve {
    /// A scroll view's (`StScrollViewFade`).
    #[default]
    Linear,
    /// The notification list's (`MessageList.FadeEffect`): a smoothstep.
    Smooth,
}

impl Curve {
    fn at(self, x: f32) -> f32 {
        match self {
            Self::Linear => x,
            Self::Smooth => x * x * (3.0 - 2.0 * x),
        }
    }

    fn steps(self) -> u16 {
        match self {
            Self::Linear => 1,
            Self::Smooth => SMOOTH_STEPS,
        }
    }
}

/// How long the fade is: `-st-vfade-offset`.
pub fn offset() -> f64 {
    gniri_theme::token("vfade-offset")
        .and_then(|value| value.strip_suffix("px"))
        .and_then(|value| value.parse().ok())
        .unwrap_or(68.0)
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct ScrollFade {
        pub(super) child: RefCell<Option<gtk::Widget>>,
        pub(super) adjustment: RefCell<Option<gtk::Adjustment>>,
        pub(super) offset: Cell<f64>,
        pub(super) curve: Cell<Curve>,
        pub(super) scrolling: RefCell<Option<adw::TimedAnimation>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ScrollFade {
        const NAME: &'static str = "GniriScrollFade";
        type Type = super::ScrollFade;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_layout_manager_type::<gtk::BinLayout>();
        }
    }

    impl ObjectImpl for ScrollFade {
        fn dispose(&self) {
            if let Some(child) = self.child.take() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for ScrollFade {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let Some(child) = self.child.borrow().clone() else {
                return;
            };
            let Some(adjustment) = self.adjustment.borrow().clone() else {
                widget.snapshot_child(&child, snapshot);
                return;
            };
            let offset = self.offset.get();
            let (value, page) = (adjustment.value(), adjustment.page_size());
            let top = offset.min(value - adjustment.lower()).max(0.0);
            let bottom = offset.min(adjustment.upper() - page - value).max(0.0);
            if page <= 0.0 || top + bottom <= 0.0 {
                widget.snapshot_child(&child, snapshot);
                return;
            }
            let squeeze = (page / (top + bottom)).min(1.0);
            let (top, bottom) = (
                (top * squeeze / page) as f32,
                (bottom * squeeze / page) as f32,
            );

            let curve = self.curve.get();
            let steps = curve.steps();
            let ramp = (0..=steps).map(|step| f32::from(step) / f32::from(steps));
            let stop = |at: f32, length: f32, x: f32| {
                let alpha = if length > 0.0 { curve.at(x) } else { 1.0 };
                gsk::ColorStop::new(at, gdk::RGBA::new(0.0, 0.0, 0.0, alpha))
            };
            let mut stops: Vec<_> = ramp.clone().map(|x| stop(top * x, top, x)).collect();
            stops.extend(ramp.rev().map(|x| stop(1.0 - bottom * x, bottom, x)));

            let (y, height) = (value as f32, page as f32);
            snapshot.push_mask(gsk::MaskMode::Alpha);
            snapshot.append_linear_gradient(
                &graphene::Rect::new(0.0, y, widget.width() as f32, height),
                &graphene::Point::new(0.0, y),
                &graphene::Point::new(0.0, y + height),
                &stops,
            );
            snapshot.pop();
            widget.snapshot_child(&child, snapshot);
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct ScrollFade(ObjectSubclass<imp::ScrollFade>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl ScrollFade {
    /// Makes `child` what `scrolled` scrolls, faded over [`offset`].
    pub fn wrap(
        scrolled: &gtk::ScrolledWindow,
        child: &impl IsA<gtk::Widget>,
        curve: Curve,
    ) -> Self {
        let fade: Self = glib::Object::new();
        child.set_parent(&fade);
        let imp = fade.imp();
        imp.child.replace(Some(child.clone().upcast()));
        imp.offset.set(offset());
        imp.curve.set(curve);
        let adjustment = scrolled.vadjustment();
        let redraw = {
            let fade = fade.downgrade();
            move |_: &gtk::Adjustment| {
                if let Some(fade) = fade.upgrade() {
                    fade.queue_draw();
                }
            }
        };
        adjustment.connect_value_changed(redraw.clone());
        adjustment.connect_changed(redraw);
        imp.adjustment.replace(Some(adjustment));
        scrolled.set_child(Some(&fade));
        fade
    }

    /// Scrolls `widget`, somewhere in the child, into sight and out of the
    /// fade (`ensureActorVisibleInScrollView`): eased as GNOME does, or at
    /// once.
    pub fn reveal(&self, widget: &impl IsA<gtk::Widget>, eased: bool) {
        let imp = self.imp();
        let Some(adjustment) = imp.adjustment.borrow().clone() else {
            return;
        };
        let Some(bounds) = widget.compute_bounds(self) else {
            return;
        };
        let offset = imp.offset.get();
        let top = f64::from(bounds.y());
        let bottom = top + f64::from(bounds.height());
        let (value, page) = (adjustment.value(), adjustment.page_size());
        let to = if top < value + offset {
            top - offset
        } else if bottom > value + page - offset {
            bottom + offset - page
        } else {
            return;
        };
        let lower = adjustment.lower();
        let to = to.clamp(lower, (adjustment.upper() - page).max(lower));
        if let Some(scrolling) = imp.scrolling.take() {
            scrolling.pause();
        }
        if !eased {
            adjustment.set_value(to);
            return;
        }
        let scrolling = adw::TimedAnimation::builder()
            .widget(self)
            .value_from(value)
            .value_to(to)
            .duration(SCROLL_TIME_MS)
            .easing(adw::Easing::EaseOutQuad)
            .target(&adw::PropertyAnimationTarget::new(&adjustment, "value"))
            .build();
        scrolling.play();
        imp.scrolling.replace(Some(scrolling));
    }
}
