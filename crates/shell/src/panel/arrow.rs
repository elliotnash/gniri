// SPDX-License-Identifier: GPL-3.0-or-later

//! The arrows beside the workspace dots: each points at a screen where a
//! Claude Code session wants the user.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gniri_services::claude::Attention;

use crate::claude::place::Direction;
use crate::widgets::motion::Eased;

const FADE_DURATION_MS: u32 = 250;

pub struct Arrow {
    pub direction: Direction,
    pub widget: gtk::Image,
    opacity: Eased,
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
        let widget = gtk::Image::builder()
            .icon_name("pan-up-symbolic")
            .css_classes(["claude-arrow", class])
            .visible(false)
            .build();
        widget.update_property(&[gtk::accessible::Property::Label(label)]);
        let opacity = Eased::new(&widget, 0.0, {
            let widget = widget.clone();
            move |opacity| widget.set_opacity(opacity)
        });
        Rc::new(Self {
            direction,
            widget,
            opacity,
            attention: Cell::new(Attention::None),
        })
    }

    pub fn set_attention(&self, attention: Attention) {
        if self.attention.replace(attention) == attention {
            return;
        }
        if attention == Attention::None {
            let widget = self.widget.clone();
            self.opacity
                .ease(0.0, FADE_DURATION_MS, adw::Easing::EaseOutQuad, move || {
                    widget.set_visible(false)
                });
            return;
        }
        super::mark(&self.widget, attention);
        self.widget.set_visible(true);
        self.opacity
            .ease(1.0, FADE_DURATION_MS, adw::Easing::EaseOutQuad, || {});
    }

    pub fn points(&self) -> bool {
        self.attention.get() != Attention::None
    }
}
