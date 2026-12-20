// SPDX-License-Identifier: GPL-3.0-or-later

//! The activities button with its workspace dots. Port of `WorkspaceDot`,
//! `WorkspaceIndicators` and `ActivitiesButton` in `js/ui/panel.js`. Beside
//! the dots, arrows point at the screens where Claude Code sessions want
//! the user.

use gniri_core::tr;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gniri_core::Subscription;
use gniri_services::claude::Attention;

use super::arrow::Arrow;
use super::marker::{CALM, LIVELY, Marker, Pill};
use super::{button, set_checked};
use crate::claude::place::{self, Direction, Place, Wants};
use crate::claude::window;
use crate::overview::icon::set_class;
use crate::services::Services;
use crate::style::pixels;
use crate::widgets::motion::Eased;
use crate::widgets::sliding;

/// `.workspace-dot` min-width and min-height (`$scalable_icon_size * 0.5`).
const DOT_SIZE: f64 = 8.0;
/// panel.js `INACTIVE_WORKSPACE_DOT_SCALE`.
const INACTIVE_SCALE: f64 = 0.75;
/// `_updateVisuals`: an inactive dot is half transparent.
const INACTIVE_OPACITY: f64 = 0.5;
/// GNOME moves the dots with the workspace switch animation
/// (`WINDOW_ANIMATION_TIME` in workspaceAnimation.js).
const SWITCH_DURATION_MS: u32 = 250;
/// windowManager.js `SCROLL_TIMEOUT_TIME`: at most one switch per this long.
const SCROLL_INTERVAL: Duration = Duration::from_millis(150);
/// `WorkspaceDot.scaleIn` and `scaleOutAndDestroy`: a dot grows in and
/// shrinks away this fast.
const SCALE_DURATION: Duration = Duration::from_millis(500);
/// How much larger the dot under the pointer is, and the active
/// workspace's pill. GNOME's dots cannot be clicked one by one, and have no
/// look for it.
const HOVERED_DOT_ZOOM: f64 = 1.4;
const HOVERED_PILL_ZOOM: f64 = 1.12;
/// How much white there is in a marked one under the pointer, as
/// `claude-hovered` in `_claude.scss` has it.
const HOVERED_WHITE: f64 = 0.45;
/// As the `transition` of the colours there.
const HOVER_DURATION_MS: u32 = 120;
/// How far beside its slot a click is still on a dot: to the middle of
/// the gap between two.
const DOT_REACH: f32 = 2.5;
/// To where a dot's reach starts.
const ARROW_REACH: f32 = 4.5;
/// The least opacity of the dot of a workspace with a finished turn
/// nobody has seen.
const FINISHED_OPACITY: f64 = 0.85;

/// How much wider than a dot the active workspace's pill is
/// (`WorkspaceIndicators._updateExpansion`).
fn width_multiplier(dots: usize) -> f64 {
    match dots {
        0..=2 => 3.625,
        3..=5 => 3.25,
        _ => 2.75,
    }
}

fn lerp(from: f64, to: f64, amount: f64) -> f64 {
    from + (to - from) * amount
}

/// One workspace's dot. GNOME gives each dot a slot whose width grows as the
/// workspace becomes active and draws the dot scaled inside it; here the slot
/// is the widget's margins.
struct Dot {
    workspace: u64,
    widget: Marker,
    /// 0 for an inactive workspace, 1 for the active one, between while
    /// switching.
    expansion: Cell<f64>,
    /// Where `multiplier` is going.
    target_multiplier: Cell<f64>,
    multiplier: Eased,
    animation: RefCell<Option<adw::TimedAnimation>>,
    hovered: Cell<bool>,
    /// 1 under the pointer, 0 elsewhere, between on the way.
    hover: Eased,
}

impl Dot {
    fn new(workspace: u64, active: bool, multiplier: f64) -> Rc<Self> {
        let widget = Marker::pill(&["workspace-dot"]);
        widget.set_valign(gtk::Align::Center);
        let dot = Rc::new_cyclic(|dot: &std::rc::Weak<Self>| {
            let eased = |value| {
                let dot = dot.clone();
                Eased::new(&widget, value, move |_| {
                    if let Some(dot) = dot.upgrade() {
                        dot.apply();
                    }
                })
            };
            Self {
                workspace,
                expansion: Cell::new(if active { 1.0 } else { 0.0 }),
                animation: RefCell::new(None),
                target_multiplier: Cell::new(multiplier),
                multiplier: eased(multiplier),
                hover: eased(0.0),
                hovered: Cell::new(false),
                widget: widget.clone(),
            }
        });
        dot.apply();
        dot
    }

