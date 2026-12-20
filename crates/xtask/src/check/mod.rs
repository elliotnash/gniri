// SPDX-License-Identifier: GPL-3.0-or-later

//! `cargo xtask check`: behaviour checks in a live nested session.
//!
//! Where `diff` asks "does it look like GNOME", this asks "does it react":
//! the shell is driven through niri and through a virtual pointer, and its
//! widget dump and the screen are inspected after each step.

mod agents;
mod app_menus;
mod caffeine;
mod calendar;
mod claude;
mod config;
mod end_session;
mod folders;
mod installing;
mod language;
mod lock;
mod media;
mod notifications;
mod notifications_bus;
mod outputs;
mod overview;
mod panel;
mod polkit;
mod quick_search;
mod quick_settings;
mod tray;
mod vpn;

use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

use crate::scene::Scene;
use crate::session::{Session, SessionOptions, wait_until_within};
use crate::tree;

pub const WALLPAPER: &str = "#808080";

const WINDOW: &str = "#f6f5f4";

/// A pixel of the bar with nothing of the bar's on it, and in the overview
/// well clear of the workspace niri shows behind the bar and of its
/// shadow.
const BAR: (u32, u32) = (200, 20);

/// A pixel of the bar with nothing of the bar's on it, where in the
/// overview the workspace above the active one shows behind the bar.
const BAR_OVER_WORKSPACE: (u32, u32) = (400, 20);

/// What a part has found so far.
struct Tally {
    part: &'static str,
    sessions: usize,
    passed: usize,
    failed: usize,
}

/// One of the sessions of a part, and the checks made in it. A part ends
/// each with `checker.session.quit()`, which also sees that it can.
struct Checker<'a> {
    session: Session,
    tally: &'a mut Tally,
}

impl<'a> Checker<'a> {
    /// Starts a session, named after the part.
    fn start(tally: &'a mut Tally, options: SessionOptions) -> Result<Self> {
        tally.sessions += 1;
        let name = match tally.sessions {
            1 => format!("check-{}", tally.part),
            number => format!("check-{}-{number}", tally.part),
        };
        let session = Session::start(SessionOptions { name, ..options })?;
        Ok(Self { session, tally })
    }

    fn with_fixture(tally: &'a mut Tally, fixture: &str) -> Result<Self> {
        Self::start(
            tally,
            SessionOptions {
                fixture: Some(fixture.to_owned()),
                wallpaper: Some(WALLPAPER.to_owned()),
                ..Default::default()
            },
        )
    }

    /// With the fixture of a scene, whose steps are not played.
    fn with_scene(tally: &'a mut Tally, scene: &str) -> Result<Self> {
        Self::with_fixture(tally, &Scene::load(scene)?.fixture(None)?)
    }

    /// Records one check: polls `done` and reports what it was waiting for.
    fn expect(&mut self, what: &str, done: impl FnMut(&Session) -> Result<bool>) {
        self.expect_within(what, std::time::Duration::from_secs(3), done);
    }

    /// The same for something that takes its time, such as a banner
    /// leaving by itself.
    fn expect_within(
        &mut self,
        what: &str,
        limit: std::time::Duration,
        mut done: impl FnMut(&Session) -> Result<bool>,
    ) {
        let session = &self.session;
        match wait_until_within(what, limit, || done(session)) {
            Ok(()) => {
                println!("  ok   {what}");
                self.tally.passed += 1;
            }
            Err(error) => {
                println!("  FAIL {what}: {error}");
                self.tally.failed += 1;
            }
        }
    }
}

fn panel(session: &Session) -> Result<Value> {
    let mut panel =
        surface(session, "gniri-panel")?.ok_or_else(|| anyhow!("no panel surface is mapped"))?;
    Ok(panel["tree"].take())
}

