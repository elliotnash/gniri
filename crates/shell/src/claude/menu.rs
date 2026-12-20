// SPDX-License-Identifier: GPL-3.0-or-later

//! The Claude menu, under its indicator in the bar: the sessions by what
//! they need of the user, each a row that goes to its terminal, and the
//! plan's limits.
//!
//! ```text
//! GniriFrosted.popup-menu-content.claude-menu
//!   clamp
//!     box.claude-menu-items
//!       box.popup-separator-menu-item          a section's heading
//!       box.claude-session(.waiting|.finished|.working|.idle)
//!         box.claude-session-row(.open)          lights up as one item
//!           button.claude-session-go             goes to the terminal
//!             box.claude-status                    its dot
//!             box
//!               label.claude-session-name
//!               label.claude-session-detail
//!           button.claude-session-expand         where it can be replied to
//!         revealer
//!           box.claude-session-more              as an open submenu's box
//!             scrolledwindow.claude-answer-scroll > label.claude-answer
//!             box.claude-reply
//!               box.st-entry.claude-reply-entry > text
//!               button.claude-continue
//!       label.claude-menu-note
//!       grid.claude-usage
//! ```

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gniri_core::Subscription;
use gniri_services::claude::{Command, Limit, Session, State, Status};
use gtk::{gdk, glib};

use super::{card, window};
use crate::services::Services;
use crate::style::pixels;
use crate::widgets::boxpointer::Side;
use crate::widgets::frosted::Frosted;
use crate::widgets::popup_menu;

/// `.popup-menu { max-width }`, as the tray's menus have it, less the frame.
const MAX_WIDTH: i32 = 400;
/// How often the ages shown are brought up to date.
const AGES: Duration = Duration::from_secs(30);
/// The share of a limit used from which it shows as nearly used up.
const HIGH: f64 = 80.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    NeedsYou,
    Finished,
    Working,
    Idle,
}

impl Section {
    fn of(session: &Session) -> Self {
        if session.status == Status::Waiting {
            Self::NeedsYou
        } else if session.unread {
            Self::Finished
        } else if session.status == Status::Working {
            Self::Working
        } else {
            Self::Idle
        }
    }

    fn heading(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs You",
            Self::Finished => "Finished",
            Self::Working => "Working",
            Self::Idle => "Idle",
        }
    }

    fn class(self) -> &'static str {
        match self {
            Self::NeedsYou => "waiting",
            Self::Finished => "finished",
            Self::Working => "working",
            Self::Idle => "idle",
        }
    }
}

/// The sessions in the order the menu lists them, with their sections.
fn ordered(state: &State) -> Vec<(Section, &Session)> {
    let mut sessions: Vec<(Section, &Session)> = state
        .sessions
        .iter()
        .map(|session| (Section::of(session), session))
        .collect();
    sessions.sort_by_key(|(section, session)| {
        let order = *section as u8;
        // What waits longest first; else what changed last first.
        let age = match section {
            Section::NeedsYou => session.since,
            _ => -session.since,
        };
        (order, age)
    });
    sessions
}

/// "now", "4 min", "2 h", "3 d": how long ago `since` (in milliseconds
/// since the epoch) was.
pub fn age(since_ms: i64, now: i64) -> String {
    let seconds = (now - since_ms / 1000).max(0);
    match seconds {
        0..60 => "now".to_owned(),
        60..3600 => format!("{} min", seconds / 60),
        3600..86_400 => format!("{} h", seconds / 3600),
        _ => format!("{} d", seconds / 86_400),
    }
}

/// "in 2 h 10 min", "in 3 d": how long until `then` (seconds).
fn until(then: i64, now: i64) -> String {
    let seconds = (then - now).max(0);
    if seconds < 3600 {
        format!("in {} min", (seconds + 59) / 60)
    } else if seconds < 86_400 {
        let minutes = (seconds % 3600) / 60;
        match minutes {
            0 => format!("in {} h", seconds / 3600),
            _ => format!("in {} h {minutes} min", seconds / 3600),
        }
    } else {
        format!("in {} d", seconds / 86_400)
    }
}

fn detail(section: Section, session: &Session, now: i64) -> String {
    let folder = session.folder();
    let age = age(session.since, now);
    match section {
        Section::NeedsYou => {
            let what = session.waiting_for.as_deref().unwrap_or("waiting");
            format!("{folder} · {what} · {age}")
        }
        Section::Working => format!("{folder} · working · {age}"),
        Section::Finished | Section::Idle => format!("{folder} · {age}"),
    }
}

