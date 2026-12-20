// SPDX-License-Identifier: GPL-3.0-or-later

//! The rows of a menu.

use gtk::prelude::*;

pub fn item(children: &[gtk::Widget]) -> gtk::Button {
    let row = gtk::Box::builder().css_classes(["popup-menu-box"]).build();
    for child in children {
        row.append(child);
    }
    gtk::Button::builder()
        .css_classes(["popup-menu-item"])
        .child(&row)
        .build()
}

/// A row that is only a text, cut short if it is too long for its menu.
pub fn text_item(label: &str) -> gtk::Button {
    item(&[gtk::Label::builder()
        .label(label)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build()
        .upcast()])
}

/// A line, after `heading` if it has one.
pub fn separator(heading: Option<&str>) -> gtk::Box {
    let row = gtk::Box::builder()
        .css_classes(["popup-menu-item", "popup-separator-menu-item"])
        // So that it does not light up under the pointer as an item does.
        .can_target(false)
        .build();
    if let Some(heading) = heading {
        row.append(
            &gtk::Label::builder()
                .label(heading)
                .valign(gtk::Align::Center)
                .build(),
        );
    }
    row.append(
        &gtk::Box::builder()
            .css_classes(["popup-separator-menu-item-separator"])
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build(),
    );
    row
}

/// The switch at the end of a row. The row is what is clicked; the switch only
/// shows the state.
pub fn switch(on: bool) -> gtk::Box {
    // Said outright, or the handle's `hexpand` would widen the switch.
    let switch = gtk::Box::builder()
        .css_classes(["toggle-switch"])
        .hexpand(false)
        .valign(gtk::Align::Center)
        .build();
    if on {
        switch.set_state_flags(gtk::StateFlags::CHECKED, false);
    }
    switch.append(
        &gtk::Box::builder()
            .css_classes(["handle"])
            .hexpand(true)
            .halign(if on {
                gtk::Align::End
            } else {
                gtk::Align::Start
            })
            .valign(gtk::Align::Center)
            .build(),
    );
    switch
}
