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

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gniri_core::Subscription;
use gniri_services::claude::{Command, Limit, Session, State, Status};
use gtk::{gdk, glib};

use super::{card, window};
use crate::panel::computer_use_tool;
use crate::services::Services;
use crate::style::pixels;
use crate::timer::Timer;
use crate::widgets::boxpointer::Side;
use crate::widgets::frosted::Frosted;
use crate::widgets::keyed::Keyed;
use crate::widgets::popup_menu;
use crate::widgets::{set_class, weakly};

/// `.popup-menu { max-width }`, as the tray's menus have it, less the frame.
const MAX_WIDTH: i32 = 400;
/// How often the ages shown are brought up to date.
pub(super) const AGES: Duration = Duration::from_secs(30);
/// The share of a limit used from which it shows as nearly used up.
const HIGH: f64 = 80.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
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
        // What waits longest first; else what changed last first.
        let age = match section {
            Section::NeedsYou => session.since,
            _ => -session.since,
        };
        (*section, age)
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

/// A name over what there is to say of it, each cut short where it is too long.
fn two_lines(name_class: &str, detail_class: &str) -> (gtk::Box, gtk::Label, gtk::Label) {
    let line = |class: &str| {
        gtk::Label::builder()
            .css_classes([class])
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build()
    };
    let (name, detail) = (line(name_class), line(detail_class));
    let lines = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .hexpand(true)
        .build();
    lines.append(&name);
    lines.append(&detail);
    (lines, name, detail)
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// What the list is made of.
#[derive(Clone, PartialEq)]
enum Key {
    Heading(Section),
    Session(String),
}

#[derive(Clone)]
enum Line {
    Heading(gtk::Box),
    Session(Rc<Row>),
}

impl AsRef<gtk::Widget> for Line {
    fn as_ref(&self) -> &gtk::Widget {
        match self {
            Self::Heading(heading) => heading.upcast_ref(),
            Self::Session(row) => row.widget.upcast_ref(),
        }
    }
}

struct View {
    services: Rc<Services>,
    desktop: Desktop,
    list: Keyed<Key, Line>,
    empty: gtk::Label,
    note: gtk::Label,
    usage: gtk::Grid,
}

/// What keeps the menu up to date while it shows.
pub struct Live {
    _view: Rc<View>,
    _subscription: Subscription,
    _ages: Timer,
}

pub fn build(services: &Rc<Services>, unfold: Option<u32>) -> (Frosted, Live) {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let view = Rc::new(View {
        services: Rc::clone(services),
        desktop: Desktop::new(services),
        list: Keyed::new(&list),
        empty: gtk::Label::builder()
            .css_classes(["claude-menu-empty"])
            .label("No Claude Code sessions are running")
            .build(),
        note: gtk::Label::builder()
            .css_classes(["claude-menu-note"])
            .label("Add gniri's plugin to Claude Code to answer and reply from here")
            .wrap(true)
            .xalign(0.0)
            .build(),
        usage: gtk::Grid::builder().css_classes(["claude-usage"]).build(),
    });
    view.refresh();
    if let Some(pid) = unfold {
        view.unfold(pid);
    }

    let subscription = services.claude.state.subscribe({
        let view = Rc::downgrade(&view);
        move |_| {
            if let Some(view) = view.upgrade() {
                view.refresh();
            }
        }
    });
    let ages = Timer::default();
    ages.repeat(AGES, {
        let view = Rc::downgrade(&view);
        move || {
            if let Some(view) = view.upgrade() {
                view.refresh();
            }
            glib::ControlFlow::Continue
        }
    });

    let items = gtk::Box::builder()
        .css_classes(["claude-menu-items"])
        .orientation(gtk::Orientation::Vertical)
        .build();
    items.append(&view.desktop.widget);
    items.append(&list);
    items.append(&view.empty);
    items.append(&view.note);
    items.append(&view.usage);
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
            _subscription: subscription,
            _ages: ages,
        },
    )
}

