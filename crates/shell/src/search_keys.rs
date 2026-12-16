// SPDX-License-Identifier: GPL-3.0-or-later

//! The keys the quick search and the overview's search share: the arrows
//! along the row of applications.
//!
//! The entry has the focus all along, so Left and Right are wanted twice:
//! by the text, and by the row under it. The row goes on where the text
//! ends, as in GNOME Shell (`SearchController._onKeyPress`): from the end
//! of the text Right goes to the application after the first, which is
//! what Enter takes anyway, and Left from the first is the text's again.
//! Whatever else moves the cursor is the text's alone, and takes the
//! selection back to the first result.

use gtk::gdk;
use gtk::prelude::*;

/// A step along the row of applications.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Along {
    Back,
    Forward,
}

/// Who takes a key that moves along a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taker {
    /// The text. Nothing is chosen among the results any more.
    Text,
    /// The row of applications.
    Apps(Along),
}

/// Who takes `key`, if it is one that moves along a line. `app` is the
/// application Enter would take, if it is one; `at_end` says that the
/// cursor is at the end of the text, with none of it selected; `rtl` that
/// the row goes from right to left. `None` for any other key, and for a
/// plain arrow while the selection is under the applications: that is the
/// surface's to decide.
pub fn taker(
    key: gdk::Key,
    modifiers: gdk::ModifierType,
    app: Option<usize>,
    at_end: bool,
    rtl: bool,
) -> Option<Taker> {
    let left = match key {
        gdk::Key::Left | gdk::Key::KP_Left => true,
        gdk::Key::Right | gdk::Key::KP_Right => false,
        gdk::Key::Home | gdk::Key::KP_Home | gdk::Key::End | gdk::Key::KP_End => {
            return Some(Taker::Text);
        }
        _ => return None,
    };
    if modifiers.intersects(
        gdk::ModifierType::SHIFT_MASK
            | gdk::ModifierType::CONTROL_MASK
            | gdk::ModifierType::ALT_MASK
            | gdk::ModifierType::SUPER_MASK,
    ) {
        return Some(Taker::Text);
    }
    let along = if left == rtl {
        Along::Forward
    } else {
        Along::Back
    };
    Some(match (app?, along) {
        (0, Along::Back) => Taker::Text,
        (0, Along::Forward) if !at_end => Taker::Text,
        (_, along) => Taker::Apps(along),
    })
}

/// Whether the cursor is at the end of `text`, with none of it selected.
pub fn at_end(text: &gtk::Text) -> bool {
    text.selection_bounds().is_none() && text.position() >= i32::from(text.text_length())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gdk::ModifierType as Mod;

    const PLAIN: Mod = Mod::empty();

    #[test]
    fn the_row_goes_on_where_the_text_ends() {
        let take = |key, app, at_end| taker(key, PLAIN, Some(app), at_end, false);
        let (left, right) = (gdk::Key::Left, gdk::Key::Right);
        assert_eq!(take(right, 0, true), Some(Taker::Apps(Along::Forward)));
        assert_eq!(take(right, 0, false), Some(Taker::Text), "within the text");
        assert_eq!(take(right, 2, true), Some(Taker::Apps(Along::Forward)));
        assert_eq!(take(left, 2, true), Some(Taker::Apps(Along::Back)));
        assert_eq!(take(left, 1, true), Some(Taker::Apps(Along::Back)));
        assert_eq!(take(left, 0, true), Some(Taker::Text), "into the text");
        assert_eq!(
            take(gdk::Key::KP_Right, 0, true),
            Some(Taker::Apps(Along::Forward))
        );
    }

    #[test]
    fn a_row_from_right_to_left_goes_on_to_the_left() {
        let take = |key, app| taker(key, PLAIN, Some(app), true, true);
        assert_eq!(take(gdk::Key::Left, 0), Some(Taker::Apps(Along::Forward)));
        assert_eq!(take(gdk::Key::Right, 1), Some(Taker::Apps(Along::Back)));
        assert_eq!(take(gdk::Key::Right, 0), Some(Taker::Text));
    }

    #[test]
    fn what_else_moves_the_cursor_is_the_texts() {
        for modifiers in [Mod::SHIFT_MASK, Mod::CONTROL_MASK] {
            assert_eq!(
                taker(gdk::Key::Left, modifiers, Some(2), true, false),
                Some(Taker::Text)
            );
        }
        for key in [gdk::Key::Home, gdk::Key::End] {
            assert_eq!(taker(key, PLAIN, Some(2), true, false), Some(Taker::Text));
            assert_eq!(taker(key, PLAIN, None, true, false), Some(Taker::Text));
        }
        // Caps Lock and Num Lock change nothing.
        assert_eq!(
            taker(gdk::Key::Right, Mod::LOCK_MASK, Some(0), true, false),
            Some(Taker::Apps(Along::Forward))
        );
        assert_eq!(taker(gdk::Key::Right, PLAIN, None, true, false), None);
        assert_eq!(taker(gdk::Key::Up, PLAIN, Some(0), true, false), None);
    }
}