/// One entry per workspace dot, true for the active one (the pill).
fn dots(session: &Session) -> Result<Vec<bool>> {
    let panel = panel(session)?;
    let mut dots = Vec::new();
    tree::walk(&panel, &mut |node| {
        if tree::classes(node).contains(&"workspace-dot")
            && let Ok([_, _, width, height]) = tree::rect(node, "box")
        {
            dots.push(width > height);
        }
    });
    Ok(dots)
}

fn has_state(node: &Value, state: &str) -> bool {
    node["states"]
        .as_array()
        .is_some_and(|states| states.iter().any(|other| other == state))
}

/// Whether the panel shows the overview look: transparent bar, activities
/// button checked.
fn panel_shows_overview(session: &Session) -> Result<bool> {
    let panel = panel(session)?;
    let bar = tree::select(&panel, "#panel")?;
    let activities = tree::select(&panel, "#panelActivities")?;
    Ok(tree::classes(bar).contains(&"overview") && has_state(activities, "checked"))
}

/// The colour of one screen pixel, as 8-bit RGB.
fn pixel(session: &Session, x: u32, y: u32) -> Result<[u8; 3]> {
    let shot = session.runtime_dir().join("pixel.png");
    session.screenshot(&shot)?;
    let channel = |name: &str| format!("%[fx:round(255*u.p{{{x},{y}}}.{name})]");
    let format = format!("{},{},{}", channel("r"), channel("g"), channel("b"));
    let output = Command::new("magick")
        .arg(&shot)
        .args(["-format", &format, "info:"])
        .output()
        .context("running ImageMagick (`magick`)")?;
    let text = String::from_utf8_lossy(&output.stdout);
    let values: Vec<u8> = text
        .trim()
        .split(',')
        .filter_map(|value| value.parse().ok())
        .collect();
    match values[..] {
        [r, g, b] => Ok([r, g, b]),
        _ => bail!("unexpected output from magick: {text:?}"),
    }
}

fn near(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 2)
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
}

/// Moves the nested session's pointer to a logical position. `wlrctl` only
/// moves relatively, so go far past the bottom-right corner first, where
/// the compositor stops the pointer at the output's edge. (The top-left
/// corner would do too, but is niri's hot corner.)
fn pointer_to(session: &Session, x: i32, y: i32) -> Result<()> {
    let (width, height) = output_size(session)?;
    pointer(session, &["move", "10000", "10000"])?;
    pointer(
        session,
        &["move", &(x - width).to_string(), &(y - height).to_string()],
    )
}

/// The output's logical size: that of the wallpaper surface, which covers
/// it.
pub fn output_size(session: &Session) -> Result<(i32, i32)> {
    let wallpaper = surface(session, "gniri-wallpaper")?
        .ok_or_else(|| anyhow!("no wallpaper surface is mapped"))?;
    let size = |key: &str| {
        wallpaper[key]
            .as_i64()
            .map(|value| value as i32)
            .ok_or_else(|| anyhow!("the wallpaper surface has no {key}"))
    };
    Ok((size("width")?, size("height")?))
}

/// One of gniri's mapped surfaces, by namespace.
pub fn surface(session: &Session, namespace: &str) -> Result<Option<Value>> {
    let mut dump = session.dump_tree()?;
    let surfaces = dump["surfaces"]
        .as_array_mut()
        .ok_or_else(|| anyhow!("the dump has no surfaces"))?;
    Ok(surfaces
        .iter()
        .position(|surface| surface["namespace"] == namespace)
        .map(|index| surfaces.swap_remove(index)))
}

/// True while the quick settings menu is open and has the keyboard.
fn menu_has_keyboard(session: &Session) -> Result<bool> {
    Ok(on_stage(session, ".quick-settings")?.is_some()
        && surface(session, "gniri-stage")?.is_some_and(|stage| stage["keyboard"] == true))
}

/// Clicks the middle of the widget `selector` picks on the stage.
fn click(session: &Session, selector: &str) -> Result<()> {
    click_on(session, "gniri-stage", selector)
}

