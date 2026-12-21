// SPDX-License-Identifier: GPL-3.0-or-later

//! What a search found. Port of `SearchResultsView`, `GridSearchResults`,
//! `ListSearchResults` and `ProviderInfo` in `js/ui/search.js`.
//!
//! Widget tree, with the actors it stands for:
//!
//! ```text
//! box#searchResults                     SearchResultsView
//!   scrolledwindow.search-display       its scroll view
//!     clamp                             MaxWidthBox's limit
//!       box#searchResultsContent        MaxWidthBox
//!       box.search-section              GridSearchResults (applications)
//!         box.grid-search-results
//!           button.overview-tile.grid-search-result   (overview/icon.rs)
//!             label.search-number       gniri's own, while Ctrl is held
//!         box.search-section-separator
//!       box.search-section              ListSearchResults, one a provider
//!         box.search-section-content
//!           button.search-provider-icon   ProviderInfo
//!             box.list-search-provider-content
//!               image
//!               box.list-search-provider-details
//!                 label                     the application's name
//!                 label                     "3 more"
//!           box.list-search-results
//!             button.list-search-result     ListSearchResult
//!               box.list-search-result-content
//!                 box.list-search-result-title
//!                   image
//!                   label
//!                 label.list-search-result-description
//!         box.search-section-separator
//!   box.search-statusbox                "Searching" or "No results"
//!     label.search-statustext
//! ```
//!
//! The applications are found by the shell itself; everything else by the
//! applications that answer searches over D-Bus.

use std::cell::RefCell;
use std::rc::Rc;

use gniri_core::{Subscription, fill, tr, tr_n};
use gniri_services::apps;
use gniri_services::search::{self, Image, Provider, ResultItem};
use gtk::prelude::*;
use gtk::{glib, pango};

use super::icon::{self, Tile};
use super::{Found, layout};
use crate::search_keys::Numbers;
use crate::services::Services;
use crate::widgets::keyed::Keyed;
use crate::widgets::picture;
use crate::widgets::scroll_fade::{Curve, ScrollFade};
use crate::widgets::set_class;

/// `#searchResultsContent { max-width }`
const MAX_WIDTH: i32 = 1044;
/// `.grid-search-results { spacing }`
const GRID_SPACING: i32 = 30;
/// iconGrid.js `ICON_SIZE`: a result's icon is never made smaller.
const GRID_ICON_SIZE: i32 = 96;
/// `ListSearchResult.ICON_SIZE`
const LIST_ICON_SIZE: i32 = 24;
/// `ProviderInfo.PROVIDER_ICON_SIZE`
const PROVIDER_ICON_SIZE: i32 = 32;

/// `Highlighter.highlight` (js/misc/util.js): `text` as Pango markup with
/// every occurrence of a search term in bold, whatever its case.
pub fn highlight(text: &str, terms: &[String]) -> String {
    let escape = |text: &str| glib::markup_escape_text(text).to_string();
    let lower = text.to_lowercase();
    // Lower-casing can change a text's length; then the positions found in
    // one do not fit the other, and the text is shown plain.
    if lower.len() != text.len() {
        return escape(text);
    }
    let terms: Vec<String> = terms
        .iter()
        .map(|term| term.to_lowercase())
        .filter(|term| !term.is_empty())
        .collect();
    let mut markup = String::new();
    let mut at = 0;
    while at < text.len() {
        // The earliest match from here on; the longest if several start
        // at the same place.
        let next = terms
            .iter()
            .filter_map(|term| {
                lower[at..]
                    .find(term.as_str())
                    .map(|start| (at + start, term.len()))
            })
            .min_by_key(|&(start, length)| (start, std::cmp::Reverse(length)));
        let Some((start, length)) = next else {
            break;
        };
        if !text.is_char_boundary(start) || !text.is_char_boundary(start + length) {
            break;
        }
        markup.push_str(&escape(&text[at..start]));
        markup.push_str("<b>");
        markup.push_str(&escape(&text[start..start + length]));
        markup.push_str("</b>");
        at = start + length;
    }
    markup.push_str(&escape(&text[at..]));
    markup
}