impl View {
    fn refresh(&self) {
        let now = self.services.unix_now();
        self.services.claude.state.with(|state| {
            self.desktop.show(state);
            self.show_sessions(&ordered(state), now);
            self.empty.set_visible(state.sessions.is_empty());
            let bridged = state.sessions.iter().any(|session| session.bridged);
            self.note
                .set_visible(!state.sessions.is_empty() && !bridged && state.usage.is_empty());
            self.show_usage(&state.usage, now);
        });
    }

    fn show_sessions(&self, sessions: &[(Section, &Session)], now: i64) {
        let mut items: Vec<(Section, Option<&Session>)> = Vec::new();
        for group in sessions.chunk_by(|(one, _), (other, _)| one == other) {
            items.push((group[0].0, None));
            items.extend(
                group
                    .iter()
                    .map(|(section, session)| (*section, Some(*session))),
            );
        }
        self.list.show(
            &items,
            |(section, session)| match session {
                None => Key::Heading(*section),
                Some(session) => Key::Session(session.id.clone()),
            },
            |(section, session)| match session {
                None => Line::Heading(popup_menu::separator(Some(section.heading()))),
                Some(session) => Line::Session(Row::new(&self.services, &session.id)),
            },
            |line, (section, session)| {
                if let (Line::Session(row), Some(session)) = (line, session) {
                    row.update(*section, session, now);
                }
            },
        );
    }

    /// Unfolds the row of the session with `pid`, if it can be replied
    /// to, and puts the keyboard in its reply field.
    fn unfold(&self, pid: u32) {
        let id = self
            .services
            .claude
            .state
            .with(|state| state.session_by_pid(pid).map(|session| session.id.clone()));
        let Some(Line::Session(row)) = id.and_then(|id| self.list.get(&Key::Session(id))) else {
            return;
        };
        if row.expand.is_visible() {
            row.set_unfolded(true);
            // The stage takes the focus off everything as it opens.
            glib::idle_add_local_once(move || {
                row.entry.grab_focus();
            });
        }
    }

    fn show_usage(&self, limits: &[Limit], now: i64) {
        while let Some(child) = self.usage.first_child() {
            self.usage.remove(&child);
        }
        self.usage.set_visible(!limits.is_empty());
        for (line, limit) in (0..).zip(limits) {
            let name = match limit.kind.as_str() {
                "five_hour" => "5-hour limit",
                "seven_day" => "Weekly limit",
                "spend_limit" => "Spending limit",
                other => other,
            };
            let value = match limit.resets {
                Some(resets) => format!("{:.0}% · resets {}", limit.percent, until(resets, now)),
                None => format!("{:.0}%", limit.percent),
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
            for offset in [
                gtk::LEVEL_BAR_OFFSET_LOW,
                gtk::LEVEL_BAR_OFFSET_HIGH,
                gtk::LEVEL_BAR_OFFSET_FULL,
            ] {
                level.remove_offset_value(Some(offset));
            }
            set_class(&level, "high", limit.percent >= HIGH);
            let cells = [
                label(name, "claude-limit-name").upcast::<gtk::Widget>(),
                level.upcast(),
                label(&value, "claude-limit-value").upcast(),
            ];
            for (column, cell) in (0..).zip(cells) {
                self.usage.attach(&cell, column, line, 1, 1);
            }
        }
    }
}

/// The section for the session that drives the desktop through
/// niri-computer-use, while one does.
struct Desktop {
    widget: gtk::Box,
    holder: gtk::Label,
    doing: gtk::Label,
}

impl Desktop {
    fn new(services: &Rc<Services>) -> Self {
        let (texts, holder, doing) = two_lines("claude-session-name", "claude-session-detail");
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
            .build();
        widget.append(&popup_menu::separator(Some("Using the Desktop")));
        widget.append(&go);
        widget.append(&stop);
        Self {
            widget,
            holder,
            doing,
        }
    }