/// Clicks a widget on the stage with the harness's own pointer, once the
/// widget shows it.
fn click_with(
    session: &Session,
    pointer: &mut crate::pointer::Pointer,
    selector: &str,
) -> Result<()> {
    session.gniri_msg(&["debug", "sync"])?;
    wait_until_within(
        &format!("the pointer to be on {selector}"),
        std::time::Duration::from_secs(3),
        || {
            let Some(node) = on_stage(session, selector)? else {
                return Ok(false);
            };
            let [x, y, width, height] = tree::rect(&node, "box")?;
            pointer.move_to((x + width / 2.0, y + height / 2.0))?;
            std::thread::sleep(std::time::Duration::from_millis(60));
            Ok(on_stage(session, selector)?.is_some_and(|node| has_state(&node, "hover")))
        },
    )?;
    pointer.press()?;
    std::thread::sleep(std::time::Duration::from_millis(30));
    pointer.release()
}

/// Where a surface's top left corner is on the output. The stage covers
/// the output; a banner is centred under the panel.
pub fn surface_origin(session: &Session, surface: &Value) -> Result<(f64, f64)> {
    let panel_height = || -> Result<f64> {
        Ok(self::surface(session, "gniri-panel")?
            .and_then(|panel| panel["height"].as_f64())
            .unwrap_or(0.0))
    };
    // The overview's surface fills the output under the panel.
    if surface["namespace"] == "gniri-overview" {
        return Ok((0.0, panel_height()?));
    }
    // Claude's card and finished turns are under the panel, at their
    // margin from the left.
    if surface["namespace"] == "gniri-claude-card" || surface["namespace"] == "gniri-claude-peek" {
        let left = surface["margins"][0].as_f64().unwrap_or(0.0);
        return Ok((left, panel_height()?));
    }
    if surface["namespace"] != "gniri-banner" {
        return Ok((0.0, 0.0));
    }
    let (output_width, _) = output_size(session)?;
    let width = surface["width"]
        .as_f64()
        .ok_or_else(|| anyhow!("the surface has no width"))?;
    Ok(((f64::from(output_width) - width) / 2.0, panel_height()?))
}

const TOOLTIP: &str = "gniri-tooltip";

/// Clicks the middle of the widget `selector` picks on the surface called
/// `namespace`.
///
/// The click waits until the widget shows the pointer over it: each
/// `wlrctl` call is a client of its own, whose requests the compositor may
/// handle a moment later, and the surface may only just have been mapped.
fn click_on(session: &Session, namespace: &str, selector: &str) -> Result<()> {
    hover_on(session, namespace, selector)?;
    pointer(session, &["click", "left"])
}

/// Moves the pointer to the middle of a widget, and waits until it shows
/// the pointer over it.
fn hover_on(session: &Session, namespace: &str, selector: &str) -> Result<()> {
    let target = || -> Result<(i32, i32)> {
        // A banner or a menu that was just asked for slides into place;
        // where its widgets are is only settled once it has been drawn
        // there.
        session.gniri_msg(&["debug", "sync"])?;
        let found =
            surface(session, namespace)?.ok_or_else(|| anyhow!("{namespace} is not mapped"))?;
        let (left, top) = surface_origin(session, &found)?;
        let [x, y, width, height] = tree::rect(tree::select(&found["tree"], selector)?, "box")?;
        Ok((
            (left + x + width / 2.0).round() as i32,
            (top + y + height / 2.0).round() as i32,
        ))
    };
    let (mut x, mut y) = target()?;
    let mut attempts = 0;
    loop {
        attempts += 1;
        let reached = hover_at(session, x, y, "the widget", || {
            Ok(on_surface(session, namespace, selector)?
                .is_some_and(|widget| has_state(&widget, "hover")))
        });
        match reached {
            Ok(()) => break,
            Err(error) if attempts == 2 => return Err(error),
            // A surface that was mapped a moment ago can still be laid
            // out anew when the compositor tells it its size: look again
            // where the widget is.
            Err(_) => (x, y) = target()?,
        }
    }
    Ok(())
}

