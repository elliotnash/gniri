// SPDX-License-Identifier: GPL-3.0-or-later

//! One of the three parts of the bar: what is at its start, in its middle
//! and at its end.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, gsk};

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
        /// Says that nothing in it copies what is behind it. Without that,
        /// GTK traces every icon on the CPU for each frame, to find out
        /// where the compositor has to blur behind the bar.
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let content = gtk::Snapshot::new();
            self.parent_snapshot(&content);
            if let Some(content) = content.to_node() {
                let alone = gsk::IsolationNode::new(content, gsk::Isolation::COPY_PASTE);
                snapshot.append_node(alone);
            }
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