/// What a part of the results shows. A part that goes on showing the same is
/// kept, and with it a press on it that is not let go yet.
#[derive(Clone, Debug, PartialEq)]
enum Part {
    /// Each application's id, name and icon.
    Apps(Vec<(String, String, Option<String>)>),
    Provider {
        id: String,
        name: String,
        icon: Option<String>,
        more: usize,
        results: Vec<Line>,
    },
}

#[derive(Clone, Debug, PartialEq)]
struct Line {
    id: String,
    name: String,
    icon: Option<Image>,
    /// The first line of its description, with the terms in bold.
    description: Option<String>,
}

impl Line {
    fn of(result: &ResultItem, terms: &[String]) -> Self {
        Self {
            id: result.id.clone(),
            name: result.name.clone(),
            icon: result.icon.clone(),
            description: result
                .description
                .as_deref()
                .and_then(|description| description.lines().next())
                .filter(|line| !line.is_empty())
                .map(|line| highlight(line, terms)),
        }
    }
}

/// A part on screen, and what the arrow keys go through in it.
#[derive(Clone)]
struct Shown {
    section: gtk::Box,
    found: Rc<[(Found, gtk::Widget)]>,
}

impl AsRef<gtk::Widget> for Shown {
    fn as_ref(&self) -> &gtk::Widget {
        self.section.upcast_ref()
    }
}

struct Inner {
    services: Rc<Services>,
    scroll: gtk::ScrolledWindow,
    fade: ScrollFade,
    content: gtk::Box,
    parts: Keyed<Part, Shown>,
    status: gtk::Box,
    status_text: gtk::Label,
    /// Every result that is shown, in the order the arrow keys take, with
    /// the widget that shows it.
    shown: RefCell<Vec<(Found, gtk::Widget)>>,
    /// The terms the results were last shown for.
    shown_for: RefCell<Vec<String>>,
    /// The applications' numbers.
    numbers: Numbers,
}

pub struct SearchResults {
    pub widget: gtk::Box,
    inner: Rc<Inner>,
    _subscriptions: Vec<Subscription>,
}

/// One list of results in its box, with the gap under it.
fn section(child: &impl IsA<gtk::Widget>) -> gtk::Box {
    let section = gtk::Box::builder()
        .css_classes(["search-section"])
        .orientation(gtk::Orientation::Vertical)
        .build();
    section.append(child);
    section.append(
        &gtk::Box::builder()
            .css_classes(["search-section-separator"])
            .build(),
    );
    section
}

impl Inner {
    /// How many applications fit the row (`GridSearchResults.
    /// _getMaxDisplayedResults`).
    fn app_columns(&self) -> usize {
        let width = match self.content.width() {
            0 => MAX_WIDTH,
            width => width,
        };
        // A tile is its icon, the label under it and the tile's padding;
        // one is measured rather than the sum trusted.
        let tile = Tile::new(GRID_ICON_SIZE);
        tile.set("", None);
        let (_, item, _, _) = tile.button.measure(gtk::Orientation::Vertical, -1);
        layout::search_columns(width, item, GRID_SPACING)
    }

    /// What a search for `terms` found: the applications, as many as fit the
    /// row, those chosen for it before and then the best matches first; then
    /// each provider that found something for the overview, not for the quick
    /// search.
    fn parts(&self, terms: &[String]) -> Vec<Part> {
        let columns = self.app_columns();
        let apps: Vec<_> = self.services.apps.state.with(|apps| {
            self.services.with_habits(|habits| {
                apps.search(&apps::terms(&terms.join(" ")), habits)
                    .into_iter()
                    .take(columns)
                    .map(|app| (app.id.clone(), app.name.clone(), app.icon.clone()))
                    .collect()
            })
        });
        let mut parts = Vec::new();
        if !apps.is_empty() {
            parts.push(Part::Apps(apps));
        }
        if !terms.is_empty() {
            self.services.search.state.with(|search| {
                parts.extend(search.shown().map(|provider: &Provider| {
                    Part::Provider {
                        id: provider.id.clone(),
                        name: provider.name.clone(),
                        icon: provider.icon.clone(),
                        more: provider.more(),
                        results: provider
                            .results
                            .iter()
                            .map(|result| Line::of(result, terms))
                            .collect(),
                    }
                }));
            });
        }
        parts
    }

