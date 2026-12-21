// SPDX-License-Identifier: GPL-3.0-or-later

//! A user's picture in a circle.
//!
//! The picture is the widget's background because the theme sets the size, and a
//! child would bring one of its own.

use gniri_services::user::User;
use gtk::gio;
use gtk::prelude::*;

use crate::style;

fn picture_class(name: &str) -> String {
    let safe: String = name
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .collect();
    format!("user-avatar-of-{safe}")
}

pub fn build(user: &User) -> gtk::Box {
    let avatar = gtk::Box::builder()
        .css_classes(["user-icon", "user-avatar"])
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        // Said outright, so that nothing inside can make it grow.
        .hexpand(false)
        .vexpand(false)
        .overflow(gtk::Overflow::Hidden)
        .build();
    match user.avatar.as_ref().filter(|path| path.is_file()) {
        Some(path) => {
            // GIO escapes the address.
            let class = picture_class(&user.name);
            let address = gio::File::for_path(path).uri();
            style::set_rule(
                &class,
                &format!(
                    ".user-avatar.{class} {{ background-image: url(\"{address}\"); \
                     background-size: cover; background-position: center; }}"
                ),
            );
            avatar.add_css_class(&class);
        }
        None => {
            let icon = gtk::Image::builder()
                .icon_name("avatar-default-symbolic")
                .hexpand(true)
                .build();
            avatar.append(&icon);
        }
    }
    avatar
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_name_becomes_a_plain_class() {
        assert_eq!(picture_class("ada"), "user-avatar-of-ada");
        assert_eq!(picture_class("a.b c\"}{"), "user-avatar-of-a-b-c---");
    }
}