    /// Sizes the dot and its slot for the current expansion
    /// (`WorkspaceDot.vfunc_get_preferred_width` and `_updateVisuals`).
    fn apply(&self) {
        let expansion = self.expansion.get();
        let slot = (DOT_SIZE * lerp(1.0, self.multiplier.value(), expansion)).round() as i32;
        let scale = lerp(INACTIVE_SCALE, 1.0, expansion);
        let width = (f64::from(slot) * scale).round() as i32;
        let height = (DOT_SIZE * scale).round() as i32;
        let before = (slot - width) / 2;
        self.widget.set_size_request(width, height);
        self.widget.set_margin_start(before);
        self.widget.set_margin_end(slot - width - before);
        let least = match self.widget.attention() {
            Attention::Waiting => 1.0,
            Attention::Finished => FINISHED_OPACITY,
            Attention::None => INACTIVE_OPACITY,
        };
        let hover = self.hover.value();
        let white = match self.widget.attention() {
            Attention::None => 0.0,
            _ => HOVERED_WHITE * hover,
        };
        self.widget.set_pill(Pill {
            opacity: lerp(lerp(least, 1.0, expansion), 1.0, hover),
            white,
        });
        let zoom = lerp(HOVERED_DOT_ZOOM, HOVERED_PILL_ZOOM, expansion);
        sliding::set_zoom(&self.widget, lerp(1.0, zoom, hover));
    }

    /// What Claude Code's sessions on the workspace want of the user.
    fn set_attention(&self, attention: Attention) {
        if self.widget.attention() != attention {
            self.widget.set_attention(attention);
            self.apply();
        }
    }

    fn set_hovered(&self, hovered: bool) {
        if self.hovered.replace(hovered) != hovered {
            set_class(&self.widget, "hovered", hovered);
            self.hover.ease(
                if hovered { 1.0 } else { 0.0 },
                HOVER_DURATION_MS,
                adw::Easing::EaseOutQuad,
                || {},
            );
        }
    }

    /// From where to where the dot's slot is on `button`, however large the
    /// dot is drawn just then.
    fn span(&self, button: &gtk::Button) -> Option<(f32, f32)> {
        let bounds = self.widget.compute_bounds(button)?;
        let middle = bounds.x() + bounds.width() / 2.0;
        let slot = self.widget.width() + self.widget.margin_start() + self.widget.margin_end();
        Some((middle - slot as f32 / 2.0, middle + slot as f32 / 2.0))
    }

    fn set_multiplier(&self, multiplier: f64) {
        if self.target_multiplier.replace(multiplier) != multiplier {
            self.multiplier.ease(
                multiplier,
                SCALE_DURATION.as_millis() as u32,
                adw::Easing::EaseOutCubic,
                || {},
            );
        }
    }

    /// Animates towards active or inactive.
    fn set_active(self: &Rc<Self>, active: bool) {
        set_class(&self.widget, "active", active);
        self.widget.set_vigour(if active { CALM } else { LIVELY });
        let target = if active { 1.0 } else { 0.0 };
        let previous = self.animation.borrow_mut().take();
        let already_heading_there = previous
            .as_ref()
            .is_some_and(|animation| animation.value_to() == target);
        if let Some(animation) = previous {
            if already_heading_there {
                *self.animation.borrow_mut() = Some(animation);
                return;
            }
            animation.pause();
        }
        if self.expansion.get() == target {
            return;
        }

        let dot = Rc::downgrade(self);
        let callback = adw::CallbackAnimationTarget::new(move |value| {
            if let Some(dot) = dot.upgrade() {
                dot.expansion.set(value);
                dot.apply();
            }
        });
        let animation = adw::TimedAnimation::builder()
            .widget(&self.widget)
            .value_from(self.expansion.get())
            .value_to(target)
            .duration(SWITCH_DURATION_MS)
            .easing(adw::Easing::EaseOutCubic)
            .target(&callback)
            .build();
        animation.play();
        *self.animation.borrow_mut() = Some(animation);
    }
}

/// What is in the button: an arrow at the edge it points to, the dots, and
/// the other arrows after them.
struct Contents {
    dots: RefCell<Vec<Rc<Dot>>>,
    arrows: [Rc<Arrow>; 4],
    wants: RefCell<Wants>,
}

