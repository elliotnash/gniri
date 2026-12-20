// SPDX-License-Identifier: GPL-3.0-or-later

//! A widget that a function draws, as `GtkDrawingArea` is. That one draws with
//! cairo, on the CPU, and uploads the result; this one's drawing is GSK's.

use gtk::glib;
use gtk::subclass::prelude::*;

type Draw = Box<dyn Fn(&Canvas, &gtk::Snapshot)>;

mod imp {
    use std::cell::RefCell;

    use super::*;

    #[derive(Default)]
    pub struct Canvas {
        pub(super) draw: RefCell<Option<Draw>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Canvas {
        const NAME: &'static str = "GniriCanvas";
        type Type = super::Canvas;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Canvas {}

    impl WidgetImpl for Canvas {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            if let Some(draw) = &*self.draw.borrow() {
                draw(&self.obj(), snapshot);
            }
        }
    }
}

glib::wrapper! {
    pub struct Canvas(ObjectSubclass<imp::Canvas>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Canvas {
    pub fn new(class: &str, draw: impl Fn(&Self, &gtk::Snapshot) + 'static) -> Self {
        let canvas: Self = glib::Object::builder()
            .property("css-classes", [class].as_slice())
            .build();
        canvas.imp().draw.replace(Some(Box::new(draw)));
        canvas
    }
}