/// Moves the pointer to a place and waits until `hovered` says the widget
/// there has it. The compositor may apply the two moves that take the
/// pointer there in the wrong order, which leaves it somewhere else; then
/// they are made again.
fn hover_at(
    session: &Session,
    x: i32,
    y: i32,
    what: &str,
    mut hovered: impl FnMut() -> Result<bool>,
) -> Result<()> {
    let mut attempts = 0;
    loop {
        attempts += 1;
        pointer_to(session, x, y)?;
        let reached = wait_until_within(
            &format!("the pointer to reach {what}"),
            std::time::Duration::from_secs(1),
            || {
                nudge(session)?;
                hovered()
            },
        );
        match reached {
            Ok(()) => return Ok(()),
            Err(error) if attempts == 3 => return Err(error),
            Err(_) => {}
        }
    }
}

/// Moves the pointer a pixel and back. A surface that is mapped under a
/// resting pointer is not told the pointer is there until it moves.
fn nudge(session: &Session) -> Result<()> {
    pointer(session, &["move", "1", "0"])?;
    pointer(session, &["move", "-1", "0"])
}

/// Clicks the status button at the right end of the panel.
fn click_status_button(session: &Session) -> Result<()> {
    const BUTTON: &str = "#panelRight .panel-button:0";
    let panel = panel(session)?;
    let [x, y, width, height] = tree::rect(tree::select(&panel, BUTTON)?, "box")?;
    hover_at(
        session,
        (x + width / 2.0).round() as i32,
        (y + height / 2.0).round() as i32,
        "the status button",
        || {
            let panel = self::panel(session)?;
            Ok(has_state(tree::select(&panel, BUTTON)?, "hover"))
        },
    )?;
    pointer(session, &["click", "left"])
}

/// A node on the stage, if a menu is open and has it.
fn on_stage(session: &Session, selector: &str) -> Result<Option<Value>> {
    on_surface(session, "gniri-stage", selector)
}

/// A node on the surface called `namespace`, if it is mapped and has it.
fn on_surface(session: &Session, namespace: &str, selector: &str) -> Result<Option<Value>> {
    let Some(surface) = surface(session, namespace)? else {
        return Ok(None);
    };
    Ok(tree::select(&surface["tree"], selector).ok().cloned())
}

/// How many nodes of the stage carry `class`.
fn count_on_stage(session: &Session, class: &str) -> Result<usize> {
    count_on(session, "gniri-stage", "", class)
}

/// How many nodes carry `class` below the node `within` picks on the
/// surface called `namespace` (anywhere on it for an empty `within`).
fn count_on(session: &Session, namespace: &str, within: &str, class: &str) -> Result<usize> {
    let Some(surface) = surface(session, namespace)? else {
        return Ok(0);
    };
    let root = if within.is_empty() {
        &surface["tree"]
    } else {
        match tree::select(&surface["tree"], within) {
            Ok(root) => root,
            Err(_) => return Ok(0),
        }
    };
    let mut count = 0;
    tree::walk(root, &mut |node| {
        if tree::classes(node).contains(&class) {
            count += 1;
        }
    });
    Ok(count)
}

/// Presses and releases one key in the nested session.
fn key(session: &Session, name: &str) -> Result<()> {
    let status = session
        .client_command("wtype")
        .args(["-k", name])
        .status()
        .context("running wtype")?;
    if !status.success() {
        bail!("wtype failed");
    }
    Ok(())
}

/// Presses a key that a surface which was only just mapped is to get.
///
/// The compositor gives a new surface the keyboard a moment after it is
/// mapped, and a key sent before that goes elsewhere. So the key is
/// pressed again, a few times at most, until `done` shows it arrived.
fn key_until(
    session: &Session,
    name: &str,
    mut done: impl FnMut(&Session) -> Result<bool>,
) -> Result<()> {
    for _ in 0..4 {
        session.gniri_msg(&["debug", "sync"])?;
        key(session, name)?;
        let arrived = wait_until_within(
            "the key to arrive",
            std::time::Duration::from_millis(700),
            || done(session),
        );
        if arrived.is_ok() {
            break;
        }
    }
    Ok(())
}

