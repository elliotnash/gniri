// SPDX-License-Identifier: GPL-3.0-or-later

//! Widgets shared by several parts of the shell.

pub mod avatar;
pub mod backdrop;
pub mod boxpointer;
pub mod canvas;
pub mod frosted;
pub mod level;
pub mod motion;
pub mod password_entry;
pub mod picture;
pub mod popup_menu;
pub mod scale_bin;
pub mod scroll_fade;
pub mod slider;
pub mod sliding;
pub mod snap;
pub mod square;
pub mod still;

use gtk::prelude::*;

pub fn set_class(widget: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    if on {
        widget.add_css_class(class);
    } else {
        widget.remove_css_class(class);
    }
}
