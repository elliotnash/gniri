// SPDX-License-Identifier: GPL-3.0-or-later

//! What a scrolled window scrolls, faded out toward an edge that has more
//! beyond it. The fade is as long as what is left to scroll that way, up to the
//! theme's `vfade-offset` or `hfade-offset`.
//!
//! It sits in the viewport, under the scrollbar, which is not faded.

use std::cell::{Cell, RefCell};

use adw::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

use crate::style::pixels;

const SCROLL_TIME_MS: u32 = 100;
/// Straight pieces a smooth fade is drawn with.
const SMOOTH_STEPS: u16 = 8;

/// How the content comes in over the length of the fade.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Curve {
    #[default]
    Linear,
    /// A smoothstep.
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

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct ScrollFade {
        pub(super) child: RefCell<Option<gtk::Widget>>,
        pub(super) adjustment: RefCell<Option<gtk::Adjustment>>,
        pub(super) horizontal: Cell<bool>,
        pub(super) offset: Cell<f64>,
        pub(super) curve: Cell<Curve>,
        pub(super) scrolling: RefCell<Option<adw::TimedAnimation>>,
        /// What to reveal once the frame is laid out, and whether eased.
        pub(super) revealing: RefCell<Option<(glib::WeakRef<gtk::Widget>, bool)>>,
        pub(super) after_layout: RefCell<Option<(gdk::FrameClock, glib::SignalHandlerId)>>,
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
            if let Some((clock, handler)) = self.after_layout.take() {
                clock.disconnect(handler);
            }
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
            let start = offset.min(value - adjustment.lower()).max(0.0);
            let end = offset.min(adjustment.upper() - page - value).max(0.0);
            if page <= 0.0 || start + end <= 0.0 {
                widget.snapshot_child(&child, snapshot);
                return;
            }
            let squeeze = (page / (start + end)).min(1.0);
            let (start, end) = (
                (start * squeeze / page) as f32,
                (end * squeeze / page) as f32,
            );

            let curve = self.curve.get();
            let steps = curve.steps();
            let ramp = (0..=steps).map(|step| f32::from(step) / f32::from(steps));
            let stop = |at: f32, length: f32, x: f32| {
                let alpha = if length > 0.0 { curve.at(x) } else { 1.0 };
                gsk::ColorStop::new(at, gdk::RGBA::new(0.0, 0.0, 0.0, alpha))
            };
            let mut stops: Vec<_> = ramp.clone().map(|x| stop(start * x, start, x)).collect();
            stops.extend(ramp.rev().map(|x| stop(1.0 - end * x, end, x)));

            let (at, length) = (value as f32, page as f32);
            let (bounds, from, to) = if self.horizontal.get() {
                (
                    graphene::Rect::new(at, 0.0, length, widget.height() as f32),
                    graphene::Point::new(at, 0.0),
                    graphene::Point::new(at + length, 0.0),
                )
            } else {
                (
                    graphene::Rect::new(0.0, at, widget.width() as f32, length),
                    graphene::Point::new(0.0, at),
                    graphene::Point::new(0.0, at + length),
                )
            };
            snapshot.push_mask(gsk::MaskMode::Alpha);
            snapshot.append_linear_gradient(&bounds, &from, &to, &stops);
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
    /// Makes `child` what `scrolled` scrolls, faded at its top and bottom.
    pub fn wrap(
        scrolled: &gtk::ScrolledWindow,
        child: &impl IsA<gtk::Widget>,
        curve: Curve,
    ) -> Self {
        Self::new(scrolled, child, curve, false)
    }

    /// Makes `child` what `scrolled` scrolls, faded at its left and right.
    pub fn wrap_horizontal(
        scrolled: &gtk::ScrolledWindow,
        child: &impl IsA<gtk::Widget>,
        curve: Curve,
    ) -> Self {
        Self::new(scrolled, child, curve, true)
    }

    fn new(
        scrolled: &gtk::ScrolledWindow,
        child: &impl IsA<gtk::Widget>,
        curve: Curve,
        horizontal: bool,
    ) -> Self {
        let fade: Self = glib::Object::new();
        child.set_parent(&fade);
        let imp = fade.imp();
        imp.child.replace(Some(child.clone().upcast()));
        imp.horizontal.set(horizontal);
        let token = if horizontal {
            "hfade-offset"
        } else {
            "vfade-offset"
        };
        imp.offset.set(f64::from(pixels(token)));
        imp.curve.set(curve);
        let adjustment = if horizontal {
            scrolled.hadjustment()
        } else {
            scrolled.vadjustment()
        };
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
    /// fade, where it is once the rows are laid out again.
    pub fn reveal(&self, widget: &impl IsA<gtk::Widget>, eased: bool) {
        let imp = self.imp();
        let widget = widget.upcast_ref::<gtk::Widget>();
        let Some(clock) = self.frame_clock() else {
            self.scroll_to(widget, eased);
            return;
        };
        imp.revealing.replace(Some((widget.downgrade(), eased)));
        if imp.after_layout.borrow().is_none() {
            // Run after the window's own handler: a change to the scroll
            // made while the viewport is being laid out would be lost.
            let fade = self.downgrade();
            let handler = clock.connect_layout(move |_| {
                if let Some(fade) = fade.upgrade() {
                    fade.laid_out();
                }
            });
            imp.after_layout.replace(Some((clock, handler)));
        }
        self.queue_allocate();
    }

    /// Scrolls back to the start, and forgets what was to be revealed.
    pub fn to_start(&self) {
        let imp = self.imp();
        imp.revealing.take();
        if let Some(scrolling) = imp.scrolling.take() {
            scrolling.pause();
        }
        if let Some(adjustment) = imp.adjustment.borrow().as_ref() {
            adjustment.set_value(adjustment.lower());
        }
    }

    fn laid_out(&self) {
        let imp = self.imp();
        if let Some((clock, handler)) = imp.after_layout.take() {
            clock.disconnect(handler);
        }
        if let Some((widget, eased)) = imp.revealing.take()
            && let Some(widget) = widget.upgrade()
        {
            self.scroll_to(&widget, eased);
        }
    }

    fn scroll_to(&self, widget: &gtk::Widget, eased: bool) {
        let imp = self.imp();
        let Some(adjustment) = imp.adjustment.borrow().clone() else {
            return;
        };
        let Some(bounds) = widget.compute_bounds(self) else {
            return;
        };
        let offset = imp.offset.get();
        let (start, length) = if imp.horizontal.get() {
            (bounds.x(), bounds.width())
        } else {
            (bounds.y(), bounds.height())
        };
        let start = f64::from(start);
        let end = start + f64::from(length);
        let (value, page) = (adjustment.value(), adjustment.page_size());
        let to = if start < value + offset {
            start - offset
        } else if end > value + page - offset {
            end + offset - page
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
