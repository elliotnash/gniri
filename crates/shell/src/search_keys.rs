// SPDX-License-Identifier: GPL-3.0-or-later

//! The keys the quick search and the overview's search share: the arrows
//! along the row of applications, and Ctrl with a number to open one.
//!
//! The entry has the focus all along, so Left and Right are wanted twice:
//! by the text, and by the row under it. The row goes on where the text
//! ends, as in GNOME Shell (`SearchController._onKeyPress`): from the end
//! of the text Right goes to the application after the first, which is
//! what Enter takes anyway, and Left from the first is the text's again.
//! Whatever else moves the cursor is the text's alone, and takes the
//! selection back to the first result.

use std::cell::{Cell, RefCell};

use gtk::gdk;
use gtk::prelude::*;

/// As many applications have a number as there are digits for.
const NUMBERED: usize = 9;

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

/// The digit `key` types, from 1 to 9.
fn digit(key: gdk::Key) -> Option<usize> {
    let digit = key.to_unicode()?.to_digit(10)?;
    usize::try_from(digit).ok().filter(|digit| *digit > 0)
}

/// The application that Ctrl and the key just pressed ask for, counted
/// from 0. Where the digits need Shift, as on a French keyboard, their
/// keys count without it.
pub fn numbered(
    keys: &gtk::EventControllerKey,
    key: gdk::Key,
    keycode: u32,
    modifiers: gdk::ModifierType,
) -> Option<usize> {
    let held = modifiers
        & (gdk::ModifierType::SHIFT_MASK
            | gdk::ModifierType::CONTROL_MASK
            | gdk::ModifierType::ALT_MASK
            | gdk::ModifierType::SUPER_MASK);
    if held != gdk::ModifierType::CONTROL_MASK {
        return None;
    }
    let shifted = || {
        let group = i32::try_from(keys.group()).ok()?;
        keys.widget()?
            .display()
            .map_keycode(keycode)?
            .into_iter()
            .find(|(place, _)| place.group() == group && place.level() == 1)
            .and_then(|(_, key)| digit(key))
    };
    digit(key).or_else(shifted).map(|digit| digit - 1)
}

/// The numbers on the applications, which show while Ctrl is held.
#[derive(Default)]
pub struct Numbers {
    labels: RefCell<Vec<gtk::Label>>,
    shown: Cell<bool>,
}

impl Numbers {
    /// Forgets the numbers: the applications are built again.
    pub fn clear(&self) {
        self.labels.borrow_mut().clear();
    }

    /// The number of the next application, to go over its icon. None once
    /// the digits are used up.
    pub fn next(&self) -> Option<gtk::Label> {
        let mut labels = self.labels.borrow_mut();
        let number = labels.len() + 1;
        if number > NUMBERED {
            return None;
        }
        let label = gtk::Label::builder()
            .label(number.to_string())
            .css_classes(["search-number"])
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .can_target(false)
            .visible(self.shown.get())
            .build();
        labels.push(label.clone());
        Some(label)
    }

    pub fn show(&self, shown: bool) {
        if self.shown.replace(shown) != shown {
            for label in &*self.labels.borrow() {
                label.set_visible(shown);
            }
        }
    }

    /// A key was pressed. Ctrl's own event does not have it among its
    /// modifiers yet, and that it was let go may have been told to another
    /// surface, so any other key without it hides the numbers.
    pub fn pressed(&self, key: gdk::Key, modifiers: gdk::ModifierType) {
        if is_control(key) {
            self.show(true);
        } else if !modifiers.contains(gdk::ModifierType::CONTROL_MASK) {
            self.show(false);
        }
    }
}

fn is_control(key: gdk::Key) -> bool {
    matches!(key, gdk::Key::Control_L | gdk::Key::Control_R)
}

/// Hides the numbers as Ctrl is let go on `window`, or the window loses
/// the keyboard. `numbers` finds them, while there are any.
pub fn hide_on_release(
    keys: &gtk::EventControllerKey,
    window: &impl IsA<gtk::Window>,
    numbers: impl Fn(&dyn Fn(&Numbers)) + Clone + 'static,
) {
    keys.connect_key_released({
        let numbers = numbers.clone();
        move |_, key, _, _| {
            if is_control(key) {
                numbers(&|numbers| numbers.show(false));
            }
        }
    });
    window.connect_is_active_notify(move |window| {
        if !window.is_active() {
            numbers(&|numbers| numbers.show(false));
        }
    });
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

    #[test]
    fn a_number_is_a_digits_on_either_side_of_the_keyboard() {
        assert_eq!(digit(gdk::Key::_1), Some(1));
        assert_eq!(digit(gdk::Key::KP_9), Some(9));
        assert_eq!(digit(gdk::Key::_0), None);
        assert_eq!(digit(gdk::Key::a), None);
        assert_eq!(digit(gdk::Key::Left), None);
    }
}