/// Types `text` in the nested session, as a keyboard would.
fn type_text(session: &Session, text: &str) -> Result<()> {
    let status = session
        .client_command("wtype")
        .arg(text)
        .status()
        .context("running wtype")?;
    if !status.success() {
        bail!("wtype failed");
    }
    Ok(())
}

/// The text of every label below `node`, in order.
fn texts(node: &Value) -> Vec<String> {
    let mut texts = Vec::new();
    tree::walk(node, &mut |node| {
        if let Some(text) = node["text"].as_str().filter(|text| !text.is_empty()) {
            texts.push(text.to_owned());
        }
    });
    texts
}

/// Every command the shell has sent to a service so far.
fn commands(session: &Session) -> Result<Vec<String>> {
    let text = session.gniri_msg(&["debug", "commands"])?;
    let sent: Vec<Value> =
        serde_json::from_str(&text).context("gniri's command log is not a list")?;
    sent.iter()
        .map(|sent| {
            sent["command"]
                .as_str()
                .map(str::to_owned)
                .context("an entry of gniri's command log has no command")
        })
        .collect()
}

fn sent(session: &Session, prefix: &str) -> Result<bool> {
    Ok(commands(session)?
        .iter()
        .any(|command| command.starts_with(prefix)))
}

fn text_of(node: &Value, selector: &str) -> Option<String> {
    tree::select(node, selector)
        .ok()
        .and_then(|label| label["text"].as_str())
        .map(str::to_owned)
}

/// Runs one `wlrctl pointer` action.
fn pointer(session: &Session, arguments: &[&str]) -> Result<()> {
    let status = session
        .client_command("wlrctl")
        .arg("pointer")
        .args(arguments)
        .status()
        .context("running wlrctl")?;
    if !status.success() {
        bail!("wlrctl pointer {} failed", arguments.join(" "));
    }
    // Every call is a Wayland client of its own, and the compositor reads
    // its clients in no promised order: without a pause, two moves in a row
    // can be applied the wrong way round.
    std::thread::sleep(std::time::Duration::from_millis(30));
    Ok(())
}

/// The middle of the node called `name` below the node `within` picks on
/// the overview's surface, on the output.
fn overview_spot(session: &Session, within: &str, name: &str) -> Result<(f64, f64)> {
    let found =
        surface(session, "gniri-overview")?.ok_or_else(|| anyhow!("the overview is not mapped"))?;
    let (left, top) = surface_origin(session, &found)?;
    let root = tree::select(&found["tree"], within)?;
    let mut spot = None;
    tree::walk(root, &mut |node| {
        if spot.is_none() && node["name"] == name {
            spot = tree::rect(node, "box").ok();
        }
    });
    let [x, y, width, height] = spot.ok_or_else(|| anyhow!("nothing called {name:?} shows"))?;
    Ok((left + x + width / 2.0, top + y + height / 2.0))
}

/// The names of the tiles below the node `within` picks on the overview,
/// in their order.
fn tile_names(session: &Session, within: &str) -> Result<Vec<String>> {
    let Some(found) = surface(session, "gniri-overview")? else {
        return Ok(Vec::new());
    };
    let Ok(root) = tree::select(&found["tree"], within) else {
        return Ok(Vec::new());
    };
    let mut names = Vec::new();
    tree::walk(root, &mut |node| {
        if tree::classes(node).contains(&"overview-tile")
            && let Some(name) = node["name"].as_str()
        {
            names.push(name.to_owned());
        }
    });
    Ok(names)
}

/// Longer than a banner stays up by itself.
const BANNER_TIME: std::time::Duration = std::time::Duration::from_secs(7);

