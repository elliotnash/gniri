// SPDX-License-Identifier: GPL-3.0-or-later

//! One of the three parts of the bar: what is at its start, in its middle
//! and at its end.

use gtk::glib;
use gtk::subclass::prelude::*;

use crate::widgets::isolation::isolated;
use crate::widgets::sliding;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Section;

    #[glib::object_subclass]
    impl ObjectSubclass for Section {
        const NAME: &'static str = "GniriPanelSection";
        type Type = super::Section;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for Section {}

    impl WidgetImpl for Section {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            isolated(snapshot, |snapshot| self.parent_snapshot(snapshot));
        }
    }

    impl BoxImpl for Section {}
}

glib::wrapper! {
    pub struct Section(ObjectSubclass<imp::Section>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl Section {
    pub fn new(name: &str) -> Self {
        let section: Self = glib::Object::builder().property("name", name).build();
        sliding::arrange(&section, 0);
        section
    }
}
