// SPDX-License-Identifier: GPL-3.0-or-later

//! The arrows beside the workspace dots: each points at a screen where a
//! Claude Code session wants the user.

use std::cell::Cell;
use std::rc::Rc;

use gniri_services::claude::Attention;
use gtk::prelude::*;

use super::marker::{LIVELY, Marker};
use crate::claude::place::Direction;
use crate::widgets::sliding;

pub struct Arrow {
    pub direction: Direction,
    pub widget: Marker,
    attention: Cell<Attention>,
}

impl Arrow {
    pub fn new(direction: Direction) -> Rc<Self> {
        let (class, label) = match direction {
            Direction::Left => ("left", "Claude Code, on the Screen to the Left"),
            Direction::Right => ("right", "Claude Code, on the Screen to the Right"),
            Direction::Up => ("up", "Claude Code, on the Screen Above"),
            Direction::Down => ("down", "Claude Code, on the Screen Below"),
        };
        let icon = gtk::Image::from_icon_name("pan-up-symbolic");
        let widget = Marker::icon(&icon, &["claude-arrow", class], LIVELY);
        widget.set_visible(false);
        widget.update_property(&[gtk::accessible::Property::Label(label)]);
        Rc::new(Self {
            direction,
            widget,
            attention: Cell::new(Attention::None),
        })
    }

    pub fn set_attention(&self, attention: Attention) {
        if self.attention.replace(attention) == attention {
            return;
        }
        // One that goes keeps its colour on the way.
        if attention != Attention::None {
            self.widget.set_attention(attention);
        }
        sliding::show(&self.widget, attention != Attention::None);
    }

    /// How wide it is within its icon.
    pub fn width(&self) -> f32 {
        match self.direction {
            Direction::Left | Direction::Right => 6.0,
            Direction::Up | Direction::Down => 10.0,
        }
    }

    pub fn points(&self) -> bool {
        self.attention.get() != Attention::None
    }
}