/// Whether niri's overview is open.
fn checker_overview_open(session: &Session) -> Result<bool> {
    session.overview_is_open()
}

/// Whether `chosen` is out of the fade at an edge of `scroll` that
/// `content` scrolls past (the theme's `vfade-offset`), where
/// `ensureActorVisibleInScrollView` keeps what the keys are on.
fn out_of_fade(scroll: &Value, content: &Value, chosen: &Value) -> Result<bool> {
    const FADE: f64 = 68.0;
    let [_, top, _, height] = tree::rect(scroll, "box")?;
    let [_, content_top, _, content_height] = tree::rect(content, "box")?;
    let [_, y, _, chosen_height] = tree::rect(chosen, "box")?;
    let above = FADE.min(top - content_top);
    let below = FADE.min(content_top + content_height - top - height);
    Ok(y >= top + above - 0.5 && y + chosen_height <= top + height - below + 0.5)
}

/// Presses `name` with `modifier` (`ctrl`, `shift`) held.
fn key_with(session: &Session, modifier: &str, name: &str) -> Result<()> {
    let status = session
        .client_command("wtype")
        .args(["-M", modifier, "-k", name, "-m", modifier])
        .status()
        .context("running wtype")?;
    if !status.success() {
        bail!("wtype failed");
    }
    Ok(())
}

/// Holds Ctrl for a while, in which `during` is to see what it wants.
/// Only its own key: what Ctrl does to others is `key_with`'s.
fn holding_ctrl(session: &Session, during: impl FnOnce() -> Result<()>) -> Result<()> {
    let mut held = session
        .client_command("wtype")
        .args(["-P", "Control_L", "-s", "2500", "-p", "Control_L"])
        .spawn()
        .context("running wtype")?;
    let seen = during();
    if !held.wait()?.success() {
        bail!("wtype failed");
    }
    seen
}

type Part = fn(&mut Tally) -> Result<()>;

/// The parts, by the names `cargo xtask check <part>` takes.
const PARTS: [(&str, Part); 22] = [
    ("panel", panel::panel_and_overview),
    ("overview", overview::overview),
    ("quick-search", quick_search::quick_search),
    ("installing", installing::installing),
    ("folders", folders::folders_and_dragging),
    ("app-menus", app_menus::app_menus),
    ("tray", tray::tray),
    ("media", media::media),
    ("claude", claude::claude),
    ("quick-settings", quick_settings::quick_settings),
    ("vpn", vpn::vpn),
    ("caffeine", caffeine::caffeine),
    ("notifications", notifications::notifications),
    ("calendar", calendar::calendar_and_clocks),
    (
        "notifications-bus",
        notifications_bus::notifications_over_the_bus,
    ),
    ("session", end_session::end_session_and_idle),
    ("lock", lock::lock_screen),
    ("polkit", polkit::authentication_dialog),
    ("agents", agents::agent_dialogs),
    ("config", config::config_reload),
    ("outputs", outputs::outputs_coming_and_going),
    ("language", language::another_language),
];

/// Runs every part, or only the one called `only`.
pub fn run(only: Option<&str>) -> Result<bool> {
    if let Some(name) = only
        && !PARTS.iter().any(|(part, _)| *part == name)
    {
        let names: Vec<&str> = PARTS.iter().map(|(part, _)| *part).collect();
        bail!("no part called {name:?}; there are: {}", names.join(", "));
    }
    let (mut passed, mut failed) = (0, 0);
    for (name, part) in PARTS {
        if only.is_some_and(|only| only != name) {
            continue;
        }
        let mut tally = Tally {
            part: name,
            sessions: 0,
            passed: 0,
            failed: 0,
        };
        // The other parts don't depend on it.
        if let Err(error) = part(&mut tally) {
            println!("  FAIL {name} could not go on: {error:#}");
            tally.failed += 1;
        }
        passed += tally.passed;
        failed += tally.failed;
    }
    println!("{passed} of {} checks passed", passed + failed);
    Ok(failed == 0)
}