    /// Opens `found` on a click on `button`.
    fn on_click(&self, button: &gtk::Button, found: Found) {
        let services = Rc::clone(&self.services);
        button.connect_clicked(move |_| {
            let terms = services.overview.with(super::Overview::terms);
            super::activate_found(&services, &found, &terms);
        });
    }

    fn build(&self, part: &Part) -> Shown {
        let mut found = Vec::new();
        let child: gtk::Widget = match part {
            Part::Apps(apps) => {
                self.numbers.clear();
                let row = gtk::Box::builder()
                    .css_classes(["grid-search-results"])
                    .halign(gtk::Align::Center)
                    .spacing(GRID_SPACING)
                    .build();
                for (id, name, icon) in apps {
                    let tile = Tile::new(GRID_ICON_SIZE);
                    tile.button.add_css_class("grid-search-result");
                    tile.set(name, icon.as_deref());
                    let app = Found::App(id.clone());
                    self.on_click(&tile.button, app.clone());
                    if let Some(number) = self.numbers.next() {
                        tile.add_overlay(&number);
                    }
                    row.append(&tile.button);
                    found.push((app, tile.button.upcast()));
                }
                row.upcast()
            }
            Part::Provider {
                id,
                name,
                icon,
                more,
                results,
            } => {
                let list = gtk::Box::builder()
                    .css_classes(["list-search-results"])
                    .orientation(gtk::Orientation::Vertical)
                    .hexpand(true)
                    .build();
                for line in results {
                    let button = self.list_result(line);
                    let result = Found::Result {
                        provider: id.clone(),
                        result: line.id.clone(),
                    };
                    self.on_click(&button, result.clone());
                    list.append(&button);
                    found.push((result, button.upcast()));
                }
                let content = gtk::Box::builder()
                    .css_classes(["search-section-content"])
                    .build();
                content.append(&self.provider_info(id, name, icon.as_deref(), *more));
                content.append(&list);
                content.upcast()
            }
        };
        Shown {
            section: section(&child),
            found: found.into(),
        }
    }

    fn provider_info(&self, id: &str, name: &str, icon: Option<&str>, more: usize) -> gtk::Button {
        let image = icon::image(PROVIDER_ICON_SIZE);
        picture::show_app(&image, icon);
        // The details are as tall as the icon; the name is in the middle
        // of what the line under it leaves.
        let details = gtk::Box::builder()
            .css_classes(["list-search-provider-details"])
            .orientation(gtk::Orientation::Vertical)
            .build();
        let label = |text: &str| {
            gtk::Label::builder()
                .label(text)
                .halign(gtk::Align::Start)
                .ellipsize(pango::EllipsizeMode::End)
                .build()
        };
        let title = label(name);
        title.set_vexpand(true);
        title.set_valign(gtk::Align::Center);
        details.append(&title);
        if more > 0 {
            details.append(&label(&fill(
                &tr_n("%d more", "%d more", more as u64),
                &[&more],
            )));
        }
        let content = gtk::Box::builder()
            .css_classes(["list-search-provider-content"])
            .build();
        content.append(&image);
        content.append(&details);
        let button = gtk::Button::builder()
            .css_classes(["search-provider-icon"])
            .child(&content)
            .valign(gtk::Align::Start)
            .focusable(false)
            .build();
        button.update_property(&[gtk::accessible::Property::Label(name)]);
        // A click opens the application on the search.
        button.connect_clicked({
            let (services, provider) = (Rc::clone(&self.services), id.to_owned());
            move |_| {
                let terms = services.overview.with(super::Overview::terms);
                services.search.send(search::Command::LaunchSearch {
                    provider: provider.clone(),
                    terms,
                });
                services.close_overview();
            }
        });
        button
    }

