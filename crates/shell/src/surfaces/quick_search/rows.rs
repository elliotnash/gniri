// SPDX-License-Identifier: GPL-3.0-or-later

use std::cell::RefCell;
use std::rc::Rc;

use gniri_core::tr;
use gniri_services::claude::{self, Attention};
use gniri_services::search;
use gtk::prelude::*;
use gtk::{gio, glib, pango};

use super::{APP_SPACING, APP_TILE_WIDTH, View, with_sources};
use crate::menus::SearchMenuKind;
use crate::overview::icon as app_icon;
use crate::overview::search_results::highlight;
use crate::quick_search::actions::Action;
use crate::quick_search::results::{self, Block, ShowAll, Status, Target};
use crate::quick_search::{self, Section, section_name};
use crate::widgets::keyed::Keyed;
use crate::widgets::picture;
use crate::widgets::set_class;

const APP_ICON_SIZE: i32 = 64;
/// A result's picture, and the symbolic icon in a round badge instead.
const ROW_ICON_SIZE: i32 = 32;
const SYMBOL_SIZE: i32 = 16;
/// `.quick-search-card-button { min-width }`, and its card's padding.
const CARD_BUTTON_SIZE: i32 = 36;
const CARD_BUTTON_MARGIN: i32 = 14;

fn label(text: &str, class: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .css_classes([class])
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::End)
        // The card's width decides, not the text's.
        .max_width_chars(1)
        .hexpand(true)
        .build()
}

/// A symbolic icon in a round badge: the image is the badge, and draws
/// its icon in its middle.
fn symbol(name: &str) -> gtk::Widget {
    gtk::Image::builder()
        .icon_name(name)
        .pixel_size(SYMBOL_SIZE)
        .css_classes(["quick-search-symbol"])
        .valign(gtk::Align::Center)
        .build()
        .upcast()
}

