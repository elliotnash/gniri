// SPDX-License-Identifier: GPL-3.0-or-later

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

use super::{View, with_sources};
use crate::menus::SearchMenuKind;
use crate::quick_search::results::{self, ShowAll, Target};
use crate::quick_search::selection::{self, Step};
use crate::quick_search::{self, Section};
use crate::search_keys::{self, Along, Taker};
use crate::widgets::set_class;

impl View {
    /// Marks what the keys moved to, and keeps it in sight. The first is
    /// shown with what is above it.
    pub(super) fn select(&self) {
        match self.mark() {
            Some((index, true)) => self.reveal(index),
            _ => self.scroll.vadjustment().set_value(0.0),
        }
    }

    /// Marks what Enter would take, and says where it is and whether it is
    /// other than the first.
    pub(super) fn mark(&self) -> Option<(usize, bool)> {
        let selected = self
            .services
            .quick_search
            .with(|state| state.selected.clone());
        let targets = self.targets.borrow();
        let only: Vec<Target> = targets.iter().map(|(target, _)| target.clone()).collect();
        let chosen = selection::chosen(&only, selected.as_ref());
        for (index, (_, widget)) in targets.iter().enumerate() {
            set_class(widget, "selected", chosen == Some(index));
        }
        chosen.map(|index| (index, chosen != selection::first(&only)))
    }

    pub(super) fn reveal(&self, index: usize) {
        if let Some((_, widget)) = self.targets.borrow().get(index) {
            self.fade.reveal(widget, false);
        }
    }

    /// Opens the application number `index`, as Enter on it does. One that
    /// is not there is no reason to do anything else.
    pub(super) fn open_app(&self, index: usize) -> glib::Propagation {
        let target = self
            .targets
            .borrow()
            .get(index)
            .map(|(target, _)| target.clone());
        if let Some(target @ Target::App(_)) = target {
            quick_search::activate(&self.services, &target, false);
        }
        glib::Propagation::Stop
    }

    pub(super) fn key(
        self: &Rc<Self>,
        key: gdk::Key,
        modifiers: gdk::ModifierType,
    ) -> glib::Propagation {
        let ctrl = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
        let targets: Vec<Target> = self
            .targets
            .borrow()
            .iter()
            .map(|(target, _)| target.clone())
            .collect();
        let selected = self
            .services
            .quick_search
            .with(|state| state.selected.clone());
        let chosen = selection::chosen(&targets, selected.as_ref());
        let go = |step: Step| {
            let at = selected
                .as_ref()
                .and_then(|selected| targets.iter().position(|target| target == selected));
            let next = selection::step(&targets, self.columns, at, step);
            self.services
                .quick_search
                .update(|state| state.selected = next.map(|index| targets[index].clone()));
            glib::Propagation::Stop
        };
        // Left and Right are the text's and the applications', which go on
        // where it ends. Under the applications they are the text's.
        let app = chosen.filter(|index| matches!(targets[*index], Target::App(_)));
        let rtl = self.results.direction() == gtk::TextDirection::Rtl;
        let at_end = search_keys::at_end(&self.text);
        match search_keys::taker(key, modifiers, app, at_end, rtl) {
            Some(Taker::Apps(Along::Back)) => return go(Step::Back),
            Some(Taker::Apps(Along::Forward)) => return go(Step::Forward),
            Some(Taker::Text) => {
                self.services
                    .quick_search
                    .update(|state| state.selected = None);
                return glib::Propagation::Proceed;
            }
            None => {}
        }
        match key {
            gdk::Key::Escape => {
                let went_back = Cell::new(false);
                self.services
                    .quick_search
                    .update(|state| went_back.set(state.back()));
                if !went_back.get() {
                    quick_search::close(&self.services);
                }
                glib::Propagation::Stop
            }
            gdk::Key::Up | gdk::Key::KP_Up => go(if ctrl {
                Step::PreviousSection
            } else {
                Step::Up
            }),
            gdk::Key::Down | gdk::Key::KP_Down => {
                go(if ctrl { Step::NextSection } else { Step::Down })
            }
            gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter => {
                let Some(target) = chosen.map(|index| &targets[index]) else {
                    return glib::Propagation::Stop;
                };
                // A header shows all of its section, or all sections again;
                // one that cannot opens its menu.
                let header = match target {
                    Target::Header(section) => self.header(section),
                    _ => None,
                };
                match (target, header) {
                    (Target::Header(section), Some((ShowAll::None, Some(menu)))) => {
                        self.open_section_menu(section, &menu);
                    }
                    (Target::Header(_), Some((ShowAll::None, None)) | None) => {}
                    (target, _) => quick_search::activate(&self.services, target, ctrl),
                }
                glib::Propagation::Stop
            }
            // The menu of the section the keys are in.
            gdk::Key::Menu | gdk::Key::F10
                if key == gdk::Key::Menu || modifiers.contains(gdk::ModifierType::SHIFT_MASK) =>
            {
                let section = chosen.and_then(|index| selection::section_of(&targets, index));
                if let Some(section) = section
                    && let Some((_, Some(menu))) = self.header(&section)
                {
                    self.open_section_menu(&section, &menu);
                }
                glib::Propagation::Stop
            }
            gdk::Key::Tab | gdk::Key::ISO_Left_Tab => {
                let forward =
                    key == gdk::Key::Tab && !modifiers.contains(gdk::ModifierType::SHIFT_MASK);
                let query = self.services.quick_search.with(|state| state.query.clone());
                let sections =
                    with_sources(&self.services, |sources| results::sections(sources, &query));
                self.services.quick_search.update(|state| {
                    let next = results::next_filter(&sections, state.filter.as_ref(), forward);
                    state.set_filter(next);
                });
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    }

    /// What a section's header has: a way to show all, and a menu.
    fn header(&self, section: &Section) -> Option<(ShowAll, Option<gtk::Button>)> {
        self.headers
            .borrow()
            .iter()
            .find(|(other, _, _)| other == section)
            .map(|(_, show_all, menu)| (*show_all, menu.clone()))
    }

    /// Opens a section's menu from the keyboard, which goes to its first
    /// item.
    fn open_section_menu(&self, section: &Section, button: &gtk::Button) {
        if let Section::Provider(provider) = section {
            self.open_menu(
                SearchMenuKind::Section(provider.clone()),
                button.upcast_ref(),
                true,
            );
        }
    }
}
