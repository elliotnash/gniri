// SPDX-License-Identifier: GPL-3.0-or-later

//! The body of the card for one ask: its steps, one at a time, with their
//! options and a field for the user's own words.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use adw::prelude::*;
use gniri_services::claude::{Answer, Ask, AskKind, Command, Question};
use gtk::{gdk, glib};
use gtk4_layer_shell::{KeyboardMode, LayerShell};

use super::popup::ANIMATION_TIME;
use crate::services::Services;
use crate::widgets::set_class;

/// How tall a plan or a command gets before it scrolls.
const DETAIL_HEIGHT: i32 = 240;

/// What picking an option does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Then {
    /// Answers the question with it, or marks it, when several can be.
    Choose,
    /// Opens a field for the user's own words.
    Words,
    Allow,
}

struct Choice {
    label: String,
    description: String,
    then: Then,
}

impl Choice {
    fn new(label: &str, description: &str, then: Then) -> Self {
        Self {
            label: label.to_owned(),
            description: description.to_owned(),
            then,
        }
    }
}

#[derive(Default)]
struct Step {
    chip: Option<String>,
    question: String,
    /// In markup, with its class.
    detail: Option<(String, &'static str)>,
    options: Vec<Choice>,
    multiple: bool,
    /// What the field for the user's own words says while empty.
    words: &'static str,
}

/// At least one.
fn steps(kind: &AskKind) -> Vec<Step> {
    match kind {
        AskKind::Questions(questions) if questions.is_empty() => vec![Step {
            question: "Claude has a question for you in its terminal".to_owned(),
            ..Step::default()
        }],
        AskKind::Questions(questions) => questions.iter().map(question_step).collect(),
        AskKind::Plan(plan) => vec![Step {
            question: "Claude has a plan. Go ahead with it?".to_owned(),
            detail: plan.as_ref().map(|plan| (markup(plan), "plan")),
            options: vec![
                Choice::new("Yes", "", Then::Allow),
                Choice::new("No, Keep Planning…", "Say what to change", Then::Words),
            ],
            words: "What should change? (optional)",
            ..Step::default()
        }],
        AskKind::Permission { tool, summary } => vec![Step {
            question: format!("Allow {tool}?"),
            detail: (!summary.is_empty())
                .then(|| (glib::markup_escape_text(summary).to_string(), "command")),
            options: vec![
                Choice::new("Yes", "", Then::Allow),
                Choice::new("No…", "Tell Claude what to do instead", Then::Words),
            ],
            words: "What should Claude do instead? (optional)",
            ..Step::default()
        }],
    }
}

fn question_step(question: &Question) -> Step {
    let mut options: Vec<Choice> = question
        .options
        .iter()
        .map(|choice| Choice::new(&choice.label, &choice.description, Then::Choose))
        .collect();
    options.push(Choice::new("Other…", "", Then::Words));
    Step {
        chip: Some(question.header.clone()).filter(|header| !header.is_empty()),
        question: question.question.clone(),
        detail: None,
        options,
        multiple: question.multiple,
        words: "Your answer",
    }
}

/// A plan's Markdown as Pango markup: headings and bold in bold, code in
/// monospace, bullets as bullets.
fn markup(text: &str) -> String {
    let inline = |line: &str| {
        let escaped = glib::markup_escape_text(line).to_string();
        let mut out = String::new();
        for (index, part) in escaped.split('`').enumerate() {
            if index % 2 == 1 {
                out.push_str(&format!("<tt>{part}</tt>"));
            } else {
                for (index, part) in part.split("**").enumerate() {
                    if index % 2 == 1 {
                        out.push_str(&format!("<b>{part}</b>"));
                    } else {
                        out.push_str(part);
                    }
                }
            }
        }
        out
    };
    text.trim()
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            if let Some(heading) = trimmed.strip_prefix('#') {
                format!("<b>{}</b>", inline(heading.trim_start_matches('#').trim()))
            } else if let Some(item) = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
            {
                let indent = &line[..line.len() - trimmed.len()];
                format!("{indent}• {}", inline(item))
            } else {
                inline(line)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whether `key` can pick an option, or press the button that has the focus.
pub fn answers(key: gdk::Key) -> bool {
    let presses = matches!(
        key,
        gdk::Key::Return
            | gdk::Key::KP_Enter
            | gdk::Key::ISO_Enter
            | gdk::Key::space
            | gdk::Key::KP_Space
    );
    presses || key.to_unicode().is_some_and(|c| c.is_ascii_digit())
}

pub struct View {
    services: Rc<Services>,
    pub ask: Ask,
    steps: Vec<Step>,
    step: Cell<usize>,
    answers: RefCell<Vec<String>>,
    chosen: RefCell<BTreeSet<usize>>,
    pub root: gtk::Box,
    page: gtk::Box,
    options: RefCell<Vec<gtk::Button>>,
    revealer: gtk::Revealer,
    entry: gtk::Text,
    footer: gtk::Box,
    /// One for each step, if there are several.
    dots: Vec<gtk::Box>,
    send: gtk::Button,
}

impl View {
    pub fn new(services: &Rc<Services>, ask: Ask) -> Rc<Self> {
        let page = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["claude-card-page"])
            .build();
        let entry = gtk::Text::builder().hexpand(true).build();
        let frame = gtk::Box::builder()
            .css_classes(["st-entry", "claude-card-entry"])
            .build();
        frame.append(&entry);
        let revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(ANIMATION_TIME.as_millis() as u32)
            .child(&frame)
            .build();
        let steps = steps(&ask.kind);
        let progress = gtk::Box::builder()
            .css_classes(["claude-card-steps"])
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let mut dots = Vec::new();
        if steps.len() > 1 {
            for _ in &steps {
                let dot = gtk::Box::builder()
                    .css_classes(["claude-card-step"])
                    .build();
                progress.append(&dot);
                dots.push(dot);
            }
        }
        let send = gtk::Button::builder()
            .css_classes(["claude-card-send"])
            .label("Send")
            .build();
        let footer = gtk::Box::builder()
            .css_classes(["claude-card-footer"])
            .build();
        footer.append(&progress);
        footer.append(&send);
        let root = gtk::Box::builder()
            .css_classes(["claude-card-body"])
            .orientation(gtk::Orientation::Vertical)
            .build();
        root.append(&page);
        root.append(&revealer);
        root.append(&footer);

        let view = Rc::new(Self {
            services: Rc::clone(services),
            ask,
            steps,
            step: Cell::new(0),
            answers: RefCell::default(),
            chosen: RefCell::default(),
            root,
            page,
            options: RefCell::default(),
            revealer,
            entry,
            footer,
            dots,
            send,
        });
        let weak = Rc::downgrade(&view);
        view.entry.connect_activate({
            let weak = weak.clone();
            move |_| {
                if let Some(view) = weak.upgrade() {
                    view.words_sent();
                }
            }
        });
        // Typing needs the keyboard, which the card takes only when asked.
        let click = gtk::GestureClick::new();
        click.connect_pressed({
            let weak = weak.clone();
            move |_, _, _, _| {
                if let Some(view) = weak.upgrade() {
                    view.engage();
                }
            }
        });
        view.entry.add_controller(click);
        view.send.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                view.send_chosen();
            }
        });
        view.render();
        view
    }

    fn current(&self) -> &Step {
        &self.steps[self.step.get()]
    }

    fn is_last(&self) -> bool {
        self.step.get() + 1 == self.steps.len()
    }

    fn render(self: &Rc<Self>) {
        while let Some(child) = self.page.first_child() {
            self.page.remove(&child);
        }
        let step = self.current();
        if let Some(chip) = &step.chip {
            self.page.append(
                &gtk::Label::builder()
                    .css_classes(["claude-card-chip"])
                    .label(chip)
                    .halign(gtk::Align::Start)
                    .build(),
            );
        }
        self.page.append(
            &gtk::Label::builder()
                .css_classes(["claude-card-question"])
                .label(&step.question)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .xalign(0.0)
                .build(),
        );
        if let Some((detail, class)) = &step.detail {
            self.page.append(&detail_box(detail, class));
        }
        let options = gtk::Box::builder()
            .css_classes(["claude-card-options"])
            .orientation(gtk::Orientation::Vertical)
            .build();
        let mut buttons = Vec::new();
        for (index, choice) in step.options.iter().enumerate() {
            let button = option_button(index + 1, choice);
            let view = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(view) = view.upgrade() {
                    view.pick(index);
                }
            });
            options.append(&button);
            buttons.push(button);
        }
        self.page.append(&options);
        self.options.replace(buttons);
        self.chosen.borrow_mut().clear();
        self.entry.set_text("");
        self.entry.set_placeholder_text(Some(step.words));
        self.revealer.set_reveal_child(false);
        for (index, dot) in self.dots.iter().enumerate() {
            set_class(dot, "done", index < self.step.get());
            set_class(dot, "current", index == self.step.get());
        }
        self.send.set_visible(step.multiple);
        self.send.set_sensitive(false);
        self.send
            .set_label(if self.is_last() { "Send" } else { "Next" });
        self.footer
            .set_visible(step.multiple || self.steps.len() > 1);
        self.focus();
    }

    /// Puts the focus on the first option, or in the field while it is open,
    /// if the card has the keyboard.
    pub fn focus(&self) {
        let has_keyboard = self
            .root
            .root()
            .and_downcast::<gtk::ApplicationWindow>()
            .is_some_and(|window| window.keyboard_mode() == KeyboardMode::Exclusive);
        if !has_keyboard {
            return;
        }
        if self.words_open() {
            self.entry.grab_focus();
        } else if let Some(first) = self.options.borrow().first() {
            first.grab_focus();
        }
    }

    fn engage(&self) {
        self.services.claude_card.update(|card| card.engaged = true);
    }

    pub fn typing(&self) -> bool {
        self.entry.has_focus()
    }

    fn words_open(&self) -> bool {
        self.revealer.reveals_child()
    }

    /// Folds the field for the user's own words. False if it was folded.
    pub fn close_words(&self) -> bool {
        let open = self.words_open();
        if open {
            self.revealer.set_reveal_child(false);
            self.focus();
        }
        open
    }

    /// The option at `index` was picked, by a click or its number.
    pub fn pick(self: &Rc<Self>, index: usize) {
        let step = self.current();
        let Some(choice) = step.options.get(index) else {
            return;
        };
        match choice.then {
            Then::Choose if step.multiple => {
                let mut chosen = self.chosen.borrow_mut();
                let on = !chosen.remove(&index);
                if on {
                    chosen.insert(index);
                }
                set_class(&self.options.borrow()[index], "checked", on);
                self.send.set_sensitive(!chosen.is_empty());
            }
            Then::Choose => self.answered(choice.label.clone()),
            Then::Words => {
                self.revealer.set_reveal_child(true);
                self.engage();
                self.entry.grab_focus();
            }
            Then::Allow => self.finish(Answer::Allow),
        }
    }

    fn words_sent(self: &Rc<Self>) {
        let words = self.entry.text().trim().to_owned();
        match &self.ask.kind {
            AskKind::Questions(_) if words.is_empty() => {}
            AskKind::Questions(_) => self.send_chosen(),
            AskKind::Plan(_) | AskKind::Permission { .. } => {
                self.finish(Answer::Deny(Some(words).filter(|words| !words.is_empty())));
            }
        }
    }

    /// Sends the options that are marked, with what is typed, if the question
    /// takes several. False if it does not.
    pub fn send_marked(self: &Rc<Self>) -> bool {
        let multiple = self.current().multiple;
        if multiple {
            self.send_chosen();
        }
        multiple
    }

    fn send_chosen(self: &Rc<Self>) {
        let step = self.current();
        let mut parts: Vec<String> = self
            .chosen
            .borrow()
            .iter()
            .map(|index| step.options[*index].label.clone())
            .collect();
        let words = self.entry.text().trim().to_owned();
        if self.words_open() && !words.is_empty() {
            parts.push(words);
        }
        if !parts.is_empty() {
            self.answered(parts.join(", "));
        }
    }

    /// The current question has its answer: on to the next, or done.
    fn answered(self: &Rc<Self>, answer: String) {
        self.answers.borrow_mut().push(answer);
        if self.is_last() {
            self.finish(Answer::Questions(self.answers.take()));
        } else {
            self.step.set(self.step.get() + 1);
            self.render();
        }
    }

    fn finish(&self, answer: Answer) {
        let ask = self.ask.id;
        self.services.claude.send(Command::Answer { ask, answer });
    }
}