    fn list_result(&self, line: &Line) -> gtk::Button {
        let title = gtk::Box::builder()
            .css_classes(["list-search-result-title"])
            .valign(gtk::Align::Center)
            .build();
        // Without a picture GNOME shows none at all.
        if line.icon.is_some() {
            let image = icon::image(LIST_ICON_SIZE);
            picture::show(&image, line.icon.as_ref(), picture::UNKNOWN_APP);
            title.append(&image);
        }
        title.append(
            &gtk::Label::builder()
                .label(&line.name)
                .valign(gtk::Align::Center)
                .ellipsize(pango::EllipsizeMode::End)
                .build(),
        );
        let content = gtk::Box::builder()
            .css_classes(["list-search-result-content"])
            .halign(gtk::Align::Start)
            .build();
        content.append(&title);
        if let Some(description) = &line.description {
            content.append(
                &gtk::Label::builder()
                    .css_classes(["list-search-result-description"])
                    .label(description)
                    .use_markup(true)
                    .valign(gtk::Align::Center)
                    .ellipsize(pango::EllipsizeMode::End)
                    .build(),
            );
        }
        gtk::Button::builder()
            .css_classes(["list-search-result"])
            .child(&content)
            .focusable(false)
            .build()
    }

    /// Shows what was found, keeping the parts that show the same.
    fn rebuild(&self) {
        let terms = self.services.overview.with(super::Overview::terms);
        let parts = self.parts(&terms);
        self.parts
            .show(&parts, Part::clone, |part| self.build(part), |_, _| {});
        if !matches!(parts.first(), Some(Part::Apps(_))) {
            self.numbers.clear();
        }
        let shown: Vec<_> = parts
            .iter()
            .filter_map(|part| self.parts.get(part))
            .flat_map(|part| part.found.to_vec())
            .collect();

        // `SearchResultsView._updateSearchProgress`.
        let have_results = !shown.is_empty();
        self.scroll.set_visible(have_results);
        self.status.set_visible(!have_results);
        self.shown.replace(shown);
        self.show_status();
        // Answers that come for the same search leave the scroll alone, but
        // for what the keys are on.
        let fresh = *self.shown_for.borrow() != terms;
        self.shown_for.replace(terms);
        let chosen = self.mark();
        if fresh {
            self.scroll.vadjustment().set_value(0.0);
        } else if let Some((widget, true)) = chosen {
            self.fade.reveal(&widget, false);
        }
    }

    fn show_status(&self) {
        let searching = self.services.search.state.with(search::State::searching);
        self.status_text.set_label(&if searching {
            tr("Searching")
        } else {
            tr("No results")
        });
    }

    fn found(&self) -> Vec<Found> {
        self.shown
            .borrow()
            .iter()
            .map(|(found, _)| found.clone())
            .collect()
    }

    /// Marks the result Enter would take, unless a script typed the search,
    /// and says which it is and whether the arrow keys chose it.
    fn mark(&self) -> Option<(gtk::Widget, bool)> {
        let (selected, quiet) = self
            .services
            .overview
            .with(|overview| (overview.selected_result.clone(), overview.quiet));
        let found = self.found();
        let chosen = super::chosen(&found, selected.as_ref()).filter(|_| !quiet);
        let shown = self.shown.borrow();
        for (index, (_, widget)) in shown.iter().enumerate() {
            set_class(widget, "selected", chosen == Some(index));
        }
        let index = chosen?;
        Some((
            shown[index].1.clone(),
            selected.as_ref() == Some(&found[index]),
        ))
    }

    /// Marks what Enter would take now, and scrolls it into sight
    /// (`SearchResultsView._maybeSetInitialSelection`).
    fn select(&self) {
        if let Some((widget, _)) = self.mark() {
            self.fade.reveal(&widget, true);
        }
    }
}

impl SearchResults {
    /// The numbers on the applications.
    pub fn numbers(&self) -> &Numbers {
        &self.inner.numbers
    }

    /// The application that is result number `index`, with its tile.
    pub fn app_at(&self, index: usize) -> Option<(String, gtk::Widget)> {
        match self.inner.shown.borrow().get(index)? {
            (Found::App(app), tile) => Some((app.clone(), tile.clone())),
            (Found::Result { .. }, _) => None,
        }
    }

    /// The application whose tile `widget` is or is inside, with the tile.
    pub fn app_of(&self, widget: &gtk::Widget) -> Option<(String, gtk::Widget)> {
        let shown = self.inner.shown.borrow();
        let mut current = Some(widget.clone());
        while let Some(widget) = current {
            if let Some((Found::App(app), tile)) = shown.iter().find(|(_, tile)| *tile == widget) {
                return Some((app.clone(), tile.clone()));
            }
            current = widget.parent();
        }
        None
    }