struct Row {
    widget: gtk::Box,
    name: gtk::Label,
    detail: gtk::Label,
    line: gtk::Box,
    expand: gtk::Button,
    revealer: gtk::Revealer,
    answer: gtk::Label,
    answer_box: gtk::ScrolledWindow,
    entry: gtk::Text,
    section: std::cell::Cell<Option<Section>>,
}

struct View {
    services: Rc<Services>,
    items: gtk::Box,
    rows: RefCell<HashMap<String, Rc<Row>>>,
    /// What the list was last laid out as: headings and rows, in order.
    layout: RefCell<Vec<(Section, String)>>,
    note: gtk::Label,
    usage: gtk::Grid,
    empty: gtk::Label,
    desktop: Desktop,
}

/// The section for the session that drives the desktop through
/// niri-computer-use, while one does.
struct Desktop {
    widget: gtk::Box,
    holder: gtk::Label,
    doing: gtk::Label,
}

/// What keeps the menu up to date while it shows.
pub struct Live {
    _view: Rc<View>,
    _subscriptions: Vec<Subscription>,
    ages: Option<glib::SourceId>,
}

impl Drop for Live {
    fn drop(&mut self) {
        if let Some(source) = self.ages.take() {
            source.remove();
        }
    }
}

pub fn build(services: &Rc<Services>, unfold: Option<u32>) -> (Frosted, Live) {
    let items = gtk::Box::builder()
        .css_classes(["claude-menu-items"])
        .orientation(gtk::Orientation::Vertical)
        .build();
    let empty = gtk::Label::builder()
        .css_classes(["claude-menu-empty"])
        .label("No Claude Code sessions are running")
        .build();
    let note = gtk::Label::builder()
        .css_classes(["claude-menu-note"])
        .label("Add gniri's plugin to Claude Code to answer and reply from here")
        .wrap(true)
        .xalign(0.0)
        .build();
    let usage = gtk::Grid::builder().css_classes(["claude-usage"]).build();
    let desktop = desktop(services);
    let view = Rc::new(View {
        services: Rc::clone(services),
        items: items.clone(),
        rows: RefCell::default(),
        layout: RefCell::default(),
        note,
        usage,
        empty,
        desktop,
    });
    view.refresh();
    if let Some(pid) = unfold {
        view.unfold(pid);
    }

    let subscriptions = vec![services.claude.state.subscribe({
        let view = Rc::downgrade(&view);
        move |_| {
            if let Some(view) = view.upgrade() {
                view.refresh();
            }
        }
    })];
    let ages = glib::timeout_add_local(AGES, {
        let view = Rc::downgrade(&view);
        move || match view.upgrade() {
            Some(view) => {
                view.refresh();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        }
    });

    let clamp = adw::Clamp::builder()
        .maximum_size(MAX_WIDTH)
        .tightening_threshold(MAX_WIDTH)
        .child(&items)
        .build();
    let widget = Frosted::new(
        &["popup-menu-content", "claude-menu", Side::Top.class()],
        pixels("popup-menu-radius"),
    );
    widget.append(&clamp);
    (
        widget,
        Live {
            _view: view,
            _subscriptions: subscriptions,
            ages: Some(ages),
        },
    )
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The desktop section: the holder, which goes to its session, and a way
/// to take the desktop back.
fn desktop(services: &Rc<Services>) -> Desktop {
    let holder = gtk::Label::builder()
        .css_classes(["claude-session-name"])
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    let doing = gtk::Label::builder()
        .css_classes(["claude-session-detail"])
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    let texts = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .hexpand(true)
        .build();
    texts.append(&holder);
    texts.append(&doing);
    let icon = gtk::Image::builder()
        .icon_name("input-mouse-symbolic")
        .css_classes(["claude-desktop-icon"])
        .valign(gtk::Align::Center)
        .build();
    let go = popup_menu::item(&[icon.upcast(), texts.upcast()]);
    go.add_css_class("claude-desktop-session");
    go.connect_clicked({
        let services = Rc::clone(services);
        move |_| {
            let session = services.claude.state.with(|state| {
                let pid = state.computer_use.as_ref()?.session?;
                state.session_by_pid(pid).cloned()
            });
            services.menus.update(|menus| menus.close());
            if let Some(session) = session {
                window::jump(&services, &session);
            }
        }
    });
    let stop = popup_menu::text_item("Take Back the Desktop");
    stop.add_css_class("claude-desktop-stop");
    stop.connect_clicked({
        let services = Rc::clone(services);
        move |_| {
            services.menus.update(|menus| menus.close());
            services.launch(&["niri-computer-use", "stop"]);
        }
    });
    let widget = gtk::Box::builder()
        .css_classes(["claude-desktop"])
        .orientation(gtk::Orientation::Vertical)
        .visible(false)
        .build();
    widget.append(&popup_menu::separator(Some("Using the Desktop")));
    widget.append(&go);
    widget.append(&stop);
    Desktop {
        widget,
        holder,
        doing,
    }
}

impl View {
    fn refresh(self: &Rc<Self>) {
        let state = self.services.claude.state.get();
        let now = self.services.unix_now();
        let sessions = ordered(&state);

        let layout: Vec<(Section, String)> = sessions
            .iter()
            .map(|(section, session)| (*section, session.id.clone()))
            .collect();
        let relaid = self.items.first_child().is_none() || *self.layout.borrow() != layout;

        {
            let mut rows = self.rows.borrow_mut();
            rows.retain(|id, _| layout.iter().any(|(_, other)| other == id));
            for (section, session) in &sessions {
                let row = rows
                    .entry(session.id.clone())
                    .or_insert_with(|| self.row(&session.id));
                row.update(*section, session, now);
            }
        }

        if relaid {
            let focused = self.focused_entry();
            while let Some(child) = self.items.first_child() {
                self.items.remove(&child);
            }
            self.items.append(&self.desktop.widget);
            let rows = self.rows.borrow();
            let mut last = None;
            for (section, id) in &layout {
                if last != Some(*section) {
                    self.items
                        .append(&popup_menu::separator(Some(section.heading())));
                    last = Some(*section);
                }
                if let Some(row) = rows.get(id) {
                    self.items.append(&row.widget);
                }
            }
            if layout.is_empty() {
                self.items.append(&self.empty);
            }
            self.items.append(&self.note);
            self.items.append(&self.usage);
            if let Some(entry) = focused {
                entry.grab_focus();
            }
            self.layout.replace(layout);
        }

        self.show_desktop(&state);
        let bridged = state.sessions.iter().any(|session| session.bridged);
        self.note
            .set_visible(!state.sessions.is_empty() && !bridged && state.usage.is_empty());
        self.show_usage(&state.usage, now);
    }

    fn show_desktop(&self, state: &State) {
        let Some(lease) = &state.computer_use else {
            self.desktop.widget.set_visible(false);
            return;
        };
        self.desktop.widget.set_visible(true);
        let holder = lease
            .session
            .and_then(|pid| state.session_by_pid(pid))
            .map_or_else(|| lease.label.clone(), |session| session.name.clone());
        self.desktop.holder.set_label(&holder);
        let doing = match (&lease.tool, lease.pending) {
            (_, true) => "Waiting for you to allow it".to_owned(),
            (Some(tool), false) if lease.acting => {
                capitalized(&crate::panel::computer_use_tool(tool))
            }
            (Some(tool), false) => format!("Last: {}", crate::panel::computer_use_tool(tool)),
            (None, false) => "Holds the desktop".to_owned(),
        };
        self.desktop.doing.set_label(&doing);
    }

    /// Unfolds the row of the session with `pid`, if it can be replied
    /// to, and puts the keyboard in its reply field.
    fn unfold(&self, pid: u32) {
        let id = self
            .services
            .claude
            .state
            .with(|state| state.session_by_pid(pid).map(|session| session.id.clone()));
        let rows = self.rows.borrow();
        let Some(row) = id.and_then(|id| rows.get(&id)) else {
            return;
        };
        if row.expand.is_visible() {
            unfolded(&row.line, &row.revealer, true);
            let entry = row.entry.clone();
            glib::idle_add_local_once(move || {
                entry.grab_focus();
            });
        }
    }

    fn focused_entry(&self) -> Option<gtk::Text> {
        self.rows
            .borrow()
            .values()
            .find(|row| row.entry.has_focus())
            .map(|row| row.entry.clone())
    }

    fn row(self: &Rc<Self>, id: &str) -> Rc<Row> {
        let status = gtk::Box::builder()
            .css_classes(["claude-status"])
            .valign(gtk::Align::Center)
            .build();
        let name = gtk::Label::builder()
            .css_classes(["claude-session-name"])
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let detail = gtk::Label::builder()
            .css_classes(["claude-session-detail"])
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let texts = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .build();
        texts.append(&name);
        texts.append(&detail);
        let go = popup_menu::item(&[status.upcast(), texts.upcast()]);
        go.add_css_class("claude-session-go");
        go.set_hexpand(true);

        let expand = gtk::Button::builder()
            .css_classes(["claude-session-expand"])
            .icon_name("pan-down-symbolic")
            .valign(gtk::Align::Center)
            .tooltip_text("Reply")
            .build();
        let line = gtk::Box::builder()
            .css_classes(["claude-session-row"])
            .build();
        line.append(&go);
        line.append(&expand);

        let answer = gtk::Label::builder()
            .css_classes(["claude-answer"])
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .xalign(0.0)
            .yalign(0.0)
            .selectable(true)
            // A selectable label that takes the focus selects all of it.
            .focusable(false)
            .build();
        let scrolled = gtk::ScrolledWindow::builder()
            .css_classes(["claude-answer-scroll"])
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(160)
            .child(&answer)
            .build();
        let entry = gtk::Text::builder()
            .placeholder_text("Reply…")
            .hexpand(true)
            .build();
        let frame = gtk::Box::builder()
            .css_classes(["st-entry", "claude-reply-entry"])
            .hexpand(true)
            .build();
        frame.append(&entry);
        let terminal = gtk::Button::builder()
            .css_classes(["claude-continue"])
            .icon_name("utilities-terminal-symbolic")
            .tooltip_text("Continue in Terminal (Ctrl+Enter)")
            .build();
        let reply = gtk::Box::builder().css_classes(["claude-reply"]).build();
        reply.append(&frame);
        reply.append(&terminal);
        let more = gtk::Box::builder()
            .css_classes(["claude-session-more"])
            .orientation(gtk::Orientation::Vertical)
            .build();
        more.append(&scrolled);
        more.append(&reply);
        let revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(250)
            .child(&more)
            .build();

        let widget = gtk::Box::builder()
            .css_classes(["claude-session"])
            .orientation(gtk::Orientation::Vertical)
            .build();
        widget.append(&line);
        widget.append(&revealer);

        let session = {
            let (view, id) = (Rc::downgrade(self), id.to_owned());
            move || {
                view.upgrade().and_then(|view| {
                    view.services
                        .claude
                        .state
                        .with(|state| state.session(&id).cloned())
                })
            }
        };
        let services = Rc::downgrade(&self.services);
        go.connect_clicked({
            let (services, session) = (services.clone(), session.clone());
            move |_| {
                if let (Some(services), Some(session)) = (services.upgrade(), session()) {
                    services.menus.update(|menus| menus.close());
                    let cards = services.config.with(|config| config.claude.cards);
                    match session.open_ask().filter(|_| cards) {
                        Some(ask) => card::show(&services, ask.id, false),
                        None => window::jump(&services, &session),
                    }
                }
            }
        });
        expand.connect_clicked({
            let (line, revealer, entry) = (line.clone(), revealer.clone(), entry.clone());
            move |_| {
                let open = !revealer.reveals_child();
                unfolded(&line, &revealer, open);
                if open {
                    entry.grab_focus();
                }
            }
        });
        let send = {
            let (services, session, entry) = (services.clone(), session.clone(), entry.clone());
            move |continue_there: bool| {
                let (Some(services), Some(session)) = (services.upgrade(), session()) else {
                    return;
                };
                let text = entry.text().trim().to_owned();
                if continue_there {
                    if !text.is_empty() {
                        services.claude.send(Command::Fill {
                            session: session.id.clone(),
                            text,
                        });
                    }
                    services.menus.update(|menus| menus.close());
                    window::jump(&services, &session);
                } else if !text.is_empty() {
                    services.claude.send(Command::Reply {
                        session: session.id.clone(),
                        text,
                    });
                    services.menus.update(|menus| menus.close());
                }
                entry.set_text("");
            }
        };
        entry.connect_activate({
            let send = send.clone();
            move |_| send(false)
        });
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed({
            let send = send.clone();
            move |_, key, _, modifiers| {
                let enter = matches!(key, gdk::Key::Return | gdk::Key::KP_Enter);
                if enter && modifiers.contains(gdk::ModifierType::CONTROL_MASK) {
                    send(true);
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            }
        });
        entry.add_controller(keys);
        terminal.connect_clicked(move |_| send(true));

        Rc::new(Row {
            widget,
            name,
            detail,
            line,
            expand,
            revealer,
            answer,
            answer_box: scrolled,
            entry,
            section: std::cell::Cell::new(None),
        })
    }

    fn show_usage(&self, limits: &[Limit], now: i64) {
        while let Some(child) = self.usage.first_child() {
            self.usage.remove(&child);
        }
        self.usage.set_visible(!limits.is_empty());
        for (line, limit) in limits.iter().enumerate() {
            let line = line as i32;
            let name = match limit.kind.as_str() {
                "five_hour" => "5-hour limit",
                "seven_day" => "Weekly limit",
                "spend_limit" => "Spending limit",
                other => other,
            };
            let label = |text: &str, class: &str| {
                gtk::Label::builder()
                    .label(text)
                    .css_classes([class])
                    .xalign(0.0)
                    .build()
            };
            let level = gtk::LevelBar::builder()
                .css_classes(["claude-limit-level"])
                .min_value(0.0)
                .max_value(100.0)
                .value(limit.percent.clamp(0.0, 100.0))
                .hexpand(true)
                .valign(gtk::Align::Center)
                .build();
            level.remove_offset_value(Some(gtk::LEVEL_BAR_OFFSET_LOW));
            level.remove_offset_value(Some(gtk::LEVEL_BAR_OFFSET_HIGH));
            level.remove_offset_value(Some(gtk::LEVEL_BAR_OFFSET_FULL));
            if limit.percent >= HIGH {
                level.add_css_class("high");
            }
            self.usage
                .attach(&label(name, "claude-limit-name"), 0, line, 1, 1);
            self.usage.attach(&level, 1, line, 1, 1);
            let value = match limit.resets {
                Some(resets) => format!("{:.0}% · resets {}", limit.percent, until(resets, now)),
                None => format!("{:.0}%", limit.percent),
            };
            self.usage
                .attach(&label(&value, "claude-limit-value"), 2, line, 1, 1);
        }
    }
}

impl Row {
    fn update(&self, section: Section, session: &Session, now: i64) {
        if self.section.get() != Some(section) {
            if let Some(old) = self.section.get() {
                self.widget.remove_css_class(old.class());
            }
            self.widget.add_css_class(section.class());
            self.section.set(Some(section));
        }
        self.name.set_label(&session.name);
        self.detail.set_label(&detail(section, session, now));
        self.expand.set_visible(session.bridged);
        if !session.bridged {
            unfolded(&self.line, &self.revealer, false);
        }
        let answer = session.answer.as_deref().unwrap_or("");
        self.answer.set_label(answer.trim());
        self.answer_box.set_visible(!answer.trim().is_empty());
    }
}

fn unfolded(line: &gtk::Box, revealer: &gtk::Revealer, open: bool) {
    revealer.set_reveal_child(open);
    if open {
        line.add_css_class("open");
    } else {
        line.remove_css_class("open");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, status: Status, unread: bool, since: i64) -> Session {
        Session {
            id: id.to_owned(),
            status,
            unread,
            since,
            ..Session::default()
        }
    }

    #[test]
    fn sessions_are_listed_by_what_they_need() {
        let state = State {
            sessions: vec![
                session("idle", Status::Idle, false, 5),
                session("working", Status::Working, false, 1),
                session("waiting-late", Status::Waiting, false, 9),
                session("finished", Status::Idle, true, 3),
                session("waiting-early", Status::Waiting, false, 2),
            ],
            ..State::default()
        };
        let order: Vec<(&str, Section)> = ordered(&state)
            .iter()
            .map(|(section, session)| (session.id.as_str(), *section))
            .collect();
        assert_eq!(
            order,
            [
                ("waiting-early", Section::NeedsYou),
                ("waiting-late", Section::NeedsYou),
                ("finished", Section::Finished),
                ("working", Section::Working),
                ("idle", Section::Idle),
            ]
        );
    }

    #[test]
    fn ages_and_times_left_are_short() {
        let now = 100_000;
        assert_eq!(age(now * 1000 - 5_000, now), "now");
        assert_eq!(age((now - 240) * 1000, now), "4 min");
        assert_eq!(age((now - 7300) * 1000, now), "2 h");
        assert_eq!(age((now - 3 * 86_400) * 1000, now), "3 d");
        assert_eq!(until(now + 90, now), "in 2 min");
        assert_eq!(until(now + 7800, now), "in 2 h 10 min");
        assert_eq!(until(now + 7200, now), "in 2 h");
        assert_eq!(until(now + 200_000, now), "in 2 d");
    }
}
