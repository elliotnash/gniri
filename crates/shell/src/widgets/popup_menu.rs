// SPDX-License-Identifier: GPL-3.0-or-later

//! The rows of a menu. Port of the kinds of item in `js/ui/popupMenu.js`
//! that gniri's menus use.
//!
//! ```text
//! button.popup-menu-item                         PopupMenuItem
//!   box.popup-menu-box                             (the item's own layout)
//!     label
//! box.popup-menu-item.popup-separator-menu-item  PopupSeparatorMenuItem
//!   label                                          its text, if it has one
//!   box.popup-separator-menu-item-separator        its line
//! box.toggle-switch                              Switch, in a row
//!   box.handle
//! ```

use gtk::prelude::*;

/// A `.popup-menu-item` row with its contents in a box.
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

/// A row that is only a text (`PopupMenuItem`). One too long for its menu
/// is cut short.
pub fn text_item(label: &str) -> gtk::Button {
    item(&[gtk::Label::builder()
        .label(label)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build()
        .upcast()])
}

/// `PopupSeparatorMenuItem`: a line, after `heading` if it has one.
pub fn separator(heading: Option<&str>) -> gtk::Box {
    let row = gtk::Box::builder()
        .css_classes(["popup-menu-item", "popup-separator-menu-item"])
        // `reactive: false`, which GNOME also passes on as `track_hover`:
        // the pointer goes through to the menu, so the line is never
        // `:hover` or `:active` and never lights up as an item does.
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

/// `Switch`, the on/off switch at the end of a row. The row is what is
/// clicked; the switch only shows the state. GNOME shows an on and an off
/// shape in it only with the "show status shapes" accessibility setting.
pub fn switch(on: bool) -> gtk::Box {
    // As wide as its style says, though its handle takes all the room in
    // it there is.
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