    /// Everything that is shown, in the order the arrow keys take.
    pub fn found(&self) -> Vec<Found> {
        self.inner.found()
    }
}

pub fn build(services: &Rc<Services>) -> SearchResults {
    let content = gtk::Box::builder()
        .name("searchResultsContent")
        .orientation(gtk::Orientation::Vertical)
        .valign(gtk::Align::Start)
        .build();
    // `MaxWidthBox`: as wide as there is room, up to the theme's limit,
    // in the middle.
    let clamp = adw::Clamp::builder()
        .maximum_size(MAX_WIDTH)
        .tightening_threshold(MAX_WIDTH)
        .child(&content)
        .build();
    let scroll = gtk::ScrolledWindow::builder()
        .css_classes(["search-display"])
        .hscrollbar_policy(gtk::PolicyType::Never)
        .hexpand(true)
        .vexpand(true)
        .build();
    let fade = ScrollFade::wrap(&scroll, &clamp, Curve::Linear);
    let status_text = gtk::Label::builder()
        .css_classes(["search-statustext"])
        .build();
    let status = gtk::Box::builder()
        .css_classes(["search-statusbox"])
        .orientation(gtk::Orientation::Vertical)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .vexpand(true)
        .visible(false)
        .build();
    status.append(&status_text);

    let widget = gtk::Box::builder()
        .name("searchResults")
        .orientation(gtk::Orientation::Vertical)
        .build();
    widget.append(&scroll);
    widget.append(&status);

    let inner = Rc::new(Inner {
        services: Rc::clone(services),
        scroll,
        fade,
        parts: Keyed::new(&content),
        content,
        status,
        status_text,
        shown: RefCell::new(Vec::new()),
        shown_for: RefCell::new(Vec::new()),
        numbers: Numbers::default(),
    });

    let rebuild = {
        let inner = Rc::downgrade(&inner);
        move || {
            if let Some(inner) = inner.upgrade() {
                inner.rebuild();
            }
        }
    };
    // The quick search asks the same providers.
    let rebuild_if_searching = {
        let (services, rebuild) = (Rc::clone(services), rebuild.clone());
        move || {
            if services.overview.with(super::Overview::searching) {
                rebuild();
            }
        }
    };
    let subscriptions = vec![
        services
            .overview
            .select(|overview| overview.terms(), move |_| rebuild()),
        services.apps.state.select(|apps| apps.installed.clone(), {
            let rebuild = rebuild_if_searching.clone();
            move |_| rebuild()
        }),
        services
            .search
            .state
            .select(search::State::results, move |_| rebuild_if_searching()),
        services.search.state.select(search::State::searching, {
            let inner = Rc::downgrade(&inner);
            move |_| {
                if let Some(inner) = inner.upgrade() {
                    inner.show_status();
                }
            }
        }),
        services.overview.select(
            |overview| (overview.selected_result.clone(), overview.quiet),
            {
                let inner = Rc::downgrade(&inner);
                move |_| {
                    if let Some(inner) = inner.upgrade() {
                        inner.select();
                    }
                }
            },
        ),
    ];

    SearchResults {
        widget,
        inner,
        _subscriptions: subscriptions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terms(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn terms_are_set_in_bold_whatever_their_case() {
        assert_eq!(
            highlight("A feature rich calculator", &terms("calculator")),
            "A feature rich <b>calculator</b>"
        );
        assert_eq!(
            highlight("AWESOME calculator program", &terms("CALC awe")),
            "<b>AWE</b>SOME <b>calc</b>ulator program"
        );
        assert_eq!(highlight("Nothing here", &terms("calc")), "Nothing here");
        assert_eq!(highlight("Plain", &[]), "Plain");
    }

    #[test]
    fn markup_in_a_description_is_shown_not_obeyed() {
        assert_eq!(
            highlight("a <b>bold</b> & b", &terms("bold")),
            "a &lt;b&gt;<b>bold</b>&lt;/b&gt; &amp; b"
        );
    }

    #[test]
    fn the_longer_of_two_terms_at_one_place_wins() {
        assert_eq!(
            highlight("calculator", &terms("calc calculator")),
            "<b>calculator</b>"
        );
        // Text whose lower case is longer is left alone.
        assert_eq!(highlight("İstanbul", &terms("i")), "İstanbul");
    }
}
