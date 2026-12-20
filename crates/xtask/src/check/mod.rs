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

use std::fs;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

use crate::processes::Group;
use crate::scene::Scene;
use crate::session::{self, Session, SessionOptions, wait_until_within};
use crate::tree::{self, texts};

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

    /// Keeps a picture to look at, as `target/visual/<part>/<name>.png`.
    fn picture(&self, name: &str) -> Result<()> {
        let directory = session::visual_dir()?.join(self.tally.part);
        fs::create_dir_all(&directory)?;
        self.session.sync()?;
        self.session
            .screenshot(&directory.join(format!("{name}.png")))
    }

    /// Records one check: polls `done` and reports what it was waiting for.
    fn expect(&mut self, what: &str, done: impl FnMut(&Session) -> Result<bool>) {
        self.expect_within(what, Duration::from_secs(3), done);
    }

    /// The same for something that takes its time, such as a banner
    /// leaving by itself.
    fn expect_within(
        &mut self,
        what: &str,
        limit: Duration,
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
    tree::with_class(&panel(session)?, "workspace-dot")
        .into_iter()
        .map(|dot| {
            let [_, _, width, height] = tree::rect(dot, "box")?;
            Ok(width > height)
        })
        .collect()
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

fn has_keyboard(session: &Session, namespace: &str) -> Result<bool> {
    Ok(surface(session, namespace)?.is_some_and(|surface| surface["keyboard"] == true))
}

/// True while the quick settings menu is open and has the keyboard.
fn menu_has_keyboard(session: &Session) -> Result<bool> {
    Ok(on_stage(session, ".quick-settings")?.is_some() && has_keyboard(session, "gniri-stage")?)
}

/// Clicks the widget `selector` picks on the stage.
fn click(session: &Session, selector: &str) -> Result<()> {
    click_on(session, "gniri-stage", selector)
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
    let (output_width, _) = session.output_size()?;
    let width = surface["width"]
        .as_f64()
        .ok_or_else(|| anyhow!("the surface has no width"))?;
    Ok(((f64::from(output_width) - width) / 2.0, panel_height()?))
}

const TOOLTIP: &str = "gniri-tooltip";

/// The box on the output of the widget `selector` picks on a surface.
pub fn area(session: &Session, namespace: &str, selector: &str) -> Result<[f64; 4]> {
    let found = surface(session, namespace)?.ok_or_else(|| anyhow!("{namespace} is not mapped"))?;
    let (left, top) = surface_origin(session, &found)?;
    let [x, y, width, height] = tree::rect(tree::select(&found["tree"], selector)?, "box")?;
    Ok([left + x, top + y, width, height])
}

/// The middle of [`area`].
pub fn spot(session: &Session, namespace: &str, selector: &str) -> Result<(f64, f64)> {
    let [x, y, width, height] = area(session, namespace, selector)?;
    Ok((x + width / 2.0, y + height / 2.0))
}

/// Puts the pointer on a widget and waits until the widget shows it. Until
/// the compositor has the surface under the pointer, which takes it a moment
/// for one just mapped, a click goes to what is behind.
fn hover_on(session: &Session, namespace: &str, selector: &str) -> Result<(f64, f64)> {
    session.sync()?;
    let mut at = (0.0, 0.0);
    wait_until_within(
        &format!("the pointer to be on {selector}"),
        Duration::from_secs(3),
        || {
            if on_surface(session, namespace, selector)?.is_none() {
                return Ok(false);
            }
            // Each time anew: the surface may still be laid out.
            at = spot(session, namespace, selector)?;
            session.pointer()?.nudge_to(at)?;
            std::thread::sleep(Duration::from_millis(50));
            Ok(on_surface(session, namespace, selector)?
                .is_some_and(|widget| has_state(&widget, "hover")))
        },
    )?;
    Ok(at)
}

fn click_on(session: &Session, namespace: &str, selector: &str) -> Result<()> {
    let at = hover_on(session, namespace, selector)?;
    session.pointer()?.click(at)
}

/// Clicks the status button at the right end of the panel.
fn click_status_button(session: &Session) -> Result<()> {
    click_on(session, "gniri-panel", "#panelRight .panel-button:0")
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

/// The text of the label `selector` picks, if it shows.
fn text_on(session: &Session, namespace: &str, selector: &str) -> Result<Option<String>> {
    Ok(on_surface(session, namespace, selector)?
        .and_then(|label| label["text"].as_str().map(str::to_owned)))
}

/// The texts in the widget `selector` picks; none while it does not show.
fn texts_on(session: &Session, namespace: &str, selector: &str) -> Result<Vec<String>> {
    Ok(on_surface(session, namespace, selector)?
        .map(|widget| texts(&widget))
        .unwrap_or_default())
}

/// The texts in the widgets with `class` on a surface, in order.
fn texts_with_class(session: &Session, namespace: &str, class: &str) -> Result<Vec<String>> {
    Ok(surface(session, namespace)?
        .map(|surface| {
            tree::with_class(&surface["tree"], class)
                .into_iter()
                .flat_map(texts)
                .collect()
        })
        .unwrap_or_default())
}

/// How many nodes of the stage carry `class`.
fn count_on_stage(session: &Session, class: &str) -> Result<usize> {
    Ok(surface(session, "gniri-stage")?
        .map_or(0, |stage| tree::with_class(&stage["tree"], class).len()))
}

/// How many nodes carry `class` in the widget `within` picks.
fn count_on(session: &Session, namespace: &str, within: &str, class: &str) -> Result<usize> {
    Ok(on_surface(session, namespace, within)?
        .map_or(0, |widget| tree::with_class(&widget, class).len()))
}

/// Runs `wtype`, the nested session's keyboard.
fn wtype(session: &Session, arguments: &[&str]) -> Result<()> {
    let status = session
        .client_command("wtype")
        .args(arguments)
        .status()
        .context("running wtype")?;
    if !status.success() {
        bail!("wtype failed");
    }
    Ok(())
}

fn key(session: &Session, name: &str) -> Result<()> {
    wtype(session, &["-k", name])
}

/// Presses `name` with `modifier` (`ctrl`, `shift`) held.
fn key_with(session: &Session, modifier: &str, name: &str) -> Result<()> {
    wtype(session, &["-M", modifier, "-k", name, "-m", modifier])
}

fn type_text(session: &Session, text: &str) -> Result<()> {
    wtype(session, &[text])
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

/// Does `act` until `done` says that it arrived, a few times at most, and
/// returns whether it did.
///
/// The compositor gives a new surface the keyboard and the pointer a moment
/// after it is mapped, and what is pressed before that goes elsewhere.
fn until_arrived(
    session: &Session,
    mut act: impl FnMut() -> Result<()>,
    mut done: impl FnMut(&Session) -> Result<bool>,
) -> Result<bool> {
    for _ in 0..4 {
        session.sync()?;
        act()?;
        let arrived =
            wait_until_within("it to arrive", Duration::from_millis(700), || done(session));
        if arrived.is_ok() {
            session.sync()?;
            return Ok(true);
        }
    }
    Ok(false)
}

/// Presses a key that a surface which was only just mapped is to get. That
/// it never did is for the check that follows to say.
fn key_until(
    session: &Session,
    name: &str,
    done: impl FnMut(&Session) -> Result<bool>,
) -> Result<()> {
    until_arrived(session, || key(session, name), done).map(drop)
}

/// Types `text` into the entry of a surface which may only just be mapped.
/// `emptied_by` is the `gniri msg debug` command that sets the entry.
fn type_into(
    session: &Session,
    (namespace, entry): (&str, &str),
    emptied_by: &str,
    text: &str,
) -> Result<()> {
    let arrived = until_arrived(
        session,
        || {
            // What arrived of the time before.
            if text_on(session, namespace, entry)?.is_some_and(|text| !text.is_empty()) {
                session.gniri_msg(&["debug", emptied_by, ""])?;
            }
            type_text(session, text)
        },
        |session| Ok(text_on(session, namespace, entry)?.as_deref() == Some(text)),
    )?;
    if !arrived {
        bail!("{namespace} never took {text:?} from the keyboard");
    }
    Ok(())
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

/// How many commands starting with `prefix` the shell has sent.
fn times_sent(session: &Session, prefix: &str) -> Result<usize> {
    Ok(commands(session)?
        .iter()
        .filter(|command| command.starts_with(prefix))
        .count())
}

fn sent(session: &Session, prefix: &str) -> Result<bool> {
    Ok(times_sent(session, prefix)? > 0)
}

/// The commands sent to `service`, without its name.
fn sent_to(session: &Session, service: &str) -> Result<Vec<String>> {
    Ok(commands(session)?
        .iter()
        .filter_map(|command| command.strip_prefix(service)?.strip_prefix(": "))
        .map(str::to_owned)
        .collect())
}

fn text_of(node: &Value, selector: &str) -> Option<String> {
    tree::select(node, selector)
        .ok()
        .and_then(|label| label["text"].as_str())
        .map(str::to_owned)
}

/// The selector of the tile called `name` in the widget `within` picks.
fn tile(within: &str, name: &str) -> String {
    format!("{within} #\"{name}\".overview-tile")
}

/// The names of the tiles in the widget `within` picks on the overview.
fn tile_names(session: &Session, within: &str) -> Result<Vec<String>> {
    Ok(on_surface(session, "gniri-overview", within)?
        .map(|widget| {
            tree::with_class(&widget, "overview-tile")
                .into_iter()
                .filter_map(|tile| tile["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default())
}

/// Longer than a banner stays up by itself.
const BANNER_TIME: Duration = Duration::from_secs(7);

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

pub fn part_names() -> impl Iterator<Item = &'static str> {
    PARTS.iter().map(|(name, _)| *name)
}

/// Runs the parts named in `only`, or all of them, one after the other.
pub fn run(only: &[String]) -> Result<bool> {
    if !session::on_path("wtype") {
        bail!("wtype, which types in the nested session, is not installed");
    }
    let (mut passed, mut failed) = (0, 0);
    for (name, part) in PARTS {
        if !only.is_empty() && !only.iter().any(|only| only == name) {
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

/// The same, a few at once: each part in an xtask with a headless host of
/// its own, whose output is printed when it ends.
pub fn run_side_by_side(only: &[String]) -> Result<bool> {
    const AT_ONCE: usize = 4;

    session::build_gniri()?;
    let xtask = std::env::current_exe()?;
    let run = |part: &str| -> Result<(bool, String)> {
        let (mut reader, writer) = std::io::pipe()?;
        let mut process = Group::spawn_xtask(
            Command::new(&xtask)
                .args(["--headless", "check", part])
                .stdin(Stdio::null())
                .stdout(writer.try_clone()?)
                .stderr(writer),
        )?;
        let mut output = String::new();
        reader.read_to_string(&mut output)?;
        Ok((process.leader().wait()?.success(), output))
    };
    let waiting =
        Mutex::new(part_names().filter(|name| only.is_empty() || only.iter().any(|o| o == name)));
    let failed = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..AT_ONCE {
            scope.spawn(|| {
                loop {
                    let Some(part) = waiting.lock().expect("no thread panics").next() else {
                        break;
                    };
                    let (passed, output) =
                        run(part).unwrap_or_else(|error| (false, format!("error: {error:#}\n")));
                    println!("== {part}\n{output}");
                    if !passed {
                        failed.lock().expect("no thread panics").push(part);
                    }
                }
            });
        }
    });
    let failed = failed.into_inner()?;
    if failed.is_empty() {
        println!("all parts passed");
    } else {
        println!("failed: {}", failed.join(", "));
    }
    Ok(failed.is_empty())
}