    fn show(&self, state: &State) {
        self.widget.set_visible(state.computer_use.is_some());
        let Some(lease) = &state.computer_use else {
            return;
        };
        let session = lease.session.and_then(|pid| state.session_by_pid(pid));
        self.holder
            .set_label(session.map_or(&lease.label, |session| &session.name));
        self.doing.set_label(&match (&lease.tool, lease.pending) {
            (_, true) => "Waiting for you to allow it".to_owned(),
            (Some(tool), false) if lease.acting => capitalized(&computer_use_tool(tool)),
            (Some(tool), false) => format!("Last: {}", computer_use_tool(tool)),
            (None, false) => "Holds the desktop".to_owned(),
        });
    }
}

struct Row {
    services: Rc<Services>,
    id: String,
    widget: gtk::Box,
    section: Cell<Option<Section>>,
    name: gtk::Label,
    detail: gtk::Label,
    line: gtk::Box,
    expand: gtk::Button,
    revealer: gtk::Revealer,
    answer: gtk::Label,
    answer_box: gtk::ScrolledWindow,
    entry: gtk::Text,
}

impl Row {
    fn new(services: &Rc<Services>, id: &str) -> Rc<Self> {
        let status = gtk::Box::builder()
            .css_classes(["claude-status"])
            .valign(gtk::Align::Center)
            .build();
        let (texts, name, detail) = two_lines("claude-session-name", "claude-session-detail");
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
        let answer_box = gtk::ScrolledWindow::builder()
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
        more.append(&answer_box);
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

        let row = Rc::new(Self {
            services: Rc::clone(services),
            id: id.to_owned(),
            widget,
            section: Cell::new(None),
            name,
            detail,
            line,
            expand,
            revealer,
            answer,
            answer_box,
            entry,
        });
        go.connect_clicked(weakly(&row, |row| row.go()));
        row.expand.connect_clicked(weakly(&row, |row| {
            let unfold = !row.revealer.reveals_child();
            row.set_unfolded(unfold);
            if unfold {
                row.entry.grab_focus();
            }
        }));
        row.entry.connect_activate(weakly(&row, |row| row.reply()));
        terminal.connect_clicked(weakly(&row, |row| row.continue_there()));
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed({
            let row = Rc::downgrade(&row);
            move |_, key, _, modifiers| {
                let enter = matches!(key, gdk::Key::Return | gdk::Key::KP_Enter);
                if enter && modifiers.contains(gdk::ModifierType::CONTROL_MASK) {
                    if let Some(row) = row.upgrade() {
                        row.continue_there();
                    }
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            }
        });
        row.entry.add_controller(keys);
        row
    }

    fn update(&self, section: Section, session: &Session, now: i64) {
        if let Some(old) = self.section.replace(Some(section))
            && old != section
        {
            self.widget.remove_css_class(old.class());
        }
        self.widget.add_css_class(section.class());
        self.name.set_label(&session.name);
        self.detail.set_label(&detail(section, session, now));
        self.expand.set_visible(session.bridged);
        if !session.bridged {
            self.set_unfolded(false);
        }
        let answer = session.answer.as_deref().unwrap_or("").trim();
        self.answer.set_label(answer);
        self.answer_box.set_visible(!answer.is_empty());
    }

    fn set_unfolded(&self, unfolded: bool) {
        self.revealer.set_reveal_child(unfolded);
        set_class(&self.line, "open", unfolded);
    }

    fn session(&self) -> Option<Session> {
        self.services
            .claude
            .state
            .with(|state| state.session(&self.id).cloned())
    }

    fn go(&self) {
        let Some(session) = self.session() else {
            return;
        };
        self.services.menus.update(|menus| menus.close());
        let cards = self.services.config.with(|config| config.claude.cards);
        match session.open_ask().filter(|_| cards) {
            Some(ask) => card::show(&self.services, ask.id),
            None => window::jump(&self.services, &session),
        }
    }

    /// What is typed, which the field then forgets.
    fn take_text(&self) -> Option<String> {
        let text = self.entry.text().trim().to_owned();
        self.entry.set_text("");
        Some(text).filter(|text| !text.is_empty())
    }

    fn reply(&self) {
        if let Some(session) = self.session()
            && let Some(text) = self.take_text()
        {
            let session = session.id;
            self.services.claude.send(Command::Reply { session, text });
            self.services.menus.update(|menus| menus.close());
        }
    }

    fn continue_there(&self) {
        let Some(session) = self.session() else {
            return;
        };
        if let Some(text) = self.take_text() {
            let session = session.id.clone();
            self.services.claude.send(Command::Fill { session, text });
        }
        self.services.menus.update(|menus| menus.close());
        window::jump(&self.services, &session);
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
