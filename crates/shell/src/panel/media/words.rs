// SPDX-License-Identifier: GPL-3.0-or-later

//! One line of text that gives way to the next: the song's title, or the
//! line that is sung, which lights up as it is. What does not fit scrolls
//! past.

use std::cell::{Cell, OnceCell};
use std::time::Duration;

use gniri_services::lyrics::{Light, Line as Sung};
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango};

use crate::widgets::motion::Eased;

/// Room for the buttons that come in over the end of the line.
const NARROWEST: f64 = 92.0;
const WIDEST: f64 = 200.0;
const WIDTH_MS: u32 = 250;
const SWAP_MS: u32 = 340;
/// How far a line moves as it comes or goes, of its height.
const SWAP_RISE: f64 = 0.65;
const MAKE_WAY_MS: u32 = 180;
/// For a line to light up whose words have no times of their own.
const LIGHT_UP_MS: u32 = 180;
/// What the buttons cover of the end of the line, and how it fades there.
const COVERED: f64 = 70.0;
const COVERED_FADE: f64 = 18.0;
/// How an end fades that has more of the line beyond it.
const EDGE_FADE: f64 = 20.0;
/// How strongly words show that have not been sung yet.
const UNSUNG: f32 = 0.56;
/// How wide the light's edge is, of the line.
const LIGHT_EDGE: f64 = 0.06;

/// What moves along a line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pace {
    /// It is about to be sung.
    Waits,
    /// How far across it the words that have been sung reach, from 0 to 1.
    Sung(f64),
    /// How much of its time has gone, from 0 to 1: nobody says which of its
    /// words are sung.
    Goes(f64),
    /// How long it has shown: it goes to its end and back, over and over.
    Round(Duration),
    Still,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Rests,
    /// It lights up, or is about to scroll.
    Changes,
    Scrolls,
}

impl Pace {
    /// How far a line has scrolled that is `beyond` wider than its room.
    fn scroll(self, width: f64, beyond: f64) -> f64 {
        if beyond <= 0.0 {
            return 0.0;
        }
        match self {
            Self::Still | Self::Waits => 0.0,
            Self::Sung(sung) | Self::Goes(sung) => {
                (sung * width - (width - beyond) / 2.0).clamp(0.0, beyond)
            }
            Self::Round(shown) => {
                // By the line alone: its place must not jump as the room
                // changes.
                let round = 5.0 + (width - WIDEST).max(0.0) * 0.06;
                let at = shown.as_secs_f64() % round / round;
                beyond
                    * match at {
                        ..0.18 => 0.0,
                        ..0.5 => (at - 0.18) / 0.32,
                        ..0.68 => 1.0,
                        _ => (1.0 - at) / 0.32,
                    }
            }
        }
    }
}

/// The room a line `natural` wide gets. Even, so that what is centred
/// around it does not end up between pixels.
fn room(natural: f64) -> f64 {
    (natural.clamp(NARROWEST, WIDEST) / 2.0).ceil() * 2.0
}

fn solid(at: f64, alpha: f32) -> gsk::ColorStop {
    gsk::ColorStop::new(
        at.clamp(0.0, 1.0) as f32,
        gdk::RGBA::new(0.0, 0.0, 0.0, alpha),
    )
}

fn push_fade(
    snapshot: &gtk::Snapshot,
    width: f64,
    height: f64,
    mirrored: bool,
    stops: &[gsk::ColorStop],
) {
    let (start, end) = if mirrored { (width, 0.0) } else { (0.0, width) };
    snapshot.push_mask(gsk::MaskMode::Alpha);
    snapshot.append_linear_gradient(
        &graphene::Rect::new(0.0, 0.0, width as f32, height as f32),
        &graphene::Point::new(start as f32, 0.0),
        &graphene::Point::new(end as f32, 0.0),
        stops,
    );
    snapshot.pop();
}

fn natural_width(label: &gtk::Label) -> f64 {
    f64::from(label.measure(gtk::Orientation::Horizontal, -1).1)
}

/// How far across its line `light` is, from the side it starts at.
fn across(label: &gtk::Label, light: Light) -> f64 {
    let layout = label.layout();
    let width = f64::from(layout.size().0);
    if width <= 0.0 {
        return 0.0;
    }
    let end = label.text().len();
    let at = |byte: usize| f64::from(layout.index_to_pos(byte.min(end) as i32).x()) / width;
    let at = at(light.from) + (at(light.to) - at(light.from)) * light.part;
    if reads_leftwards(label) { 1.0 - at } else { at }
}