impl Contents {
    /// What is under `x` on `button`: an arrow's screen or a dot's
    /// workspace. An arrow at an end has the padding beyond it too.
    fn at(&self, button: &gtk::Button, x: f32) -> Option<Place> {
        let arrows = self
            .arrows
            .iter()
            .filter(|arrow| arrow.points())
            .filter_map(|arrow| {
                let bounds = arrow.widget.compute_bounds(button)?;
                let start = bounds.x() + (bounds.width() - arrow.width()) / 2.0;
                Some((
                    Place::Screen(arrow.direction),
                    start,
                    start + arrow.width(),
                    ARROW_REACH,
                ))
            });
        let dots = self.dots.borrow();
        let dots = dots.iter().filter_map(|dot| {
            let (start, end) = dot.span(button)?;
            Some((Place::Workspace(dot.workspace), start, end, DOT_REACH))
        });
        let mut places: Vec<_> = arrows.chain(dots).collect();
        places.sort_by(|(_, a, ..), (_, b, ..)| a.total_cmp(b));
        let mut x = x;
        if let Some((Place::Screen(_), start, ..)) = places.first() {
            x = x.max(*start);
        }
        if let Some((Place::Screen(_), _, end, _)) = places.last() {
            x = x.min(*end);
        }
        places
            .into_iter()
            .map(|(place, start, end, reach)| (place, (start - x).max(x - end).max(0.0), reach))
            .filter(|(_, distance, reach)| distance <= reach)
            .min_by(|(_, a, _), (_, b, _)| a.total_cmp(b))
            .map(|(place, ..)| place)
    }

    fn set_hovered(&self, place: Option<Place>) {
        for dot in self.dots.borrow().iter() {
            dot.set_hovered(place == Some(Place::Workspace(dot.workspace)));
        }
        for arrow in &self.arrows {
            let hovered = place == Some(Place::Screen(arrow.direction));
            set_class(&arrow.widget, "hovered", hovered);
        }
    }

    fn mark(&self) {
        let wants = self.wants.borrow();
        let attention = |place| {
            wants
                .get(&place)
                .map_or(Attention::None, |want| want.attention)
        };
        for dot in self.dots.borrow().iter() {
            dot.set_attention(attention(Place::Workspace(dot.workspace)));
        }
        for arrow in &self.arrows {
            arrow.set_attention(attention(Place::Screen(arrow.direction)));
        }
    }

    /// A click on `place` goes to the session that wants the user there,
    /// else to the workspace, else opens the overview.
    fn go(&self, services: &Rc<Services>, place: Option<Place>) {
        let wanted = place.and_then(|place| self.wants.borrow().get(&place).cloned());
        if let Some(want) = wanted {
            let session = services
                .claude
                .state
                .with(|state| state.session(&want.session).cloned());
            if let Some(session) = session {
                window::jump(services, &session);
            }
            return;
        }
        match place {
            Some(Place::Workspace(id)) if !self.is_active(id) => services.focus_workspace(id),
            _ => services.niri_action(niri_ipc::Action::ToggleOverview {}),
        }
    }

    fn is_active(&self, workspace: u64) -> bool {
        self.dots
            .borrow()
            .iter()
            .any(|dot| dot.workspace == workspace && dot.widget.has_css_class("active"))
    }
}

