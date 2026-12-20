// SPDX-License-Identifier: GPL-3.0-or-later

//! The quick search's menus, which the stage shows under their buttons:
//! a provider's section's (⋮), with its application and a way to hide it
//! from the searches, and the help (ⓘ), with the keys and the categories
//! that were hidden. Both are in GNOME's design for its search.

use std::rc::Rc;

use gniri_services::search;
use gtk::prelude::*;

use super::{QuickSearch, Section, close, section_name};
use crate::menus::SearchMenuKind;
use crate::services::Services;
use crate::style::pixels;
use crate::widgets::boxpointer::Side;
use crate::widgets::frosted::Frosted;
use crate::widgets::popup_menu;

/// The keys the help lists, and what they do. In the keys, `+`, `/` and `–`
/// are written between keycaps; everything else is one.
const KEYS: [(&str, &str); 8] = [
    ("↑ / ↓", "Move between items"),
    ("← / →", "Move between apps"),
    ("Ctrl + ↑ / ↓", "Move between sections"),
    ("↵", "Open item"),
    ("Ctrl + ↵", "Secondary action"),
    ("Ctrl + 1 – 9", "Open app by number"),
    ("Tab", "Filter by section"),
    ("Esc", "Go back"),
];

/// Builds one of the quick search's menus, for the stage to put under its
/// button.
pub fn build(services: &Rc<Services>, kind: &SearchMenuKind) -> Frosted {
    let items = gtk::Box::builder()
        .css_classes(["quick-search-menu-items"])
        .orientation(gtk::Orientation::Vertical)
        .build();
    match kind {
        SearchMenuKind::Section(provider) => section(services, provider, &items),
        SearchMenuKind::Help => help(services, &items),
    }
    let menu = Frosted::new(
        &["popup-menu-content", "quick-search-menu", Side::Top.class()],
        pixels("popup-menu-radius"),
    );
    menu.append(&items);
    menu
}

/// A provider's section's menu.
fn section(services: &Rc<Services>, provider: &str, items: &gtk::Box) {
    let name = section_name(services, &Section::Provider(provider.to_owned()));
    let search_in = popup_menu::text_item(&format!("Search in {name}"));
    search_in.connect_clicked({
        let (services, provider) = (Rc::clone(services), provider.to_owned());
        move |_| {
            let terms = services.quick_search.with(QuickSearch::terms);
            services.search.send(search::Command::LaunchSearch {
                provider: provider.clone(),
                terms,
            });
            close(&services);
        }
    });
    items.append(&search_in);
    let hide = popup_menu::text_item("Hide Search Category");
    hide.connect_clicked({
        let (services, provider) = (Rc::clone(services), provider.to_owned());
        move |_| {
            services.menus.update(|menus| menus.close());
            let section = Section::Provider(provider.clone());
            services.quick_search.update(|state| {
                if state.filter.as_ref() == Some(&section) {
                    state.set_filter(None);
                }
            });
            services.set_search_hidden(&provider, true);
        }
    });
    items.append(&hide);
}

/// Keycaps for `keys`, written as in [`KEYS`].
fn keycaps(keys: &str) -> gtk::Box {
    let row = gtk::Box::builder()
        .css_classes(["quick-search-keycaps"])
        .valign(gtk::Align::Center)
        .build();
    for part in keys.split(' ') {
        let class = if matches!(part, "+" | "/" | "–") {
            "quick-search-key-joint"
        } else {
            "quick-search-keycap"
        };
        row.append(
            &gtk::Label::builder()
                .label(part)
                .css_classes([class])
                .build(),
        );
    }
    row
}

fn heading(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .css_classes(["quick-search-menu-heading"])
        .build()
}

/// The help: the keys, then the categories that were hidden, each with a
/// button that puts it back.
fn help(services: &Rc<Services>, items: &gtk::Box) {
    items.add_css_class("quick-search-help-menu");
    items.append(&heading("Keyboard Controls"));
    let keys = gtk::Grid::builder()
        .css_classes(["quick-search-keys"])
        .row_spacing(8)
        .column_spacing(16)
        .build();
    for (row, (key, meaning)) in (0..).zip(KEYS) {
        keys.attach(&keycaps(key), 0, row, 1, 1);
        keys.attach(
            &gtk::Label::builder()
                .label(meaning)
                .xalign(0.0)
                .hexpand(true)
                .build(),
            1,
            row,
            1,
            1,
        );
    }
    items.append(&keys);

    let hidden = services.search_hidden.get();
    if hidden.is_empty() {
        return;
    }
    let title = heading("Hidden Categories");
    let list = gtk::Box::builder()
        .css_classes(["quick-search-hidden"])
        .orientation(gtk::Orientation::Vertical)
        .build();
    for provider in hidden {
        let name = services.apps.state.with(|apps| {
            apps.app(&provider)
                .map_or_else(|| provider.clone(), |app| app.name.clone())
        });
        let row = gtk::Box::builder()
            .css_classes(["quick-search-hidden-category"])
            .build();
        row.append(
            &gtk::Label::builder()
                .label(&name)
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build(),
        );
        let show = gtk::Button::builder()
            .label("Show")
            .css_classes(["quick-search-show-category"])
            .build();
        show.connect_clicked({
            let (services, row, list, title) = (
                Rc::clone(services),
                row.downgrade(),
                list.downgrade(),
                title.downgrade(),
            );
            move |_| {
                services.set_search_hidden(&provider, false);
                let (Some(row), Some(list), Some(title)) =
                    (row.upgrade(), list.upgrade(), title.upgrade())
                else {
                    return;
                };
                list.remove(&row);
                if list.first_child().is_none() {
                    list.set_visible(false);
                    title.set_visible(false);
                }
            }
        });
        row.append(&show);
        list.append(&row);
    }
    items.append(&title);
    items.append(&list);
}
