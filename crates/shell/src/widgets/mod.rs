// SPDX-License-Identifier: GPL-3.0-or-later

pub mod avatar;
pub mod backdrop;
pub mod boxpointer;
pub mod canvas;
pub mod fit_width;
pub mod frosted;
pub mod keyed;
pub mod level;
pub mod motion;
pub mod password_entry;
pub mod picture;
pub mod popup_menu;
pub mod press_drag;
pub mod scale_bin;
pub mod scroll_fade;
pub mod slider;
pub mod sliding;
pub mod snap;
pub mod square;
pub mod still;

use std::rc::Rc;

use gtk::prelude::*;

pub fn set_class(widget: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    if on {
        widget.add_css_class(class);
    } else {
        widget.remove_css_class(class);
    }
}

/// A callback that does `act` with `owner` while it lives, whatever it is
/// called with, so that it does not keep `owner` alive.
pub fn weakly<O: 'static, T: ?Sized>(
    owner: &Rc<O>,
    act: impl Fn(&Rc<O>) + 'static,
) -> impl Fn(&T) + 'static {
    let owner = Rc::downgrade(owner);
    move |_| {
        if let Some(owner) = owner.upgrade() {
            act(&owner);
        }
    }
}
