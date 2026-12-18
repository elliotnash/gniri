// SPDX-License-Identifier: GPL-3.0-or-later

//! What a scrolled window scrolls, faded out toward an edge that has more
//! beyond it. Port of `StScrollViewFade` (st-scroll-view-fade.c), which
//! St's `-st-vfade-offset` sets: the fade is as long as the offset, or as
//! what is left to scroll that way if that is less.
//!
//! It sits in the viewport, under the scrollbar, which is not faded.

use std::cell::{Cell, RefCell};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct ScrollFade {
        pub(super) child: RefCell<Option<gtk::Widget>>,
        pub(super) adjustment: RefCell<Option<gtk::Adjustment>>,
        pub(super) offset: Cell<f64>,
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

            let (y, height) = (value as f32, page as f32);
            let shown = graphene::Rect::new(0.0, y, widget.width() as f32, height);
            let clear = gdk::RGBA::new(0.0, 0.0, 0.0, 0.0);
            let solid = gdk::RGBA::BLACK;
            snapshot.push_mask(gsk::MaskMode::Alpha);
            snapshot.append_linear_gradient(
                &shown,
                &graphene::Point::new(0.0, y),
                &graphene::Point::new(0.0, y + height),
                &[
                    gsk::ColorStop::new(0.0, if top > 0.0 { clear } else { solid }),
                    gsk::ColorStop::new(top, solid),
                    gsk::ColorStop::new(1.0 - bottom, solid),
                    gsk::ColorStop::new(1.0, if bottom > 0.0 { clear } else { solid }),
                ],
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
    /// Makes `child` what `scrolled` scrolls, faded over `offset` pixels.
    pub fn wrap(scrolled: &gtk::ScrolledWindow, child: &impl IsA<gtk::Widget>, offset: f64) {
        let fade: Self = glib::Object::new();
        child.set_parent(&fade);
        let imp = fade.imp();
        imp.child.replace(Some(child.clone().upcast()));
        imp.offset.set(offset);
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
    }
}