fn detail_box(markup: &str, class: &str) -> gtk::ScrolledWindow {
    let label = gtk::Label::builder()
        .css_classes(["claude-card-detail", class])
        .use_markup(true)
        .label(markup)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .xalign(0.0)
        .selectable(true)
        // A selectable label that takes the focus selects all of it.
        .focusable(false)
        .build();
    gtk::ScrolledWindow::builder()
        .css_classes(["claude-card-detail-scroll"])
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(DETAIL_HEIGHT)
        .child(&label)
        .build()
}

fn option_button(number: usize, choice: &Choice) -> gtk::Button {
    let key = gtk::Label::builder()
        .css_classes(["claude-card-key"])
        .label(number.to_string())
        .valign(gtk::Align::Center)
        .build();
    let texts = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    let text = |text: &str, class: &str| {
        gtk::Label::builder()
            .css_classes([class])
            .label(text)
            .xalign(0.0)
            .wrap(true)
            .build()
    };
    texts.append(&text(&choice.label, "claude-card-option-label"));
    if !choice.description.is_empty() {
        texts.append(&text(&choice.description, "claude-card-option-description"));
    }
    let check = gtk::Image::builder()
        .icon_name("object-select-symbolic")
        .css_classes(["claude-card-check"])
        .valign(gtk::Align::Center)
        .build();
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    line.append(&key);
    line.append(&texts);
    line.append(&check);
    gtk::Button::builder()
        .css_classes(["claude-card-option"])
        .child(&line)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ask_with_no_question_has_a_step_all_the_same() {
        let steps = steps(&AskKind::Questions(Vec::new()));
        assert_eq!(steps.len(), 1);
        assert!(steps[0].options.is_empty());
    }

    #[test]
    fn a_plan_reads_as_text() {
        assert_eq!(
            markup("# Plan\n\n- Add **tests** for `a < b`\n  - nested"),
            "<b>Plan</b>\n\n• Add <b>tests</b> for <tt>a &lt; b</tt>\n  • nested"
        );
    }
}
