// SPDX-License-Identifier: GPL-3.0-or-later

//! A container that asks for no width, so its parent alone decides how wide
//! it is. A child that needs more is laid out as wide as it needs and cut off.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct FitWidth {
        pub(super) child: std::cell::RefCell<Option<gtk::Widget>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for FitWidth {
        const NAME: &'static str = "GniriFitWidth";
        type Type = super::FitWidth;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for FitWidth {
        fn dispose(&self) {
            if let Some(child) = self.child.take() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for FitWidth {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let Some(child) = self.child.borrow().clone() else {
                return (0, 0, -1, -1);
            };
            if orientation == gtk::Orientation::Horizontal {
                return (0, 0, -1, -1);
            }
            let for_size = if for_size < 0 {
                -1
            } else {
                for_size.max(child.measure(gtk::Orientation::Horizontal, -1).0)
            };
            child.measure(orientation, for_size)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            if let Some(child) = self.child.borrow().as_ref() {
                let least = child.measure(gtk::Orientation::Horizontal, -1).0;
                child.allocate(width.max(least), height, baseline, None);
            }
        }
    }
}

glib::wrapper! {
    pub struct FitWidth(ObjectSubclass<imp::FitWidth>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl FitWidth {
    pub fn new(child: &impl IsA<gtk::Widget>) -> Self {
        let bin: Self = glib::Object::builder()
            .property("hexpand", true)
            .property("overflow", gtk::Overflow::Hidden)
            .build();
        child.set_parent(&bin);
        bin.imp().child.replace(Some(child.clone().upcast()));
        bin
    }
}