pub fn build(
    services: &Rc<Services>,
    output: Option<&str>,
    subscriptions: &mut Vec<Subscription>,
) -> gtk::Button {
    let indicators = sliding::slow_row(pixels("workspace-indicators-spacing"), SCALE_DURATION);
    indicators.add_css_class("workspace-indicators");
    let arrows = [
        Direction::Left,
        Direction::Right,
        Direction::Up,
        Direction::Down,
    ]
    .map(Arrow::new);
    let leading = if indicators.direction() == gtk::TextDirection::Rtl {
        Direction::Right
    } else {
        Direction::Left
    };
    let row = sliding::row(0);
    row.append(&indicators);
    for arrow in &arrows {
        if arrow.direction == leading {
            arrow.widget.add_css_class("leading");
            row.prepend(&arrow.widget);
        } else {
            row.append(&arrow.widget);
        }
    }
    let contents = Rc::new(Contents {
        dots: RefCell::default(),
        arrows,
        wants: RefCell::default(),
    });

    let button = button(&row);
    button.set_widget_name("panelActivities");
    button.set_tooltip_text(None);
    button.update_property(&[gtk::accessible::Property::Label(&tr("Activities"))]);

    // A button does not say where it was clicked.
    let pressed = Rc::new(Cell::new(None::<f32>));
    let press = gtk::GestureClick::builder()
        .propagation_phase(gtk::PropagationPhase::Capture)
        .build();
    press.connect_pressed({
        let pressed = Rc::clone(&pressed);
        move |_, _, x, _| pressed.set(Some(x as f32))
    });
    button.add_controller(press);
    button.connect_clicked({
        let (services, contents) = (Rc::clone(services), Rc::clone(&contents));
        move |button| {
            let place = pressed.take().and_then(|x| contents.at(button, x));
            contents.go(&services, place);
        }
    });
    let motion = gtk::EventControllerMotion::new();
    motion.connect_motion({
        let (button, contents) = (button.downgrade(), Rc::clone(&contents));
        move |_, x, _| {
            if let Some(button) = button.upgrade() {
                contents.set_hovered(contents.at(&button, x as f32));
            }
        }
    });
    motion.connect_leave({
        let contents = Rc::clone(&contents);
        move |_| contents.set_hovered(None)
    });
    button.add_controller(motion);

    // Scrolling switches workspace on this panel's output
    // (`ActivitiesButton.vfunc_scroll_event`).
    let scroll = gtk::EventControllerScroll::new(
        gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE,
    );
    scroll.connect_scroll({
        let services = Rc::clone(services);
        let output = output.map(str::to_owned);
        let last = Cell::new(None::<Instant>);
        move |_, _, dy| {
            if dy == 0.0
                || last
                    .get()
                    .is_some_and(|last| last.elapsed() < SCROLL_INTERVAL)
            {
                return gtk::glib::Propagation::Stop;
            }
            last.set(Some(Instant::now()));
            let target = services.niri.with(|niri| {
                let workspaces = workspaces_on(niri, output.as_deref());
                let active = workspaces.iter().position(|(_, active)| *active)?;
                let next = if dy > 0.0 {
                    active + 1
                } else {
                    active.checked_sub(1)?
                };
                workspaces.get(next).map(|(id, _)| *id)
            });
            if let Some(id) = target {
                services.focus_workspace(id);
            }
            gtk::glib::Propagation::Stop
        }
    });
    button.add_controller(scroll);

    // Checked while the overview is open.
    subscriptions.push(services.niri.select(|niri| niri.overview_open, {
        let button = button.clone();
        move |open| set_checked(&button, *open)
    }));

    // One dot per workspace on this output.
    subscriptions.push(services.niri.select(
        {
            let output = output.map(str::to_owned);
            move |niri| workspaces_on(niri, output.as_deref())
        },
        {
            let contents = Rc::clone(&contents);
            move |workspaces| {
                sync_dots(&indicators, &mut contents.dots.borrow_mut(), workspaces);
                contents.mark();
            }
        },
    ));
    subscriptions.extend(place::follow(services, output, move |wants| {
        contents.wants.replace(wants.clone());
        contents.mark();
    }));

    button
}

/// `(id, active)` for each workspace of `output`, top to bottom. Without an
/// output name (a compositor that does not name its outputs) every workspace
/// counts.
fn workspaces_on(niri: &gniri_services::niri::State, output: Option<&str>) -> Vec<(u64, bool)> {
    match output {
        Some(output) => niri
            .workspaces_on(output)
            .map(|workspace| (workspace.id, workspace.active))
            .collect(),
        None => niri
            .workspaces
            .iter()
            .map(|workspace| (workspace.id, workspace.active))
            .collect(),
    }
}

/// Makes the row of dots match `workspaces`, reusing the dot of a workspace
/// that is still there so its animation carries on. A new workspace's dot
/// grows in and a gone one's shrinks away where it was
/// (`_recalculateDots`).
fn sync_dots(indicators: &gtk::Box, dots: &mut Vec<Rc<Dot>>, workspaces: &[(u64, bool)]) {
    let multiplier = width_multiplier(workspaces.len());
    let mut old = std::mem::take(dots);
    for (id, active) in workspaces {
        dots.push(match old.iter().position(|dot| dot.workspace == *id) {
            Some(index) => old.swap_remove(index),
            None => Dot::new(*id, *active, multiplier),
        });
    }
    for dot in old {
        sliding::remove(indicators, &dot.widget);
    }
    let mut previous: Option<gtk::Widget> = None;
    for (dot, (_, active)) in dots.iter().zip(workspaces) {
        sliding::put_after(indicators, &dot.widget, previous.as_ref());
        previous = Some(dot.widget.clone().upcast());
        dot.set_multiplier(multiplier);
        dot.set_active(*active);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Widths GNOME Shell 51.1 gave the active dot
    /// (tests/visual/reference/gnome-51.1/metrics/panel.json has the first).
    #[test]
    fn active_pill_width_follows_the_dot_count() {
        let width = |dots| (DOT_SIZE * width_multiplier(dots)).round();
        assert_eq!(width(1), 29.0);
        assert_eq!(width(2), 29.0);
        assert_eq!(width(3), 26.0);
        assert_eq!(width(5), 26.0);
        assert_eq!(width(6), 22.0);
    }
}