/// What a row shows. A row that goes on showing the same is kept, and with it
/// a press on it that is not let go yet.
#[derive(Clone, Debug, PartialEq)]
struct Look {
    icon: Icon,
    title: String,
    /// In markup.
    description: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
enum Icon {
    App(Option<String>),
    Symbol(&'static str),
    /// As `gio::Icon` writes it.
    File(Option<String>),
    Provider(Option<search::Image>),
}

impl Icon {
    fn widget(&self) -> gtk::Widget {
        match self {
            Self::App(icon) => {
                let image = app_icon::image(ROW_ICON_SIZE);
                picture::show_app(&image, icon.as_deref());
                image.upcast()
            }
            Self::Symbol(name) => symbol(name),
            Self::File(icon) => {
                let image = app_icon::image(ROW_ICON_SIZE);
                match icon.as_deref().map(gio::Icon::for_string) {
                    Some(Ok(icon)) => image.set_from_gicon(&icon),
                    _ => image.set_icon_name(Some("text-x-generic")),
                }
                image.upcast()
            }
            // A symbolic icon goes in a badge.
            Self::Provider(icon) => {
                let image = app_icon::image(ROW_ICON_SIZE);
                if picture::show(&image, icon.as_ref(), picture::UNKNOWN_APP) {
                    image.set_pixel_size(SYMBOL_SIZE);
                    image.add_css_class("quick-search-symbol");
                }
                image.upcast()
            }
        }
    }
}

/// A line of a list, or a card.
fn row(look: &Look, classes: &[&str]) -> gtk::Button {
    let text = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .build();
    text.append(&label(&look.title, "quick-search-title"));
    if let Some(markup) = &look.description {
        let line = label("", "quick-search-description");
        line.set_markup(markup);
        text.append(&line);
    }
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    content.append(&look.icon.widget());
    content.append(&text);
    gtk::Button::builder()
        .css_classes(classes)
        .child(&content)
        .focusable(false)
        .build()
}

/// A block of results as far as it shows. One that goes on showing the same
/// is kept; a section is kept line by line.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Part {
    /// Each application's id, name and icon.
    Apps(Vec<(String, String, Option<String>)>),
    Calculation {
        target: Target,
        expression: String,
        answer: String,
    },
    Action(Action),
    Section(Section),
    Status(Status),
    /// What its row says.
    Web(String),
}

/// A block of results on the card.
#[derive(Clone)]
pub(super) struct Shown {
    widget: gtk::Widget,
    /// What the keys go through in it, but for a section's.
    targets: Rc<[(Target, gtk::Widget)]>,
    lines: Option<Rc<Keyed<Line, Drawn>>>,
}

impl AsRef<gtk::Widget> for Shown {
    fn as_ref(&self) -> &gtk::Widget {
        &self.widget
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Line {
    Header {
        title: String,
        show_all: ShowAll,
        menu: bool,
    },
    Row(Target, Look),
}

/// A line of a section, with its header's menu.
#[derive(Clone)]
struct Drawn {
    widget: gtk::Widget,
    menu: Option<gtk::Button>,
}

impl AsRef<gtk::Widget> for Drawn {
    fn as_ref(&self) -> &gtk::Widget {
        &self.widget
    }
}

/// What the keys go through and the sections' headers, as they are shown.
#[derive(Default)]
struct Found {
    targets: Vec<(Target, gtk::Widget)>,
    headers: Vec<(Section, ShowAll, Option<gtk::Button>)>,
}

impl View {
    pub(super) fn rebuild(self: &Rc<Self>) {
        self.pending.set(false);
        if self.closed.get() {
            return;
        }
        let (query, filter) = self
            .services
            .quick_search
            .with(|state| (state.query.clone(), state.filter.clone()));
        let (blocks, sections) = with_sources(&self.services, |sources| {
            results::blocks(sources, &query, filter.as_ref(), self.columns)
        });
        let without_results = |block: &Block| matches!(block, Block::Status(_));
        self.without_results.set(blocks.iter().any(without_results));
        // Results that come for the same search leave the scroll alone, but
        // for what the keys are on.
        let built_for = Some((query.clone(), filter.clone()));
        let fresh = *self.built_for.borrow() != built_for;
        self.built_for.replace(built_for);
        self.build_filters(sections, filter.as_ref(), fresh);

        let terms: Vec<String> = query.split_whitespace().map(str::to_owned).collect();
        let parts: Vec<(Part, &Block)> = blocks
            .iter()
            .map(|block| (self.part(block, &query), block))
            .collect();
        let found = RefCell::new(Found::default());
        self.parts.show(
            &parts,
            |(part, _)| part.clone(),
            |(part, _)| self.build(part),
            |shown, (_, block)| match (&shown.lines, block) {
                (
                    Some(lines),
                    Block::Section {
                        section,
                        show_all,
                        rows,
                    },
                ) => self.show_lines(lines, section, *show_all, rows, &terms, &found),
                _ => found
                    .borrow_mut()
                    .targets
                    .extend(shown.targets.iter().cloned()),
            },
        );
        if !blocks
            .iter()
            .any(|block| matches!(block, Block::Apps { .. }))
        {
            self.numbers.clear();
        }
        let found = found.into_inner();
        self.headers.replace(found.headers);
        self.scroll.set_visible(!blocks.is_empty());
        self.targets.replace(found.targets);
        match self.mark() {
            _ if fresh => self.fade.to_start(),
            Some((index, true)) => self.reveal(index),
            _ => {}
        }
    }

    /// The filters: one a section that found something, while there is
    /// more than one of them or one is chosen.
    fn build_filters(
        self: &Rc<Self>,
        mut sections: Vec<Section>,
        filter: Option<&Section>,
        fresh: bool,
    ) {
        if let Some(filter) = filter
            && !sections.contains(filter)
        {
            sections.push(filter.clone());
        }
        self.filters_scroll
            .set_visible(sections.len() > 1 || filter.is_some());
        self.filters.show(
            &sections,
            Section::clone,
            |section| {
                let button = gtk::Button::builder()
                    .css_classes(["quick-search-filter"])
                    .focusable(false)
                    .build();
                button.connect_clicked({
                    let (services, section) = (Rc::clone(&self.services), section.clone());
                    move |_| {
                        services.quick_search.update(|state| {
                            let chosen = state.filter.as_ref() == Some(&section);
                            state.set_filter((!chosen).then(|| section.clone()));
                        });
                    }
                });
                button
            },
            |button, section| {
                button.set_label(&section_name(&self.services, section));
                let selected = filter == Some(section);
                set_class(button, "selected", selected);
                if fresh && selected {
                    self.filters_fade.reveal(button, true);
                }
            },
        );
        if fresh && filter.is_none() {
            self.filters_fade.to_start();
        }
    }

    /// Runs `target` on a click, or with `second` its second action.
    fn on_click(&self, button: &gtk::Button, target: Target, second: bool) {
        let services = Rc::clone(&self.services);
        button.connect_clicked(move |_| quick_search::activate(&services, &target, second));
    }

    fn part(&self, block: &Block, query: &str) -> Part {
        match block {
            Block::Apps { apps, .. } => Part::Apps(self.services.apps.state.with(|state| {
                apps.iter()
                    .map(|id| match state.app(id) {
                        Some(app) => (id.clone(), app.name.clone(), app.icon.clone()),
                        None => (id.clone(), id.clone(), None),
                    })
                    .collect()
            })),
            Block::Calculation { provider, result } => Part::Calculation {
                target: Target::Calculation {
                    provider: provider.clone(),
                    result: result.id.clone(),
                },
                expression: format!("{} =", result.name),
                answer: result
                    .description
                    .as_deref()
                    .map(|line| line.trim().trim_start_matches('=').trim())
                    .filter(|line| !line.is_empty())
                    .or(result.clipboard_text.as_deref())
                    .unwrap_or_default()
                    .to_owned(),
            },
            Block::Action(action) => Part::Action(*action),
            Block::Section { section, .. } => Part::Section(section.clone()),
            Block::Status(status) => Part::Status(*status),
            Block::Web => Part::Web(format!("Search the web for “{}”", query.trim())),
        }
    }

    fn build(self: &Rc<Self>, part: &Part) -> Shown {
        let shown = |widget: &gtk::Widget, targets: Vec<(Target, gtk::Widget)>| Shown {
            widget: widget.clone(),
            targets: targets.into(),
            lines: None,
        };
        match part {
            Part::Apps(apps) => {
                let grid = gtk::Grid::builder()
                    .css_classes(["quick-search-apps"])
                    .column_spacing(APP_SPACING)
                    .row_spacing(APP_SPACING)
                    .halign(gtk::Align::Center)
                    .build();
                self.numbers.clear();
                let mut targets = Vec::new();
                for (index, (id, name, icon)) in apps.iter().enumerate() {
                    let tile = self.app_tile(id, name, icon.as_deref());
                    let (column, line) = (index % self.columns, index / self.columns);
                    // At most a few hundred: they fit an i32.
                    grid.attach(&tile, column as i32, line as i32, 1, 1);
                    targets.push((Target::App(id.clone()), tile.upcast()));
                }
                shown(grid.upcast_ref(), targets)
            }
            Part::Calculation {
                target,
                expression,
                answer,
            } => {
                let text = gtk::Box::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .hexpand(true)
                    .build();
                let expression = label(expression, "quick-search-expression");
                let answer = label(answer, "quick-search-answer");
                for line in [&expression, &answer] {
                    line.set_xalign(0.5);
                    text.append(line);
                }
                let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                let room = || gtk::Box::builder().width_request(CARD_BUTTON_SIZE).build();
                // On both sides, so the answer is in the middle.
                content.append(&room());
                content.append(&text);
                content.append(&room());
                let card = gtk::Button::builder()
                    .css_classes(["quick-search-card", "quick-search-calculation"])
                    .child(&content)
                    .focusable(false)
                    .build();
                self.on_click(&card, target.clone(), false);
                let open = gtk::Button::builder()
                    .css_classes(["quick-search-card-button"])
                    .icon_name("accessories-calculator-symbolic")
                    .halign(gtk::Align::End)
                    .valign(gtk::Align::Center)
                    .margin_end(CARD_BUTTON_MARGIN)
                    .focusable(false)
                    .build();
                self.tips.name(&open, "Open in Calculator");
                self.on_click(&open, target.clone(), true);
                // Not inside the card: a GTK button takes the clicks on any
                // button it holds.
                let overlay = gtk::Overlay::builder().child(&card).build();
                overlay.add_overlay(&open);
                shown(overlay.upcast_ref(), vec![(target.clone(), card.upcast())])
            }
            Part::Action(action) => {
                let look = Look {
                    icon: Icon::Symbol(action.icon()),
                    title: action.name(),
                    description: None,
                };
                let card = row(&look, &["quick-search-card", "quick-search-action"]);
                self.on_click(&card, Target::Action(*action), false);
                shown(
                    card.upcast_ref(),
                    vec![(Target::Action(*action), card.clone().upcast())],
                )
            }
            Part::Section(_) => {
                let widget = gtk::Box::builder()
                    .css_classes(["quick-search-section"])
                    .orientation(gtk::Orientation::Vertical)
                    .build();
                Shown {
                    lines: Some(Rc::new(Keyed::new(&widget))),
                    ..shown(widget.upcast_ref(), Vec::new())
                }
            }
            Part::Status(status) => {
                let text = match status {
                    Status::Searching => tr("Searching"),
                    Status::NoResults => tr("No results"),
                };
                let status = label(&text, "quick-search-status");
                status.set_xalign(0.5);
                shown(status.upcast_ref(), Vec::new())
            }
            Part::Web(title) => {
                let look = Look {
                    icon: Icon::Symbol("web-browser-symbolic"),
                    title: title.clone(),
                    description: None,
                };
                let card = row(&look, &["quick-search-card", "quick-search-web"]);
                self.on_click(&card, Target::Web, false);
                shown(
                    card.upcast_ref(),
                    vec![(Target::Web, card.clone().upcast())],
                )
            }
        }
    }

    fn app_tile(&self, id: &str, name: &str, icon: Option<&str>) -> gtk::Button {
        let image = app_icon::image(APP_ICON_SIZE);
        picture::show_app(&image, icon);
        let name_label = label(name, "quick-search-app-name");
        name_label.set_xalign(0.5);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        content.append(&image);
        content.append(&name_label);
        let overlay = gtk::Overlay::builder().child(&content).build();
        if let Some(number) = self.numbers.next() {
            overlay.add_overlay(&number);
        }
        let tile = gtk::Button::builder()
            .css_classes(["quick-search-app"])
            .child(&overlay)
            .width_request(APP_TILE_WIDTH)
            .focusable(false)
            .build();
        tile.update_property(&[gtk::accessible::Property::Label(name)]);
        self.on_click(&tile, Target::App(id.to_owned()), false);
        tile
    }

    fn show_lines(
        self: &Rc<Self>,
        lines: &Keyed<Line, Drawn>,
        section: &Section,
        show_all: ShowAll,
        rows: &[Target],
        terms: &[String],
        found: &RefCell<Found>,
    ) {
        let header = Line::Header {
            title: section_name(&self.services, section),
            show_all,
            menu: self.has_menu(section),
        };
        let items: Vec<Line> =
            std::iter::once(header)
                .chain(rows.iter().filter_map(|target| {
                    Some(Line::Row(target.clone(), self.look(target, terms)?))
                }))
                .collect();
        lines.show(
            &items,
            Line::clone,
            |line| self.draw(section, line),
            |drawn, line| {
                let mut found = found.borrow_mut();
                let target = match line {
                    Line::Header { show_all, .. } => {
                        found
                            .headers
                            .push((section.clone(), *show_all, drawn.menu.clone()));
                        Target::Header(section.clone())
                    }
                    Line::Row(target, _) => target.clone(),
                };
                found.targets.push((target, drawn.widget.clone()));
            },
        );
    }

    /// A provider's section has a menu: its application, and hiding it.
    /// Files has a path that was typed even if it is no provider.
    fn has_menu(&self, section: &Section) -> bool {
        let Section::Provider(id) = section else {
            return false;
        };
        self.services
            .search
            .state
            .with(|search| search.providers.iter().any(|provider| provider.id == *id))
    }

    fn draw(self: &Rc<Self>, section: &Section, line: &Line) -> Drawn {
        match line {
            Line::Header {
                title,
                show_all,
                menu,
            } => self.draw_header(section, title, *show_all, *menu),
            Line::Row(target, look) => {
                let row = row(look, &["quick-search-row"]);
                self.on_click(&row, target.clone(), false);
                Drawn {
                    widget: row.upcast(),
                    menu: None,
                }
            }
        }
    }

    fn draw_header(
        self: &Rc<Self>,
        section: &Section,
        title: &str,
        show_all: ShowAll,
        menu: bool,
    ) -> Drawn {
        let header = gtk::Box::builder()
            .css_classes(["quick-search-section-header"])
            .build();
        header.append(&label(title, "quick-search-section-title"));
        let toggle = match show_all {
            ShowAll::None => None,
            ShowAll::Show => Some("Show All"),
            ShowAll::Hide => Some("Hide All"),
        };
        if let Some(text) = toggle {
            let button = gtk::Button::builder()
                .css_classes(["quick-search-show-all"])
                .label(text)
                .valign(gtk::Align::Center)
                .focusable(false)
                .build();
            self.on_click(&button, Target::Header(section.clone()), false);
            header.append(&button);
        }
        let menu = match section {
            Section::Provider(provider) if menu => {
                let menu = gtk::Button::builder()
                    .css_classes(["quick-search-section-menu"])
                    .icon_name("view-more-symbolic")
                    .valign(gtk::Align::Center)
                    .focusable(false)
                    .build();
                self.tips.name(&menu, "More options");
                menu.connect_clicked({
                    let (view, provider) = (Rc::downgrade(self), provider.clone());
                    move |menu| {
                        if let Some(view) = view.upgrade() {
                            let kind = SearchMenuKind::Section(provider.clone());
                            view.open_menu(kind, menu.upcast_ref(), false);
                        }
                    }
                });
                header.append(&menu);
                Some(menu)
            }
            _ => None,
        };
        Drawn {
            widget: header.upcast(),
            menu,
        }
    }

    /// What a line of a section shows: a window, a path's file or folder,
    /// or a provider's result.
    fn look(&self, target: &Target, terms: &[String]) -> Option<Look> {
        match target {
            Target::Window(id) => {
                let window = self
                    .services
                    .niri
                    .with(|niri| niri.windows.iter().find(|window| window.id == *id).cloned())?;
                let app = self
                    .services
                    .apps
                    .state
                    .with(|apps| apps.app_of_window(&window).cloned());
                let icon = Icon::App(app.as_ref().and_then(|app| app.icon.clone()));
                let app_name = app
                    .map(|app| app.name)
                    .or(window.app_id.clone())
                    .unwrap_or_default();
                Some(Look {
                    icon,
                    title: window.title.clone().unwrap_or_else(|| app_name.clone()),
                    description: Some(highlight(&app_name, terms)),
                })
            }
            Target::Session(id) => {
                let session = self
                    .services
                    .claude
                    .state
                    .with(|state| state.session(id).cloned())?;
                let now = self.services.unix_now();
                let what = match session.attention() {
                    Attention::Waiting => session
                        .waiting_for
                        .clone()
                        .unwrap_or_else(|| "waiting".to_owned()),
                    Attention::Finished => "finished".to_owned(),
                    Attention::None if session.status == claude::Status::Working => {
                        "working".to_owned()
                    }
                    Attention::None => crate::claude::age(session.since, now),
                };
                Some(Look {
                    icon: Icon::Symbol("claude-symbolic"),
                    title: session.name.clone(),
                    description: Some(format!(
                        "{} · {}",
                        highlight(&session.folder(), terms),
                        glib::markup_escape_text(&what)
                    )),
                })
            }
            Target::Resume(id) => {
                let past = self
                    .services
                    .claude
                    .state
                    .with(|state| state.history.iter().find(|past| past.id == *id).cloned())?;
                let now = self.services.unix_now();
                Some(Look {
                    icon: Icon::Symbol("document-open-recent-symbolic"),
                    title: past.title.clone(),
                    description: Some(format!(
                        "Resume · {} · {}",
                        highlight(&claude::folder_name(&past.cwd), terms),
                        crate::claude::age(past.modified * 1000, now)
                    )),
                })
            }
            Target::NewSession { project, prompt } => Some(Look {
                icon: Icon::Symbol("list-add-symbolic"),
                title: format!("New Session in {}", claude::folder_name(project)),
                description: Some(glib::markup_escape_text(prompt).into()),
            }),
            Target::Place(place) => Some(Look {
                icon: Icon::File(place.icon.clone()),
                title: place.name(),
                description: place
                    .description()
                    .map(|text| glib::markup_escape_text(&text).into()),
            }),
            Target::Result { provider, result } => {
                let item = self.services.search.state.with(|search| {
                    search
                        .providers
                        .iter()
                        .find(|other| other.id == *provider)?
                        .results
                        .iter()
                        .find(|other| other.id == *result)
                        .cloned()
                })?;
                // Only the first line of a description, with the terms in
                // bold, as the overview has it.
                let description = item
                    .description
                    .as_deref()
                    .and_then(|description| description.lines().next())
                    .filter(|line| !line.is_empty())
                    .map(|line| highlight(line, terms));
                Some(Look {
                    icon: Icon::Provider(item.icon.clone()),
                    title: item.name.clone(),
                    description,
                })
            }
            _ => None,
        }
    }
}
