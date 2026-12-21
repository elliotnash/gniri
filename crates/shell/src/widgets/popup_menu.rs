// SPDX-License-Identifier: GPL-3.0-or-later

//! The frame and the rows of a menu.

use adw::prelude::*;

use super::boxpointer::Side;
use super::frosted::Frosted;
use crate::style::pixels;

/// The widest an application's or an indicator's menu is inside its frame, in
/// points: GNOME's `.app-menu { max-width: 27.25em }` at 11pt, less 14px of
/// padding and border.
pub const MAX_WIDTH: f64 = 27.25 * 11.0 - 14.0 * 0.75;

/// A menu of `items`, at most `max_width` points wide whatever they say, with what
/// it opens from on its `side`.
pub fn frame(items: &gtk::Box, class: &str, side: Side, max_width: f64) -> Frosted {
    let max_width = max_width.floor() as i32;
    let clamp = adw::Clamp::builder()
        .unit(adw::LengthUnit::Pt)
        .maximum_size(max_width)
        .tightening_threshold(max_width)
        .child(items)
        .build();
    let menu = Frosted::new(
        &["popup-menu-content", class, side.class()],
        pixels("popup-menu-radius"),
    );
    menu.append(&clamp);
    menu
}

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