fn reads_leftwards(label: &gtk::Label) -> bool {
    pango::find_base_dir(&label.text()) == pango::Direction::Rtl
}

mod imp {
    use super::*;

    pub struct Line {
        pub(super) label: gtk::Label,
        pub(super) pace: Cell<Pace>,
    }

    pub struct Lines {
        /// The line that shows and the one it took the place of, whichever
        /// way around `first` says.
        pub(super) lines: OnceCell<[Line; 2]>,
        pub(super) first: Cell<bool>,
        /// How far the line has come in over the one before.
        pub(super) swap: Cell<f64>,
        /// How far a line has lit up that does so as a whole.
        pub(super) lit: Cell<f64>,
        /// The width there was before this line, and how far it has come
        /// from there to the line's own.
        pub(super) width_before: Cell<f64>,
        pub(super) widened: Cell<f64>,
        /// The width to keep, whatever the line.
        pub(super) held: Cell<Option<f64>>,
        /// How far the line has made way for the buttons.
        pub(super) covered: Cell<f64>,
    }

    impl Default for Lines {
        fn default() -> Self {
            Self {
                lines: OnceCell::new(),
                first: Cell::new(true),
                swap: Cell::new(1.0),
                lit: Cell::new(1.0),
                width_before: Cell::new(NARROWEST),
                widened: Cell::new(1.0),
                held: Cell::new(None),
                covered: Cell::new(0.0),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Lines {
        const NAME: &'static str = "GniriMediaWords";
        type Type = super::Lines;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Lines {
        fn constructed(&self) {
            self.parent_constructed();
            let lines = std::array::from_fn(|_| {
                let label = gtk::Label::builder()
                    .single_line_mode(true)
                    .visible(false)
                    // It is as wide as its text, far beyond what shows.
                    .can_target(false)
                    .build();
                label.set_parent(&*self.obj());
                Line {
                    label,
                    pace: Cell::new(Pace::Still),
                }
            });
            let _ = self.lines.set(lines);
        }

        fn dispose(&self) {
            for line in self.lines.get().into_iter().flatten() {
                line.label.unparent();
            }
        }
    }

    impl WidgetImpl for Lines {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            if orientation == gtk::Orientation::Horizontal {
                let width = self.width().round() as i32;
                return (width, width, -1, -1);
            }
            let (minimum, natural, _, _) = self.line().label.measure(orientation, -1);
            (minimum, natural, -1, -1)
        }

        fn size_allocate(&self, _width: i32, height: i32, _baseline: i32) {
            for line in [self.line(), self.line_before()] {
                if line.label.should_layout() {
                    let width = line.label.measure(gtk::Orientation::Horizontal, -1).1;
                    line.label
                        .size_allocate(&gtk::Allocation::new(0, 0, width, height), -1);
                }
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let (width, height) = (f64::from(widget.width()), f64::from(widget.height()));
            let swap = self.swap.get();
            snapshot.push_clip(&graphene::Rect::new(0.0, 0.0, width as f32, height as f32));
            if swap < 1.0 {
                let up = -swap * SWAP_RISE * height;
                let room = self.width_before.get();
                self.draw(snapshot, self.line_before(), room, up, 1.0 - swap);
            }
            let up = (1.0 - swap) * SWAP_RISE * height;
            self.draw(snapshot, self.line(), self.width(), up, swap);
            snapshot.pop();
        }
    }

    impl Lines {
        fn pair(&self) -> &[Line; 2] {
            self.lines.get().expect("set when constructed")
        }

        pub(super) fn width(&self) -> f64 {
            let (before, widened) = (self.width_before.get(), self.widened.get());
            before + (self.width_at_rest() - before) * widened
        }

        pub(super) fn width_at_rest(&self) -> f64 {
            self.held
                .get()
                .unwrap_or_else(|| room(natural_width(&self.line().label)))
        }

        pub(super) fn line(&self) -> &Line {
            &self.pair()[usize::from(!self.first.get())]
        }

        pub(super) fn line_before(&self) -> &Line {
            &self.pair()[usize::from(self.first.get())]
        }

        /// Draws `line` scrolled as far as it is in `room`.
        fn draw(&self, snapshot: &gtk::Snapshot, line: &Line, room: f64, y: f64, opacity: f64) {
            let widget = self.obj();
            if !line.label.is_visible() || opacity <= 0.0 {
                return;
            }
            let (width, height) = (f64::from(widget.width()), f64::from(widget.height()));
            let natural = natural_width(&line.label);
            let leftwards = reads_leftwards(&line.label);
            let mirrored = widget.direction() == gtk::TextDirection::Rtl;
            let pace = line.pace.get();
            let scroll = pace.scroll(natural, natural - room);
            let x = match (natural > width, leftwards, mirrored) {
                (true, true, _) => width - natural + scroll,
                (true, false, _) => -scroll,
                (false, _, true) => width - natural,
                (false, _, false) => 0.0,
            };

            let hidden = [-x, x + natural - width].map(|hidden| hidden.clamp(0.0, EDGE_FADE));
            let [start, end] = if mirrored {
                [hidden[1], hidden[0]]
            } else {
                hidden
            };
            let covered = self.covered.get();
            let last = width - COVERED * covered;
            let end = end + (COVERED_FADE - end) * covered;
            let fades = start > 0.0 || end > 0.0;

            snapshot.push_opacity(opacity);
            if fades && width > 0.0 {
                let stops = [
                    solid(0.0, if start > 0.0 { 0.0 } else { 1.0 }),
                    solid(start / width, 1.0),
                    solid((last - end) / width, 1.0),
                    solid(last / width, if end > 0.0 { 0.0 } else { 1.0 }),
                ];
                push_fade(snapshot, width, height, mirrored, &stops);
            }
            snapshot.save();
            snapshot.translate(&graphene::Point::new(x as f32, y as f32));
            match pace {
                Pace::Sung(sung) if sung < 1.0 => {
                    let light = sung * (1.0 + LIGHT_EDGE);
                    let stops = [
                        solid(light - LIGHT_EDGE, 1.0),
                        solid(light, if light > 0.0 { UNSUNG } else { 1.0 }),
                        solid(light, UNSUNG),
                    ];
                    push_fade(snapshot, natural, height, leftwards, &stops);
                    widget.snapshot_child(&line.label, snapshot);
                    snapshot.pop();
                }
                _ => {
                    let lit = match pace {
                        Pace::Waits => 0.0,
                        Pace::Goes(_) => self.lit.get(),
                        _ => 1.0,
                    };
                    let unsung = f64::from(UNSUNG);
                    snapshot.push_opacity(unsung + (1.0 - unsung) * lit);
                    widget.snapshot_child(&line.label, snapshot);
                    snapshot.pop();
                }
            }
            snapshot.restore();
            if fades && width > 0.0 {
                snapshot.pop();
            }
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct Lines(ObjectSubclass<imp::Lines>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

pub struct Words {
    pub widget: Lines,
    swap: Eased,
    lit: Eased,
    widened: Eased,
    covered: Eased,
}

impl Words {
    pub fn new() -> Self {
        let widget: Lines = glib::Object::builder()
            .property("css-classes", ["media-words"].as_slice())
            .build();
        let eased = |value: f64, apply: fn(&Lines, f64)| {
            let widget = widget.clone();
            Eased::new(&widget.clone(), value, move |value| apply(&widget, value))
        };
        Self {
            swap: eased(1.0, |widget, swap| {
                widget.imp().swap.set(swap);
                widget.queue_draw();
            }),
            lit: eased(1.0, |widget, lit| {
                widget.imp().lit.set(lit);
                widget.queue_draw();
            }),
            widened: eased(1.0, |widget, widened| {
                widget.imp().widened.set(widened);
                widget.queue_resize();
            }),
            covered: eased(0.0, |widget, covered| {
                widget.imp().covered.set(covered);
                widget.queue_draw();
            }),
            widget,
        }
    }

    /// Shows `line` as far as it has been sung at `position`.
    pub fn sing(&self, line: &Sung, position: Duration) -> Motion {
        self.set_text(&line.text);
        self.go(if position < line.start {
            Pace::Waits
        } else {
            match line.light(position) {
                Some(light) => Pace::Sung(across(&self.widget.imp().line().label, light)),
                None => Pace::Goes(line.gone(position)),
            }
        })
    }

    /// Shows `text`, which nobody sings.
    pub fn show(&self, text: &str, pace: Pace) -> Motion {
        self.set_text(text);
        self.go(pace)
    }

    /// Puts `text` in the place of what shows, if that is something else.
    fn set_text(&self, text: &str) {
        let imp = self.widget.imp();
        if imp.line().label.text() != text {
            imp.width_before.set(imp.width());
            imp.first.set(!imp.first.get());
            let label = &imp.line().label;
            label.set_text(text);
            label.set_visible(true);
            self.swap.jump(0.0);
            self.swap.ease(1.0, SWAP_MS, adw::Easing::EaseOutCubic, {
                let widget = self.widget.clone();
                move || widget.imp().line_before().label.set_visible(false)
            });
            if imp.held.get().is_none() {
                self.widen();
            }
            self.lit.jump(1.0);
        }
    }

    /// Says what the line does from here on.
    fn go(&self, pace: Pace) -> Motion {
        let imp = self.widget.imp();
        let line = imp.line();
        let natural = natural_width(&line.label);
        let beyond = natural - imp.width_at_rest();
        let scroll = pace.scroll(natural, beyond);
        let before = line.pace.replace(pace);
        match (before, pace) {
            (Pace::Waits, Pace::Goes(_)) => {
                self.lit.jump(0.0);
                self.lit
                    .ease(1.0, LIGHT_UP_MS, adw::Easing::EaseOutCubic, || {});
            }
            (Pace::Goes(_), Pace::Goes(_)) | (Pace::Round(_), Pace::Round(_))
                if before.scroll(natural, beyond) == scroll => {}
            _ if before == pace => {}
            _ => self.widget.queue_draw(),
        }
        match pace {
            _ if scroll > 0.0 && scroll < beyond => Motion::Scrolls,
            Pace::Sung(sung) if sung < 1.0 => Motion::Changes,
            Pace::Goes(gone) if beyond > 0.0 && gone < 1.0 => Motion::Changes,
            Pace::Round(_) if beyond > 0.0 => Motion::Changes,
            _ => Motion::Rests,
        }
    }

    fn widen(&self) {
        self.widened.jump(0.0);
        self.widened
            .ease(1.0, WIDTH_MS, adw::Easing::EaseOutCubic, || {});
    }

    /// Keeps the width there is now from line to line, or takes the line's
    /// own again.
    pub fn hold(&self, hold: bool) {
        let imp = self.widget.imp();
        if hold == imp.held.get().is_some() {
            return;
        }
        let width = imp.width();
        imp.width_before.set(width);
        if hold {
            imp.held.set(Some(width.round()));
            self.widened.jump(1.0);
        } else {
            imp.held.set(None);
            self.widen();
        }
    }

    /// Takes the line that shows to its place at once, held or not.
    pub fn settle(&self) {
        let imp = self.widget.imp();
        if imp.held.take().is_some() {
            imp.held.set(Some(imp.width_at_rest()));
        }
        self.swap.jump(1.0);
        self.widened.jump(1.0);
        imp.line_before().label.set_visible(false);
    }

    /// Makes way for the buttons over the end of the line, or takes the
    /// room back.
    pub fn make_way(&self, covered: bool) {
        let covered = if covered { 1.0 } else { 0.0 };
        self.covered
            .ease(covered, MAKE_WAY_MS, adw::Easing::EaseOutCubic, || {});
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_that_is_sung_keeps_the_singer_in_the_middle() {
        let scroll = |sung| Pace::Sung(sung).scroll(300.0, 100.0);
        assert_eq!(scroll(0.0), 0.0);
        assert_eq!(scroll(0.3), 0.0, "the middle is not reached yet");
        assert_eq!(scroll(0.5), 50.0);
        assert_eq!(scroll(1.0), 100.0);
        assert_eq!(Pace::Sung(0.5).scroll(150.0, -50.0), 0.0, "it fits");
        assert_eq!(Pace::Goes(0.5).scroll(300.0, 100.0), 50.0);
        assert_eq!(Pace::Waits.scroll(300.0, 100.0), 0.0);
    }

    #[test]
    fn a_long_title_goes_to_its_end_and_back() {
        let scroll = |seconds| Pace::Round(Duration::from_secs_f64(seconds)).scroll(300.0, 100.0);
        // Eleven seconds, there and back.
        assert_eq!(scroll(0.0), 0.0);
        assert_eq!(scroll(1.9), 0.0);
        assert_eq!(scroll(6.0), 100.0);
        assert!((scroll(9.24) - 50.0).abs() < 1.0);
        assert_eq!(scroll(11.0), 0.0);
        assert_eq!(Pace::Still.scroll(300.0, 100.0), 0.0);

        let narrower = Pace::Round(Duration::from_secs_f64(9.24)).scroll(300.0, 200.0);
        assert!((narrower - 100.0).abs() < 2.0, "as far, in less room");
    }

    #[test]
    fn the_room_is_even_and_within_bounds() {
        assert_eq!(room(10.0), 92.0);
        assert_eq!(room(141.0), 142.0);
        assert_eq!(room(900.0), 200.0);
    }
}
