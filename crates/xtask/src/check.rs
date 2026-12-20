// SPDX-License-Identifier: GPL-3.0-or-later

//! `cargo xtask check`: behaviour checks in a live nested session.
//!
//! Where `diff` asks "does it look like GNOME", this asks "does it react":
//! the shell is driven through niri and through a virtual pointer, and its
//! widget dump and the screen are inspected after each step.

use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};
use niri_ipc::{Action, Request, Response};
use serde_json::Value;

use crate::scene::{self, Scene};
use crate::session::{self, Session, SessionOptions, wait_until_within};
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

struct Checker {
    session: Session,
    passed: usize,
    failed: usize,
}

impl Checker {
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
                self.passed += 1;
            }
            Err(error) => {
                println!("  FAIL {what}: {error}");
                self.failed += 1;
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
    let shot = session::visual_dir()?.join("check.png");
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

/// Whether a command starting with `prefix` has been sent.
/// The titles of the windows niri has as urgent.
fn urgent_windows(session: &Session) -> Result<Vec<String>> {
    let Response::Windows(windows) = session.request(Request::Windows)? else {
        bail!("niri did not list its windows");
    };
    Ok(windows
        .into_iter()
        .filter(|window| window.is_urgent)
        .filter_map(|window| window.title)
        .collect())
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

/// The panel: workspace dots, the overview, fullscreen windows and the
/// pointer, with real services behind it.
fn panel_and_overview() -> Result<(usize, usize)> {
    // An empty fixture: real clock and services, but animations off, so a
    // dump never catches a dot half way through growing.
    let fixture = session::visual_dir()?.join("logs/check.fixture.toml");
    fs::write(&fixture, "")?;
    let session = Session::start(&SessionOptions {
        name: "check".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(Path::new(&fixture)), Some(WALLPAPER)),
    })?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };

    checker.expect(
        "the user's GTK stylesheet does not reach the bar",
        |session| {
            let height = surface(session, "gniri-panel")?
                .and_then(|panel| panel["height"].as_f64())
                .ok_or_else(|| anyhow!("no panel surface is mapped"))?;
            // It asks for 97 pixels (`USER_CSS` in session.rs).
            Ok(height < 97.0)
        },
    );

    println!("workspace dots follow niri");
    checker.expect("an empty session has one dot, active", |session| {
        Ok(dots(session)? == [true])
    });
    checker.session.spawn_window(WINDOW)?;
    checker.expect(
        "a window on the first workspace adds a dot for the new empty one",
        |session| Ok(dots(session)? == [true, false]),
    );
    checker.session.action(Action::FocusWorkspaceDown {})?;
    checker.expect("focusing the workspace below moves the pill", |session| {
        Ok(dots(session)? == [false, true])
    });
    checker.session.action(Action::FocusWorkspaceUp {})?;
    checker.expect("and back", |session| Ok(dots(session)? == [true, false]));

    println!("overview");
    checker.session.action(Action::FocusWorkspaceDown {})?;
    checker.expect("the bar is tinted on the desktop", |session| {
        // 70% of rgb(21,21,24) over the grey wallpaper (docs/DECISIONS.md, S5).
        Ok(near(pixel(session, BAR.0, BAR.1)?, [53, 53, 55]))
    });
    checker.session.action(Action::OpenOverview {})?;
    checker.expect(
        "opening the overview checks the activities button",
        panel_shows_overview,
    );
    checker.expect(
        "and clears the bar, showing the dimmed backdrop",
        |session| Ok(near(pixel(session, BAR.0, BAR.1)?, [77, 77, 77])),
    );
    let over_workspace =
        |session: &Session| pixel(session, BAR_OVER_WORKSPACE.0, BAR_OVER_WORKSPACE.1);
    checker.expect("where the workspace above passes behind it", |session| {
        Ok(!near(over_workspace(session)?, [77, 77, 77]))
    });
    checker.session.gniri_msg(&["debug", "show-apps"])?;
    checker.expect(
        "the app grid's cover reaches behind the bar, over that workspace",
        |session| Ok(near(over_workspace(session)?, [77, 77, 77])),
    );
    checker
        .session
        .gniri_msg(&["debug", "show-apps", "--off"])?;
    checker.expect("and goes from there with the grid", |session| {
        Ok(!near(over_workspace(session)?, [77, 77, 77]))
    });
    // Closed from the grid, with the cover behind the bar.
    checker.session.gniri_msg(&["debug", "show-apps"])?;
    checker.session.action(Action::CloseOverview {})?;
    checker.expect("closing it from the app grid restores the bar", |session| {
        Ok(!panel_shows_overview(session)? && near(pixel(session, BAR.0, BAR.1)?, [53, 53, 55]))
    });

    println!("fullscreen");
    checker.session.action(Action::FocusWorkspaceUp {})?;
    checker
        .session
        .action(Action::FullscreenWindow { id: None })?;
    checker.expect("a fullscreen window covers the panel", |session| {
        Ok(near(pixel(session, BAR.0, BAR.1)?, [0xf6, 0xf5, 0xf4]))
    });
    checker
        .session
        .action(Action::FullscreenWindow { id: None })?;
    checker.expect("and the panel is back afterwards", |session| {
        Ok(near(pixel(session, BAR.0, BAR.1)?, [53, 53, 55]))
    });

    println!("screen sharing");
    sharing_shows_in_the_panel(&mut checker)?;

    println!("pointer");
    if on_path("wlrctl") {
        // Reaching the corner trips niri's hot corner; start from a closed
        // overview with the pointer resting on the activities button.
        pointer_to(&checker.session, 30, 16)?;
        checker.session.action(Action::CloseOverview {})?;
        checker.expect("(the overview is closed)", |session| {
            Ok(!session.overview_is_open()?)
        });
        checker.expect("hovering the activities button highlights it", |session| {
            let panel = panel(session)?;
            Ok(has_state(
                tree::select(&panel, "#panelActivities")?,
                "hover",
            ))
        });
        pointer(&checker.session, &["click", "left"])?;
        checker.expect("clicking it opens the overview", Session::overview_is_open);
        pointer(&checker.session, &["click", "left"])?;
        checker.expect("clicking again closes it", |session| {
            Ok(!session.overview_is_open()?)
        });
        pointer(&checker.session, &["scroll", "15", "0"])?;
        checker.expect(
            "scrolling down on it switches to the workspace below",
            |session| Ok(dots(session)? == [false, true]),
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
        pointer(&checker.session, &["scroll", "-15", "0"])?;
        checker.expect("and scrolling up switches back", |session| {
            Ok(dots(session)? == [true, false])
        });
    } else {
        println!("  skip wlrctl is not installed");
    }

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}

/// The indicator is there while a client captures the output with
/// ext-image-copy-capture, a kind of screencast that niri-ipc 26.4 does not
/// know.
fn sharing_shows_in_the_panel(checker: &mut Checker) -> Result<()> {
    if !on_path("wl-mirror") {
        println!("  skip wl-mirror is not installed");
        return Ok(());
    }
    let indicator_shows = |session: &Session| -> Result<bool> {
        // Only what is mapped is in the dump.
        Ok(tree::select(&panel(session)?, ".screen-sharing-indicator").is_ok())
    };
    checker.expect("nothing is shared to begin with", |session| {
        Ok(!indicator_shows(session)?)
    });

    let Response::Outputs(outputs) = checker.session.request(Request::Outputs)? else {
        bail!("unexpected reply to Outputs");
    };
    let output = outputs.keys().next().context("niri has no output")?;
    let log = fs::File::create(session::visual_dir()?.join("logs/wl-mirror.log"))?;
    let mut mirror = checker
        .session
        .client_command("wl-mirror")
        .args(["--backend", "extcopy-shm", output])
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()
        .context("running wl-mirror")?;
    std::thread::sleep(std::time::Duration::from_millis(500));
    if mirror.try_wait()?.is_some() {
        println!("  skip this niri has no ext-image-copy-capture (see logs/wl-mirror.log)");
        return Ok(());
    }
    checker.expect("capturing the output shows the indicator", indicator_shows);
    mirror.kill()?;
    mirror.wait()?;
    checker.expect("and it goes when the capture ends", |session| {
        Ok(!indicator_shows(session)?)
    });
    Ok(())
}

/// A part of the checks: a session of its own.
type Part = fn() -> Result<(usize, usize)>;

/// The parts, by the names `cargo xtask check <part>` takes.
const PARTS: [(&str, Part); 22] = [
    ("panel", panel_and_overview),
    ("overview", overview),
    ("quick-search", quick_search),
    ("installing", installing),
    ("folders", folders_and_dragging),
    ("app-menus", app_menus),
    ("tray", tray),
    ("media", media),
    ("claude", claude),
    ("quick-settings", quick_settings),
    ("vpn", vpn),
    ("caffeine", caffeine),
    ("notifications", notifications),
    ("calendar", calendar_and_clocks),
    ("notifications-bus", notifications_over_the_bus),
    ("session", end_session_and_idle),
    ("lock", lock_screen),
    ("polkit", authentication_dialog),
    ("agents", agent_dialogs),
    ("config", config_reload),
    ("outputs", outputs_coming_and_going),
    ("language", another_language),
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
        let (part_passed, part_failed) = part()?;
        passed += part_passed;
        failed += part_failed;
    }
    println!("{passed} of {} checks passed", passed + failed);
    Ok(failed == 0)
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

/// App folders, and dragging icons in the overview, with the harness's own
/// pointer: GNOME's drags are a pointer held down and moved, which
/// `wlrctl` cannot do.
fn folders_and_dragging() -> Result<(usize, usize)> {
    const GRID: &str = ".app-display";
    const DIALOG: &str = ".app-folder-dialog";
    const DASH: &str = "#dash";
    /// Long enough for the icons to make room, or another to show a folder
    /// would be made, before letting go.
    const REST: std::time::Duration = std::time::Duration::from_millis(800);

    let fixture = Scene::load("app-grid-folders")?.write_fixture("check-folders", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-folders".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
    })?;
    let (width, height) = output_size(&session)?;
    let mut pointer =
        crate::pointer::Pointer::connect(&session.wayland_socket(), (width as u32, height as u32))?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    let grid = |session: &Session| tile_names(session, GRID);
    let dialog = |session: &Session| tile_names(session, DIALOG);
    let dash = |session: &Session| tile_names(session, DASH);
    let arranged = |session: &Session| -> Result<usize> {
        Ok(commands(session)?
            .iter()
            .filter(|command| command.starts_with("apps: Arrange"))
            .count())
    };
    let click = |pointer: &mut crate::pointer::Pointer, spot: (f64, f64)| -> Result<()> {
        pointer.move_to(spot)?;
        std::thread::sleep(std::time::Duration::from_millis(60));
        pointer.press()?;
        std::thread::sleep(std::time::Duration::from_millis(30));
        pointer.release()
    };

    checker.session.action(Action::OpenOverview {})?;
    checker.session.gniri_msg(&["debug", "show-apps"])?;
    println!("folders");
    checker.expect("folders are in the grid where they were put", |session| {
        Ok(grid(session)?.starts_with(&[
            "Maps".to_owned(),
            "Utilities".to_owned(),
            "Boxes".to_owned(),
            "Office".to_owned(),
        ]))
    });
    checker.expect("and what is in them is not beside them", |session| {
        Ok(!grid(session)?
            .iter()
            .any(|name| name == "Fonts" || name == "Writer"))
    });
    checker.session.gniri_msg(&["debug", "sync"])?;
    let spot = overview_spot(&checker.session, GRID, "Utilities")?;
    click(&mut pointer, spot)?;
    checker.expect("a click on a folder opens it", |session| {
        Ok(dialog(session)?
            == [
                "Document Viewer",
                "Fonts",
                "Image Viewer",
                "Passwords",
                "Zip Archives",
            ])
    });
    checker.expect("under its name, in the user's language", |session| {
        Ok(on_surface(session, "gniri-overview", ".folder-name-label")?
            .and_then(|label| label["text"].as_str().map(str::to_owned))
            .is_some_and(|name| !name.is_empty()))
    });
    click(&mut pointer, (20.0, f64::from(height) / 2.0))?;
    checker.expect("a click beside it closes it", |session| {
        Ok(dialog(session)?.is_empty())
    });

    println!("dragging in the grid");
    checker.session.gniri_msg(&["debug", "sync"])?;
    let (camera, characters) = (
        overview_spot(&checker.session, GRID, "Camera")?,
        overview_spot(&checker.session, GRID, "Characters")?,
    );
    // Held over the other one a moment: it shows the folder it would
    // make. The picture is for looking at
    // (target/visual/drag-folder-preview.png).
    pointer.move_to(camera)?;
    pointer.press()?;
    std::thread::sleep(std::time::Duration::from_millis(50));
    pointer.glide_to(characters)?;
    std::thread::sleep(REST);
    checker.expect("held over another, that one shows the folder", |session| {
        Ok(on_surface(session, "gniri-overview", ".overview-tile.drop")?.is_some())
    });
    checker
        .session
        .screenshot(&session::visual_dir()?.join("drag-folder-preview.png"))?;
    pointer.release()?;
    checker.expect(
        "an application dropped on another makes a folder of the two",
        |session| {
            let grid = grid(session)?;
            Ok(grid.get(4).is_some_and(|name| name == "Unnamed Folder")
                && !grid
                    .iter()
                    .any(|name| name == "Camera" || name == "Characters"))
        },
    );
    checker.expect("and the arrangement is the shell's to keep", |session| {
        Ok(arranged(session)? == 1)
    });

    checker.session.gniri_msg(&["debug", "sync"])?;
    let maps = overview_spot(&checker.session, GRID, "Maps")?;
    let boxes = overview_spot(&checker.session, GRID, "Boxes")?;
    // Beside Boxes, towards the icon after it: the place after it.
    let tile = 145.0_f64.min(f64::from(width) / 10.0);
    pointer.move_to(maps)?;
    pointer.press()?;
    std::thread::sleep(std::time::Duration::from_millis(50));
    pointer.glide_to((boxes.0 + tile * 0.45, boxes.1))?;
    std::thread::sleep(REST);
    // Room made where it would go (target/visual/drag-room.png).
    checker
        .session
        .screenshot(&session::visual_dir()?.join("drag-room.png"))?;
    pointer.release()?;
    checker.expect("one dropped beside another goes there", |session| {
        Ok(grid(session)?.starts_with(&[
            "Utilities".to_owned(),
            "Boxes".to_owned(),
            "Maps".to_owned(),
        ]))
    });

    checker.session.gniri_msg(&["debug", "sync"])?;
    let clocks = overview_spot(&checker.session, GRID, "Clocks")?;
    let office = overview_spot(&checker.session, GRID, "Office")?;
    pointer.drag(clocks, office, REST)?;
    checker.expect("one dropped on a folder goes into it", |session| {
        Ok(!grid(session)?.iter().any(|name| name == "Clocks"))
    });
    checker
        .session
        .gniri_msg(&["debug", "open-folder", "folder-1"])?;
    checker.expect("last, after what was there", |session| {
        Ok(dialog(session)? == ["Writer", "Spreadsheets", "Presentations", "Clocks"])
    });

    println!("a folder's dialog");
    checker.session.gniri_msg(&["debug", "sync"])?;
    let spreadsheets = overview_spot(&checker.session, DIALOG, "Spreadsheets")?;
    let writer = overview_spot(&checker.session, DIALOG, "Writer")?;
    pointer.drag(spreadsheets, (writer.0 - tile * 0.45, writer.1), REST)?;
    checker.expect("its applications are put in another order", |session| {
        Ok(dialog(session)? == ["Spreadsheets", "Writer", "Presentations", "Clocks"])
    });
    checker.session.gniri_msg(&["debug", "sync"])?;
    let presentations = overview_spot(&checker.session, DIALOG, "Presentations")?;
    // Out of the dialog, long enough for it to close, and into the grid.
    pointer.move_to(presentations)?;
    pointer.press()?;
    std::thread::sleep(std::time::Duration::from_millis(50));
    pointer.glide_to((30.0, f64::from(height) / 2.0))?;
    std::thread::sleep(std::time::Duration::from_millis(900));
    checker.expect("dragged out of it, it closes", |session| {
        Ok(dialog(session)?.is_empty())
    });
    pointer.release()?;
    checker.expect("and the application is in the grid again", |session| {
        Ok(grid(session)?.iter().any(|name| name == "Presentations"))
    });

    checker
        .session
        .gniri_msg(&["debug", "open-folder", "folder-1"])?;
    checker.session.gniri_msg(&["debug", "sync"])?;
    let edit = {
        let found = surface(&checker.session, "gniri-overview")?
            .ok_or_else(|| anyhow!("the overview is not mapped"))?;
        let (left, top) = surface_origin(&checker.session, &found)?;
        let [x, y, w, h] = tree::rect(
            tree::select(&found["tree"], ".folder-name-container .icon-button")?,
            "box",
        )?;
        (left + x + w / 2.0, top + y + h / 2.0)
    };
    click(&mut pointer, edit)?;
    checker.expect("its name can be changed", |session| {
        Ok(on_surface(session, "gniri-overview", ".folder-name-entry")?.is_some())
    });
    if on_path("wtype") {
        type_text(&checker.session, "Work")?;
        key(&checker.session, "Return")?;
        checker.expect("and the new name is the folder's", |session| {
            Ok(on_surface(session, "gniri-overview", ".folder-name-label")?
                .is_some_and(|label| label["text"] == "Work"))
        });
        key(&checker.session, "Escape")?;
        checker.expect("in the grid too", |session| {
            Ok(dialog(session)?.is_empty() && grid(session)?.iter().any(|name| name == "Work"))
        });
    } else {
        println!("  skip wtype is not installed");
        checker.session.gniri_msg(&["debug", "close-folder"])?;
    }

    println!("the dash");
    checker.session.gniri_msg(&["debug", "sync"])?;
    let favorites = dash(&checker.session)?.len();
    let help = overview_spot(&checker.session, GRID, "Help")?;
    let first = overview_spot(&checker.session, DASH, "Zen Browser")?;
    pointer.drag(help, (first.0 + 10.0, first.1), REST)?;
    checker.expect(
        "an application dragged to the dash is pinned there",
        |session| {
            let dash = dash(session)?;
            Ok(dash.len() == favorites + 1 && dash.get(1).is_some_and(|name| name == "Help"))
        },
    );
    checker.expect("and is no longer in the grid", |session| {
        Ok(!grid(session)?.iter().any(|name| name == "Help"))
    });
    checker.session.gniri_msg(&["debug", "sync"])?;
    let pinned = overview_spot(&checker.session, DASH, "Help")?;
    let show_apps = {
        let found = surface(&checker.session, "gniri-overview")?
            .ok_or_else(|| anyhow!("the overview is not mapped"))?;
        let (left, top) = surface_origin(&checker.session, &found)?;
        let [x, y, w, h] = tree::rect(tree::select(&found["tree"], ".show-apps")?, "box")?;
        (left + x + w / 2.0, top + y + h / 2.0)
    };
    pointer.drag(pinned, show_apps, REST)?;
    checker.expect("dropped on the apps button, it is unpinned", |session| {
        Ok(dash(session)?.len() == favorites && grid(session)?.iter().any(|name| name == "Help"))
    });

    println!("a drag let go of nowhere");
    checker.session.gniri_msg(&["debug", "sync"])?;
    let before = arranged(&checker.session)?;
    let order = grid(&checker.session)?;
    let boxes = overview_spot(&checker.session, GRID, "Boxes")?;
    // The search entry takes nothing.
    pointer.drag(boxes, (f64::from(width) / 2.0, 70.0), REST)?;
    checker.expect("changes nothing", |session| {
        Ok(arranged(session)? == before && grid(session)? == order)
    });

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    drop(pointer);
    session.quit()?;
    Ok((passed, failed))
}

/// The menus of the applications' icons, with the `app-menu` scene's
/// applications and the harness's own pointer, which has a second button.
/// What an item asked for is read back from the command log; nothing is
/// started, but the scene's windows are real and close when asked.
fn app_menus() -> Result<(usize, usize)> {
    const OVERVIEW: &str = "gniri-overview";
    const DASH: &str = "#dash";
    const GRID: &str = ".app-display";
    const RESULTS: &str = "#searchResults";
    const MENU: &str = ".app-menu";
    /// `-arrow-rise`: how far a menu is from its icon.
    const RISE: f64 = 6.0;

    let fixture = Scene::load("app-menu")?.write_fixture("check-app-menus", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-app-menus".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
    })?;
    let (width, height) = output_size(&session)?;
    let mut pointer =
        crate::pointer::Pointer::connect(&session.wayland_socket(), (width as u32, height as u32))?;
    let shots = session::visual_dir()?.join("app-menus");
    fs::create_dir_all(&shots)?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };

    let dash = |session: &Session| tile_names(session, DASH);
    let grid = |session: &Session| tile_names(session, GRID);
    // What the open menu says, top to bottom; nothing while none is open.
    let menu = |session: &Session| -> Result<Vec<String>> {
        Ok(on_stage(session, MENU)?
            .map(|menu| texts(&menu))
            .unwrap_or_default()
            .into_iter()
            // The scene's windows all have the one title.
            .filter(|text| text != "gniri debug window")
            .collect())
    };
    let is = |found: Vec<String>, wanted: &[&str]| found == wanted;
    // The item called `label` of the open menu.
    let item = |session: &Session, label: &str| -> Result<Value> {
        let stage = surface(session, "gniri-stage")?.ok_or_else(|| anyhow!("no menu is open"))?;
        let mut found = None;
        tree::walk(&stage["tree"], &mut |node| {
            if found.is_none()
                && tree::classes(node).contains(&"popup-menu-item")
                && texts(node) == [label]
            {
                found = Some(node.clone());
            }
        });
        found.ok_or_else(|| anyhow!("the menu has no {label:?}"))
    };
    // The box of the node `selector` picks on a surface, on the output.
    let on_output = |session: &Session, namespace: &str, selector: &str| -> Result<[f64; 4]> {
        let found =
            surface(session, namespace)?.ok_or_else(|| anyhow!("{namespace} is not mapped"))?;
        let (left, top) = surface_origin(session, &found)?;
        let [x, y, width, height] = tree::rect(tree::select(&found["tree"], selector)?, "box")?;
        Ok([left + x, top + y, width, height])
    };
    // The tile called `name` below `within`, on the output.
    let tile = |session: &Session, within: &str, name: &str| -> Result<[f64; 4]> {
        let found =
            surface(session, OVERVIEW)?.ok_or_else(|| anyhow!("the overview is not mapped"))?;
        let (left, top) = surface_origin(session, &found)?;
        let root = tree::select(&found["tree"], within)?;
        let mut found_box = None;
        tree::walk(root, &mut |node| {
            if found_box.is_none()
                && node["name"] == name
                && tree::classes(node).contains(&"overview-tile")
            {
                found_box = tree::rect(node, "box").ok();
            }
        });
        let [x, y, width, height] =
            found_box.ok_or_else(|| anyhow!("no tile called {name:?} shows"))?;
        Ok([left + x, top + y, width, height])
    };
    let marked = |session: &Session| count_on(session, OVERVIEW, "", "menu-open");
    let logged = |session: &Session, prefix: &str| -> Result<usize> {
        Ok(commands(session)?
            .iter()
            .filter(|command| command.starts_with(prefix))
            .count())
    };
    // Right-clicks the icon called `name`, until its menu shows: a click
    // on a surface that was only just laid out can miss.
    let open = |pointer: &mut crate::pointer::Pointer,
                session: &Session,
                within: &str,
                name: &str|
     -> Result<()> {
        for _ in 0..3 {
            session.gniri_msg(&["debug", "sync"])?;
            pointer.right_click(overview_spot(session, within, name)?)?;
            let shown = wait_until_within(
                "the menu to show",
                std::time::Duration::from_secs(1),
                || Ok(on_stage(session, MENU)?.is_some()),
            );
            if shown.is_ok() {
                session.gniri_msg(&["debug", "sync"])?;
                return Ok(());
            }
        }
        bail!("a right click on {name:?} opened no menu")
    };
    // Clicks the item called `label` of the open menu, once the item has
    // the pointer: the stage was only just mapped, and until the
    // compositor has it under the pointer a click goes to what is behind.
    let choose =
        |pointer: &mut crate::pointer::Pointer, session: &Session, label: &str| -> Result<()> {
            session.gniri_msg(&["debug", "sync"])?;
            let [x, y, width, height] = tree::rect(&item(session, label)?, "box")?;
            let spot = (x + width / 2.0, y + height / 2.0);
            wait_until_within(
                "the pointer to reach the item",
                std::time::Duration::from_secs(3),
                || {
                    pointer.move_to((spot.0 + 1.0, spot.1))?;
                    pointer.move_to(spot)?;
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    Ok(has_state(&item(session, label)?, "hover"))
                },
            )?;
            pointer.click(spot)
        };

    for app in [
        "app.zen_browser.zen",
        "com.mitchellh.ghostty",
        "org.gnome.Settings",
    ] {
        checker.session.spawn_app_window(WINDOW, Some(app))?;
    }
    checker.session.action(Action::OpenOverview {})?;
    checker.expect(
        "the dash has its favourites and what else runs",
        |session| {
            Ok(is(
                dash(session)?,
                &[
                    "Zen Browser",
                    "Calendar",
                    "Files",
                    "Software",
                    "Text Editor",
                    "Calculator",
                    "Ghostty",
                    "Settings",
                ],
            ))
        },
    );

    println!("app menus: the dash");
    open(&mut pointer, &checker.session, DASH, "Zen Browser")?;
    checker.expect(
        "a right click on a favourite that runs opens its menu",
        |session| {
            Ok(is(
                menu(session)?,
                &["Open Windows", "New Window", "Unpin", "App Details", "Quit"],
            ))
        },
    );
    checker.expect("with its window in it", |session| {
        Ok(on_stage(session, MENU)?
            .is_some_and(|menu| texts(&menu).contains(&"gniri debug window".to_owned())))
    });
    checker.expect("above the item, the rise away, and centred", |session| {
        let [x, y, width, height] = on_output(session, "gniri-stage", MENU)?;
        let [item_x, item_y, item_width, _] = tile(session, DASH, "Zen Browser")?;
        Ok((y + height - (item_y - RISE)).abs() < 1.0
            && (x + width / 2.0 - (item_x + item_width / 2.0)).abs() <= 1.0)
    });
    checker.expect("the item looks pointed at meanwhile", |session| {
        Ok(marked(session)? == 1)
    });
    checker.session.screenshot(&shots.join("dash.png"))?;

    // A separator is no item: GNOME makes it with `reactive: false`, and
    // the pointer over it lights nothing up. The menu's box having the
    // pointer says it is there; GTK gives `:hover` to every widget under
    // the pointer, so a separator that took it would have it too.
    let separators = |session: &Session| -> Result<Vec<Value>> {
        let menu = on_stage(session, MENU)?.ok_or_else(|| anyhow!("no menu is open"))?;
        let mut found = Vec::new();
        tree::walk(&menu, &mut |node| {
            if tree::classes(node).contains(&"popup-separator-menu-item") {
                found.push(node.clone());
            }
        });
        Ok(found)
    };
    let lines = separators(&checker.session)?;
    checker.expect(
        "the menu has a heading and a line between its items",
        |_| Ok(lines.len() >= 2),
    );
    for (index, line) in lines.iter().enumerate() {
        let [x, y, width, height] = tree::rect(line, "box")?;
        pointer.move_to((x + width / 2.0, y + height / 2.0))?;
        let what = match texts(line).first() {
            Some(heading) => format!("the heading {heading:?} does not light up under the pointer"),
            None => "a line between items does not light up under the pointer".to_owned(),
        };
        checker.expect(&what, |session| {
            let menu = on_stage(session, MENU)?.ok_or_else(|| anyhow!("no menu is open"))?;
            let pointed = has_state(tree::select(&menu, ".app-menu-items")?, "hover");
            Ok(pointed && !has_state(&separators(session)?[index], "hover"))
        });
    }
    checker
        .session
        .screenshot(&shots.join("dash-separator.png"))?;

    pointer.click((40.0, f64::from(height) / 2.0))?;
    checker.expect("a click beside the menu closes it", |session| {
        Ok(on_stage(session, MENU)?.is_none() && marked(session)? == 0)
    });
    checker.expect("and leaves the overview open", checker_overview_open);

    open(&mut pointer, &checker.session, DASH, "Zen Browser")?;
    choose(&mut pointer, &checker.session, "Unpin")?;
    checker.expect(
        "Unpin takes it out of the favourites; it runs, so it stays",
        |session| {
            let dash = dash(session)?;
            Ok(on_stage(session, MENU)?.is_none()
                && dash.first().is_some_and(|name| name == "Calendar")
                && dash.iter().skip(5).any(|name| name == "Zen Browser"))
        },
    );
    open(&mut pointer, &checker.session, DASH, "Zen Browser")?;
    checker.expect("its menu then offers to pin it", |session| {
        Ok(menu(session)?.contains(&"Pin to Dash".to_owned()))
    });
    choose(&mut pointer, &checker.session, "Pin to Dash")?;
    checker.expect(
        "Pin to Dash puts it after the other favourites",
        |session| {
            Ok(dash(session)?
                .get(5)
                .is_some_and(|name| name == "Zen Browser"))
        },
    );

    open(&mut pointer, &checker.session, DASH, "Files")?;
    checker.expect(
        "one that does not run has its entry's actions, no windows and no Quit",
        |session| {
            Ok(is(
                menu(session)?,
                &["New Window", "Search for Files", "Unpin", "App Details"],
            ))
        },
    );
    choose(&mut pointer, &checker.session, "Search for Files")?;
    checker.expect("an action starts the application for it", |session| {
        sent(session, "launch-app-action: org.gnome.Nautilus search")
    });
    checker.expect("and leaves the overview", |session| {
        Ok(!session.overview_is_open()?)
    });

    checker.session.action(Action::OpenOverview {})?;
    open(&mut pointer, &checker.session, DASH, "Settings")?;
    checker.expect(
        "the one instance of an application that offers no new window has none",
        |session| {
            Ok(is(
                menu(session)?,
                &["Open Windows", "Pin to Dash", "App Details", "Quit"],
            ))
        },
    );
    choose(&mut pointer, &checker.session, "Quit")?;
    checker.expect("Quit asks an application that is on the bus", |session| {
        sent(
            session,
            "app-actions: Activate { app: \"org.gnome.Settings\", action: \"quit\" }",
        )
    });
    checker.expect("and the overview stays", checker_overview_open);

    open(&mut pointer, &checker.session, DASH, "Ghostty")?;
    checker.expect(
        "an application that is not on the bus can have another window",
        |session| Ok(menu(session)?.contains(&"New Window".to_owned())),
    );
    choose(&mut pointer, &checker.session, "New Window")?;
    checker.expect("which starts it once more", |session| {
        sent(session, "launch-app: \"com.mitchellh.ghostty\"")
    });
    checker.session.action(Action::OpenOverview {})?;
    open(&mut pointer, &checker.session, DASH, "Ghostty")?;
    choose(&mut pointer, &checker.session, "Quit")?;
    checker.expect(
        "Quit closes its windows, and it leaves the dash",
        |session| {
            Ok(sent(session, "niri: CloseWindow(")?
                && !dash(session)?.iter().any(|name| name == "Ghostty"))
        },
    );

    println!("app menus: a long press");
    checker.session.gniri_msg(&["debug", "sync"])?;
    let started = logged(&checker.session, "launch-app")?;
    pointer.move_to(overview_spot(&checker.session, DASH, "Calendar")?)?;
    std::thread::sleep(std::time::Duration::from_millis(60));
    pointer.press()?;
    checker.expect("holding an icon down opens its menu", |session| {
        Ok(is(menu(session)?, &["New Window", "Unpin", "App Details"]))
    });
    pointer.release()?;
    checker.expect("and letting go does not start it", |session| {
        Ok(logged(session, "launch-app")? == started && on_stage(session, MENU)?.is_some())
    });
    key_until(&checker.session, "Escape", |session| {
        Ok(on_stage(session, MENU)?.is_none())
    })?;
    checker.expect("Escape closes the menu, not the overview", |session| {
        Ok(on_stage(session, MENU)?.is_none() && session.overview_is_open()?)
    });

    println!("app menus: the app grid");
    checker.session.gniri_msg(&["debug", "show-apps"])?;
    checker.expect("the grid shows", |session| {
        Ok(grid(session)?.iter().any(|name| name == "Maps"))
    });
    open(&mut pointer, &checker.session, GRID, "Maps")?;
    checker.expect("an icon of the grid has a menu too", |session| {
        Ok(is(
            menu(session)?,
            &["New Window", "Pin to Dash", "App Details"],
        ))
    });
    checker.expect(
        "beside the icon, the rise away, and level with it",
        |session| {
            let [x, y, _, height] = on_output(session, "gniri-stage", MENU)?;
            let [icon_x, icon_y, icon_width, icon_height] = tile(session, GRID, "Maps")?;
            Ok((x - (icon_x + icon_width + RISE)).abs() < 1.0
                && (y + height / 2.0 - (icon_y + icon_height / 2.0)).abs() <= 1.0)
        },
    );
    checker.session.screenshot(&shots.join("grid.png"))?;
    choose(&mut pointer, &checker.session, "Pin to Dash")?;
    checker.expect(
        "Pin to Dash moves it from the grid to the dash",
        |session| {
            Ok(dash(session)?.iter().any(|name| name == "Maps")
                && !grid(session)?.iter().any(|name| name == "Maps"))
        },
    );
    open(&mut pointer, &checker.session, GRID, "Notes")?;
    checker.session.action(Action::CloseOverview {})?;
    checker.expect("a menu goes with the overview", |session| {
        Ok(surface(session, "gniri-stage")?.is_none())
    });

    println!("app menus: a search, and the keyboard");
    checker.session.action(Action::OpenOverview {})?;
    checker.session.gniri_msg(&["debug", "search", "notes"])?;
    checker.expect("a search finds an application", |session| {
        Ok(tile_names(session, RESULTS)? == ["Notes"])
    });
    open(&mut pointer, &checker.session, RESULTS, "Notes")?;
    checker.expect("whose icon has its menu there as well", |session| {
        Ok(is(
            menu(session)?,
            &["New Window", "Pin to Dash", "App Details"],
        ))
    });
    checker.session.screenshot(&shots.join("search.png"))?;
    key_until(&checker.session, "Escape", |session| {
        Ok(on_stage(session, MENU)?.is_none())
    })?;
    checker.expect("Escape leaves the search as it was", |session| {
        Ok(on_stage(session, MENU)?.is_none() && tile_names(session, RESULTS)? == ["Notes"])
    });
    // Typed, so that the result is the keyboard's to act on.
    checker.session.gniri_msg(&["debug", "search", ""])?;
    for _ in 0..4 {
        checker.session.gniri_msg(&["debug", "sync"])?;
        type_text(&checker.session, "notes")?;
        let arrived = wait_until_within(
            "the text to arrive",
            std::time::Duration::from_millis(700),
            || Ok(tile_names(&checker.session, RESULTS)? == ["Notes"]),
        );
        if arrived.is_ok() {
            break;
        }
        checker.session.gniri_msg(&["debug", "search", ""])?;
    }
    key_until(&checker.session, "Menu", |session| {
        Ok(on_stage(session, MENU)?.is_some())
    })?;
    checker.expect(
        "the Menu key opens the menu of the result Enter would take",
        |session| {
            Ok(is(
                menu(session)?,
                &["New Window", "Pin to Dash", "App Details"],
            ))
        },
    );
    checker.expect("with the keyboard on its first item", |session| {
        Ok(has_state(&item(session, "New Window")?, "focus"))
    });
    key_until(&checker.session, "Down", |session| {
        Ok(has_state(&item(session, "Pin to Dash")?, "focus"))
    })?;
    checker.expect("an arrow key moves it to the next", |session| {
        Ok(has_state(&item(session, "Pin to Dash")?, "focus")
            && !has_state(&item(session, "New Window")?, "focus"))
    });
    key(&checker.session, "Return")?;
    checker.expect("and Enter chooses that one", |session| {
        Ok(on_stage(session, MENU)?.is_none()
            && dash(session)?.iter().any(|name| name == "Notes")
            && session.overview_is_open()?)
    });
    // A menu the pointer opened has the keyboard on nothing until a key
    // is pressed.
    open(&mut pointer, &checker.session, DASH, "Notes")?;
    checker.expect(
        "a menu the pointer opened shows no item as chosen",
        |session| {
            Ok(count_on_stage(session, "popup-menu-item")? > 0 && {
                let stage =
                    surface(session, "gniri-stage")?.ok_or_else(|| anyhow!("no menu is open"))?;
                let mut focused = 0;
                tree::walk(&stage["tree"], &mut |node| {
                    if has_state(node, "focus") {
                        focused += 1;
                    }
                });
                focused == 0
            })
        },
    );
    key_until(&checker.session, "Down", |session| {
        Ok(has_state(&item(session, "New Window")?, "focus"))
    })?;
    checker.expect("and an arrow key starts at the first", |session| {
        Ok(has_state(&item(session, "New Window")?, "focus"))
    });
    key(&checker.session, "Return")?;
    checker.expect("which Enter then chooses", |session| {
        Ok(sent(session, "launch-app: \"org.example.Notes\"")? && !session.overview_is_open()?)
    });

    println!("app menus: a window");
    checker.session.action(Action::OpenOverview {})?;
    open(&mut pointer, &checker.session, DASH, "Zen Browser")?;
    choose(&mut pointer, &checker.session, "gniri debug window")?;
    checker.expect("a window's item goes to the window", |session| {
        Ok(sent(session, "niri: FocusWindow(")? && !session.overview_is_open()?)
    });

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    drop(pointer);
    session.quit()?;
    Ok((passed, failed))
}

/// The date menu's calendar events and world clocks, from the
/// `date-menu-events` scene: the calendar server and GNOME Clocks are
/// stood in for by the fixture.
fn calendar_and_clocks() -> Result<(usize, usize)> {
    let fixture = Scene::load("date-menu-events")?.write_fixture("check-calendar", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-calendar".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
    })?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    let texts_of = |session: &Session, selector: &str| -> Result<Vec<String>> {
        Ok(on_stage(session, selector)?
            .map(|node| texts(&node))
            .unwrap_or_default())
    };

    println!("calendar events");
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "date-menu"])?;
    checker.expect("today's events are listed, in order", |session| {
        let list = texts_of(session, ".events-list")?;
        Ok(list.first().is_some_and(|text| text == "Conference")
            && list.iter().position(|text| text == "Standup")
                < list.iter().position(|text| text.starts_with("Lunch")))
    });
    checker.expect("with when they are", |session| {
        let list = texts_of(session, ".events-list")?;
        Ok(list.iter().any(|text| text == "11/13 \u{2013} 11/15")
            && list
                .iter()
                .any(|text| text == "\u{2007}9:30 AM \u{2013} \u{2007}9:45 AM"))
    });
    checker.expect("and the days that have events are marked", |session| {
        Ok(count_on_stage(session, "calendar-day-with-events")? == 5)
    });
    if on_path("wlrctl") {
        click(&checker.session, ".calendar-day.calendar-day-with-events:3")?;
        checker.expect("another day shows its own", |session| {
            let list = texts_of(session, ".events-list")?;
            Ok(
                list == ["Dentist", "\u{2007}3:00 PM \u{2013} \u{2007}3:30 PM"]
                    && texts_of(session, ".events-title")? == ["November 20"],
            )
        });
    } else {
        println!("  skip wlrctl is not installed");
    }

    println!("world clocks");
    checker.expect("the clocks are in the order of their offset", |session| {
        let cities: Vec<String> = texts_of(session, ".world-clocks-grid")?
            .into_iter()
            .filter(|text| ["Tokyo", "New York", "Kolkata"].contains(&text.as_str()))
            .collect();
        Ok(cities == ["New York", "Kolkata", "Tokyo"])
    });
    checker.expect("each with its time and how far ahead it is", |session| {
        let grid = texts_of(session, ".world-clocks-grid")?;
        Ok(grid.first().is_some_and(|text| text == "World Clocks")
            && grid
                .iter()
                .filter(|text| text.starts_with('+') || text.starts_with('-'))
                .count()
                == 3
            && grid
                .iter()
                .filter(|text| text.ends_with(" AM") || text.ends_with(" PM"))
                .count()
                == 3)
    });

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}

/// gniri in German: the texts are GNOME Shell's own translations, the
/// dates are written as GNOME's German formats say, and a text put
/// together from parts has them in the translation's order.
///
/// What a text should read is asked of gettext here, not written down: the
/// check is that gniri finds GNOME's translations, whatever they say this
/// year. It needs GNOME Shell's German catalog and the German locale, and
/// is skipped without them.
fn another_language() -> Result<(usize, usize)> {
    const LOCALE: &str = "de_DE.UTF-8";
    let german = |command: &mut Command| -> Option<String> {
        let output = command
            .env("LC_ALL", LOCALE)
            .env("LANGUAGE", "de")
            .output()
            .ok()?;
        Some(String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let text = |original: &str| -> Option<String> {
        german(Command::new("gettext").args(["-d", "gnome-shell", original]))
            .filter(|text| text != original)
    };
    let installed = german(Command::new("locale").arg("-a")).is_some_and(|locales| {
        locales
            .lines()
            .any(|locale| locale.eq_ignore_ascii_case("de_DE.utf8"))
    });
    let (Some(no_events), Some(no_notifications), Some(dark_style), Some(today)) = (
        text("No Events"),
        text("No Notifications"),
        text("Dark Style"),
        text("Today"),
    ) else {
        println!("language: skipped (GNOME Shell's German translation is not installed)");
        return Ok((0, 0));
    };
    if !installed {
        println!("language: skipped (the locale {LOCALE} is not installed)");
        return Ok((0, 0));
    }
    let power_off = german(Command::new("ngettext").args([
        "-d",
        "gnome-shell",
        "The system will power off automatically in %d second",
        "The system will power off automatically in %d seconds",
        "60",
    ]))
    .unwrap_or_default()
    .replace("%d", "60");

    let path = session::visual_dir()?
        .join("logs")
        .join("check-language.fixture.toml");
    fs::write(
        &path,
        r#"
        time = "2026-11-14T08:28:00"
        session = { can_power_off = true }
        dark_style = { available = true }
        do_not_disturb = { available = true }
        "#,
    )?;
    let session = Session::start_in(
        &SessionOptions {
            name: "check-language".to_owned(),
            niri_config: None,
            renderer: "vulkan".to_owned(),
            gniri_args: scene::gniri_args(Some(&path), Some(WALLPAPER)),
        },
        session::Language {
            locale: LOCALE.to_owned(),
            languages: Some("de".to_owned()),
        },
    )?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    let stage_has = |session: &Session, wanted: &[&str]| -> Result<bool> {
        let Some(stage) = surface(session, "gniri-stage")? else {
            return Ok(false);
        };
        let texts = texts(&stage["tree"]);
        Ok(wanted
            .iter()
            .all(|wanted| texts.iter().any(|text| text == wanted)))
    };

    println!("another language");
    checker.expect("the clock writes the date as German does", |session| {
        // "%-e. %b_%l:%M %p": the day first, with a full stop.
        Ok(texts(&panel(session)?)
            .iter()
            .any(|text| text.starts_with("14. Nov")))
    });
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "date-menu"])?;
    checker.expect(
        "the date menu's texts are GNOME's translations",
        |session| stage_has(session, &[&no_events, &no_notifications, &today]),
    );
    checker.expect("its date is written out in German", |session| {
        stage_has(session, &["Samstag", "14. November 2026"])
    });
    checker.expect("nothing of it is left in English", |session| {
        let Some(stage) = surface(session, "gniri-stage")? else {
            return Ok(false);
        };
        let texts = texts(&stage["tree"]);
        Ok(!["No Events", "No Notifications", "Today", "Saturday"]
            .iter()
            .any(|english| texts.iter().any(|text| text == english)))
    });
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "quick-settings"])?;
    checker.expect("so are the quick settings' texts", |session| {
        stage_has(session, &[&dark_style])
    });
    checker.session.gniri_msg(&["debug", "close-menu"])?;
    checker.session.gniri_msg(&["power-off"])?;
    checker.expect(
        "a sentence with a number in it is the translation's, filled in",
        |session| {
            let Some(dialog) = surface(session, "gniri-dialog")? else {
                return Ok(false);
            };
            Ok(texts(&dialog["tree"]).contains(&power_off))
        },
    );
    checker.session.gniri_msg(&["debug", "close-dialog"])?;

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}

/// The quick settings menu and the on-screen display, in a session of
/// their own whose services are the `quick-settings` scene's fixture:
/// nothing a click does here reaches the system, and what it asked for can
/// be read back from the command log.
fn quick_settings() -> Result<(usize, usize)> {
    const WIFI: &str = ".quick-toggle-has-menu:0";
    const POWER_MODE: &str = ".quick-toggle-has-menu:2";
    const DARK_STYLE: &str = ".quick-toggle:5";

    let fixture = Scene::load("quick-settings")?.write_fixture("check-menu", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-menu".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
    })?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    let status_button_checked = |session: &Session| -> Result<bool> {
        let panel = panel(session)?;
        Ok(has_state(
            tree::select(&panel, "#panelRight .panel-button:0")?,
            "checked",
        ))
    };
    let menu_is_open = |session: &Session| Ok(on_stage(session, ".quick-settings")?.is_some());
    let menu_is_closed = |session: &Session| Ok(surface(session, "gniri-stage")?.is_none());

    println!("quick settings");
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "quick-settings"])?;
    checker.expect("opening the menu maps the stage", menu_is_open);
    checker.expect("and shows the status button pressed", status_button_checked);
    checker.expect("with no VPNs there is no VPN toggle", |session| {
        Ok(on_stage(session, ".quick-settings")?
            .is_some_and(|menu| !texts(&menu).iter().any(|text| text == "VPN")))
    });
    checker
        .session
        .gniri_msg(&["debug", "open-submenu", "power-mode"])?;
    checker.expect(
        "a submenu opens under its toggle and dims the rest",
        |session| {
            let menu = on_stage(session, ".quick-toggle-menu-container")?;
            let bubble = on_stage(session, ".quick-settings")?;
            Ok(menu.is_some()
                && bubble.is_some_and(|bubble| tree::classes(&bubble).contains(&"shaded")))
        },
    );
    checker.session.action(Action::OpenOverview {})?;
    checker.expect("opening the overview closes the menu", menu_is_closed);
    checker.expect("and releases the status button", |session| {
        Ok(!status_button_checked(session)?)
    });
    checker.session.action(Action::CloseOverview {})?;

    println!("volume and brightness keys");
    checker.session.gniri_msg(&["volume", "up"])?;
    checker.expect("volume up asks for one step more", |session| {
        // The scene starts at 0.2545; one step is 0.06.
        sent(session, "audio: SetOutputVolume(0.31")
    });
    checker.expect("and shows the level on the display", |session| {
        Ok(surface(session, "gniri-osd")?.is_some_and(|osd| {
            tree::select(&osd["tree"], "GtkImage")
                .is_ok_and(|icon| icon["icon"] == "audio-volume-low-symbolic")
        }))
    });
    checker.session.gniri_msg(&["volume", "mute"])?;
    checker.expect("mute asks to mute and shows the muted icon", |session| {
        Ok(sent(session, "audio: SetOutputMuted(true)")?
            && surface(session, "gniri-osd")?.is_some_and(|osd| {
                tree::select(&osd["tree"], "GtkImage")
                    .is_ok_and(|icon| icon["icon"] == "audio-volume-muted-symbolic")
            }))
    });
    checker.session.gniri_msg(&["brightness", "down"])?;
    checker.expect("brightness down asks for one step less", |session| {
        sent(session, "brightness: Set(0.95")
    });
    checker.expect("the display goes away by itself", |session| {
        Ok(surface(session, "gniri-osd")?.is_none())
    });

    println!("quick settings with the pointer");
    if on_path("wlrctl") {
        click_status_button(&checker.session)?;
        checker.expect("clicking the status button opens the menu", menu_is_open);

        click(&checker.session, DARK_STYLE)?;
        checker.expect("clicking Dark Style asks to turn it off", |session| {
            sent(session, "dark-style: Set(false)")
        });
        checker.expect("and the toggle is no longer checked", |session| {
            Ok(on_stage(session, DARK_STYLE)?.is_some_and(|toggle| !has_state(&toggle, "checked")))
        });

        click(&checker.session, &format!("{WIFI} .quick-toggle"))?;
        checker.expect("clicking Wi-Fi asks to switch it off", |session| {
            sent(session, "network: SetWifiEnabled(false)")
        });

        click(
            &checker.session,
            &format!("{POWER_MODE} .quick-toggle-menu-button"),
        )?;
        let power_mode_open = |session: &Session| -> Result<bool> {
            Ok(on_stage(session, ".quick-toggle-menu")?
                .and_then(|menu| text_of(&menu, ".title"))
                .as_deref()
                == Some("Power Mode"))
        };
        checker.expect(
            "clicking Power Mode's arrow opens its menu",
            power_mode_open,
        );
        click(
            &checker.session,
            &format!("{POWER_MODE} .quick-toggle-menu-button"),
        )?;
        checker.expect("clicking the arrow again closes the menu", |session| {
            Ok(on_stage(session, ".quick-toggle-menu")?.is_none()
                && on_stage(session, ".quick-settings")?.is_some())
        });
        click(
            &checker.session,
            &format!("{POWER_MODE} .quick-toggle-menu-button"),
        )?;
        checker.expect("(and once more opens it)", power_mode_open);
        click(
            &checker.session,
            ".quick-toggle-menu .popup-menu-section .popup-menu-item:1",
        )?;
        checker.expect("choosing Balanced asks for that profile", |session| {
            sent(session, "power: SetProfile(Balanced)")
        });
        checker.expect("closes the submenu and updates the toggle", |session| {
            let closed = on_stage(session, ".quick-toggle-menu")?.is_none();
            let toggle = on_stage(session, POWER_MODE)?;
            Ok(closed
                && toggle.is_some_and(|toggle| {
                    text_of(&toggle, ".quick-toggle-subtitle").as_deref() == Some("Balanced")
                        && !has_state(&toggle, "checked")
                }))
        });

        click(&checker.session, ".quick-slider:1 .slider")?;
        checker.expect(
            "clicking the middle of the brightness slider sets it to half",
            |session| {
                // The newest brightness command, such as "brightness: Set(0.5)".
                let level = commands(session)?.iter().rev().find_map(|command| {
                    command
                        .strip_prefix("brightness: Set(")?
                        .strip_suffix(')')?
                        .parse::<f64>()
                        .ok()
                });
                Ok(level.is_some_and(|level| (level - 0.5).abs() < 0.02))
            },
        );

        // Well away from the menu. Nothing there shows the pointer
        // arriving, so give the compositor a moment to move it.
        pointer_to(&checker.session, 200, 500)?;
        std::thread::sleep(std::time::Duration::from_millis(200));
        pointer(&checker.session, &["click", "left"])?;
        checker.expect("clicking outside the menu closes it", menu_is_closed);

        if on_path("wtype") {
            click_status_button(&checker.session)?;
            checker.expect("(the menu is open again)", menu_is_open);
            checker
                .session
                .gniri_msg(&["debug", "open-submenu", "wifi"])?;
            let escape = |session: &Session| -> Result<()> {
                let status = session
                    .client_command("wtype")
                    .args(["-k", "Escape"])
                    .status()
                    .context("running wtype")?;
                if !status.success() {
                    bail!("wtype failed");
                }
                Ok(())
            };
            escape(&checker.session)?;
            checker.expect("Escape closes the submenu first", |session| {
                Ok(on_stage(session, ".quick-toggle-menu")?.is_none()
                    && on_stage(session, ".quick-settings")?.is_some())
            });
            escape(&checker.session)?;
            checker.expect("and then the menu", menu_is_closed);
        } else {
            println!("  skip wtype is not installed");
        }

        click_status_button(&checker.session)?;
        checker.expect("(the menu is open again)", menu_is_open);
        click_status_button(&checker.session)?;
        checker.expect("clicking the status button again closes it", menu_is_closed);
    } else {
        println!("  skip wlrctl is not installed");
    }

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}

/// The VPN toggle, its menu and its indicator in the bar, over three VPNs
/// that are off. What they ask of NetworkManager is read back from the
/// command log.
fn vpn() -> Result<(usize, usize)> {
    const ROW: &str = ".quick-toggle-menu .popup-menu-item";

    let session = fixture_session(
        "check-vpn",
        r#"
        time = "2026-11-14T08:28:00"

        [network]
        primary = { kind = "wifi", strength = 70 }
        wifi = { enabled = true, networks = [
            { ssid = "home", strength = 70, secure = true, known = true, status = "connected" },
        ] }
        vpns = [
            { uuid = "home", name = "Home Server", last_used = 1_700_000_000 },
            { uuid = "office", name = "Office", last_used = 1_800_000_000 },
            { uuid = "travel", name = "Travel" },
        ]
        "#,
    )?;
    let (width, height) = output_size(&session)?;
    let mut pointer =
        crate::pointer::Pointer::connect(&session.wayland_socket(), (width as u32, height as u32))?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    // The selector that picks the toggle titled "VPN".
    let toggle = |session: &Session| -> Result<String> {
        let stage = surface(session, "gniri-stage")?.context("the menu is not open")?;
        (0..10)
            .map(|index| format!(".quick-toggle-has-menu:{index}"))
            .find(|selector| {
                tree::select(&stage["tree"], selector).is_ok_and(|toggle| {
                    text_of(toggle, ".quick-toggle-title").as_deref() == Some("VPN")
                })
            })
            .context("the menu has no VPN toggle")
    };
    // Whether the toggle is checked, its second line and its icon.
    let looks = |session: &Session| -> Result<(bool, Option<String>, String)> {
        let toggle = on_stage(session, &toggle(session)?)?.context("the toggle went")?;
        let icon = tree::select(&toggle, ".quick-toggle-icon")?["icon"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        Ok((
            has_state(&toggle, "checked"),
            text_of(&toggle, ".quick-toggle-subtitle"),
            icon,
        ))
    };
    let off = |name: &str| {
        (
            false,
            Some(name.to_owned()),
            "network-vpn-disabled-symbolic".to_owned(),
        )
    };
    let coming_up = |name: &str| {
        (
            true,
            Some(name.to_owned()),
            "network-vpn-acquiring-symbolic".to_owned(),
        )
    };
    // The VPN icon in the bar, if one shows.
    let indicator = |session: &Session| -> Result<Option<String>> {
        let panel = panel(session)?;
        let mut found = None;
        tree::walk(&panel, &mut |node| {
            if let Some(icon) = node["icon"].as_str()
                && icon.starts_with("network-vpn")
            {
                found = Some(icon.to_owned());
            }
        });
        Ok(found)
    };
    let network_sent = |session: &Session| -> Result<Vec<String>> {
        Ok(commands(session)?
            .into_iter()
            .filter_map(|command| command.strip_prefix("network: ").map(str::to_owned))
            .collect())
    };
    let last_sent =
        |session: &Session| -> Result<Option<String>> { Ok(network_sent(session)?.pop()) };
    let switches = |session: &Session| -> Result<Vec<bool>> {
        let mut on = Vec::new();
        if let Some(menu) = on_stage(session, ".quick-toggle-menu")? {
            tree::walk(&menu, &mut |node| {
                if tree::classes(node).contains(&"toggle-switch") {
                    on.push(has_state(node, "checked"));
                }
            });
        }
        Ok(on)
    };

    println!("VPN");
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "quick-settings"])?;
    checker.expect(
        "the toggle stands for the VPN used last, and is off",
        |session| Ok(looks(session)? == off("Office") && indicator(session)?.is_none()),
    );
    let button = format!("{} .quick-toggle", toggle(&checker.session)?);
    click_with(&checker.session, &mut pointer, &button)?;
    checker.expect("a click connects that VPN", |session| {
        Ok(
            last_sent(session)?.as_deref() == Some("ConnectVpn(\"office\")")
                && looks(session)? == coming_up("Office"),
        )
    });
    checker.expect("and the bar shows it coming up", |session| {
        Ok(indicator(session)?.as_deref() == Some("network-vpn-acquiring-symbolic"))
    });
    click_with(&checker.session, &mut pointer, &button)?;
    checker.expect("another click disconnects it", |session| {
        Ok(
            last_sent(session)?.as_deref() == Some("DisconnectVpn(\"office\")")
                && looks(session)? == off("Office")
                && indicator(session)?.is_none(),
        )
    });

    let arrow = format!("{} .quick-toggle-menu-button", toggle(&checker.session)?);
    click_with(&checker.session, &mut pointer, &arrow)?;
    checker.expect("the arrow opens the list of VPNs", |session| {
        Ok(
            on_stage(session, ".quick-toggle-menu")?.is_some_and(|menu| {
                texts(&menu) == ["VPN", "Home Server", "Office", "Travel", "VPN Settings"]
            }),
        )
    });
    checker.expect("each with a switch, all off", |session| {
        Ok(switches(session)? == [false, false, false])
    });
    click_with(&checker.session, &mut pointer, &format!("{ROW}:2"))?;
    checker.expect("a row connects its VPN and closes the menu", |session| {
        Ok(
            last_sent(session)?.as_deref() == Some("ConnectVpn(\"travel\")")
                && on_stage(session, ".quick-toggle-menu")?.is_none(),
        )
    });
    checker.expect("the toggle then stands for that one", |session| {
        Ok(looks(session)? == coming_up("Travel"))
    });
    click_with(&checker.session, &mut pointer, &arrow)?;
    checker.expect("and its switch is on", |session| {
        Ok(switches(session)? == [false, false, true])
    });
    click_with(&checker.session, &mut pointer, &format!("{ROW}:0"))?;
    checker.expect("with a second one on the toggle counts them", |session| {
        Ok(
            last_sent(session)?.as_deref() == Some("ConnectVpn(\"home\")")
                && looks(session)?.1.as_deref() == Some("2 connected"),
        )
    });
    click_with(&checker.session, &mut pointer, &button)?;
    checker.expect("a click then disconnects both", |session| {
        let sent = network_sent(session)?;
        Ok(sent.ends_with(&[
            "DisconnectVpn(\"home\")".to_owned(),
            "DisconnectVpn(\"travel\")".to_owned(),
        ]) && !looks(session)?.0)
    });
    click_with(&checker.session, &mut pointer, &arrow)?;
    click_with(&checker.session, &mut pointer, &format!("{ROW}:4"))?;
    checker.expect("VPN Settings opens the settings' network page", |session| {
        sent(session, "launch: [\"gnome-control-center\", \"network\"]")
    });

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}

/// Caffeine: its toggle, its menu and its indicator over a scene's
/// services, and then the real thing, where niri counts the idle time and
/// is asked to hold it still.
fn caffeine() -> Result<(usize, usize)> {
    const TOGGLE: &str = ".quick-toggle-has-menu:3";
    const CUP: &str = "#panelRight .caffeine-status";

    let fixture = Scene::load("caffeine")?.write_fixture("check-caffeine", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-caffeine".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
    })?;
    let (width, height) = output_size(&session)?;
    let mut pointer =
        crate::pointer::Pointer::connect(&session.wayland_socket(), (width as u32, height as u32))?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    let last_sent = |session: &Session| -> Result<Option<String>> {
        Ok(commands(session)?
            .into_iter()
            .rev()
            .find_map(|command| command.strip_prefix("caffeine: ").map(str::to_owned)))
    };
    // Whether the toggle is checked, and its second line.
    let toggle = |session: &Session| -> Result<Option<(bool, Option<String>)>> {
        Ok(on_stage(session, TOGGLE)?.map(|toggle| {
            (
                has_state(&toggle, "checked"),
                text_of(&toggle, ".quick-toggle-subtitle"),
            )
        }))
    };
    // What the bar's indicator says beside its cup, if it shows.
    let indicator = |session: &Session| -> Result<Option<Option<String>>> {
        let panel = panel(session)?;
        Ok(tree::select(&panel, CUP)
            .ok()
            .map(|cup| text_of(cup, "GtkLabel")))
    };
    let display = |session: &Session| -> Result<Option<String>> {
        Ok(surface(session, "gniri-osd")?.and_then(|osd| text_of(&osd["tree"], "GtkLabel")))
    };

    println!("caffeine");
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "quick-settings"])?;
    checker.expect("it starts off, with nothing in the bar", |session| {
        Ok(toggle(session)? == Some((false, None)) && indicator(session)?.is_none())
    });
    click_with(
        &checker.session,
        &mut pointer,
        &format!("{TOGGLE} .quick-toggle"),
    )?;
    checker.expect("a click switches it on with no end", |session| {
        Ok(
            last_sent(session)?.as_deref() == Some("Switch(Some(On { timer: None }))")
                && toggle(session)? == Some((true, None)),
        )
    });
    checker.expect("the bar shows a cup with nothing beside it", |session| {
        Ok(indicator(session)? == Some(None))
    });
    checker.expect("and the on-screen display says so", |session| {
        Ok(display(session)?.as_deref() == Some("Caffeine enabled"))
    });
    click_with(
        &checker.session,
        &mut pointer,
        &format!("{TOGGLE} .quick-toggle"),
    )?;
    checker.expect("another click switches it off", |session| {
        Ok(last_sent(session)?.as_deref() == Some("Switch(None)")
            && toggle(session)? == Some((false, None))
            && indicator(session)?.is_none()
            && display(session)?.as_deref() == Some("Caffeine disabled"))
    });

    let open_menu = |session: &Session, pointer: &mut crate::pointer::Pointer| {
        click_with(
            session,
            pointer,
            &format!("{TOGGLE} .quick-toggle-menu-button"),
        )
    };
    open_menu(&checker.session, &mut pointer)?;
    checker.expect("the arrow opens the times there are", |session| {
        Ok(
            on_stage(session, ".quick-toggle-menu")?.is_some_and(|menu| {
                texts(&menu)
                    == [
                        "Caffeine Timer",
                        "15 minutes",
                        "30 minutes",
                        "1 hour",
                        "Infinite",
                    ]
            }),
        )
    });
    click_with(
        &checker.session,
        &mut pointer,
        ".quick-toggle-menu .popup-menu-item:0",
    )?;
    checker.expect("choosing one starts its timer", |session| {
        Ok(last_sent(session)?.is_some_and(|sent| {
            sent.starts_with("Switch(Some(On { timer: Some(Timer { length: 900,")
        }) && on_stage(session, ".quick-toggle-menu")?.is_none())
    });
    checker.expect(
        "what is left shows on the toggle and in the bar",
        |session| {
            let left = Some("15:00".to_owned());
            Ok(toggle(session)? == Some((true, left.clone())) && indicator(session)? == Some(left))
        },
    );
    let checked_entries = |session: &Session| -> Result<Vec<bool>> {
        let mut checked = Vec::new();
        if let Some(menu) = on_stage(session, ".quick-toggle-menu .popup-menu-section")? {
            tree::walk(&menu, &mut |node| {
                if tree::classes(node).contains(&"popup-menu-ornament") {
                    checked.push(node["icon"] == "ornament-check-symbolic");
                }
            });
        }
        Ok(checked)
    };
    open_menu(&checker.session, &mut pointer)?;
    checker.expect("the menu has a mark at the one that runs", |session| {
        Ok(checked_entries(session)? == [true, false, false, false])
    });
    click_with(
        &checker.session,
        &mut pointer,
        ".quick-toggle-menu .popup-menu-item:3",
    )?;
    checker.expect("Infinite takes the timer away", |session| {
        Ok(toggle(session)? == Some((true, None)) && indicator(session)? == Some(None))
    });
    checker.session.gniri_msg(&["debug", "close-menu"])?;

    println!("caffeine from the command line");
    checker.session.gniri_msg(&["caffeine"])?;
    checker.expect("`gniri msg caffeine` switches it off again", |session| {
        Ok(indicator(session)?.is_none())
    });
    checker.session.gniri_msg(&["caffeine", "--for", "90"])?;
    checker.expect("and on, for a time if it is given one", |session| {
        Ok(indicator(session)? == Some(Some("01:30:00".to_owned())))
    });
    checker.session.gniri_msg(&["caffeine", "off"])?;
    checker.expect("(it is off)", |session| Ok(indicator(session)?.is_none()));
    checker.expect("(and the display is gone)", |session| {
        Ok(display(session)?.is_none())
    });

    println!("caffeine and fullscreen windows");
    checker.session.spawn_window(WINDOW)?;
    checker
        .session
        .action(Action::MaximizeWindowToEdges { id: None })?;
    std::thread::sleep(std::time::Duration::from_millis(300));
    checker.expect("a window that leaves the bar its room is none", |session| {
        Ok(indicator(session)?.is_none())
    });
    checker
        .session
        .action(Action::FullscreenWindow { id: None })?;
    checker.expect("a fullscreen window switches it on", |session| {
        Ok(last_sent(session)?.as_deref() == Some("Fullscreen(true)")
            && indicator(session)? == Some(None))
    });
    checker.expect("with nothing on the display", |session| {
        Ok(display(session)?.is_none())
    });
    checker.session.gniri_msg(&["caffeine"])?;
    checker.expect("it can be switched off over the window", |session| {
        Ok(indicator(session)?.is_none())
    });
    checker.session.action(Action::FocusWorkspaceDown {})?;
    checker.expect("out of view the window does not count", |session| {
        Ok(last_sent(session)?.as_deref() == Some("Fullscreen(false)"))
    });
    checker.session.action(Action::FocusWorkspaceUp {})?;
    checker.expect("and back in view it does again", |session| {
        Ok(indicator(session)? == Some(None))
    });
    checker.session.gniri_msg(&["debug", "locked"])?;
    checker.expect("but not behind the lock screen", |session| {
        Ok(last_sent(session)?.as_deref() == Some("Locked(true)"))
    });

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    let (real_passed, real_failed) = caffeine_for_real()?;
    Ok((passed + real_passed, failed + real_failed))
}

/// Caffeine with no fixture: niri has its `org.freedesktop.ScreenSaver` on
/// the nested session's own bus, and the screen fades after two seconds
/// without input unless gniri asked niri to hold the idle time still.
fn caffeine_for_real() -> Result<(usize, usize)> {
    const IDLE: std::time::Duration = std::time::Duration::from_secs(2);

    let logs = session::visual_dir()?.join("logs");
    let niri_config = logs.join("check-caffeine.kdl");
    let nested = session::workspace_root().join("tests/visual/niri/test.kdl");
    // niri only takes its names on the bus in a session of its own, unless
    // it is told to.
    fs::write(
        &niri_config,
        format!(
            "include \"{}\"\ndebug {{\n    dbus-interfaces-in-non-session-instances\n}}\n",
            nested.display()
        ),
    )?;
    let config = logs.join("check-caffeine.toml");
    // Nothing here may reach the real screen or the real session: no
    // dimming, no lock.
    fs::write(
        &config,
        format!(
            "[idle]\nblank_after = {}\ndim = false\n\
             [lock]\nautomatic = false\non_suspend = false\n\
             [caffeine]\nrestore = true\n",
            IDLE.as_secs()
        ),
    )?;
    let session = Session::start(&SessionOptions {
        name: "check-caffeine-niri".to_owned(),
        niri_config: Some(niri_config),
        renderer: "vulkan".to_owned(),
        gniri_args: vec![
            "--config".to_owned(),
            config.display().to_string(),
            "--wallpaper".to_owned(),
            WALLPAPER.to_owned(),
        ],
    })?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    let fading = |session: &Session| Ok(surface(session, "gniri-fade")?.is_some());

    println!("caffeine with niri's own idle time");
    checker.expect_within("left alone, the screen fades", IDLE * 3, fading);
    checker.session.gniri_msg(&["caffeine", "on"])?;
    checker.expect("switching it on brings the screen back", |session| {
        Ok(!fading(session)?)
    });
    std::thread::sleep(IDLE * 2);
    checker.expect("and it stays, however long nobody is there", |session| {
        Ok(!fading(session)?)
    });
    checker.session.gniri_msg(&["caffeine", "off"])?;
    checker.expect_within("until it is switched off", IDLE * 3, fading);

    // The seconds left, by the bar.
    let left = |session: &Session| -> Result<Option<u32>> {
        let panel = panel(session)?;
        Ok(tree::select(&panel, "#panelRight .caffeine-status")
            .ok()
            .and_then(|cup| text_of(cup, "GtkLabel"))
            .and_then(|text| {
                text.split(':')
                    .try_fold(0, |all, part| Some(all * 60 + part.parse::<u32>().ok()?))
            }))
    };
    checker
        .session
        .gniri_msg(&["caffeine", "on", "--for", "30"])?;
    checker.expect("a timer counts down", |session| {
        Ok(left(session)?.is_some_and(|left| (1790..1800).contains(&left)))
    });
    checker.session.restart_shell()?;
    checker.expect("and goes on after a restart, if it is to", |session| {
        Ok(left(session)?.is_some_and(|left| (1700..1799).contains(&left)))
    });
    std::thread::sleep(IDLE * 2);
    checker.expect("with the screen held again", |session| {
        Ok(!fading(session)?)
    });

    // Last: nothing here turns the nested screen on again.
    checker.session.gniri_msg(&["debug", "locked"])?;
    checker.expect_within(
        "behind the lock screen it turns off all the same",
        IDLE * 3,
        |session| sent(session, "niri: PowerOffMonitors"),
    );
    checker.expect("and the timer goes on", |session| {
        Ok(left(session)?.is_some())
    });

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}

/// Longer than a banner stays up by itself.
const BANNER_TIME: std::time::Duration = std::time::Duration::from_secs(7);

/// Banners and the date menu, in a session whose notifications are the
/// `date-menu` scene's: nothing here needs a notification server, and what
/// a click asked for can be read back from the command log.
fn notifications() -> Result<(usize, usize)> {
    const BANNER: &str = "gniri-banner";
    const CLOCK: &str = "#panelCenter .panel-button";

    let fixture = Scene::load("date-menu")?.write_fixture("check-notifications", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-notifications".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
    })?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    let notify = |session: &Session, arguments: &[&str]| -> Result<String> {
        let mut all = vec!["debug", "notify"];
        all.extend(arguments);
        Ok(session.gniri_msg(&all)?.trim().to_owned())
    };
    let banner_title = |session: &Session| -> Result<Option<String>> {
        Ok(surface(session, BANNER)?.and_then(|banner| text_of(&banner["tree"], ".message-title")))
    };
    let no_banner = |session: &Session| Ok(surface(session, BANNER)?.is_none());
    let menu_is_open = |session: &Session| Ok(on_stage(session, ".datemenu-popover")?.is_some());
    let menu_is_closed = |session: &Session| Ok(surface(session, "gniri-stage")?.is_none());
    let group_titles = |session: &Session| -> Result<Vec<String>> {
        let Some(stage) = surface(session, "gniri-stage")? else {
            return Ok(Vec::new());
        };
        let mut titles = Vec::new();
        tree::walk(&stage["tree"], &mut |node| {
            if tree::classes(node).contains(&"message-notification-group")
                && let Some(title) = text_of(node, ".message:0 .message-title")
            {
                titles.push(title);
            }
        });
        Ok(titles)
    };

    println!("notification banners");
    notify(&checker.session, &["--app", "Tester", "Hello", "World"])?;
    checker.expect("a notification gets a banner under the panel", |session| {
        Ok(banner_title(session)?.as_deref() == Some("Hello")
            && sent(session, "notifications: ShowNextBanner")?)
    });
    notify(
        &checker.session,
        &["--app", "Tester", "Second", "Waits its turn"],
    )?;
    checker.expect("a second one waits for the first to leave", |session| {
        Ok(banner_title(session)?.as_deref() == Some("Hello"))
    });
    checker.expect_within(
        "the banner leaves by itself and the next one follows",
        BANNER_TIME,
        |session| {
            Ok(banner_title(session)?.as_deref() == Some("Second")
                && sent(session, "notifications: BannerHidden")?)
        },
    );
    checker.expect_within("and then none is left", BANNER_TIME, no_banner);

    let transient = notify(&checker.session, &["--transient", "Volume", "Passing"])?;
    checker.expect("a transient notification has its banner too", |session| {
        Ok(banner_title(session)?.as_deref() == Some("Volume"))
    });
    checker.expect_within("(its banner leaves)", BANNER_TIME, no_banner);

    let critical = notify(
        &checker.session,
        &[
            "--urgency",
            "critical",
            "--action",
            "fix=Fix It",
            "Battery",
            "Nearly empty",
        ],
    )?;
    checker.expect(
        "a critical one shows in full, with its buttons",
        |session| Ok(on_surface(session, BANNER, ".notification-button")?.is_some()),
    );
    // Longer than a banner's four seconds.
    std::thread::sleep(std::time::Duration::from_millis(4600));
    checker.expect("and stays until it is dealt with", |session| {
        Ok(banner_title(session)?.as_deref() == Some("Battery"))
    });
    if on_path("wlrctl") {
        click_on(&checker.session, BANNER, ".notification-button")?;
        checker.expect("clicking its button tells the application", |session| {
            sent(
                session,
                &format!("notifications: InvokeAction {{ id: {critical}, key: \"fix\""),
            )
        });
        checker.expect("and takes the banner down", no_banner);

        notify(
            &checker.session,
            &["--urgency", "critical", "Disk", "Nearly full"],
        )?;
        checker.expect("(another critical banner)", |session| {
            Ok(banner_title(session)?.as_deref() == Some("Disk"))
        });
        click_on(&checker.session, BANNER, ".message-close-button")?;
        checker.expect("its close button dismisses it", |session| {
            Ok(sent(session, "notifications: Dismiss(")? && surface(session, BANNER)?.is_none())
        });
    } else {
        println!("  skip wlrctl is not installed");
        checker
            .session
            .gniri_msg(&["debug", "open-menu", "date-menu"])?;
        checker.session.gniri_msg(&["debug", "close-menu"])?;
    }

    println!("date menu");
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "date-menu"])?;
    checker.expect("opening it maps the stage", menu_is_open);
    checker.expect("and shows the clock pressed", |session| {
        let panel = panel(session)?;
        Ok(has_state(tree::select(&panel, CLOCK)?, "checked"))
    });
    checker.expect("the list has what arrived, newest first", |session| {
        let titles = group_titles(session)?;
        Ok(titles.first().map(String::as_str) == Some("Second")
            && titles.iter().any(|title| title == "Reference notification"))
    });
    checker.expect("less the transient one", |session| {
        Ok(
            !group_titles(session)?.iter().any(|title| title == "Volume")
                && sent(session, "notifications: BannerHidden")?
                && !transient.is_empty(),
        )
    });
    notify(&checker.session, &["--app", "Tester", "Quiet", "No banner"])?;
    checker.expect(
        "with the menu open a notification only joins the list",
        |session| {
            Ok(group_titles(session)?.iter().any(|title| title == "Quiet")
                && surface(session, BANNER)?.is_none())
        },
    );
    checker.expect(
        "today is selected and the today button has nothing to do",
        |session| {
            let today = on_stage(session, ".calendar-today")?;
            let button = on_stage(session, ".datemenu-today-button")?;
            Ok(
                today.is_some_and(|day| text_of(&day, "GtkLabel").as_deref() == Some("14"))
                    && button.is_some_and(|button| has_state(&button, "insensitive")),
            )
        },
    );

    if on_path("wlrctl") {
        const SYSTEM: &str = "#system";
        click(
            &checker.session,
            &format!("{SYSTEM} .message:0 .message-title"),
        )?;
        checker.expect(
            "clicking a stack of notifications opens the group",
            |session| {
                let header = on_stage(session, &format!("{SYSTEM} .message-group-header"))?;
                let third = on_stage(session, &format!("{SYSTEM} .message:2"))?;
                Ok(header.is_some()
                    && third.is_some_and(|card| !tree::classes(&card).contains(&"lower-in-stack")))
            },
        );
        checker.expect("and fades the other groups back", |session| {
            Ok(count_on_stage(session, "shaded")? > 0)
        });
        if on_path("wtype") {
            key(&checker.session, "Escape")?;
            checker.expect("Escape closes the group first", |session| {
                Ok(
                    on_stage(session, &format!("{SYSTEM} .message-group-header"))?.is_none()
                        && on_stage(session, ".datemenu-popover")?.is_some(),
                )
            });
        } else {
            println!("  skip wtype is not installed");
            click(
                &checker.session,
                &format!("{SYSTEM} .message-collapse-button"),
            )?;
        }
        click(
            &checker.session,
            &format!("{SYSTEM} .message:0 .message-close-button"),
        )?;
        checker.expect("closing a closed group dismisses all of it", |session| {
            Ok(sent(session, "notifications: DismissSource(\"system\")")?
                && on_stage(session, SYSTEM)?.is_none())
        });

        click(&checker.session, ".calendar-change-month-forward")?;
        checker.expect("the arrow shows the next month", |session| {
            Ok(on_stage(session, ".calendar")?
                .and_then(|calendar| text_of(&calendar, ".calendar-month-label"))
                .as_deref()
                == Some("December"))
        });
        checker.expect("and wakes the today button", |session| {
            Ok(on_stage(session, ".datemenu-today-button")?
                .is_some_and(|button| !has_state(&button, "insensitive")))
        });
        click(&checker.session, ".datemenu-today-button")?;
        checker.expect("which goes back to today", |session| {
            Ok(on_stage(session, ".calendar")?
                .and_then(|calendar| text_of(&calendar, ".calendar-month-label"))
                .as_deref()
                == Some("November"))
        });
        click(&checker.session, ".calendar-day:8")?;
        checker.expect("choosing a day names it on the events card", |session| {
            Ok(on_stage(session, ".events-title")?
                .and_then(|title| title["text"].as_str().map(str::to_owned))
                .as_deref()
                == Some("November 2"))
        });

        click(&checker.session, ".message-list-clear-button")?;
        checker.expect("Clear empties the list", |session| {
            Ok(sent(session, "notifications: Clear")?
                && count_on_stage(session, "message")? == 0
                && on_stage(session, ".message-list-placeholder")?.is_some())
        });

        click(&checker.session, ".world-clocks-button")?;
        checker.expect(
            "a card starts its application and closes the menu",
            |session| {
                Ok(sent(session, "launch-app: \"org.gnome.clocks\"")?
                    && surface(session, "gniri-stage")?.is_none())
            },
        );

        let click_clock = |session: &Session| -> Result<()> {
            let panel = panel(session)?;
            let [x, y, width, height] = tree::rect(tree::select(&panel, CLOCK)?, "box")?;
            hover_at(
                session,
                (x + width / 2.0).round() as i32,
                (y + height / 2.0).round() as i32,
                "the clock",
                || {
                    let panel = self::panel(session)?;
                    Ok(has_state(tree::select(&panel, CLOCK)?, "hover"))
                },
            )?;
            pointer(session, &["click", "left"])
        };
        click_clock(&checker.session)?;
        checker.expect("clicking the clock opens the menu", menu_is_open);
        click_status_button(&checker.session)?;
        checker.expect("the status button swaps it for quick settings", |session| {
            Ok(on_stage(session, ".quick-settings")?.is_some()
                && on_stage(session, ".datemenu-popover")?.is_none())
        });
        click_clock(&checker.session)?;
        checker.expect("and the clock swaps back", menu_is_open);
        click_clock(&checker.session)?;
        checker.expect("clicking the clock again closes it", menu_is_closed);
    } else {
        println!("  skip wlrctl is not installed");
        checker.session.gniri_msg(&["debug", "close-menu"])?;
    }

    println!("do not disturb");
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "quick-settings"])?;
    checker.expect("(quick settings are open)", |session| {
        Ok(on_stage(session, ".quick-settings")?.is_some())
    });
    if on_path("wlrctl") {
        // The toggles that show depend on the scene; find this one by name.
        let stage = surface(&checker.session, "gniri-stage")?
            .ok_or_else(|| anyhow!("the quick settings menu did not open"))?;
        let mut titles = Vec::new();
        tree::walk(&stage["tree"], &mut |node| {
            if tree::classes(node).contains(&"quick-toggle") {
                titles.push(text_of(node, ".quick-toggle-title").unwrap_or_default());
            }
        });
        let index = titles
            .iter()
            .position(|title| title == "Do Not Disturb")
            .ok_or_else(|| anyhow!("no Do Not Disturb toggle among {titles:?}"))?;
        click(&checker.session, &format!(".quick-toggle:{index}"))?;
        checker.expect("the toggle asks for quiet", |session| {
            sent(session, "do-not-disturb: Set(true)")
        });
        checker.session.gniri_msg(&["debug", "close-menu"])?;
        checker.expect("(the menu is closed)", menu_is_closed);
        notify(
            &checker.session,
            &["--app", "Tester", "--sound", "bell", "Hush", "Not now"],
        )?;
        notify(
            &checker.session,
            &[
                "--urgency",
                "critical",
                "--sound",
                "alarm-clock-elapsed",
                "Fire",
                "Now",
            ],
        )?;
        checker.expect(
            "then only a critical notification gets a banner",
            |session| Ok(banner_title(session)?.as_deref() == Some("Fire")),
        );
        checker.expect("and only its sound plays", |session| {
            let sounds: Vec<String> = commands(session)?
                .into_iter()
                .filter(|command| command.starts_with("sound: "))
                .collect();
            Ok(sounds
                .last()
                .is_some_and(|sound| sound.contains("alarm-clock-elapsed"))
                && !sounds.iter().any(|sound| sound.contains("\"bell\"")))
        });
    } else {
        println!("  skip wlrctl is not installed");
    }

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}

/// The notification server itself: a session with no fixture, so gniri
/// serves `org.freedesktop.Notifications` on the session's private bus, and
/// `notify-send` as any application would use it.
fn notifications_over_the_bus() -> Result<(usize, usize)> {
    println!("notifications over the bus");
    if !on_path("notify-send") {
        println!("  skip notify-send is not installed");
        return Ok((0, 0));
    }
    let session = Session::start(&SessionOptions {
        name: "check-bus".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(None, Some(WALLPAPER)),
    })?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    let send = |session: &Session, arguments: &[&str]| -> Result<()> {
        let mut command = vec!["notify-send".to_owned()];
        command.extend(arguments.iter().map(|argument| (*argument).to_owned()));
        // Started by niri, so it talks to the session's own bus.
        session.action(Action::Spawn { command })
    };

    // The server takes a moment to claim its name; an application that
    // starts before then would have its notification go nowhere.
    std::thread::sleep(std::time::Duration::from_millis(500));
    send(
        &checker.session,
        &[
            "--app-name",
            "Tester",
            "Over the bus",
            "From <b>notify-send</b>",
        ],
    )?;
    checker.expect("notify-send gets a banner", |session| {
        let Some(banner) = surface(session, "gniri-banner")? else {
            return Ok(false);
        };
        Ok(
            text_of(&banner["tree"], ".message-title").as_deref() == Some("Over the bus")
                && text_of(&banner["tree"], ".message-source-title").as_deref() == Some("Tester")
                && text_of(&banner["tree"], ".message-body").as_deref() == Some("From notify-send"),
        )
    });
    checker.expect_within("which leaves by itself", BANNER_TIME, |session| {
        Ok(surface(session, "gniri-banner")?.is_none())
    });
    checker.expect(
        "and leaves the dot beside the clock gone, it having been seen",
        |session| {
            let panel = panel(session)?;
            Ok(tree::select(&panel, "#panelCenter .messages-indicator").is_err())
        },
    );
    send(
        &checker.session,
        &["--urgency", "low", "Quietly", "No banner for this"],
    )?;
    checker.expect("a low-urgency one only lights the dot", |session| {
        let panel = panel(session)?;
        Ok(
            tree::select(&panel, "#panelCenter .messages-indicator").is_ok()
                && surface(session, "gniri-banner")?.is_none(),
        )
    });
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "date-menu"])?;
    checker.expect(
        "both are in the date menu, and the dot goes out",
        |session| {
            let panel = panel(session)?;
            Ok(count_on_stage(session, "message-notification-group")? == 2
                && tree::select(&panel, "#panelCenter .messages-indicator").is_err())
        },
    );

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}

/// Starts a session whose fixture is `fixture`, written to a file named
/// after `name`.
fn fixture_session(name: &str, fixture: &str) -> Result<Session> {
    let path = session::visual_dir()?
        .join("logs")
        .join(format!("{name}.fixture.toml"));
    fs::write(&path, fixture)?;
    Session::start(&SessionOptions {
        name: name.to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&path), Some(WALLPAPER)),
    })
}

/// The dialog that asks before ending the session, and what idleness
/// does, with a fixture for services: what the shell asks of logind, niri
/// and the backlight is read back from the command log, and nothing is
/// powered off.
fn end_session_and_idle() -> Result<(usize, usize)> {
    const TITLE: &str = ".message-dialog-title";
    const DESCRIPTION: &str = ".message-dialog-description";

    let session = fixture_session(
        "check-session",
        r#"
        time = "2026-11-14T08:28:00"
        session = { can_suspend = true, can_restart = true, can_power_off = true }
        user = { name = "user", real_name = "Example User" }
        brightness = { level = 0.8 }
        idle = { available = true }
        "#,
    )?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    let dialog = |session: &Session, selector: &str| on_surface(session, "gniri-dialog", selector);
    let dialog_text = |session: &Session, selector: &str| -> Result<Option<String>> {
        Ok(dialog(session, selector)?.and_then(|node| node["text"].as_str().map(str::to_owned)))
    };

    println!("end-session dialog");
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "quick-settings"])?;
    checker
        .session
        .gniri_msg(&["debug", "open-submenu", "shutdown"])?;
    checker.expect("the power menu offers what logind allows", |session| {
        let Some(menu) = on_stage(session, ".quick-toggle-menu")? else {
            return Ok(false);
        };
        let texts = texts(&menu);
        Ok(["Suspend", "Restart…", "Power Off…", "Log Out…"]
            .iter()
            .all(|entry| texts.iter().any(|text| text == entry)))
    });
    checker.session.gniri_msg(&["power-off"])?;
    checker.expect("asking to power off opens the dialog", |session| {
        Ok(dialog_text(session, TITLE)?.as_deref() == Some("Power Off"))
    });
    checker.expect("which gives a minute", |session| {
        Ok(dialog_text(session, DESCRIPTION)?.as_deref()
            == Some("The system will power off automatically in 60 seconds"))
    });
    checker.expect("and closes the menu behind it", |session| {
        Ok(surface(session, "gniri-stage")?.is_none())
    });
    if on_path("wtype") {
        key_until(&checker.session, "Escape", |session| {
            Ok(surface(session, "gniri-dialog")?.is_none())
        })?;
        checker.expect("Escape cancels", |session| {
            Ok(surface(session, "gniri-dialog")?.is_none())
        });
        checker.expect("and nothing was asked of logind", |session| {
            Ok(!sent(session, "session:")?)
        });
    } else {
        println!("  skip wtype is not installed");
        checker.session.gniri_msg(&["debug", "close-dialog"])?;
    }

    checker.session.gniri_msg(&["restart"])?;
    checker.expect("asking to restart opens the dialog", |session| {
        Ok(dialog_text(session, TITLE)?.as_deref() == Some("Restart"))
    });
    if on_path("wlrctl") {
        click_on(&checker.session, "gniri-dialog", ".modal-dialog-button:1")?;
        checker.expect("its second button restarts", |session| {
            sent(session, "session: Restart")
        });
        checker.expect("and closes the dialog", |session| {
            Ok(surface(session, "gniri-dialog")?.is_none())
        });
    } else {
        println!("  skip wlrctl is not installed");
        checker.session.gniri_msg(&["debug", "close-dialog"])?;
    }

    checker.session.gniri_msg(&["log-out"])?;
    checker.expect("the log-out dialog names the user", |session| {
        Ok(
            dialog_text(session, TITLE)?.as_deref() == Some("Log Out Example User")
                && dialog_text(session, DESCRIPTION)?.as_deref()
                    == Some("Example User will be logged out automatically in 60 seconds"),
        )
    });
    if on_path("wlrctl") {
        click_on(&checker.session, "gniri-dialog", ".modal-dialog-button:1")?;
        checker.expect("confirming asks niri to quit", |session| {
            sent(session, "niri: Quit")
        });
    } else {
        checker.session.gniri_msg(&["debug", "close-dialog"])?;
    }

    println!("idle");
    checker.session.gniri_msg(&["debug", "idle", "dim"])?;
    checker.expect("four fifths of the way the screen dims", |session| {
        sent(session, "brightness: Set(0.3)")
    });
    checker
        .session
        .gniri_msg(&["debug", "idle", "dim", "--resumed"])?;
    checker.expect("and is as bright as before at the next input", |session| {
        sent(session, "brightness: Set(0.8)")
    });
    checker.session.gniri_msg(&["debug", "idle", "dim"])?;
    checker.session.gniri_msg(&["debug", "idle", "blank"])?;
    checker.expect("then the screens turn off", |session| {
        sent(session, "niri: PowerOffMonitors")
    });
    checker.session.gniri_msg(&["debug", "idle", "lock"])?;
    checker.expect("and the session is asked to lock", |session| {
        sent(session, "session: Lock")
    });
    let locks = |session: &Session| -> Result<usize> {
        Ok(commands(session)?
            .iter()
            .filter(|command| command.starts_with("session: Lock"))
            .count())
    };
    checker.session.gniri_msg(&["lock"])?;
    checker.expect("`gniri msg lock` asks the same", |session| {
        Ok(locks(session)? == 2)
    });
    checker.session.gniri_msg(&["debug", "locked"])?;
    checker
        .session
        .gniri_msg(&["debug", "notify", "--app", "Chat", "Ada", "Wake up"])?;
    checker.expect(
        "a notification while locked turns the screens on to show it",
        |session| sent(session, "niri: PowerOnMonitors"),
    );

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}

/// The lock screen, locking the nested session for real: the compositor
/// hides everything else, keys reach only the lock surface, and only the
/// fixture's password ends it. No PAM: a scene's lock screen never asks it.
fn lock_screen() -> Result<(usize, usize)> {
    const CLOCK: &str = ".unlock-dialog-clock";
    const PROMPT: &str = ".login-dialog-prompt-layout";
    const MESSAGE: &str = ".login-dialog-message";

    if !on_path("wtype") {
        println!("lock screen");
        println!("  skip wtype is not installed");
        return Ok((0, 0));
    }
    let session = fixture_session(
        "check-lock",
        r#"
        time = "2026-11-13T22:08:00"
        user = { name = "user", real_name = "Example User" }
        lock = { password = "sesame" }
        "#,
    )?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    let log = session::visual_dir()?.join("logs/check-lock-lock.log");
    let on_lock = |session: &Session, selector: &str| on_surface(session, "gniri-lock", selector);

    println!("lock screen");
    checker.expect("(the desktop shows before)", |session| {
        Ok(near(pixel(session, BAR.0, BAR.1)?, [53, 53, 55]))
    });
    // What arrives while the session is locked waits for the lock screen
    // to list it: no banner shows it, under the lock.
    checker.session.gniri_msg(&["debug", "locked"])?;
    for arguments in [
        vec!["--app", "Chat", "Ada", "Are you there?"],
        vec!["--app", "Chat", "Ada", "Hello?"],
        vec![
            "--app",
            "Updates",
            "--system",
            "Updates are ready",
            "Restart to install",
        ],
    ] {
        let mut all = vec!["debug", "notify"];
        all.extend(arguments);
        checker.session.gniri_msg(&all)?;
    }
    checker.expect("no banner shows while the session is locked", |session| {
        Ok(surface(session, "gniri-banner")?.is_none())
    });
    checker.session.spawn_helper("lock")?;
    checker.expect("the locker says when the compositor has locked", |_| {
        Ok(fs::read_to_string(&log).is_ok_and(|log| log.lines().any(|line| line == "locked")))
    });
    checker.expect("the lock screen starts on the clock", |session| {
        let Some(clock) = on_lock(session, CLOCK)? else {
            return Ok(false);
        };
        Ok(texts(&clock)
            == [
                "10\u{2236}08 PM",
                "Friday November 13",
                "Click or press a key",
            ]
            && on_lock(session, PROMPT)?.is_none())
    });
    checker.expect("under it, who sent what nobody has seen", |session| {
        let Some(list) = on_lock(session, "#unlockDialogNotifications")? else {
            return Ok(false);
        };
        // Newest first, as in the notification list; what is about the
        // system in full, the rest as a count.
        Ok(texts(&list)
            == [
                "Updates",
                "Updates are ready Restart to install",
                "Chat",
                "2",
            ])
    });
    key_until(&checker.session, "Return", |session| {
        Ok(on_lock(session, PROMPT)?.is_some())
    })?;
    checker.expect("a key brings up the prompt for the user", |session| {
        let Some(prompt) = on_lock(session, PROMPT)? else {
            return Ok(false);
        };
        Ok(
            text_of(&prompt, ".user-widget-label").as_deref() == Some("Example User")
                && on_lock(session, CLOCK)?.is_none(),
        )
    });
    key(&checker.session, "Escape")?;
    checker.expect("Escape goes back to the clock", |session| {
        Ok(on_lock(session, CLOCK)?.is_some() && on_lock(session, PROMPT)?.is_none())
    });

    // Typed on the clock: the first letter brings the prompt up and is
    // not lost.
    type_text(&checker.session, "sesam")?;
    key(&checker.session, "Return")?;
    checker.expect("a wrong password is turned down", |session| {
        Ok(on_lock(session, MESSAGE)?
            .is_some_and(|message| message["text"] == "Sorry, that didn’t work. Please try again."))
    });
    checker.expect("and the session stays locked", |session| {
        Ok(session.helper_runs("lock") && on_lock(session, PROMPT)?.is_some())
    });
    type_text(&checker.session, "sesame")?;
    key(&checker.session, "Return")?;
    checker.expect("the right password ends the locker", |session| {
        Ok(!session.helper_runs("lock"))
    });
    checker.expect("and the desktop is back", |session| {
        Ok(near(pixel(session, BAR.0, BAR.1)?, [53, 53, 55]))
    });

    // The lock is the compositor's, not the locker's.
    println!("a lock screen that dies");
    let mut first = checker.session.start_helper("lock")?;
    checker.expect("(locked again)", |session| {
        Ok(on_lock(session, CLOCK)?.is_some())
    });
    first.kill()?;
    first.wait()?;
    checker.expect(
        "leaves the session locked: niri still shows nothing",
        |session| Ok(!session.helper_runs("lock") && pixel(session, BAR.0, BAR.1).is_err()),
    );
    let mut second = checker.session.start_helper("lock")?;
    checker.expect("another lock screen takes over", |session| {
        Ok(on_lock(session, CLOCK)?.is_some())
    });
    key_until(&checker.session, "Return", |session| {
        Ok(on_lock(session, PROMPT)?.is_some())
    })?;
    type_text(&checker.session, "sesame")?;
    key(&checker.session, "Return")?;
    checker.expect("and unlocks with the password", |session| {
        Ok(!session.helper_runs("lock") && near(pixel(session, BAR.0, BAR.1)?, [53, 53, 55]))
    });
    let status = second.wait()?;
    checker.expect("ending with the status that says \"unlocked\"", |_| {
        Ok(status.code() == Some(0))
    });

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}

/// The authentication dialog in the process that shows it, `gniri
/// polkit`, with the scene's request in place of polkit and the scene's
/// password in place of polkit's helper.
fn authentication_dialog() -> Result<(usize, usize)> {
    const AUTHENTICATE: &str = ".modal-dialog-button:1";
    const ENTRY: &str = ".prompt-dialog-password-entry";

    if !on_path("wtype") {
        println!("authentication dialog");
        println!("  skip wtype is not installed");
        return Ok((0, 0));
    }
    let session = fixture_session(
        "check-polkit",
        r#"
        time = "2026-11-14T08:28:00"
        user = { name = "user", real_name = "Example User" }
        lock = { password = "sesame" }

        [polkit.request]
        action_id = "org.freedesktop.policykit.exec"
        message = "Authentication is needed to run `/usr/bin/true' as the super user"
        user = "user"
        prompt = { text = "Password: " }
        "#,
    )?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    let dialog = |session: &Session, selector: &str| on_surface(session, "gniri-dialog", selector);

    println!("authentication dialog");
    // The agent's dialog opens over an open menu, whose surface niri would
    // give the keyboard to, as the older (docs/DECISIONS.md, "A dialog
    // over a menu").
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "quick-settings"])?;
    checker.expect(
        "(the quick settings menu has the keyboard)",
        menu_has_keyboard,
    );
    checker.session.spawn_helper("polkit")?;
    checker.expect("a request opens the dialog for the user", |session| {
        let Some(dialog) = dialog(session, ".modal-dialog")? else {
            return Ok(false);
        };
        let texts = texts(&dialog);
        Ok(
            texts.first().map(String::as_str) == Some("Authentication Required")
                && texts.iter().any(|text| text == "Example User")
                && texts.iter().any(|text| text == "Password"),
        )
    });
    checker.expect(
        "over the menu, from another process, it has the keyboard",
        |session| {
            Ok(
                surface(session, "gniri-dialog")?.is_some_and(|dialog| dialog["keyboard"] == true)
                    && !menu_has_keyboard(session)?,
            )
        },
    );
    checker.expect("with nothing typed there is nothing to send", |session| {
        Ok(dialog(session, AUTHENTICATE)?.is_some_and(|button| has_state(&button, "insensitive")))
    });
    type_text(&checker.session, "wrong")?;
    checker.expect("typing makes Authenticate available", |session| {
        Ok(dialog(session, AUTHENTICATE)?.is_some_and(|button| !has_state(&button, "insensitive")))
    });
    key(&checker.session, "Return")?;
    checker.expect(
        "a wrong password is turned down, in the warning's look",
        |session| {
            Ok(dialog(session, ".prompt-dialog-error-label")?
                .is_some_and(|label| label["text"] == "Sorry, that didn’t work. Please try again."))
        },
    );
    checker.expect("and the entry is ready for another try", |session| {
        Ok(dialog(session, ENTRY)?.is_some_and(|entry| !has_state(&entry, "insensitive")))
    });
    type_text(&checker.session, "sesame")?;
    key(&checker.session, "Return")?;
    checker.expect("the right one closes the dialog", |session| {
        Ok(surface(session, "gniri-dialog")?.is_none())
    });
    checker.expect("and the agent stays for the next request", |session| {
        Ok(session.helper_runs("polkit"))
    });
    checker.expect("the menu under it has the keyboard back", menu_has_keyboard);
    checker.session.gniri_msg(&["debug", "close-menu"])?;

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}

/// The dialogs of the two agents the shell is for the system: the one
/// NetworkManager asks for a Wi-Fi password, and the one BlueZ asks about a
/// pairing. A fixture stands in for both services, so what the dialogs
/// answer is read back from the command log.
fn agent_dialogs() -> Result<(usize, usize)> {
    const CANCEL: &str = ".modal-dialog-button:0";
    const CONFIRM: &str = ".modal-dialog-button:1";
    const TITLE: &str = ".message-dialog-title";

    let session = fixture_session(
        "check-agents",
        r#"
        time = "2026-11-14T08:28:00"
        user = { name = "user", real_name = "Example User" }
        rfkill = { available = true }
        bluetooth = { adapter = { powered = true } }

        [network]
        primary = { kind = "wifi", strength = 70 }
        wifi = { enabled = true, networks = [
            { ssid = "home", strength = 70, secure = true, known = true, status = "connected" },
            { ssid = "cafe", strength = 60, secure = true },
            { ssid = "campus", strength = 50, secure = true, enterprise = true },
        ] }

        [network_agent.request]
        title = "Authentication required"
        message = "Passwords or encryption keys are required to access the wireless network “cafe”"
        fields = [{ label = "Password", key = "psk", password = true, check = "wpa-psk" }]
        "#,
    )?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    let dialog = |session: &Session, selector: &str| on_surface(session, "gniri-dialog", selector);
    let button_is = |session: &Session, selector: &str, sensitive: bool| -> Result<bool> {
        Ok(dialog(session, selector)?
            .is_some_and(|button| has_state(&button, "insensitive") != sensitive))
    };
    let closed = |session: &Session| Ok(surface(session, "gniri-dialog")?.is_none());

    println!("Wi-Fi password dialog");
    checker.expect("a request opens the dialog", |session| {
        let Some(dialog) = dialog(session, ".modal-dialog")? else {
            return Ok(false);
        };
        let texts = texts(&dialog);
        Ok(
            texts.first().map(String::as_str) == Some("Authentication required")
                && texts.iter().any(|text| text.ends_with("network “cafe”"))
                && texts.iter().any(|text| text == "Password")
                && texts.iter().any(|text| text == "Connect"),
        )
    });
    checker.expect(
        "with nothing typed there is nothing to connect with",
        |session| button_is(session, CONFIRM, false),
    );
    if on_path("wtype") {
        // The dialog was mapped a moment ago; the first keys may come
        // before it has the keyboard, so one is pressed until it shows.
        key_until(&checker.session, "s", |session| {
            Ok(session.gniri_msg(&["debug", "dump-tree"]).is_ok())
        })?;
        type_text(&checker.session, "hort")?;
        std::thread::sleep(std::time::Duration::from_millis(300));
        checker.expect("nor with too short a password", |session| {
            button_is(session, CONFIRM, false)
        });
        type_text(&checker.session, " but long enough")?;
        checker.expect("eight characters make Connect available", |session| {
            button_is(session, CONFIRM, true)
        });
        key(&checker.session, "Return")?;
        checker.expect("Enter sends the answer and closes the dialog", |session| {
            Ok(sent(session, "network-agent: Respond")? && closed(session)?)
        });
        checker.expect("and the password is in no log", |session| {
            Ok(commands(session)?
                .iter()
                .all(|command| !command.contains("long enough")))
        });
    } else {
        println!("  skip wtype is not installed");
        checker.session.gniri_msg(&["debug", "close-dialog"])?;
    }

    if on_path("wlrctl") {
        const NETWORK: &str = ".quick-toggle-menu .popup-menu-section .popup-menu-item";
        let open_wifi_menu = |session: &Session| -> Result<()> {
            session.gniri_msg(&["debug", "open-menu", "quick-settings"])?;
            session
                .gniri_msg(&["debug", "open-submenu", "wifi"])
                .map(drop)
        };
        open_wifi_menu(&checker.session)?;
        checker.expect("(the Wi-Fi menu lists three networks)", |session| {
            count_on_stage(session, "popup-menu-badge").map(|locks| locks == 3)
        });
        click(&checker.session, &format!("{NETWORK}:1"))?;
        checker.expect(
            "a network that wants a password is joined from the menu",
            |session| sent(session, "network: ConnectWifi(\"cafe\")"),
        );
        checker.session.gniri_msg(&["debug", "close-menu"])?;
        open_wifi_menu(&checker.session)?;
        click(&checker.session, &format!("{NETWORK}:2"))?;
        checker.expect(
            "one that wants more is left to the settings application",
            |session| {
                Ok(
                    sent(session, "launch: [\"gnome-control-center\", \"wifi\"]")?
                        && !sent(session, "network: ConnectWifi(\"campus\")")?,
                )
            },
        );
        checker.session.gniri_msg(&["debug", "close-menu"])?;
    } else {
        println!("  skip wlrctl is not installed");
    }

    println!("Bluetooth pairing dialog");
    let ask = |session: &Session, arguments: &[&str]| -> Result<()> {
        let mut command = vec!["debug", "pairing"];
        command.extend(arguments);
        session.gniri_msg(&command).map(drop)
    };
    let title_is = |session: &Session, title: &str| -> Result<bool> {
        Ok(dialog(session, TITLE)?.is_some_and(|label| label["text"] == title))
    };
    let label_of = |session: &Session, selector: &str| -> Result<Option<String>> {
        Ok(dialog(session, selector)?.and_then(|button| texts(&button).into_iter().next()))
    };

    ask(
        &checker.session,
        &["confirm", "--device", "Example Phone", "--pin", "482193"],
    )?;
    checker.expect(
        "a number to compare is shown with the device's name",
        |session| {
            let Some(dialog) = dialog(session, ".modal-dialog")? else {
                return Ok(false);
            };
            let texts = texts(&dialog);
            Ok(title_is(session, "Confirm Bluetooth PIN")?
                && texts.iter().any(|text| text.ends_with("“Example Phone”."))
                && text_of(&dialog, ".pairing-dialog-pin").as_deref() == Some("482193"))
        },
    );
    if on_path("wlrctl") {
        click_on(&checker.session, "gniri-dialog", CONFIRM)?;
        checker.expect("Confirm says yes and closes the dialog", |session| {
            Ok(sent(session, "bluetooth-agent: Accept")? && closed(session)?)
        });
    } else {
        checker.session.gniri_msg(&["debug", "close-dialog"])?;
    }

    ask(&checker.session, &["pair", "--device", "Example Phone"])?;
    checker.expect(
        "a device that wants to pair is allowed or dismissed",
        |session| {
            Ok(title_is(session, "Bluetooth Pairing Request")?
                && label_of(session, CANCEL)?.as_deref() == Some("Dismiss")
                && label_of(session, CONFIRM)?.as_deref() == Some("Allow"))
        },
    );
    checker.session.gniri_msg(&["debug", "close-dialog"])?;
    checker.expect("(the dialog goes when the question is withdrawn)", closed);

    if on_path("wtype") {
        ask(&checker.session, &["enter-pin"])?;
        checker.expect("a PIN that is asked for has to be typed first", |session| {
            Ok(title_is(session, "Confirm Bluetooth PIN")? && button_is(session, CONFIRM, false)?)
        });
        key_until(&checker.session, "0", |session| {
            button_is(session, CONFIRM, true)
        })?;
        checker.expect("typing makes Confirm available", |session| {
            button_is(session, CONFIRM, true)
        });
        key(&checker.session, "Return")?;
        checker.expect("Enter sends what was typed", |session| {
            Ok(sent(session, "bluetooth-agent: Respond(\"0")? && closed(session)?)
        });

        ask(&checker.session, &["show-pin", "--keyboard"])?;
        checker.expect(
            "a PIN to type on a keyboard can only be given up on",
            |session| {
                let Some(dialog) = dialog(session, ".modal-dialog")? else {
                    return Ok(false);
                };
                Ok(title_is(session, "Pairing “Keyboard K380”")?
                    && texts(&dialog)
                        .iter()
                        .any(|text| text.ends_with("Then press “Return” on the keyboard."))
                    && count_on(session, "gniri-dialog", "", "modal-dialog-button")? == 1)
            },
        );
        key_until(&checker.session, "Escape", closed)?;
        checker.expect("Escape gives up", |session| {
            Ok(sent(session, "bluetooth-agent: Reject")? && closed(session)?)
        });

        // Of two surfaces that take the keyboard on the overlay layer niri
        // gives it to the older: the menu's, under a dialog that opened
        // over it, unless the menu lets go (docs/DECISIONS.md, "A dialog
        // over a menu").
        println!("Dialogs over a menu, and over each other");
        // The dialog surface with a `.class` in it, of those open.
        let dialog_of = |session: &Session, class: &str| -> Result<Option<Value>> {
            let mut dump = session.dump_tree()?;
            let surfaces = dump["surfaces"].as_array_mut();
            Ok(surfaces.and_then(|surfaces| {
                surfaces
                    .iter_mut()
                    .find(|surface| {
                        let mut holds = false;
                        tree::walk(&surface["tree"], &mut |node| {
                            holds |= tree::classes(node).contains(&class);
                        });
                        surface["namespace"] == "gniri-dialog" && holds
                    })
                    .map(Value::take)
            }))
        };
        let dialog_has_keyboard = |session: &Session, class: &str| -> Result<bool> {
            Ok(dialog_of(session, class)?.is_some_and(|surface| surface["keyboard"] == true))
        };
        checker
            .session
            .gniri_msg(&["debug", "open-menu", "quick-settings"])?;
        checker.expect(
            "(the quick settings menu has the keyboard)",
            menu_has_keyboard,
        );
        ask(&checker.session, &["enter-pin"])?;
        checker.expect(
            "a dialog that opens over a menu has the keyboard, and not the menu",
            |session| {
                Ok(dialog_has_keyboard(session, "prompt-dialog")?
                    && on_stage(session, ".quick-settings")?.is_some()
                    && !menu_has_keyboard(session)?)
            },
        );
        type_text(&checker.session, "1234")?;
        checker.expect("and what is typed goes to the dialog", |session| {
            Ok(dialog_of(session, "prompt-dialog")?
                .is_some_and(|dialog| texts(&dialog["tree"]).iter().any(|text| text == "1234")))
        });
        key(&checker.session, "Escape")?;
        checker.expect(
            "Escape closes the dialog, and the menu has the keyboard again, still open",
            |session| Ok(closed(session)? && menu_has_keyboard(session)?),
        );
        checker.session.gniri_msg(&["debug", "close-menu"])?;

        // The end-session dialog closes any menu as it opens, so this one
        // is over another dialog alone.
        ask(&checker.session, &["enter-pin"])?;
        checker.expect("(the PIN dialog has the keyboard)", |session| {
            dialog_has_keyboard(session, "prompt-dialog")
        });
        checker.session.gniri_msg(&["power-off"])?;
        checker.expect(
            "a dialog over another has the keyboard, and not the one under it",
            |session| {
                Ok(dialog_has_keyboard(session, "end-session-dialog")?
                    && !dialog_has_keyboard(session, "prompt-dialog")?)
            },
        );
        key(&checker.session, "Escape")?;
        checker.expect(
            "Escape closes the newer, and the older has the keyboard again",
            |session| {
                Ok(dialog_of(session, "end-session-dialog")?.is_none()
                    && dialog_has_keyboard(session, "prompt-dialog")?)
            },
        );
        key(&checker.session, "Escape")?;
        checker.expect("(and Escape closes that one too)", closed);
    } else {
        println!("  skip wtype is not installed");
    }

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}

/// The config file changing under a running shell: the file is the
/// check's own, and is written anew for each step. A fixture stands in for
/// the services, so what a backend was told is read from the command log.
fn config_reload() -> Result<(usize, usize)> {
    const SURFACE: &str = "gniri-overview";
    const CLOCK: &str = ".clock-display .clock";
    const PERCENTAGE: &str = "#panelRight .power-status GtkLabel";
    /// A pixel of the desktop with nothing of gniri's on it.
    const DESKTOP: (u32, u32) = (800, 600);
    const DARK_BAR: [u8; 3] = [53, 53, 55];
    /// The bar's light tint, folded as the dark one is: 75% of
    /// rgb(198,198,198) over the grey wallpaper.
    const LIGHT_BAR: [u8; 3] = [180, 180, 180];
    /// What every step's file starts with.
    const BASE: &str = r##"
        [idle]
        blank_after = 0
        [lock]
        automatic = false
        on_suspend = false
    "##;

    let logs = session::visual_dir()?.join("logs");
    let config = logs.join("check-config.toml");
    let write_all = |text: &str| -> Result<()> {
        // Written beside it and moved into place, as an editor saves.
        let partial = config.with_extension("partial");
        fs::write(&partial, text)?;
        fs::rename(&partial, &config).context("writing the check's config file")
    };
    // Each step's file is the base with that step's settings after it.
    let write = |settings: &str| write_all(&format!("{BASE}\n{settings}"));
    const START: &str = r##"
        [appearance]
        style = "dark"
        [wallpaper]
        color = "#808080"
        [clock]
        format = "12h"
        [panel]
        show_battery_percentage = true
        [dash]
        favorites = ["org.gnome.Nautilus", "org.gnome.Calculator"]
        icon_size = 64
    "##;
    write(START)?;

    let fixture = logs.join("check-config.fixture.toml");
    fs::write(
        &fixture,
        r#"
        time = "2026-11-14T08:28:00"
        power = { battery = { percentage = 91 } }
        idle = { available = true }

        [apps]
        installed = [
            { id = "org.gnome.Nautilus", name = "Files", icon = "org.gnome.Nautilus" },
            { id = "org.gnome.Calculator", name = "Calculator", icon = "org.gnome.Calculator" },
            { id = "org.gnome.TextEditor", name = "Text Editor", icon = "org.gnome.TextEditor" },
        ]
        "#,
    )?;
    let arguments = |fixture: Option<&Path>| -> Vec<String> {
        let mut arguments = vec!["--config".to_owned(), config.display().to_string()];
        if let Some(fixture) = fixture {
            arguments.extend(["--fixture".to_owned(), fixture.display().to_string()]);
        }
        arguments
    };
    let session = Session::start(&SessionOptions {
        name: "check-config".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: arguments(Some(&fixture)),
    })?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    let clock =
        |session: &Session| -> Result<Option<String>> { Ok(text_of(&panel(session)?, CLOCK)) };
    let desktop = |session: &Session| pixel(session, DESKTOP.0, DESKTOP.1);
    let tiles = |session: &Session| count_on(session, SURFACE, "#dash", "overview-tile");

    println!("config file: what shows");
    checker.expect("the shell starts with the file's settings", |session| {
        let panel = panel(session)?;
        Ok(
            clock(session)?.is_some_and(|text| text.ends_with("8:28 AM"))
                && text_of(&panel, PERCENTAGE).as_deref() == Some("91%")
                && near(desktop(session)?, [128, 128, 128]),
        )
    });
    write(&START.replace("12h", "24h").replace(
        "show_battery_percentage = true",
        "show_battery_percentage = false",
    ))?;
    checker.expect("the clock takes a changed format at once", |session| {
        Ok(clock(session)?.is_some_and(|text| text.ends_with("08:28")))
    });
    checker.expect("and the battery's number goes", |session| {
        Ok(tree::select(&panel(session)?, PERCENTAGE).is_err())
    });
    write(&START.replace("style = \"dark\"", "style = \"light\""))?;
    checker.expect("the light style is taken at once", |session| {
        Ok(near(pixel(session, BAR.0, BAR.1)?, LIGHT_BAR))
    });
    write(START)?;
    checker.expect("and the dark one again", |session| {
        Ok(near(pixel(session, BAR.0, BAR.1)?, DARK_BAR))
    });
    write(&START.replace("#808080", "#3584e4"))?;
    checker.expect("another wallpaper colour is drawn", |session| {
        Ok(near(desktop(session)?, [53, 132, 228]))
    });
    checker.expect("with the clock back as it was", |session| {
        Ok(clock(session)?.is_some_and(|text| text.ends_with("8:28 AM")))
    });

    write(&START.replace(
        "show_battery_percentage = true",
        "outputs = [\"some-other-output\"]",
    ))?;
    checker.expect(
        "an output taken off the panel's list loses its panel",
        |session| Ok(surface(session, "gniri-panel")?.is_none()),
    );
    checker.session.action(Action::OpenOverview {})?;
    std::thread::sleep(std::time::Duration::from_millis(300));
    checker.expect("and with it the dash", |session| {
        Ok(checker_overview_open(session)? && surface(session, SURFACE)?.is_none())
    });
    write(START)?;
    checker.expect("back on the list, it has both again", |session| {
        Ok(surface(session, "gniri-panel")?.is_some() && tiles(session)? == 2)
    });
    write(&START.replace(
        "\"org.gnome.Calculator\"]",
        "\"org.gnome.Calculator\", \"org.gnome.TextEditor\"]",
    ))?;
    checker.expect(
        "a third favourite joins the dash while it shows",
        |session| Ok(tiles(session)? == 3),
    );
    checker.session.action(Action::CloseOverview {})?;

    checker
        .session
        .gniri_msg(&["debug", "open-menu", "date-menu"])?;
    checker.expect("(the date menu offers world clocks)", |session| {
        Ok(on_stage(session, ".world-clocks-button")?.is_some())
    });
    write(&format!("{START}\n[date_menu]\nworld_clocks = false"))?;
    checker.expect("a menu closes when its settings change", |session| {
        Ok(surface(session, "gniri-stage")?.is_none())
    });
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "date-menu"])?;
    checker.expect("and opens as the new ones have it", |session| {
        Ok(on_stage(session, ".datemenu-displays-box")?.is_some()
            && on_stage(session, ".world-clocks-button")?.is_none())
    });
    checker.session.gniri_msg(&["debug", "close-menu"])?;

    println!("config file: what the backends are told");
    checker.expect("(no backend was told anything so far)", |session| {
        Ok(commands(session)?.iter().all(|command| {
            ["idle:", "session:", "night-light:", "search:"]
                .iter()
                .all(|backend| !command.starts_with(backend))
        }))
    });
    write_all(
        &format!("{BASE}\n{START}\n[night_light]\ntemperature = 3000\n[search]\nproviders = false")
            .replace("blank_after = 0", "blank_after = 600")
            .replace("on_suspend = false", "on_suspend = true"),
    )?;
    checker.expect("the idle timers are set anew", |session| {
        sent(
            session,
            "idle: SetTimers([(BlankLocked, 15s), (Dim, 480s), (Blank, 600s)])",
        )
    });
    checker.expect("locking before sleep is switched on", |session| {
        sent(session, "session: SetLockOnSuspend(true)")
    });
    checker.expect("night light gets its new colour", |session| {
        sent(session, "night-light: SetTemperature(3000)")
    });
    checker.expect("and the search providers are asked no more", |session| {
        sent(session, "search: Configure(Options { enabled: false")
    });

    if on_path("wtype") {
        println!("config file: what a search remembers");
        let finds = |session: &Session, names: &[&str]| -> Result<bool> {
            Ok(
                on_surface(session, "gniri-quick-search", ".quick-search-apps")?
                    .is_some_and(|row| texts(&row) == names),
            )
        };
        // "e" starts a word of the one, and is only inside the other's: no
        // use of that puts it first by itself.
        checker.session.gniri_msg(&["search"])?;
        checker.session.gniri_msg(&["debug", "quick-search", "e"])?;
        checker.expect("(a search finds two applications)", |session| {
            finds(session, &["Text Editor", "Files"])
        });
        key_until(&checker.session, "Right", |session| {
            Ok(
                on_surface(session, "gniri-quick-search", ".quick-search-app.selected")?
                    .is_some_and(|tile| texts(&tile) == ["Files"]),
            )
        })?;
        key(&checker.session, "Return")?;
        checker.expect("(the second is opened)", |session| {
            sent(session, "launch-app: \"org.gnome.Nautilus\"")
        });
        checker.session.gniri_msg(&["search"])?;
        checker.session.gniri_msg(&["debug", "quick-search", "e"])?;
        checker.expect("it is first the next time", |session| {
            finds(session, &["Files", "Text Editor"])
        });
        checker.session.gniri_msg(&["search"])?;
        write(&format!("{START}\n[search]\nlearn = false"))?;
        std::thread::sleep(std::time::Duration::from_millis(700));
        checker.session.gniri_msg(&["search"])?;
        checker.session.gniri_msg(&["debug", "quick-search", "e"])?;
        checker.expect("without search.learn it is not", |session| {
            finds(session, &["Text Editor", "Files"])
        });
        checker.session.gniri_msg(&["search"])?;
        write(START)?;
        std::thread::sleep(std::time::Duration::from_millis(700));
        checker.session.gniri_msg(&["search"])?;
        checker.session.gniri_msg(&["debug", "quick-search", "e"])?;
        checker.expect("nor once it is back: it was forgotten", |session| {
            finds(session, &["Text Editor", "Files"])
        });
        checker.session.gniri_msg(&["search"])?;
    }

    println!("config file: mistakes");
    let before = commands(&checker.session)?.len();
    write("[clock]\nformat = \"13h\"\n[dash]\nfavorites = []")?;
    std::thread::sleep(std::time::Duration::from_millis(700));
    checker.expect("a file with a mistake changes nothing", |session| {
        Ok(
            clock(session)?.is_some_and(|text| text.ends_with("8:28 AM"))
                && commands(session)?.len() == before,
        )
    });
    write(&START.replace("12h", "24h"))?;
    checker.expect("and the next good one is taken", |session| {
        Ok(clock(session)?.is_some_and(|text| text.ends_with("08:28")))
    });
    fs::remove_file(&config)?;
    checker.expect(
        "without the file the settings are the defaults",
        |session| {
            // No wallpaper of gniri's: niri's own backdrop shows.
            Ok(surface(session, "gniri-wallpaper")?.is_none()
                && tree::select(&panel(session)?, PERCENTAGE).is_err())
        },
    );
    write(START)?;
    checker.expect("and a file made later is found", |session| {
        Ok(surface(session, "gniri-wallpaper")?.is_some()
            && clock(session)?.is_some_and(|text| text.ends_with("8:28 AM")))
    });

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    let (mut passed, mut failed) = (passed, failed);

    // With real services, on the nested session's own bus: gniri is the
    // notification server there, and tells of a mistake as any program
    // would.
    write(START)?;
    let session = Session::start(&SessionOptions {
        name: "check-config-bus".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: arguments(None),
    })?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    // The server takes a moment to claim its name.
    std::thread::sleep(std::time::Duration::from_millis(500));
    write("[clock]\nformat24 = true")?;
    checker.expect("a mistake is told of in a notification", |session| {
        let Some(banner) = surface(session, "gniri-banner")? else {
            return Ok(false);
        };
        Ok(text_of(&banner["tree"], ".message-title").as_deref()
            == Some("gniri’s settings were not changed")
            && text_of(&banner["tree"], ".message-body")
                .is_some_and(|body| body.contains("format24")))
    });
    write(START)?;
    checker.expect("which goes when the file is right again", |session| {
        Ok(surface(session, "gniri-banner")?.is_none())
    });

    println!("config file: the default style");
    write(&START.replace("style = \"dark\"", ""))?;
    checker.expect("the shell is light while Dark Style is off", |session| {
        Ok(near(pixel(session, BAR.0, BAR.1)?, LIGHT_BAR))
    });
    let (width, height) = output_size(&checker.session)?;
    let mut pointer = crate::pointer::Pointer::connect(
        &checker.session.wayland_socket(),
        (width as u32, height as u32),
    )?;
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "quick-settings"])?;
    let dark_style = {
        let stage = surface(&checker.session, "gniri-stage")?.context("the menu is not open")?;
        (0..20)
            .map(|index| format!(".quick-toggle:{index}"))
            .find(|selector| {
                tree::select(&stage["tree"], selector).is_ok_and(|toggle| {
                    text_of(toggle, ".quick-toggle-title").as_deref() == Some("Dark Style")
                })
            })
            .context("the menu has no Dark Style toggle")?
    };
    click_with(&checker.session, &mut pointer, &dark_style)?;
    checker.expect("turning it on makes the shell dark", |session| {
        Ok(near(pixel(session, BAR.0, BAR.1)?, DARK_BAR))
    });
    click_with(&checker.session, &mut pointer, &dark_style)?;
    checker.expect("and turning it off, light again", |session| {
        Ok(near(pixel(session, BAR.0, BAR.1)?, LIGHT_BAR))
    });
    let Checker {
        session,
        passed: bus_passed,
        failed: bus_failed,
    } = checker;
    session.quit()?;
    passed += bus_passed;
    failed += bus_failed;
    let _ = fs::remove_file(&config);
    Ok((passed, failed))
}

/// Outputs going away and coming back, and one changing its scale.
///
/// The nested compositor has one output, which cannot be unplugged. So
/// `gniri msg debug unplug` has the shell behave as if every output had
/// gone: it takes the same way through the shell that a real unplugging
/// does from the moment GTK reports it. The change of scale is the
/// compositor's own.
fn outputs_coming_and_going() -> Result<(usize, usize)> {
    let session = fixture_session(
        "check-outputs",
        r#"
        time = "2026-11-14T08:28:00"
        power = { battery = { percentage = 91 } }
        session = { can_power_off = true }
        network = { primary = { kind = "wifi", strength = 70 }, wifi = { enabled = true } }
        "#,
    )?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    let mapped = |session: &Session| -> Result<Vec<String>> {
        let dump = session.dump_tree()?;
        let surfaces = dump["surfaces"]
            .as_array()
            .ok_or_else(|| anyhow!("the dump has no surfaces"))?;
        Ok(surfaces
            .iter()
            .filter_map(|surface| surface["namespace"].as_str().map(str::to_owned))
            .collect())
    };
    let unplug = |session: &Session| session.gniri_msg(&["debug", "unplug"]).map(drop);
    let plug = |session: &Session| session.gniri_msg(&["debug", "unplug", "--back"]).map(drop);
    let desktop = ["gniri-backdrop", "gniri-panel", "gniri-wallpaper"];

    println!("outputs: unplugged and back");
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "quick-settings"])?;
    checker.expect("(a menu is open)", |session| {
        Ok(surface(session, "gniri-stage")?.is_some())
    });
    unplug(&checker.session)?;
    checker.expect(
        "with no output left the shell shows nothing, and runs",
        |session| Ok(mapped(session)?.is_empty()),
    );
    checker.expect("and no menu is still taken to be open", |session| {
        Ok(session
            .gniri_msg(&["debug", "open-submenu", "wifi"])
            .is_err())
    });
    plug(&checker.session)?;
    checker.expect(
        "an output that comes back gets its panel and wallpaper",
        |session| Ok(mapped(session)? == desktop),
    );
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "quick-settings"])?;
    checker.expect("and menus open on it", |session| {
        Ok(on_stage(session, ".quick-settings")?.is_some())
    });
    checker.session.gniri_msg(&["debug", "close-menu"])?;

    println!("outputs: banners");
    let notify = |session: &Session, arguments: &[&str]| -> Result<()> {
        let mut command = vec!["debug", "notify", "--app", "Tester"];
        command.extend(arguments);
        session.gniri_msg(&command).map(drop)
    };
    let banner_title = |session: &Session| -> Result<Option<String>> {
        Ok(surface(session, "gniri-banner")?
            .and_then(|banner| text_of(&banner["tree"], ".message-title")))
    };
    // A critical one: it would stay up for good.
    notify(&checker.session, &["--urgency", "critical", "Stays up"])?;
    checker.expect("(a banner is up)", |session| {
        Ok(banner_title(session)?.as_deref() == Some("Stays up"))
    });
    unplug(&checker.session)?;
    notify(&checker.session, &["Sent to nobody"])?;
    std::thread::sleep(std::time::Duration::from_millis(300));
    plug(&checker.session)?;
    checker.expect("a banner that lost its output is over", |session| {
        Ok(mapped(session)? == desktop)
    });
    notify(&checker.session, &["After the return"])?;
    checker.expect("and the next notification gets one again", |session| {
        Ok(banner_title(session)?.as_deref() == Some("After the return"))
    });
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "date-menu"])?;
    checker.expect("all three are in the list", |session| {
        let Some(stage) = surface(session, "gniri-stage")? else {
            return Ok(false);
        };
        let texts = texts(&stage["tree"]);
        Ok(["Stays up", "Sent to nobody", "After the return"]
            .iter()
            .all(|title| texts.iter().any(|text| text == title)))
    });
    checker.session.gniri_msg(&["debug", "close-menu"])?;

    println!("outputs: dialogs");
    let dialog_title = |session: &Session| -> Result<Option<String>> {
        Ok(
            on_surface(session, "gniri-dialog", ".message-dialog-title")?
                .and_then(|title| title["text"].as_str().map(str::to_owned)),
        )
    };
    checker
        .session
        .gniri_msg(&["debug", "pairing", "pair", "--device", "Example Phone"])?;
    checker.expect("(a pairing question is asked)", |session| {
        Ok(dialog_title(session)?.as_deref() == Some("Bluetooth Pairing Request"))
    });
    unplug(&checker.session)?;
    checker.expect("(its dialog goes with the output)", |session| {
        Ok(mapped(session)?.is_empty())
    });
    plug(&checker.session)?;
    checker.expect("a question waits for an output to be asked on", |session| {
        Ok(dialog_title(session)?.as_deref() == Some("Bluetooth Pairing Request"))
    });
    checker.session.gniri_msg(&["debug", "close-dialog"])?;
    checker.session.gniri_msg(&["power-off"])?;
    checker.expect("(the power-off dialog counts down)", |session| {
        Ok(dialog_title(session)?.as_deref() == Some("Power Off"))
    });
    unplug(&checker.session)?;
    plug(&checker.session)?;
    checker.expect("powering off is not left counting down unseen", |session| {
        Ok(mapped(session)? == desktop && !sent(session, "session:")?)
    });

    println!("outputs: the overview");
    checker.session.action(Action::OpenOverview {})?;
    checker.expect("(the overview is dressed)", |session| {
        Ok(on_surface(session, "gniri-overview", "#dash")?.is_some())
    });
    unplug(&checker.session)?;
    plug(&checker.session)?;
    checker.expect(
        "an output that comes back into the overview is dressed too",
        |session| Ok(on_surface(session, "gniri-overview", "#dash")?.is_some()),
    );
    checker.session.action(Action::CloseOverview {})?;
    checker.expect("(and undressed with it)", |session| {
        Ok(surface(session, "gniri-overview")?.is_none())
    });

    println!("outputs: another scale");
    let geometry = |session: &Session, namespace: &str| -> Result<Option<(i64, i64, f64)>> {
        Ok(surface(session, namespace)?.and_then(|surface| {
            Some((
                surface["width"].as_i64()?,
                surface["height"].as_i64()?,
                surface["scale"].as_f64()?,
            ))
        }))
    };
    let set_scale = |session: &Session, scale: f64| -> Result<()> {
        session
            .request(niri_ipc::Request::Output {
                output: "winit".to_owned(),
                action: niri_ipc::OutputAction::Scale {
                    scale: niri_ipc::ScaleToSet::Specific(scale),
                },
            })
            .map(drop)
    };
    set_scale(&checker.session, 2.0)?;
    checker.expect(
        "the panel and the wallpaper follow the output's scale",
        |session| {
            Ok(geometry(session, "gniri-panel")? == Some((800, 32, 2.0))
                && geometry(session, "gniri-wallpaper")? == Some((800, 500, 2.0)))
        },
    );
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "quick-settings"])?;
    checker.expect("and a menu fits the smaller screen", |session| {
        let Some(menu) = on_stage(session, ".quick-settings")? else {
            return Ok(false);
        };
        let [x, y, width, height] = tree::rect(&menu, "box")?;
        Ok(x >= 0.0 && y >= 32.0 && x + width <= 800.0 && y + height <= 500.0)
    });
    checker.session.gniri_msg(&["debug", "close-menu"])?;
    set_scale(&checker.session, 1.25)?;
    checker.expect("(and back)", |session| {
        Ok(geometry(session, "gniri-panel")? == Some((1280, 32, 1.25)))
    });

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}

/// Whether niri's overview is open.
fn checker_overview_open(session: &Session) -> Result<bool> {
    session.overview_is_open()
}

/// The overview's surface, with the `search` scene's fixture for
/// services: its applications, and two search providers that answer any
/// search with what the scene gives them. What a click or a key asked for
/// is read back from the command log; nothing is started.
fn overview() -> Result<(usize, usize)> {
    const SURFACE: &str = "gniri-overview";
    const ENTRY: &str = ".search-entry GtkText";

    let on = |session: &Session, selector: &str| on_surface(session, SURFACE, selector);
    let is_open = |session: &Session| Ok(surface(session, SURFACE)?.is_some());
    let is_closed = |session: &Session| {
        Ok(surface(session, SURFACE)?.is_none() && !session.overview_is_open()?)
    };
    let entry_text = |session: &Session| -> Result<Option<String>> {
        Ok(on(session, ENTRY)?.and_then(|entry| entry["text"].as_str().map(str::to_owned)))
    };
    // The text of the label in the first node that carries `class` and is
    // selected.
    let selected = |session: &Session| -> Result<Option<String>> {
        Ok(on(session, ".selected")?.and_then(|node| texts(&node).into_iter().next()))
    };
    // Types into the overview. The surface gets the keyboard a moment
    // after it is mapped, and what is typed before then goes nowhere: the
    // entry is emptied and the text typed again until it has all of it.
    let type_search = |session: &Session, text: &str| -> Result<()> {
        for _ in 0..4 {
            session.gniri_msg(&["debug", "sync"])?;
            type_text(session, text)?;
            let arrived = wait_until_within(
                "the text to arrive",
                std::time::Duration::from_millis(700),
                || Ok(entry_text(session)?.as_deref() == Some(text)),
            );
            if arrived.is_ok() {
                return Ok(());
            }
            session.gniri_msg(&["debug", "search", ""])?;
        }
        bail!("the overview never took {text:?} from the keyboard")
    };

    let fixture = Scene::load("search")?.write_fixture("check-overview", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-overview".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
    })?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };

    println!("overview: dash");
    checker.expect("nothing of the overview shows on the desktop", |session| {
        Ok(surface(session, SURFACE)?.is_none())
    });
    checker.session.action(Action::OpenOverview {})?;
    checker.expect("niri's overview brings the entry and the dash", |session| {
        Ok(on(session, ".search-entry")?.is_some() && on(session, "#dash")?.is_some())
    });
    checker.expect(
        "the dash has the six favourites and the apps button",
        |session| {
            Ok(count_on(session, SURFACE, "#dash", "overview-tile")? == 6
                && count_on(session, SURFACE, "#dash", "show-apps")? == 1)
        },
    );
    checker.expect("with nothing running: no dot, no separator", |session| {
        Ok(
            count_on(session, SURFACE, "#dash", "app-grid-running-dot")? == 0
                && count_on(session, SURFACE, "#dash", "dash-separator")? == 0,
        )
    });
    checker
        .session
        .spawn_app_window(WINDOW, Some("org.gnome.Settings"))?;
    checker.expect(
        "an application that starts joins it after a separator, with a dot",
        |session| {
            Ok(count_on(session, SURFACE, "#dash", "overview-tile")? == 7
                && count_on(session, SURFACE, "#dash", "dash-separator")? == 1
                && count_on(session, SURFACE, "#dash", "app-grid-running-dot")? == 1)
        },
    );
    checker
        .session
        .spawn_app_window(WINDOW, Some("org.gnome.Nautilus"))?;
    checker.expect("a favourite that starts only gets its dot", |session| {
        Ok(count_on(session, SURFACE, "#dash", "overview-tile")? == 7
            && count_on(session, SURFACE, "#dash", "app-grid-running-dot")? == 2)
    });

    println!("overview: search");
    if on_path("wtype") {
        // A window that was just opened has the focus; the overview is
        // opened afresh for the keyboard to be the entry's.
        checker.session.action(Action::CloseOverview {})?;
        checker.expect("(the overview is closed)", is_closed);
        checker.session.action(Action::OpenOverview {})?;
        checker.expect("(and open again)", is_open);
        type_search(&checker.session, "calc")?;
        checker.expect("typing fills the search entry", |session| {
            Ok(entry_text(session)?.as_deref() == Some("calc"))
        });
        checker.expect("and finds the applications by name", |session| {
            let Some(results) = on(session, ".grid-search-results")? else {
                return Ok(false);
            };
            Ok(texts(&results) == ["Calculator", "KiCad PCB Calculator"])
        });
        checker.expect("the providers are asked for the same", |session| {
            sent(session, "search: Search([\"calc\"])")
        });
        checker.expect("and what they found is listed under them", |session| {
            let Some(results) = on(session, "#searchResults")? else {
                return Ok(false);
            };
            let texts = texts(&results);
            Ok([
                "Characters",
                "Pocket Calculator",
                "Software",
                "15 more",
                "Uno Calculator",
            ]
            .iter()
            .all(|wanted| texts.iter().any(|text| text == wanted)))
        });
        checker.expect("the first result is the one Enter would take", |session| {
            Ok(selected(session)?.as_deref() == Some("Calculator"))
        });
        key(&checker.session, "Right")?;
        checker.expect(
            "Right at the end of the text goes to the second application",
            |session| Ok(selected(session)?.as_deref() == Some("KiCad PCB Calculator")),
        );
        key(&checker.session, "Left")?;
        checker.expect("and Left back to the first", |session| {
            Ok(selected(session)?.as_deref() == Some("Calculator"))
        });
        key(&checker.session, "Left")?;
        key(&checker.session, "Right")?;
        checker.session.gniri_msg(&["debug", "sync"])?;
        checker.expect(
            "Left from there is the text's, and so is Right within it",
            |session| Ok(selected(session)?.as_deref() == Some("Calculator")),
        );
        key(&checker.session, "Right")?;
        checker.expect("until it is at the end again", |session| {
            Ok(selected(session)?.as_deref() == Some("KiCad PCB Calculator"))
        });
        let numbers = |session: &Session| -> Result<usize> {
            count_on(session, SURFACE, "#searchResults", "search-number")
        };
        let session = &checker.session;
        let mut held = false;
        holding_ctrl(session, || {
            held = wait_until_within(
                "the numbers",
                std::time::Duration::from_millis(1500),
                || Ok(numbers(session)? == 2),
            )
            .is_ok();
            // A picture of them, once they have faded in.
            std::thread::sleep(std::time::Duration::from_millis(400));
            session.screenshot(&session::visual_dir()?.join("search-numbers.png"))
        })?;
        checker.expect("Ctrl shows the applications' numbers", |_| Ok(held));
        checker.expect("and they go as it is let go", |session| {
            Ok(numbers(session)? == 0)
        });
        key(&checker.session, "Down")?;
        checker.expect("Down goes to the first provider's result", |session| {
            Ok(selected(session)?.as_deref() == Some("Pocket Calculator"))
        });
        key(&checker.session, "Return")?;
        checker.expect("Enter there opens it in its application", |session| {
            sent(
                session,
                "search: Activate { provider: \"org.gnome.Characters\", \
                 result: \"pocket-calculator\", terms: [\"calc\"] }",
            )
        });
        checker.expect("and closes the overview", is_closed);

        checker.session.action(Action::OpenOverview {})?;
        checker.expect("(the overview is open)", is_open);
        checker.expect("a new overview has forgotten the search", |session| {
            Ok(entry_text(session)?.as_deref() == Some("")
                && on(session, "#searchResults")?.is_none())
        });
        type_search(&checker.session, "calc")?;
        checker.expect("(the search is back)", |session| {
            Ok(selected(session)?.as_deref() == Some("Calculator"))
        });
        key(&checker.session, "Return")?;
        checker.expect("Enter on an application starts it", |session| {
            sent(session, "launch-app: \"org.gnome.Calculator\"")
        });
        checker.expect("and closes the overview", is_closed);

        checker.session.action(Action::OpenOverview {})?;
        checker.expect("(the overview is open)", is_open);
        type_search(&checker.session, "calcu")?;
        checker.expect("(the search is back)", |session| {
            Ok(selected(session)?.as_deref() == Some("Calculator"))
        });
        key_with(&checker.session, "ctrl", "2")?;
        checker.expect("Ctrl+2 starts the second application", |session| {
            sent(session, "launch-app: \"org.example.PcbCalculator\"")
        });
        checker.expect("and closes the overview", is_closed);

        checker.session.action(Action::OpenOverview {})?;
        checker.expect("(the overview is open)", is_open);
        type_search(&checker.session, "calcu")?;
        checker.expect("which is the first the next time", |session| {
            Ok(selected(session)?.as_deref() == Some("KiCad PCB Calculator"))
        });
        key(&checker.session, "Escape")?;
        type_search(&checker.session, "pocket")?;
        checker.expect("(a search with only a provider's results)", |session| {
            Ok(selected(session)?.as_deref() == Some("Pocket Calculator"))
        });
        key(&checker.session, "Escape")?;
        checker.expect(
            "Escape ends the search and stays in the overview",
            |session| {
                Ok(entry_text(session)?.as_deref() == Some("")
                    && on(session, "#searchResults")?.is_none()
                    && session.overview_is_open()?)
            },
        );
        checker.session.gniri_msg(&["debug", "show-apps"])?;
        checker.expect("(the app grid shows)", |session| {
            Ok(on(session, ".icon-grid")?.is_some())
        });
        key(&checker.session, "Escape")?;
        checker.expect("Escape leaves the app grid for the windows", |session| {
            Ok(on(session, ".icon-grid")?.is_none() && session.overview_is_open()?)
        });
        key(&checker.session, "Escape")?;
        checker.expect("and then closes the overview", is_closed);
    } else {
        println!("  skip wtype is not installed");
    }

    println!("overview: pointer");
    if on_path("wlrctl") {
        // Away from niri's hot corner, which the pointer may be resting in.
        pointer_to(&checker.session, 400, 300)?;
        checker.session.action(Action::CloseOverview {})?;
        checker.expect("(the overview is closed)", is_closed);
        checker.session.action(Action::OpenOverview {})?;
        checker.expect("(the overview is open)", is_open);

        click_on(&checker.session, SURFACE, ".show-apps")?;
        checker.expect("the dash's last button shows the app grid", |session| {
            Ok(on(session, ".icon-grid")?.is_some()
                && on(session, ".show-apps")?.is_some_and(|button| has_state(&button, "checked")))
        });
        checker.expect(
            "Settings runs and is no favourite: in the grid with a dot",
            |session| {
                Ok(count_on(
                    session,
                    SURFACE,
                    ".icon-grid #Settings",
                    "app-grid-running-dot",
                )? == 1)
            },
        );
        click_on(&checker.session, SURFACE, ".icon-grid #Settings")?;
        checker.expect("a click on it goes to its window", |session| {
            Ok(
                session.focused_app()?.as_deref() == Some("org.gnome.Settings")
                    && sent(session, "niri: FocusWindow")?,
            )
        });
        checker.expect("and closes the overview", is_closed);

        checker.session.action(Action::OpenOverview {})?;
        checker.expect("(the overview is open)", is_open);
        click_on(&checker.session, SURFACE, "#dash #Files")?;
        checker.expect(
            "a click on a running favourite goes to its window",
            |session| Ok(session.focused_app()?.as_deref() == Some("org.gnome.Nautilus")),
        );
        checker.expect("and closes the overview", is_closed);

        checker.session.action(Action::OpenOverview {})?;
        checker.expect("(the overview is open)", is_open);
        click_on(&checker.session, SURFACE, "#dash #Calendar")?;
        checker.expect("a click on one that does not run starts it", |session| {
            sent(session, "launch-app: \"org.gnome.Calendar\"")
        });
        checker.expect("and closes the overview", is_closed);

        // The name of a dash item shows over it once the pointer has
        // rested there.
        checker.session.action(Action::OpenOverview {})?;
        checker.expect("(the overview is open)", is_open);
        let hover = |session: &Session, selector: &str| -> Result<()> {
            session.gniri_msg(&["debug", "sync"])?;
            let found = surface(session, SURFACE)?.ok_or_else(|| anyhow!("no overview"))?;
            let (left, top) = surface_origin(session, &found)?;
            let [x, y, width, height] = tree::rect(tree::select(&found["tree"], selector)?, "box")?;
            hover_at(
                session,
                (left + x + width / 2.0).round() as i32,
                (top + y + height / 2.0).round() as i32,
                "the item",
                || Ok(on(session, selector)?.is_some_and(|item| has_state(&item, "hover"))),
            )
        };
        let label = |session: &Session| -> Result<Option<String>> {
            Ok(on(session, ".dash-label")?
                .and_then(|label| label["text"].as_str().map(str::to_owned)))
        };
        hover(&checker.session, "#dash #Calendar")?;
        checker.expect("resting on a dash item shows its name", |session| {
            Ok(label(session)?.as_deref() == Some("Calendar"))
        });
        checker.expect(
            "over the middle of the item, a little above the dash",
            |session| {
                let (Some(label), Some(item), Some(dash)) = (
                    on(session, ".dash-label")?,
                    on(session, "#dash #Calendar")?,
                    on(session, "#dash")?,
                ) else {
                    return Ok(false);
                };
                let (label, item, dash) = (
                    tree::rect(&label, "box")?,
                    tree::rect(&item, "box")?,
                    tree::rect(&dash, "box")?,
                );
                let centre = |rect: [f64; 4]| rect[0] + rect[2] / 2.0;
                Ok((centre(label) - centre(item)).abs() <= 1.0
                    && dash[1] - (label[1] + label[3]) == 8.0)
            },
        );
        hover(&checker.session, "#dash #Files")?;
        checker.expect("the next item's name follows the pointer", |session| {
            Ok(label(session)?.as_deref() == Some("Files"))
        });
        let (width, height) = output_size(&checker.session)?;
        pointer_to(&checker.session, width / 2, height / 2)?;
        checker.expect("and goes when the pointer leaves the dash", |session| {
            Ok(label(session)?.is_none())
        });

        // Between the entry and the dash the surface lets the pointer
        // through to niri, whose overview is underneath.
        checker.session.action(Action::OpenOverview {})?;
        checker.expect("(the overview is open)", is_open);
        pointer(&checker.session, &["click", "left"])?;
        checker.expect(
            "a click on a window in niri's overview reaches niri, which closes it",
            is_closed,
        );
    } else {
        println!("  skip wlrctl is not installed");
    }

    println!("overview: gniri msg apps");
    checker.session.action(Action::CloseOverview {})?;
    checker.expect("(the overview is closed)", is_closed);
    checker.session.gniri_msg(&["apps"])?;
    checker.expect("opens the overview on the app grid", |session| {
        Ok(session.overview_is_open()? && on(session, ".icon-grid")?.is_some())
    });
    checker.session.gniri_msg(&["apps"])?;
    checker.expect("and closes it again", is_closed);

    let Checker {
        session,
        mut passed,
        mut failed,
    } = checker;
    session.quit()?;

    // The pages of the app grid, with the `app-grid` scene's applications:
    // more than one page of them.
    let fixture = Scene::load("app-grid")?.write_fixture("check-grid", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-grid".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
    })?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    let current_page = |session: &Session| -> Result<Option<usize>> {
        let Some(indicators) = on(session, ".page-indicators")? else {
            return Ok(None);
        };
        Ok(tree::children(&indicators)
            .iter()
            .position(|indicator| tree::classes(indicator).contains(&"current")))
    };
    let first_icon = |session: &Session| -> Result<Option<String>> {
        Ok(on(session, ".icon-grid .overview-tile")?
            .and_then(|tile| texts(&tile).into_iter().next()))
    };

    println!("overview: app grid");
    checker.session.gniri_msg(&["apps"])?;
    checker.expect("the grid shows a page of 24 icons", |session| {
        Ok(count_on(session, SURFACE, ".icon-grid", "overview-tile")? == 24)
    });
    checker.expect("of two, the first", |session| {
        Ok(count_on(session, SURFACE, "", "page-indicator")? == 2
            && current_page(session)? == Some(0))
    });
    checker.expect("in name order", |session| {
        Ok(first_icon(session)?.as_deref() == Some("Boxes"))
    });
    checker.expect("with an arrow to the next page only", |session| {
        Ok(count_on(session, SURFACE, "", "page-navigation-arrow")? == 1)
    });
    if on_path("wlrctl") {
        pointer_to(&checker.session, 400, 300)?;
        click_on(&checker.session, SURFACE, ".page-navigation-arrow")?;
        checker.expect("the arrow turns the page", |session| {
            Ok(
                current_page(session)? == Some(1)
                    && first_icon(session)?.as_deref() == Some("Tour"),
            )
        });
        checker.expect("to the last, which has an arrow back only", |session| {
            Ok(
                count_on(session, SURFACE, "", "page-navigation-arrow")? == 1
                    && count_on(session, SURFACE, ".icon-grid", "overview-tile")? == 6,
            )
        });
        // Over the icons, where the grid has the pointer.
        let (width, height) = output_size(&checker.session)?;
        pointer_to(&checker.session, width / 2, height / 2)?;
        pointer(&checker.session, &["scroll", "-15", "0"])?;
        checker.expect("scrolling up turns it back", |session| {
            Ok(current_page(session)? == Some(0))
        });
        click_on(&checker.session, SURFACE, ".page-indicator:1")?;
        checker.expect("a click on a page's dot goes to that page", |session| {
            Ok(current_page(session)? == Some(1))
        });
    } else {
        println!("  skip wlrctl is not installed");
        checker.session.gniri_msg(&["debug", "page", "1"])?;
    }
    if on_path("wtype") {
        key_until(&checker.session, "Page_Up", |session| {
            Ok(current_page(session)? == Some(0))
        })?;
        checker.expect("Page Up goes back a page", |session| {
            Ok(current_page(session)? == Some(0))
        });
        key(&checker.session, "Down")?;
        checker.expect("an arrow key picks the first icon", |session| {
            Ok(selected(session)?.as_deref() == Some("Boxes"))
        });
        key(&checker.session, "Left")?;
        key(&checker.session, "Down")?;
        key(&checker.session, "Right")?;
        checker.expect("and arrows move through the grid", |session| {
            // Second row, second column.
            Ok(selected(session)?.as_deref() == Some("Help"))
        });
        key(&checker.session, "Return")?;
        checker.expect("Enter starts what is picked", |session| {
            sent(session, "launch-app: \"org.example.Help\"")
        });
        checker.expect("and closes the overview", is_closed);

        // This scene has no search providers: only applications are found.
        checker.session.action(Action::OpenOverview {})?;
        checker.expect("(the overview is open)", is_open);
        type_search(&checker.session, "zzz")?;
        checker.expect("a search that finds nothing says so", |session| {
            Ok(on(session, ".search-statustext")?
                .is_some_and(|label| label["text"] == "No results"))
        });
    } else {
        println!("  skip wtype is not installed");
    }

    passed += checker.passed;
    failed += checker.failed;
    checker.session.quit()?;

    println!("overview: a long search");
    if on_path("wtype") {
        let fixture = Scene::load("search-long")?.write_fixture("check-overview-long", None)?;
        let session = Session::start(&SessionOptions {
            name: "check-overview-long".to_owned(),
            niri_config: None,
            renderer: "vulkan".to_owned(),
            gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
        })?;
        let mut checker = Checker {
            session,
            passed: 0,
            failed: 0,
        };
        checker.session.action(Action::OpenOverview {})?;
        checker.expect("(the overview is open)", is_open);
        type_search(&checker.session, "calc")?;
        checker.expect("(the search is there)", |session| {
            Ok(selected(session)?.as_deref() == Some("Calculator"))
        });
        for _ in 0..20 {
            if selected(&checker.session)?.as_deref() == Some("calculator-notes.md") {
                break;
            }
            key(&checker.session, "Down")?;
            checker.session.gniri_msg(&["debug", "sync"])?;
        }
        checker.expect(
            "Down scrolls a result below the others into sight, clear of the fade",
            |session| {
                let (Some(scroll), Some(content), Some(chosen)) = (
                    on(session, ".search-display")?,
                    on(session, "#searchResultsContent")?,
                    on(session, "#searchResults .selected")?,
                ) else {
                    return Ok(false);
                };
                Ok(
                    texts(&chosen).first().map(String::as_str) == Some("calculator-notes.md")
                        && out_of_fade(&scroll, &content, &chosen)?,
                )
            },
        );
        checker.session.gniri_msg(&["debug", "sync"])?;
        checker
            .session
            .screenshot(&session::visual_dir()?.join("search-scrolled.png"))?;
        passed += checker.passed;
        failed += checker.failed;
        checker.session.quit()?;
    } else {
        println!("  skip wtype is not installed");
    }

    // The real thing: no fixture, so the applications are the ones
    // installed here and the surface comes and goes with its animations.
    println!("overview: installed applications");
    let session = Session::start(&SessionOptions {
        name: "check-apps".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(None, Some(WALLPAPER)),
    })?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    checker.session.gniri_msg(&["apps"])?;
    checker.expect("the app grid lists what is installed", |session| {
        Ok(count_on(session, SURFACE, ".icon-grid", "overview-tile")? > 0)
    });
    checker.expect("the dash and the entry have slid into place", |session| {
        let (Some(controls), Some(entry), Some(dash)) = (
            on(session, ".controls-manager")?,
            on(session, ".search-entry")?,
            on(session, "#dash")?,
        ) else {
            return Ok(false);
        };
        let [_, _, _, height] = tree::rect(&controls, "box")?;
        let [_, entry_top, _, _] = tree::rect(&entry, "box")?;
        let [_, dash_top, _, dash_height] = tree::rect(&dash, "box")?;
        Ok(entry_top >= 0.0 && dash_top + dash_height <= height)
    });
    checker.session.action(Action::CloseOverview {})?;
    checker.expect("and the surface goes once they have slid away", |session| {
        Ok(surface(session, SURFACE)?.is_none())
    });

    passed += checker.passed;
    failed += checker.failed;
    checker.session.quit()?;
    Ok((passed, failed))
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

/// Stops gniri while `during` runs, as a busy machine does: what happened
/// meanwhile reaches it all at once.
fn while_stopped(session: &Session, during: impl FnOnce() -> Result<()>) -> Result<()> {
    let signal = |name: &str| -> Result<()> {
        let status = Command::new("kill")
            .args([name, &session.gniri_pid().to_string()])
            .status()
            .context("running kill")?;
        if !status.success() {
            bail!("gniri could not be signalled");
        }
        Ok(())
    };
    signal("-STOP")?;
    let done = during();
    signal("-CONT")?;
    done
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

/// The quick search (`gniri msg search`): what it finds and in what
/// order, the keys that move through it, what Enter does, its filters
/// and menus, and what closes it. Under the `quick-search` scene's
/// fixture, whose providers answer every search alike.
fn quick_search() -> Result<(usize, usize)> {
    const SURFACE: &str = "gniri-quick-search";
    const ENTRY: &str = ".quick-search-entry GtkText";
    if !on_path("wtype") {
        println!("quick-search: skipped, wtype is not installed");
        return Ok((0, 0));
    }

    let on = |session: &Session, selector: &str| on_surface(session, SURFACE, selector);
    let is_open = |session: &Session| Ok(surface(session, SURFACE)?.is_some());
    let is_closed = |session: &Session| Ok(surface(session, SURFACE)?.is_none());
    let entry_text = |session: &Session| -> Result<Option<String>> {
        Ok(on(session, ENTRY)?.and_then(|entry| entry["text"].as_str().map(str::to_owned)))
    };
    // What is said under the button `selector` picks.
    let tip_under = |session: &Session, selector: &str| -> Result<Option<String>> {
        let (Some(button), Some(tip)) = (on(session, selector)?, surface(session, TOOLTIP)?) else {
            return Ok(None);
        };
        let number = |value: &Value| value.as_f64().unwrap_or_default();
        let [x, y, width, height] = tree::rect(&button, "box")?;
        let (left, top) = (number(&tip["margins"][0]), number(&tip["margins"][1]));
        let centred = (left + number(&tip["width"]) / 2.0 - x - width / 2.0).abs() <= 1.0;
        let under = (top - y - height - 6.0).abs() <= 1.0;
        let open = tree::select(&tip["tree"], ".gniri-tooltip.open").is_ok();
        Ok((centred && under && open).then(|| texts(&tip["tree"]).concat()))
    };
    let no_tip = |session: &Session| Ok(surface(session, TOOLTIP)?.is_none());
    let has_keyboard = |session: &Session, namespace: &str| -> Result<bool> {
        Ok(surface(session, namespace)?.is_some_and(|found| found["keyboard"] == true))
    };
    // What the keys are on: the texts of the result that is marked.
    let selected = |session: &Session| -> Result<Vec<String>> {
        Ok(on(session, ".quick-search-results .selected")?
            .map(|node| texts(&node))
            .unwrap_or_default())
    };
    // The texts of every node with `class` on the card, in order.
    let all = |session: &Session, class: &str| -> Result<Vec<String>> {
        let Some(found) = surface(session, SURFACE)? else {
            return Ok(Vec::new());
        };
        let mut found_texts = Vec::new();
        tree::walk(&found["tree"], &mut |node| {
            if tree::classes(node).contains(&class) {
                found_texts.extend(texts(node));
            }
        });
        Ok(found_texts)
    };
    let clear_of_fade = |session: &Session| -> Result<bool> {
        let (Some(scroll), Some(results), Some(chosen)) = (
            on(session, ".quick-search-scroll")?,
            on(session, ".quick-search-results")?,
            on(session, ".quick-search-results .selected")?,
        ) else {
            return Ok(false);
        };
        out_of_fade(&scroll, &results, &chosen)
    };
    let titles = |session: &Session| all(session, "quick-search-section-title");
    let filter = |session: &Session| -> Result<Option<String>> {
        Ok(on(session, ".quick-search-filter.selected")?
            .and_then(|node| texts(&node).into_iter().next()))
    };
    // Opens it, and types `text` once it has the keyboard: what is typed
    // before then goes elsewhere, so it is emptied and typed again until
    // it has all of it.
    let open_with = |session: &Session, text: &str| -> Result<()> {
        if surface(session, SURFACE)?.is_none() {
            session.gniri_msg(&["search"])?;
        }
        for _ in 0..4 {
            session.gniri_msg(&["debug", "sync"])?;
            type_text(session, text)?;
            let arrived = wait_until_within(
                "the text to arrive",
                std::time::Duration::from_millis(700),
                || Ok(entry_text(session)?.as_deref() == Some(text)),
            );
            if arrived.is_ok() {
                return Ok(());
            }
            session.gniri_msg(&["debug", "quick-search", ""])?;
        }
        bail!("the quick search never took {text:?} from the keyboard")
    };

    let fixture = Scene::load("quick-search")?.write_fixture("check-quick-search", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-quick-search".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
    })?;
    // Pictures of its menus, to look at.
    let shots = session::visual_dir()?.join("quick-search");
    fs::create_dir_all(&shots)?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    checker
        .session
        .spawn_app_window(WINDOW, Some("org.gnome.TextEditor"))?;
    checker
        .session
        .spawn_app_window(WINDOW, Some("org.gnome.Settings"))?;

    println!("quick-search: finding");
    checker.session.gniri_msg(&["search"])?;
    checker.expect("gniri msg search opens it", is_open);
    checker.expect(
        "with nothing typed it shows the applications used last, the most lately first",
        |session| Ok(all(session, "quick-search-app")? == ["Files", "Settings", "Text Editor"]),
    );
    open_with(&checker.session, "set")?;
    checker.expect(
        "typing finds an application, a window, and what the providers have",
        |session| Ok(titles(session)? == ["Windows", "Settings", "Files"]),
    );
    checker.expect(
        "each section that found something has a filter",
        |session| {
            Ok(all(session, "quick-search-filter")? == ["Apps", "Windows", "Settings", "Files"])
        },
    );
    checker.expect("the providers are asked what was typed", |session| {
        sent(session, "search: Search([\"set\"])")
    });
    checker.expect("the first result is the one Enter would take", |session| {
        Ok(selected(session)? == ["Settings"])
    });

    println!("quick-search: keys");
    key(&checker.session, "Down")?;
    checker.expect("Down goes under the applications", |session| {
        Ok(selected(session)?.first().map(String::as_str) == Some("gniri debug window"))
    });
    key_with(&checker.session, "ctrl", "Down")?;
    checker.expect("Ctrl+Down goes to the next section's header", |session| {
        Ok(selected(session)? == ["Settings"]
            && on(session, ".quick-search-section-header.selected")?.is_some())
    });
    key_with(&checker.session, "ctrl", "Down")?;
    checker.expect("and on to the one after", |session| {
        Ok(selected(session)? == ["Files", "Show All"])
    });
    checker.expect(
        "and scrolls it clear of the fade at the results' edge",
        clear_of_fade,
    );
    checker.session.gniri_msg(&["debug", "sync"])?;
    checker.session.screenshot(&shots.join("scrolled.png"))?;
    key(&checker.session, "Return")?;
    checker.expect(
        "Enter on Show All shows the section alone, with its filter chosen",
        |session| {
            Ok(titles(session)? == ["Files"]
                && filter(session)?.as_deref() == Some("Files")
                && all(session, "quick-search-show-all")? == ["Hide All"])
        },
    );
    checker.expect("and asks its provider for everything it has", |session| {
        Ok(
            sent(session, "search: Expand(Some(\"org.gnome.Nautilus\"))")?
                && count_on(session, SURFACE, "", "quick-search-row")? == 8,
        )
    });
    key(&checker.session, "Escape")?;
    checker.expect("Escape lets go of the filter first", |session| {
        Ok(filter(session)?.is_none()
            && titles(session)? == ["Windows", "Settings", "Files"]
            && sent(session, "search: Expand(None)")?)
    });
    key(&checker.session, "Tab")?;
    checker.expect("Tab chooses the first filter", |session| {
        Ok(filter(session)?.as_deref() == Some("Apps"))
    });
    key(&checker.session, "Tab")?;
    checker.expect("and then the next", |session| {
        Ok(filter(session)?.as_deref() == Some("Windows") && titles(session)? == ["Windows"])
    });
    key_with(&checker.session, "shift", "Tab")?;
    key_with(&checker.session, "shift", "Tab")?;
    checker.expect("Shift+Tab goes back to every section", |session| {
        Ok(filter(session)?.is_none())
    });
    key(&checker.session, "Escape")?;
    checker.expect("Escape then empties the entry", |session| {
        Ok(entry_text(session)?.as_deref() == Some("") && is_open(session)?)
    });
    key(&checker.session, "Escape")?;
    checker.expect("and then closes the quick search", is_closed);

    println!("quick-search: Enter");
    open_with(&checker.session, "set")?;
    key(&checker.session, "Return")?;
    checker.expect(
        "Enter on a running application shows its window",
        |session| sent(session, "niri: FocusWindow("),
    );
    checker.expect("and closes the quick search", is_closed);
    // The scene's providers find something whatever is typed.
    open_with(&checker.session, "zzz")?;
    checker.expect("the last row searches the web", |session| {
        Ok(all(session, "quick-search-web")? == ["Search the web for “zzz”"])
    });
    for _ in 0..20 {
        if on(&checker.session, ".quick-search-web.selected")?.is_some() {
            break;
        }
        key(&checker.session, "Down")?;
        checker.session.gniri_msg(&["debug", "sync"])?;
    }
    key(&checker.session, "Return")?;
    checker.expect("Enter there opens the browser on the search", |session| {
        sent(
            session,
            "launch: [\"xdg-open\", \"https://www.google.com/search?q=zzz\"]",
        )
    });
    checker.expect("(closed)", is_closed);

    println!("quick-search: paths");
    let files = shots.join("a folder");
    fs::create_dir_all(&files)?;
    fs::write(files.join("notes.txt"), "")?;
    let files = files.display().to_string();
    let uri = format!("file://{}", files.replace(' ', "%20"));
    let type_path = |session: &Session, path: &str| -> Result<()> {
        session.gniri_msg(&["debug", "quick-search", path])?;
        wait_until_within(
            "the quick search to have the keyboard",
            std::time::Duration::from_secs(5),
            || has_keyboard(session, SURFACE),
        )
    };
    type_path(&checker.session, &format!("'{files}/'\n"))?;
    checker.expect(
        "a path that was copied with its quotes finds its folder, first of the files",
        |session| {
            Ok(
                selected(session)?.first().map(String::as_str) == Some("a folder")
                    && titles(session)? == ["Files", "Settings"],
            )
        },
    );
    checker.session.screenshot(&shots.join("path.png"))?;
    key(&checker.session, "Return")?;
    checker.expect("Enter opens it", |session| {
        sent(session, &format!("launch: [\"gio\", \"open\", \"{uri}\"]"))
    });
    checker.expect("and closes the quick search", is_closed);
    type_path(&checker.session, &format!("{uri}/notes.txt"))?;
    checker.expect("so does the address of a file", |session| {
        Ok(selected(session)?.first().map(String::as_str) == Some("notes.txt"))
    });
    key_with(&checker.session, "ctrl", "Return")?;
    let shown_in_files = |session: &Session, uri: &str| -> Result<bool> {
        let shown = format!("FileManager1.ShowItems\", \"['{uri}']\"");
        Ok(commands(session)?
            .iter()
            .any(|command| command.contains(&shown)))
    };
    checker.expect("Ctrl+Enter shows it in Files", |session| {
        shown_in_files(session, &format!("{uri}/notes.txt"))
    });
    checker.expect("(closed)", is_closed);
    type_path(&checker.session, &files)?;
    checker.expect("(the folder is found)", |session| {
        Ok(selected(session)?.first().map(String::as_str) == Some("a folder"))
    });
    key(&checker.session, "Down")?;
    checker.expect("(on what Files found)", |session| {
        Ok(selected(session)? == ["settings.toml", "~/Projects/shell"])
    });
    key_with(&checker.session, "ctrl", "Return")?;
    checker.expect("as it does what Files itself found", |session| {
        Ok(shown_in_files(session, "file:///home/user/settings.toml")?
            && !sent(session, "search: Activate")?)
    });
    checker.expect("(closed)", is_closed);
    type_path(&checker.session, &format!("{files}/old/notes.txt"))?;
    checker.expect(
        "what is not there leads to the nearest folder, and says so",
        |session| {
            Ok(selected(session)? == ["a folder", "“old/notes.txt” was not found in this folder"])
        },
    );
    checker
        .session
        .screenshot(&shots.join("path-missing.png"))?;
    type_path(&checker.session, "a folder/notes.txt")?;
    checker.expect("a path from nowhere in particular is a search", |session| {
        Ok(titles(session)? == ["Settings", "Files"]
            && selected(session)?.first().map(String::as_str) == Some("Bluetooth"))
    });
    key(&checker.session, "Escape")?;
    key(&checker.session, "Escape")?;
    checker.expect("(closed)", is_closed);

    println!("quick-search: the applications");
    checker.session.gniri_msg(&["search"])?;
    checker.expect("(open)", is_open);
    key_until(&checker.session, "Right", |session| {
        Ok(selected(session)? == ["Settings"])
    })?;
    checker.expect(
        "with nothing typed Right goes to the second of them",
        |session| Ok(selected(session)? == ["Settings"]),
    );
    open_with(&checker.session, "s")?;
    checker.expect("(a search finds three)", |session| {
        Ok(
            all(session, "quick-search-app")? == ["Settings", "Software", "Files"]
                && selected(session)? == ["Settings"],
        )
    });
    key(&checker.session, "Right")?;
    checker.expect("Right at the end of the text does too", |session| {
        Ok(selected(session)? == ["Software"])
    });
    key(&checker.session, "Home")?;
    checker.expect(
        "Home goes back to the first, and into the text",
        |session| Ok(selected(session)? == ["Settings"]),
    );
    key(&checker.session, "Right")?;
    checker.session.gniri_msg(&["debug", "sync"])?;
    checker.expect("where Right moves the cursor", |session| {
        Ok(selected(session)? == ["Settings"])
    });
    key(&checker.session, "Right")?;
    checker.expect("until it is at the end again", |session| {
        Ok(selected(session)? == ["Software"])
    });
    key(&checker.session, "Left")?;
    key(&checker.session, "Left")?;
    type_text(&checker.session, "x")?;
    checker.expect(
        "Left goes back to the first, and from there into the text",
        |session| Ok(entry_text(session)?.as_deref() == Some("xs")),
    );
    key(&checker.session, "BackSpace")?;
    key(&checker.session, "End")?;
    checker.expect("(the three are back)", |session| {
        Ok(all(session, "quick-search-app")? == ["Settings", "Software", "Files"])
    });
    key_with(&checker.session, "shift", "Left")?;
    key(&checker.session, "Right")?;
    checker.session.gniri_msg(&["debug", "sync"])?;
    checker.expect(
        "Shift+Left selects text, which Right then only lets go of",
        |session| Ok(selected(session)? == ["Settings"]),
    );
    let numbers = |session: &Session| all(session, "search-number");
    let session = &checker.session;
    let mut held = false;
    holding_ctrl(session, || {
        held = wait_until_within(
            "the numbers",
            std::time::Duration::from_millis(1500),
            || Ok(numbers(session)? == ["1", "2", "3"]),
        )
        .is_ok();
        // Once they have faded in.
        std::thread::sleep(std::time::Duration::from_millis(400));
        session.screenshot(&shots.join("numbers.png"))
    })?;
    checker.expect("Ctrl shows their numbers", |_| Ok(held));
    checker.expect("and they go as it is let go", |session| {
        Ok(numbers(session)?.is_empty())
    });
    key_with(&checker.session, "ctrl", "4")?;
    checker.session.gniri_msg(&["debug", "sync"])?;
    checker.expect("a number that none of them has does nothing", |session| {
        Ok(is_open(session)? && entry_text(session)?.as_deref() == Some("s"))
    });
    // The worst match of them: no use puts it before the others by itself.
    key_with(&checker.session, "ctrl", "3")?;
    checker.expect("Ctrl+3 opens the third", |session| {
        sent(session, "launch-app: \"org.gnome.Nautilus\"")
    });
    checker.expect("and closes the quick search", is_closed);
    open_with(&checker.session, "s")?;
    checker.expect("which is the first the next time", |session| {
        Ok(
            all(session, "quick-search-app")? == ["Files", "Settings", "Software"]
                && selected(session)? == ["Files"],
        )
    });
    key(&checker.session, "Escape")?;
    key(&checker.session, "Escape")?;
    checker.expect("(closed)", is_closed);

    println!("quick-search: keys that come all at once");
    checker.session.gniri_msg(&["search"])?;
    checker.expect("(open, on what was used last)", |session| {
        Ok(has_keyboard(session, SURFACE)? && selected(session)? == ["Files"])
    });
    while_stopped(&checker.session, || {
        let status = checker
            .session
            .client_command("wtype")
            .args(["c", "-k", "Return"])
            .status()
            .context("running wtype")?;
        if !status.success() {
            bail!("wtype failed");
        }
        Ok(())
    })?;
    checker.expect("(closed)", is_closed);
    checker.expect("Enter opens what was typed just before it", |session| {
        sent(session, "launch-app: \"org.gnome.Calculator\"")
    });

    println!("quick-search: menus");
    open_with(&checker.session, "set")?;
    key_with(&checker.session, "ctrl", "Down")?;
    key_with(&checker.session, "ctrl", "Down")?;
    checker.expect("(on the Settings header)", |session| {
        Ok(selected(session)? == ["Settings"])
    });
    key(&checker.session, "Return")?;
    checker.expect(
        "Enter on a header that cannot show more opens its menu",
        |session| {
            Ok(on_stage(session, ".quick-search-menu")?
                .is_some_and(|menu| texts(&menu) == ["Search in Settings", "Hide Search Category"]))
        },
    );
    checker.expect(
        "which has the keyboard, the quick search letting go",
        |session| Ok(has_keyboard(session, "gniri-stage")? && !has_keyboard(session, SURFACE)?),
    );
    checker
        .session
        .screenshot(&shots.join("section-menu.png"))?;
    key(&checker.session, "Down")?;
    key(&checker.session, "Return")?;
    checker.expect("Hide Search Category takes the section away", |session| {
        Ok(titles(session)? == ["Windows", "Files"]
            && on_stage(session, ".quick-search-menu")?.is_none())
    });
    checker.expect("and its provider is no longer asked", |session| {
        sent(
            session,
            "search: Configure(Options { enabled: true, disabled: [\"org.gnome.Settings\"] })",
        )
    });
    checker.expect("the quick search has the keyboard again", |session| {
        has_keyboard(session, SURFACE)
    });
    type_text(&checker.session, "u")?;
    checker.expect("and what is typed goes to the entry", |session| {
        Ok(entry_text(session)?.as_deref() == Some("setu"))
    });
    key(&checker.session, "BackSpace")?;
    if on_path("wlrctl") {
        for (button, does) in [
            (".quick-search-section-menu", "More options"),
            (".quick-search-clear", "Clear"),
            (".quick-search-help", "Search help"),
        ] {
            hover_on(&checker.session, SURFACE, button)?;
            checker.expect(&format!("resting on {button} says {does:?}"), |session| {
                Ok(tip_under(session, button)?.as_deref() == Some(does))
            });
        }
        checker.session.gniri_msg(&["debug", "sync"])?;
        checker
            .session
            .screenshot(&shots.join("tooltip-help.png"))?;
        click_on(&checker.session, SURFACE, ".quick-search-help")?;
        checker.expect("a click takes that away", no_tip);
        checker.expect(
            "the help lists the keys and the hidden categories",
            |session| {
                Ok(
                    on_stage(session, ".quick-search-help-menu")?.is_some_and(|menu| {
                        let texts = texts(&menu);
                        ["Keyboard Controls", "Hidden Categories", "Settings", "Show"]
                            .iter()
                            .all(|wanted| texts.iter().any(|text| text == wanted))
                    }),
                )
            },
        );
        checker.session.screenshot(&shots.join("help.png"))?;
        click(&checker.session, ".quick-search-show-category")?;
        checker.expect("Show puts the category back", |session| {
            Ok(titles(session)? == ["Windows", "Settings", "Files"])
        });
        key(&checker.session, "Escape")?;
        checker.expect("Escape closes the help, and not the search", |session| {
            Ok(on_stage(session, ".quick-search-help-menu")?.is_none()
                && entry_text(session)?.as_deref() == Some("set"))
        });
        // Beside the card, on the left of the output.
        let (_, height) = output_size(&checker.session)?;
        pointer_to(&checker.session, 20, height / 2)?;
        pointer(&checker.session, &["click", "left"])?;
        checker.expect("a click beside the card closes it", is_closed);
    } else {
        println!("  (the pointer's checks are skipped: wlrctl is not installed)");
        key(&checker.session, "Escape")?;
        key(&checker.session, "Escape")?;
    }

    // A dialog over it takes the keyboard from it (docs/DECISIONS.md, "A
    // dialog over a menu"), as one over a menu does.
    println!("quick-search: a dialog");
    checker.expect("(closed)", is_closed);
    open_with(&checker.session, "dia")?;
    checker
        .session
        .gniri_msg(&["debug", "pairing", "enter-pin"])?;
    checker.expect("a dialog that opens over it has the keyboard", |session| {
        Ok(has_keyboard(session, "gniri-dialog")? && !has_keyboard(session, SURFACE)?)
    });
    key(&checker.session, "Escape")?;
    checker.expect(
        "Escape closes the dialog, and the quick search has the keyboard again",
        |session| {
            Ok(surface(session, "gniri-dialog")?.is_none() && has_keyboard(session, SURFACE)?)
        },
    );
    type_text(&checker.session, "l")?;
    checker.expect("and what is typed goes to its entry", |session| {
        Ok(entry_text(session)?.as_deref() == Some("dial"))
    });
    checker.session.gniri_msg(&["search"])?;
    checker.expect("(closed)", is_closed);
    checker
        .session
        .gniri_msg(&["debug", "pairing", "enter-pin"])?;
    checker.expect("(a dialog is open)", |session| {
        Ok(surface(session, "gniri-dialog")?.is_some())
    });
    let refused = checker.session.gniri_msg(&["search"]).is_err();
    checker.expect(
        "it does not open under a dialog, which would keep the keyboard",
        move |session| Ok(refused && is_closed(session)?),
    );
    let dialog_closed = |session: &Session| Ok(surface(session, "gniri-dialog")?.is_none());
    key_until(&checker.session, "Escape", dialog_closed)?;
    checker.expect("(the dialog is closed)", dialog_closed);

    println!("quick-search: the overview and the lock");
    checker.expect("(closed)", is_closed);
    checker.session.action(Action::OpenOverview {})?;
    checker.expect("(the overview is open)", |session| {
        session.overview_is_open()
    });
    checker.session.gniri_msg(&["debug", "search", "s"])?;
    checker.expect(
        "what was opened from the quick search is first there too",
        |session| {
            Ok(
                on_surface(session, "gniri-overview", ".grid-search-results")?
                    .is_some_and(|row| texts(&row) == ["Files", "Settings", "Software"]),
            )
        },
    );
    checker.session.gniri_msg(&["debug", "search", "calc"])?;
    checker.session.gniri_msg(&["search"])?;
    checker.expect(
        "opened from the overview, it takes what was typed there",
        |session| {
            Ok(entry_text(session)?.as_deref() == Some("calc") && !session.overview_is_open()?)
        },
    );
    checker.session.action(Action::OpenOverview {})?;
    checker.expect("opening the overview closes it", is_closed);
    checker.session.action(Action::CloseOverview {})?;
    open_with(&checker.session, "lock")?;
    checker.expect("the system's actions are found by their words", |session| {
        Ok(selected(session)? == ["Lock Screen"])
    });
    key(&checker.session, "Return")?;
    checker.expect("Enter on one does it", |session| {
        sent(session, "session: Lock")
    });
    checker.session.gniri_msg(&["debug", "locked", "--off"])?;
    checker.session.gniri_msg(&["search"])?;
    checker.expect("(open)", is_open);
    checker.session.gniri_msg(&["debug", "locked"])?;
    checker.expect("locking the screen closes it", is_closed);

    checker.session.quit()?;

    println!("quick-search: a calculation");
    let fixture = Scene::load("quick-search-calculation")?
        .write_fixture("check-quick-search-calculation", None)?;
    checker.session = Session::start(&SessionOptions {
        name: "check-quick-search-calculation".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
    })?;
    if on_path("wlrctl") {
        type_path(&checker.session, "(708-32)/4")?;
        hover_on(&checker.session, SURFACE, ".quick-search-card-button")?;
        checker.expect("resting on its button says what it does", |session| {
            Ok(tip_under(session, ".quick-search-card-button")?.as_deref()
                == Some("Open in Calculator"))
        });
        checker.session.gniri_msg(&["debug", "sync"])?;
        checker.session.screenshot(&shots.join("tooltip.png"))?;
        checker
            .session
            .gniri_msg(&["debug", "quick-search", "(708-32)/8"])?;
        hover_on(&checker.session, SURFACE, ".quick-search-expression")?;
        checker.expect("and leaving it takes that away", no_tip);
        type_path(&checker.session, "(708-32)/4")?;
        click_on(&checker.session, SURFACE, ".quick-search-card-button")?;
        checker.expect("its button opens Calculator on it", |session| {
            Ok(sent(session, "search: LaunchSearch")? && !sent(session, "search: Activate")?)
        });
        checker.expect("(closed)", is_closed);
        type_path(&checker.session, "(708-32)/4")?;
        click_on(&checker.session, SURFACE, ".quick-search-expression")?;
        checker.expect("and the rest of the card copies the answer", |session| {
            sent(session, "search: Activate")
        });
    }

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}

/// Applications installed, changed and removed while the quick search is
/// open and the overview has not been.
fn installing() -> Result<(usize, usize)> {
    const SEARCH: &str = "gniri-quick-search";
    const OVERVIEW: &str = "gniri-overview";
    const ICON: &str = "gniri-check-quokka";

    println!("installing");
    let config = session::visual_dir()?.join("logs/check-installing.toml");
    fs::write(
        &config,
        r#"
        [idle]
        blank_after = 0
        [lock]
        automatic = false
        on_suspend = false
        [search]
        providers = false
        [dash]
        favorites = ["quokka-one"]
        "#,
    )?;
    let session = Session::start(&SessionOptions {
        name: "check-installing".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: vec!["--config".to_owned(), config.display().to_string()],
    })?;
    let data = session.data_dir();
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    // Written beside it and moved into place, as a package manager does.
    let put = |path: &Path, contents: &str| -> Result<()> {
        fs::create_dir_all(path.parent().context("a file is in a directory")?)?;
        let partial = path.with_extension("partial");
        fs::write(&partial, contents)?;
        fs::rename(&partial, path).context("putting a file into place")
    };
    let entry = |id: &str| data.join(format!("applications/{id}.desktop"));
    let install = |id: &str, name: &str| {
        put(
            &entry(id),
            &format!("[Desktop Entry]\nType=Application\nName={name}\nExec=true\nIcon={ICON}\n"),
        )
    };
    let finds = |session: &Session, name: &str| -> Result<bool> {
        Ok(on_surface(session, SEARCH, ".quick-search-results")?
            .is_some_and(|results| texts(&results).iter().any(|text| text == name)))
    };

    checker.session.gniri_msg(&["search"])?;
    checker
        .session
        .gniri_msg(&["debug", "quick-search", "quokka"])?;
    checker.expect(
        "an application is not found before it is there",
        |session| Ok(surface(session, SEARCH)?.is_some() && !finds(session, "Quokka One")?),
    );
    install("quokka-one", "Quokka One")?;
    checker.expect("installed, it shows up in the open search", |session| {
        finds(session, "Quokka One")
    });
    install("quokka-two", "Quokka Two")?;
    checker.expect("so does the next", |session| finds(session, "Quokka Two"));
    install("quokka-two", "Quokka Three")?;
    checker.expect("a changed entry shows as it is now", |session| {
        Ok(finds(session, "Quokka Three")? && !finds(session, "Quokka Two")?)
    });
    fs::remove_file(entry("quokka-two"))?;
    checker.expect("and a removed one goes", |session| {
        Ok(finds(session, "Quokka One")? && !finds(session, "Quokka Three")?)
    });

    let dash_icon = |session: &Session| -> Result<Option<String>> {
        let Some(dash) = on_surface(session, OVERVIEW, "#dash")? else {
            return Ok(None);
        };
        let mut icon = None;
        tree::walk(&dash, &mut |node| {
            if node["name"] == "Quokka One" {
                tree::walk(node, &mut |node| {
                    icon = icon
                        .take()
                        .or_else(|| node["icon"].as_str().map(str::to_owned));
                });
            }
        });
        Ok(icon)
    };
    checker.session.action(Action::OpenOverview {})?;
    checker.expect(
        "a favorite is in the dash, with the icon of those without one",
        |session| Ok(dash_icon(session)?.as_deref() == Some("application-x-executable")),
    );
    put(
        &data.join(format!("icons/hicolor/scalable/apps/{ICON}.svg")),
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect width="64" height="64" fill="#f0f"/></svg>"##,
    )?;
    // What `update-desktop-database` writes at the end of an installation.
    put(&data.join("applications/mimeinfo.cache"), "[MIME Cache]\n")?;
    checker.expect("and with its own once that is installed", |session| {
        Ok(dash_icon(session)?.as_deref() == Some(ICON))
    });

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}

/// The applications' indicators in the bar, with the `tray` scene's: what
/// shows where, what a click of each button asks of an application, and
/// the menus, the overflow's among them. What the shell asked is read back
/// from the command log; no application is behind the indicators.
fn tray() -> Result<(usize, usize)> {
    const MENU: &str = ".tray-menu";
    /// `-arrow-rise`: how far a menu is from the bar.
    const RISE: f64 = 6.0;
    const CHAT: &str = ":1.40/StatusNotifierItem";
    const BATTERY: &str = ":1.41/org/ayatana/NotificationItem/indicator_solaar";
    const VPN: &str = ":1.44/StatusNotifierItem";
    const PRINTER: &str = ":1.45/StatusNotifierItem";

    let fixture = Scene::load("tray")?.write_fixture("check-tray", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-tray".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
    })?;
    let (width, height) = output_size(&session)?;
    let mut pointer =
        crate::pointer::Pointer::connect(&session.wayland_socket(), (width as u32, height as u32))?;
    let shots = session::visual_dir()?.join("tray");
    fs::create_dir_all(&shots)?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };

    // The bar's buttons of the tray, by the name each has in the dump:
    // its application's, or "more" for the overflow's.
    let buttons = |session: &Session| -> Result<Vec<(String, Value)>> {
        let panel = panel(session)?;
        let mut found = Vec::new();
        tree::walk(&panel, &mut |node| {
            let classes = tree::classes(node);
            if classes.contains(&"tray-button") {
                found.push((
                    node["name"].as_str().unwrap_or_default().to_owned(),
                    node.clone(),
                ));
            } else if classes.contains(&"tray-overflow") {
                found.push(("more".to_owned(), node.clone()));
            }
        });
        Ok(found)
    };
    let button = |session: &Session, name: &str| -> Result<Value> {
        buttons(session)?
            .into_iter()
            .find(|(other, _)| other == name)
            .map(|(_, node)| node)
            .ok_or_else(|| anyhow!("the bar has no indicator {name:?}"))
    };
    let spot = |session: &Session, name: &str| -> Result<(f64, f64)> {
        session.gniri_msg(&["debug", "sync"])?;
        let [x, y, width, height] = tree::rect(&button(session, name)?, "box")?;
        Ok((x + width / 2.0, y + height / 2.0))
    };
    // What the open menu says, top to bottom; nothing while none is open.
    let menu = |session: &Session| -> Result<Vec<String>> {
        Ok(on_stage(session, MENU)?
            .map(|menu| texts(&menu))
            .unwrap_or_default())
    };
    // The entry called `label` of the open menu.
    let entry = |session: &Session, label: &str| -> Result<Value> {
        let menu = on_stage(session, MENU)?.ok_or_else(|| anyhow!("no menu is open"))?;
        let mut found = None;
        tree::walk(&menu, &mut |node| {
            if found.is_none()
                && tree::classes(node).contains(&"popup-menu-item")
                && texts(node) == [label]
            {
                found = Some(node.clone());
            }
        });
        found.ok_or_else(|| anyhow!("the menu has no {label:?}"))
    };
    let sent_now = |session: &Session, wanted: &str| -> Result<bool> { sent(session, wanted) };
    let count = |session: &Session, wanted: &str| -> Result<usize> {
        Ok(commands(session)?
            .iter()
            .filter(|command| command.starts_with(wanted))
            .count())
    };
    // Clicks with `button` on the indicator `name` until a menu shows (or,
    // with `menu` false, once): a click on a surface only just laid out
    // can miss.
    let press = |pointer: &mut crate::pointer::Pointer,
                 session: &Session,
                 name: &str,
                 how: &str|
     -> Result<()> {
        session.gniri_msg(&["debug", "sync"])?;
        let at = spot(session, name)?;
        match how {
            "right" => pointer.right_click(at),
            "middle" => pointer.middle_click(at),
            _ => pointer.click(at),
        }
    };
    let open = |pointer: &mut crate::pointer::Pointer,
                session: &Session,
                name: &str,
                how: &str|
     -> Result<()> {
        for _ in 0..3 {
            press(pointer, session, name, how)?;
            let shown = wait_until_within(
                "the menu to show",
                std::time::Duration::from_secs(1),
                || Ok(on_stage(session, MENU)?.is_some()),
            );
            if shown.is_ok() {
                session.gniri_msg(&["debug", "sync"])?;
                return Ok(());
            }
        }
        bail!("a {how} click on {name:?} opened no menu")
    };
    // Clicks the entry called `label` of the open menu, once it has the
    // pointer: until the compositor has the stage under the pointer a
    // click goes to what is behind.
    let choose =
        |pointer: &mut crate::pointer::Pointer, session: &Session, label: &str| -> Result<()> {
            session.gniri_msg(&["debug", "sync"])?;
            let [x, y, width, height] = tree::rect(&entry(session, label)?, "box")?;
            let spot = (x + width / 2.0, y + height / 2.0);
            wait_until_within(
                "the pointer to reach the entry",
                std::time::Duration::from_secs(3),
                || {
                    pointer.move_to((spot.0 + 1.0, spot.1))?;
                    pointer.move_to(spot)?;
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    Ok(has_state(&entry(session, label)?, "hover"))
                },
            )?;
            pointer.click(spot)
        };
    let away = (f64::from(width) / 2.0, f64::from(height) / 2.0);

    println!("tray: the bar");
    checker.expect(
        "four indicators show, in the scene's order, and the overflow's button",
        |session| {
            let names: Vec<String> = buttons(session)?
                .into_iter()
                .map(|(name, _)| name)
                .collect();
            Ok(names
                == [
                    "org.example.Chat",
                    "solaar",
                    "org.example.Sync",
                    "org.example.Weather",
                    "more",
                ])
        },
    );
    checker.expect(
        "each is drawn with its icon's symbolic form, where the theme has one",
        |session| {
            let icon = |name: &str| -> Result<String> {
                let mut icon = String::new();
                tree::walk(&button(session, name)?, &mut |node| {
                    if icon.is_empty()
                        && let Some(name) = node["icon"].as_str()
                    {
                        icon = name.to_owned();
                    }
                });
                Ok(icon)
            };
            Ok(icon("org.example.Chat")? == "mail-unread-symbolic"
                && icon("solaar")? == "battery-good-symbolic"
                && icon("org.example.Sync")? == "emblem-synchronizing"
                && icon("more")? == "view-more-horizontal-symbolic")
        },
    );
    checker.expect("one has its label beside its icon", |session| {
        Ok(texts(&button(session, "org.example.Weather")?) == ["8°"])
    });
    checker.expect(
        "they are left of the system status, the overflow's last",
        |session| {
            let panel = panel(session)?;
            let status = tree::rect(tree::select(&panel, ".panel-status-indicators-box")?, "box")?;
            let [x, _, width, _] = tree::rect(&button(session, "more")?, "box")?;
            Ok(x + width <= status[0])
        },
    );
    checker.session.screenshot(&shots.join("bar.png"))?;

    println!("tray: clicks");
    press(&mut pointer, &checker.session, "org.example.Chat", "left")?;
    checker.expect(
        "a click on an indicator that can be activated activates it",
        |session| sent_now(session, &format!("tray: Activate {{ key: {CHAT:?}")),
    );
    checker.expect("and opens no menu", |session| {
        std::thread::sleep(std::time::Duration::from_millis(200));
        Ok(on_stage(session, MENU)?.is_none())
    });
    press(&mut pointer, &checker.session, "org.example.Chat", "middle")?;
    checker.expect("a middle click is its secondary activation", |session| {
        sent_now(
            session,
            &format!("tray: SecondaryActivate {{ key: {CHAT:?}"),
        )
    });

    open(&mut pointer, &checker.session, "org.example.Chat", "right")?;
    checker.expect("a right click opens its menu", |session| {
        Ok(menu(session)?
            == [
                "Show Chat",
                "Do Not Disturb",
                "Mute Sounds",
                "Status",
                "Settings",
                "Quit",
            ])
    });
    checker.expect("and tells the application", |session| {
        sent_now(
            session,
            &format!("tray: MenuOpened {{ key: {CHAT:?}, id: 0 }}"),
        )
    });
    checker.expect("under its button, the rise away, and centred", |session| {
        let menu = on_stage(session, MENU)?.ok_or_else(|| anyhow!("no menu is open"))?;
        let [x, y, width, _] = tree::rect(&menu, "box")?;
        let [button_x, button_y, button_width, button_height] =
            tree::rect(&button(session, "org.example.Chat")?, "box")?;
        Ok((y - (button_y + button_height + RISE)).abs() < 1.0
            && (x + width / 2.0 - (button_x + button_width / 2.0)).abs() <= 1.0)
    });
    checker.expect("its button looks pressed meanwhile", |session| {
        Ok(has_state(&button(session, "org.example.Chat")?, "checked"))
    });
    checker.expect("a checked entry has a check mark", |session| {
        let mut icons = Vec::new();
        tree::walk(&entry(session, "Do Not Disturb")?, &mut |node| {
            icons.extend(node["icon"].as_str().map(str::to_owned));
        });
        Ok(icons == ["ornament-check-symbolic"])
    });
    checker.expect(
        "a submenu's entry keeps the room for an ornament, lined up with the others",
        |session| {
            let start = |label: &str| -> Result<f64> {
                let mut found = None;
                tree::walk(&entry(session, label)?, &mut |node| {
                    if found.is_none() && node["text"].as_str() == Some(label) {
                        found = Some(node.clone());
                    }
                });
                let label = found.ok_or_else(|| anyhow!("{label:?} has no label"))?;
                Ok(tree::rect(&label, "box")?[0])
            };
            Ok((start("Status")? - start("Show Chat")?).abs() < 0.5)
        },
    );

    choose(&mut pointer, &checker.session, "Status")?;
    checker.expect("a submenu unfolds under its entry", |session| {
        Ok(menu(session)?
            == [
                "Show Chat",
                "Do Not Disturb",
                "Mute Sounds",
                "Status",
                "Online",
                "Away",
                "Invisible",
                "Settings",
                "Quit",
            ])
    });
    checker.expect("and the application hears it opened", |session| {
        sent_now(
            session,
            &format!("tray: MenuOpened {{ key: {CHAT:?}, id: 5 }}"),
        )
    });
    checker.expect("an entry it cannot choose looks so", |session| {
        Ok(has_state(&entry(session, "Invisible")?, "insensitive"))
    });
    checker.session.screenshot(&shots.join("menu.png"))?;
    choose(&mut pointer, &checker.session, "Status")?;
    checker.expect("a second click folds it", |session| {
        Ok(!menu(session)?.contains(&"Online".to_owned())
            && sent_now(
                session,
                &format!("tray: MenuClosed {{ key: {CHAT:?}, id: 5 }}"),
            )?)
    });
    choose(&mut pointer, &checker.session, "Status")?;
    choose(&mut pointer, &checker.session, "Away")?;
    checker.expect("choosing an entry tells the application", |session| {
        sent_now(session, &format!("tray: Click {{ key: {CHAT:?}, id: 7"))
    });
    checker.expect(
        "and closes the menu, which the application hears",
        |session| {
            Ok(on_stage(session, MENU)?.is_none()
                && count(
                    session,
                    &format!("tray: MenuClosed {{ key: {CHAT:?}, id: 0 }}"),
                )? == 1
                && !has_state(&button(session, "org.example.Chat")?, "checked"))
        },
    );

    open(&mut pointer, &checker.session, "solaar", "left")?;
    checker.expect(
        "a click on one that cannot be activated opens its menu",
        |session| {
            Ok(
                menu(session)? == ["MX Master 3: 80%", "About Solaar", "Quit Solaar"]
                    && !sent_now(session, &format!("tray: Activate {{ key: {BATTERY:?}"))?,
            )
        },
    );
    press(&mut pointer, &checker.session, "solaar", "left")?;
    checker.expect("a second click closes it", |session| {
        Ok(on_stage(session, MENU)?.is_none())
    });
    open(&mut pointer, &checker.session, "solaar", "left")?;
    open(&mut pointer, &checker.session, "org.example.Sync", "right")?;
    checker.expect("another indicator's menu takes its place", |session| {
        Ok(menu(session)? == ["Up to date", "Pause Syncing"])
    });
    pointer.click(away)?;
    checker.expect("a click beside the menu closes it", |session| {
        Ok(on_stage(session, MENU)?.is_none())
    });

    println!("tray: the overflow");
    open(&mut pointer, &checker.session, "more", "left")?;
    checker.expect(
        "the overflow's menu has a row for each indicator the bar has no room for",
        |session| Ok(menu(session)? == ["VPN", "Printer"]),
    );
    checker.expect("its button looks pressed meanwhile", |session| {
        Ok(has_state(&button(session, "more")?, "checked"))
    });
    choose(&mut pointer, &checker.session, "VPN")?;
    checker.expect("a row unfolds the indicator's menu", |session| {
        Ok(
            menu(session)? == ["VPN", "Connected to Office", "Disconnect", "Printer"]
                && sent_now(
                    session,
                    &format!("tray: MenuOpened {{ key: {VPN:?}, id: 0 }}"),
                )?,
        )
    });
    checker.session.screenshot(&shots.join("overflow.png"))?;
    choose(&mut pointer, &checker.session, "Printer")?;
    checker.expect(
        "one with no menu is activated, and the menu closes",
        |session| {
            Ok(
                sent_now(session, &format!("tray: Activate {{ key: {PRINTER:?}"))?
                    && on_stage(session, MENU)?.is_none()
                    && sent_now(
                        session,
                        &format!("tray: MenuClosed {{ key: {VPN:?}, id: 0 }}"),
                    )?,
            )
        },
    );

    println!("tray: what an indicator says");
    checker.session.gniri_msg(&["debug", "sync"])?;
    let chat = spot(&checker.session, "org.example.Chat")?;
    pointer.glide_to(chat)?;
    checker.expect_within(
        "resting on an indicator shows its tooltip under the bar",
        std::time::Duration::from_secs(3),
        |session| {
            Ok(on_surface(session, TOOLTIP, ".gniri-tooltip")?
                .is_some_and(|label| texts(&label) == ["Chat\n3 unread messages\nfrom 2 people"]))
        },
    );
    checker.session.screenshot(&shots.join("tooltip.png"))?;
    pointer.glide_to(away)?;
    checker.expect("leaving it takes the tooltip away", |session| {
        Ok(surface(session, TOOLTIP)?.is_none())
    });

    println!("tray: dragging");
    let bar = |session: &Session| -> Result<Vec<String>> {
        Ok(buttons(session)?
            .into_iter()
            .map(|(name, _)| name)
            .filter(|name| name != "more")
            .collect())
    };
    // Presses on `from` once what is there shows the pointer on it
    // (`hovered`), goes to `to` as a hand would and lets go.
    let drag = |pointer: &mut crate::pointer::Pointer,
                session: &Session,
                from: (f64, f64),
                hovered: &dyn Fn(&Session) -> Result<bool>,
                to: (f64, f64),
                shot: Option<&Path>|
     -> Result<()> {
        session.gniri_msg(&["debug", "sync"])?;
        wait_until_within(
            "the pointer to reach what is dragged",
            std::time::Duration::from_secs(3),
            || {
                pointer.move_to((from.0 + 1.0, from.1))?;
                pointer.move_to(from)?;
                std::thread::sleep(std::time::Duration::from_millis(50));
                hovered(session)
            },
        )?;
        pointer.press()?;
        pointer.glide_to(to)?;
        // Resting there a moment, as a hand would before letting go.
        std::thread::sleep(std::time::Duration::from_millis(150));
        pointer.move_to((to.0 + 1.0, to.1))?;
        pointer.move_to(to)?;
        session.gniri_msg(&["debug", "sync"])?;
        if let Some(shot) = shot {
            session.screenshot(shot)?;
        }
        pointer.release()
    };
    // Where things are once they are laid out: a menu rebuilt a moment ago
    // has rows that have no place yet.
    let right_of = |session: &Session, name: &str| -> Result<(f64, f64)> {
        session.gniri_msg(&["debug", "sync"])?;
        let [x, y, width, height] = tree::rect(&button(session, name)?, "box")?;
        Ok((x + width - 4.0, y + height / 2.0))
    };
    // Over the bar, before its first indicator: the first place, however
    // the bar makes room (it grows towards its start).
    let first_place = |session: &Session| -> Result<(f64, f64)> {
        session.gniri_msg(&["debug", "sync"])?;
        let panel = panel(session)?;
        let [x, y, _, height] = tree::rect(tree::select(&panel, ".tray-box")?, "box")?;
        Ok((x - 60.0, y + height / 2.0))
    };
    let on_button = |name: &'static str| {
        move |session: &Session| -> Result<bool> { Ok(has_state(&button(session, name)?, "hover")) }
    };
    let on_row = |label: &'static str| {
        move |session: &Session| -> Result<bool> { Ok(has_state(&entry(session, label)?, "hover")) }
    };
    let row = |session: &Session, label: &str| -> Result<(f64, f64)> {
        session.gniri_msg(&["debug", "sync"])?;
        let [x, y, width, height] = tree::rect(&entry(session, label)?, "box")?;
        Ok((x + width / 2.0, y + height / 2.0))
    };

    let (from, to) = (
        spot(&checker.session, "org.example.Chat")?,
        right_of(&checker.session, "org.example.Weather")?,
    );
    drag(
        &mut pointer,
        &checker.session,
        from,
        &on_button("org.example.Chat"),
        to,
        None,
    )?;
    checker.expect("an indicator dragged along the bar goes there", |session| {
        Ok(bar(session)?
            == [
                "solaar",
                "org.example.Sync",
                "org.example.Weather",
                "org.example.Chat",
            ])
    });
    checker.expect("and is neither activated nor opened", |session| {
        Ok(
            count(session, &format!("tray: Activate {{ key: {CHAT:?}"))? == 1
                && on_stage(session, MENU)?.is_none(),
        )
    });
    let (from, to) = (
        spot(&checker.session, "solaar")?,
        spot(&checker.session, "more")?,
    );
    drag(
        &mut pointer,
        &checker.session,
        from,
        &on_button("solaar"),
        to,
        Some(&shots.join("drag-bar.png")),
    )?;
    checker.expect("one let go of on \"⋯\" leaves the bar", |session| {
        Ok(bar(session)?
            == [
                "org.example.Sync",
                "org.example.Weather",
                "org.example.Chat",
            ])
    });
    open(&mut pointer, &checker.session, "more", "left")?;
    checker.expect("for the head of the overflow", |session| {
        Ok(menu(session)? == ["Solaar", "VPN", "Printer"])
    });

    let (from, to) = (
        row(&checker.session, "Printer")?,
        first_place(&checker.session)?,
    );
    drag(
        &mut pointer,
        &checker.session,
        from,
        &on_row("Printer"),
        to,
        Some(&shots.join("drag-overflow.png")),
    )?;
    checker.expect(
        "a row of the overflow's menu dragged onto the bar goes there",
        |session| {
            Ok(bar(session)?
                == [
                    "org.example.Printer",
                    "org.example.Sync",
                    "org.example.Weather",
                    "org.example.Chat",
                ])
        },
    );
    checker.expect("and the menu shows what is left", |session| {
        Ok(menu(session)? == ["Solaar", "VPN"])
    });
    let (from, to) = (
        row(&checker.session, "VPN")?,
        first_place(&checker.session)?,
    );
    drag(
        &mut pointer,
        &checker.session,
        from,
        &on_row("VPN"),
        to,
        None,
    )?;
    checker.expect(
        "onto a full bar it pushes the bar's last indicator out",
        |session| {
            Ok(bar(session)?
                == [
                    "org.example.Vpn",
                    "org.example.Printer",
                    "org.example.Sync",
                    "org.example.Weather",
                ]
                && menu(session)? == ["Chat", "Solaar"])
        },
    );
    let (from, below) = (
        row(&checker.session, "Chat")?,
        row(&checker.session, "Solaar")?,
    );
    drag(
        &mut pointer,
        &checker.session,
        from,
        &on_row("Chat"),
        (below.0, below.1 + 8.0),
        None,
    )?;
    checker.expect("a row dragged down the menu goes there", |session| {
        Ok(menu(session)? == ["Solaar", "Chat"])
    });
    pointer.click(away)?;
    checker.expect("the menu closes as before", |session| {
        Ok(on_stage(session, MENU)?.is_none())
    });

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}

/// What is playing, beside the clock, with the `media` scene's player. No
/// player is behind it: what the shell asked is read back from the command
/// log, and `gniri msg debug media` says what the player does.
fn media() -> Result<(usize, usize)> {
    const PILL: &str = ".media-button";
    const CLOCK: &str = ".clock-display .clock";
    const PLAYER: &str = "org.mpris.MediaPlayer2.example";
    const TITLE: &str = "Low Tide";

    let logs = session::visual_dir()?.join("logs");
    let config = logs.join("check-media.toml");
    let base = fs::read_to_string(scene::scenes_dir().join("config.toml"))?;
    let configure = |shown: bool, lyrics: bool| -> Result<()> {
        let partial = config.with_extension("partial");
        let panel = format!("[lyrics]\nenabled = {lyrics}\n[panel]\nmedia = {shown}");
        fs::write(&partial, base.replace("[panel]", &panel))?;
        fs::rename(&partial, &config).context("writing the check's config file")
    };
    configure(true, true)?;
    let fixture = Scene::load("media-motion")?.write_fixture("check-media", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-media".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: vec![
            "--config".to_owned(),
            config.display().to_string(),
            "--fixture".to_owned(),
            fixture.display().to_string(),
            "--wallpaper".to_owned(),
            WALLPAPER.to_owned(),
        ],
    })?;
    let (width, height) = output_size(&session)?;
    let mut pointer =
        crate::pointer::Pointer::connect(&session.wayland_socket(), (width as u32, height as u32))?;
    let away = (f64::from(width) / 2.0, f64::from(height) / 2.0);
    let shots = session::visual_dir()?.join("media");
    fs::create_dir_all(&shots)?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };

    let pill = |session: &Session| on_surface(session, "gniri-panel", PILL);
    let line = |session: &Session| -> Result<String> {
        Ok(pill(session)?
            .map(|pill| texts(&pill).join(" / "))
            .unwrap_or_default())
    };
    let middle = |node: &Value| -> Result<(f64, f64)> {
        let [x, y, width, height] = tree::rect(node, "box")?;
        Ok((x + width / 2.0, y + height / 2.0))
    };
    let clock_is_centred = |session: &Session| -> Result<bool> {
        let (x, _) = middle(tree::select(&panel(session)?, CLOCK)?)?;
        Ok((x - f64::from(width) / 2.0).abs() <= 1.0)
    };
    let sent_times = |session: &Session, command: &str| -> Result<usize> {
        let command = format!("mpris: {command}(\"{PLAYER}\")");
        Ok(commands(session)?
            .iter()
            .filter(|sent| **sent == command)
            .count())
    };
    // Puts the pointer on what `selector` picks in the pill, and waits for
    // it to light up.
    let hover = |pointer: &mut crate::pointer::Pointer,
                 session: &Session,
                 selector: &str|
     -> Result<(f64, f64)> {
        let mut spot = away;
        wait_until_within(
            "the pointer to reach the pill",
            std::time::Duration::from_secs(3),
            || {
                let found = on_surface(session, "gniri-panel", selector)?
                    .ok_or_else(|| anyhow!("the bar has no {selector:?}"))?;
                spot = middle(&found)?;
                pointer.move_to((spot.0 + 1.0, spot.1))?;
                pointer.move_to(spot)?;
                std::thread::sleep(std::time::Duration::from_millis(30));
                Ok(on_surface(session, "gniri-panel", selector)?
                    .is_some_and(|found| has_state(&found, "hover")))
            },
        )?;
        Ok(spot)
    };

    let go = |session: &Session, arguments: &[&str]| -> Result<()> {
        let mut message = vec!["debug", "media"];
        message.extend(arguments);
        session.gniri_msg(&message).map(|_| ())
    };

    println!("media: what shows");
    checker.expect("the line that is sung shows before the clock", |session| {
        let panel = panel(session)?;
        let [pill, clock] = [PILL, CLOCK].map(|selector| {
            tree::select(&panel, selector).and_then(|node| tree::rect(node, "box"))
        });
        let ([x, _, wide, _], [clock, _, clock_wide, _]) = (pill?, clock?);
        let around = (x + clock + clock_wide) / 2.0;
        let line = line(session)?;
        Ok(!line.is_empty()
            && line != TITLE
            && x + wide <= clock + 0.5
            && (around - f64::from(width) / 2.0).abs() <= 1.5)
    });

    checker.expect("the bar gives the words the room they ask for", |session| {
        let words = on_surface(session, "gniri-panel", ".media-words")?
            .ok_or_else(|| anyhow!("the pill has no words"))?;
        let [_, _, wide, _] = tree::rect(&words, "box")?;
        let natural = tree::select(&words, "GtkLabel")?["natural"][0]
            .as_f64()
            .ok_or_else(|| anyhow!("the words have no width"))?;
        Ok(wide >= natural.min(200.0))
    });

    println!("media: clicks");
    hover(&mut pointer, &checker.session, PILL)?;
    checker.session.settle()?;
    checker.session.screenshot(&shots.join("hover.png"))?;
    for (index, command, icon) in [
        (0, "Previous", "media-skip-backward-symbolic"),
        (1, "PlayPause", "media-playback-pause-symbolic"),
        (2, "Next", "media-skip-forward-symbolic"),
    ] {
        let button = format!(".media-controls GtkButton:{index}");
        let shown = on_surface(
            &checker.session,
            "gniri-panel",
            &format!("{button} GtkImage"),
        )?;
        let spot = hover(&mut pointer, &checker.session, &button)?;
        pointer.click(spot)?;
        checker.expect(&format!("its button asks for {command}"), |session| {
            Ok(sent_times(session, command)? == 1
                && shown.as_ref().is_some_and(|shown| shown["icon"] == icon))
        });
    }
    let paused = |session: &Session| -> Result<bool> {
        Ok(pill(session)?.is_some_and(|pill| tree::classes(&pill).contains(&"paused")))
    };
    checker.expect("paused, it stays, dimmed", |session| paused(session));
    let spot = hover(&mut pointer, &checker.session, ".media-cover")?;
    pointer.click(spot)?;
    checker.expect("a click on the cover plays on", |session| {
        Ok(sent_times(session, "PlayPause")? == 2 && !paused(session)?)
    });
    checker.expect("none of these brought the player up", |session| {
        Ok(!sent(session, "launch-app")?)
    });
    // The start of the line, which the buttons do not cover.
    hover(&mut pointer, &checker.session, PILL)?;
    let words = on_surface(&checker.session, "gniri-panel", ".media-words")?
        .ok_or_else(|| anyhow!("the pill has no words"))?;
    let [x, y, _, high] = tree::rect(&words, "box")?;
    pointer.click((x + 8.0, y + high / 2.0))?;
    checker.expect("a click on the words does", |session| {
        sent(session, "launch-app: \"org.gnome.Music\"")
    });
    pointer.move_to(away)?;

    println!("media: under the pointer");
    // A line much longer than its room.
    go(&checker.session, &["paused", "--at", "8"])?;
    checker.expect("a long line scrolls in the room there is", |session| {
        let label = on_surface(session, "gniri-panel", ".media-words GtkLabel")?;
        Ok(label.is_some_and(|label| label["natural"][0].as_f64() > Some(250.0)))
    });
    let clock = tree::rect(tree::select(&panel(&checker.session)?, ".clock")?, "box")?;
    let at_clock = (clock[0] + 6.0, clock[1] + clock[3] / 2.0);
    checker.expect("the clock beside it has the pointer to itself", |session| {
        pointer.move_to((at_clock.0 + 1.0, at_clock.1))?;
        pointer.move_to(at_clock)?;
        let clock = on_surface(session, "gniri-panel", CLOCK)?;
        Ok(clock.is_some_and(|clock| has_state(&clock, "hover"))
            && pill(session)?.is_some_and(|pill| !has_state(&pill, "hover")))
    });
    let place = |session: &Session, selector: &str| -> Result<[f64; 4]> {
        tree::rect(tree::select(&panel(session)?, selector)?, "box")
    };
    let both = |session: &Session| -> Result<[[f64; 4]; 2]> {
        Ok([place(session, PILL)?, place(session, CLOCK)?])
    };
    let held = both(&checker.session)?;
    go(&checker.session, &["paused", "--at", "2.5"])?;
    checker.expect(
        "with the pointer there, a short title moves neither",
        |session| Ok(line(session)? == TITLE && both(session)? == held),
    );
    hover(&mut pointer, &checker.session, PILL)?;
    checker.expect("nor does the way from one to the other", |session| {
        Ok(both(session)? == held)
    });
    pointer.move_to(away)?;
    checker.expect(
        "with the pointer gone, the title takes its own room",
        |session| Ok(both(session)?[0][2] < held[0][2] - 50.0),
    );
    const BUTTON: &str = ".media-controls GtkButton:2";
    hover(&mut pointer, &checker.session, BUTTON)?;
    checker.session.settle()?;
    let (held, button) = (both(&checker.session)?, place(&checker.session, BUTTON)?);
    go(&checker.session, &["paused", "--at", "8"])?;
    checker.expect(
        "a long line leaves the button under the pointer",
        |session| {
            Ok(line(session)? != TITLE
                && both(session)? == held
                && place(session, BUTTON)? == button)
        },
    );
    pointer.move_to(away)?;
    checker.expect("and gets its room once the pointer is gone", |session| {
        Ok(both(session)?[0][2] > held[0][2] + 50.0)
    });

    println!("media: as the song goes on");
    go(&checker.session, &["paused", "--at", "2.5"])?;
    checker.expect("the title shows until somebody sings", |session| {
        Ok(line(session)? == TITLE)
    });
    go(&checker.session, &["playing"])?;
    let mut first = String::new();
    checker.expect("then the first line does, by itself", |session| {
        first = line(session)?;
        Ok(!first.is_empty() && !first.contains(TITLE))
    });
    checker.expect_within(
        "and the next one after it",
        std::time::Duration::from_secs(6),
        |session| {
            let line = line(session)?;
            Ok(!line.is_empty() && !line.contains(&first))
        },
    );
    go(&checker.session, &["paused", "--at", "26"])?;
    checker.expect("the title is back where nobody does", |session| {
        Ok(line(session)? == TITLE)
    });
    const VERSE: &str = "Every window on the street is lit";
    go(&checker.session, &["paused", "--at", "29.2"])?;
    checker.expect("a line is there before it is sung", |session| {
        Ok(line(session)? == VERSE)
    });
    go(&checker.session, &["paused", "--at", "30"])?;
    checker.expect("one whose words have no times shows, too", |session| {
        Ok(line(session)? == VERSE)
    });

    println!("media: lyrics");
    let looked_up = |session: &Session| -> Result<usize> {
        Ok(commands(session)?
            .iter()
            .filter(|sent| sent.starts_with("lyrics: Look") && sent.contains(TITLE))
            .count())
    };
    checker.expect("the song is looked up once", |session| {
        Ok(looked_up(session)? == 1)
    });
    configure(true, false)?;
    checker.expect("without `lyrics`, the title shows", |session| {
        Ok(line(session)? == TITLE && sent(session, "lyrics: Stop")?)
    });
    configure(true, true)?;
    checker.expect("and with it, the line again", |session| {
        Ok(line(session)? == VERSE && looked_up(session)? == 2)
    });

    println!("media: coming and going");
    go(&checker.session, &["stopped"])?;
    checker.expect(
        "stopped, it goes, and the clock has the middle",
        |session| Ok(pill(session)?.is_none() && clock_is_centred(session)?),
    );
    go(&checker.session, &["paused"])?;
    checker.expect("one that does not play does not show", |session| {
        Ok(pill(session)?.is_none())
    });
    go(&checker.session, &["playing"])?;
    checker.expect("playing again, it is back", |session| {
        Ok(pill(session)?.is_some() && !clock_is_centred(session)?)
    });
    configure(false, true)?;
    checker.expect("`media = false` takes it away", |session| {
        Ok(pill(session)?.is_none() && clock_is_centred(session)?)
    });
    configure(true, true)?;
    checker.expect("and `true` brings it back", |session| {
        Ok(pill(session)?.is_some())
    });

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}

/// The Claude indicator and its menu, over the sessions of the `claude`
/// scene.
fn claude() -> Result<(usize, usize)> {
    const MENU: &str = ".claude-menu";
    const INDICATOR: &str = ".claude-indicator";
    const MICROSCOPE: &str = "11111111-0000-0000-0000-000000000003";
    const ARROWS: &str = "11111111-0000-0000-0000-000000000004";
    const CARD: &str = "gniri-claude-card";

    if !on_path("wtype") {
        println!("claude: skipped, wtype is not installed");
        return Ok((0, 0));
    }

    let fixture = Scene::load("claude")?.write_fixture("check-claude", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-claude".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
    })?;
    let shots = session::visual_dir()?.join("claude");
    fs::create_dir_all(&shots)?;
    let (width, height) = output_size(&session)?;
    let mut pointer =
        crate::pointer::Pointer::connect(&session.wayland_socket(), (width as u32, height as u32))?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };

    // Clicks the widget `selector` picks on the surface `namespace`, once
    // it has the pointer: until the compositor has the surface under the
    // pointer a click goes to what is behind.
    let press = |pointer: &mut crate::pointer::Pointer,
                 session: &Session,
                 namespace: &str,
                 selector: &str|
     -> Result<()> {
        let spot = || -> Result<(f64, f64)> {
            session.gniri_msg(&["debug", "sync"])?;
            let found =
                surface(session, namespace)?.ok_or_else(|| anyhow!("{namespace} is not mapped"))?;
            let (left, top) = surface_origin(session, &found)?;
            let [x, y, width, height] = tree::rect(tree::select(&found["tree"], selector)?, "box")?;
            Ok((left + x + width / 2.0, top + y + height / 2.0))
        };
        let at = spot()?;
        wait_until_within(
            "the pointer to reach the widget",
            std::time::Duration::from_secs(3),
            || {
                pointer.move_to((at.0 + 1.0, at.1))?;
                pointer.move_to(at)?;
                std::thread::sleep(std::time::Duration::from_millis(50));
                Ok(on_surface(session, namespace, selector)?
                    .is_some_and(|widget| has_state(&widget, "hover")))
            },
        )?;
        pointer.click(at)
    };

    let indicator = |session: &Session| -> Result<Value> {
        on_surface(session, "gniri-panel", INDICATOR)?
            .ok_or_else(|| anyhow!("the bar has no Claude indicator"))
    };
    // The menu's headings and the sessions' names, top to bottom.
    let listing = |session: &Session| -> Result<Vec<String>> {
        let Some(menu) = on_stage(session, MENU)? else {
            return Ok(Vec::new());
        };
        let mut found = Vec::new();
        tree::walk(&menu, &mut |node| {
            let classes = tree::classes(node);
            if classes.contains(&"popup-separator-menu-item")
                || classes.contains(&"claude-session-name")
            {
                found.extend(texts(node));
            }
        });
        Ok(found)
    };
    // The selector of the row of the session called `name`.
    let row = |session: &Session, name: &str| -> Result<String> {
        let menu = on_stage(session, MENU)?.ok_or_else(|| anyhow!("no menu is open"))?;
        let mut rows = Vec::new();
        tree::walk(&menu, &mut |node| {
            if tree::classes(node).contains(&"claude-session") {
                rows.push(texts(node).first().cloned().unwrap_or_default());
            }
        });
        let index = rows
            .iter()
            .position(|other| other == name)
            .ok_or_else(|| anyhow!("the menu has no session {name:?}"))?;
        Ok(format!(".claude-session:{index}"))
    };
    let closed = |session: &Session| -> Result<bool> { Ok(on_stage(session, MENU)?.is_none()) };

    let card = |session: &Session| surface(session, CARD);
    let on_card = |session: &Session, selector: &str| -> Result<Option<String>> {
        Ok(card(session)?.and_then(|card| text_of(&card["tree"], selector)))
    };
    let question = |session: &Session| on_card(session, ".claude-card-question");
    let card_keyboard = |session: &Session| -> Result<bool> {
        Ok(card(session)?.is_some_and(|card| card["keyboard"] == true))
    };

    println!("claude: the indicator");
    checker.expect(
        "the indicator is orange while no window shows the sessions that wait",
        |session| Ok(tree::classes(&indicator(session)?).contains(&"claude-waiting")),
    );

    println!("claude: the workspace dots");
    // Stand-ins for the terminals, which open without the focus: another
    // window on each workspace keeps it (the `claude` scene).
    for (workspace, title) in ["✳ Board bring-up notes", "✳ Microscope camera"]
        .into_iter()
        .enumerate()
    {
        if workspace > 0 {
            checker.session.action(Action::FocusWorkspaceDown {})?;
        }
        checker.session.spawn_window(WINDOW)?;
        checker
            .session
            .spawn_debug_window("#3d3846", None, Some(title))?;
    }
    checker.session.action(Action::FocusWorkspaceUp {})?;
    let marks = |session: &Session| -> Result<Vec<&'static str>> {
        let mut found = Vec::new();
        tree::walk(&panel(session)?, &mut |node| {
            let classes = tree::classes(node);
            if classes.contains(&"workspace-dot") {
                found.push(if classes.contains(&"claude-waiting") {
                    "waiting"
                } else if classes.contains(&"claude-finished") {
                    "finished"
                } else {
                    ""
                });
            }
        });
        Ok(found)
    };
    checker.expect(
        "the dot of a workspace where a session waits turns orange, and where one finished takes the accent",
        |session| Ok(marks(session)? == ["waiting", "finished", ""]),
    );
    checker.expect(
        "and their terminals' windows are urgent in niri",
        |session| {
            let mut urgent = urgent_windows(session)?;
            urgent.sort();
            Ok(urgent == ["✳ Board bring-up notes", "✳ Microscope camera"])
        },
    );
    checker.expect(
        "only the active workspace's dot is marked active",
        |session| {
            let mut active = Vec::new();
            tree::walk(&panel(session)?, &mut |node| {
                let classes = tree::classes(node);
                if classes.contains(&"workspace-dot") {
                    active.push(classes.contains(&"active"));
                }
            });
            Ok(active == [true, false, false])
        },
    );
    checker.session.gniri_msg(&["debug", "sync"])?;
    checker.session.screenshot(&shots.join("dots.png"))?;

    println!("claude: the card");
    checker.expect(
        "the oldest ask pops up on a card, which leaves the keyboard alone",
        |session| {
            Ok(
                question(session)?.as_deref() == Some("Which style should the submenu labels use?")
                    && !card_keyboard(session)?,
            )
        },
    );
    checker.expect(
        "it says whose ask it is, and how many there are",
        |session| {
            Ok(on_card(session, ".claude-card-title")?.as_deref()
                == Some("Fix the tray's submenu labels")
                && on_card(session, ".claude-card-count")?.as_deref() == Some("1 of 2"))
        },
    );
    checker.session.gniri_msg(&["debug", "sync"])?;
    checker.session.screenshot(&shots.join("card.png"))?;
    checker.session.gniri_msg(&["claude", "jump"])?;
    checker.expect("Super+G gives it the keyboard", card_keyboard);
    key_until(&checker.session, "2", |session| {
        Ok(question(session)?.as_deref() == Some("Which menus should get it?"))
    })?;
    checker.expect(
        "a number answers the question, and the next one shows",
        |session| Ok(question(session)?.as_deref() == Some("Which menus should get it?")),
    );
    key(&checker.session, "1")?;
    key(&checker.session, "3")?;
    checker.expect(
        "numbers mark the choices of a question that takes several",
        |session| {
            let Some(card) = card(session)? else {
                return Ok(false);
            };
            let mut checked = Vec::new();
            tree::walk(&card["tree"], &mut |node| {
                let classes = tree::classes(node);
                if classes.contains(&"claude-card-option") && classes.contains(&"checked") {
                    checked.extend(texts(node).into_iter().nth(1));
                }
            });
            Ok(checked == ["Tray menus", "Quick settings"])
        },
    );
    checker.session.gniri_msg(&["debug", "sync"])?;
    std::thread::sleep(std::time::Duration::from_millis(300));
    checker
        .session
        .screenshot(&shots.join("card-several.png"))?;
    key(&checker.session, "Return")?;
    checker.expect("Enter sends the answers", |session| {
        sent(
            session,
            "claude: Answer { ask: 7, answer: Questions([\"Bold\", \"Tray menus, Quick settings\"]) }",
        )
    });
    checker.expect(
        "the next ask takes its place, and keeps the keyboard",
        |session| {
            Ok(question(session)?.as_deref() == Some("Allow Bash?") && card_keyboard(session)?)
        },
    );
    key(&checker.session, "Escape")?;
    checker.expect("Escape gives the keyboard back", |session| {
        Ok(question(session)?.is_some() && !card_keyboard(session)?)
    });

    println!("claude: the menu");
    checker.session.gniri_msg(&["claude", "menu"])?;
    checker.expect(
        "Super+Shift+G opens the menu under the indicator, with the keyboard",
        |session| {
            Ok(on_stage(session, MENU)?.is_some()
                && surface(session, "gniri-stage")?.is_some_and(|stage| stage["keyboard"] == true)
                && has_state(&indicator(session)?, "checked"))
        },
    );
    checker.expect("the card makes way for it", |session| {
        Ok(card(session)?.is_none())
    });
    checker.expect("the sessions are listed by what they need", |session| {
        Ok(listing(session)?
            == [
                "Needs You",
                "Fix the tray's submenu labels",
                "Board bring-up notes",
                "Finished",
                "Microscope camera",
                "Working",
                "Quick search arrow keys",
                "Idle",
                "Utility bills",
            ])
    });
    checker.expect(
        "a session waiting says what for, and since when",
        |session| {
            let row = row(session, "Board bring-up notes")?;
            Ok(on_stage(session, &format!("{row} .claude-session-detail"))?
                .and_then(|detail| detail["text"].as_str().map(str::to_owned))
                .as_deref()
                == Some("bat-c02 · permission prompt · 1 min"))
        },
    );
    checker.expect(
        "only sessions the plugin runs in can be replied to",
        |session| {
            let can_reply = |name: &str| -> Result<bool> {
                let row = row(session, name)?;
                Ok(on_stage(session, &format!("{row} .claude-session-expand"))?.is_some())
            };
            Ok(can_reply("Microscope camera")? && !can_reply("Board bring-up notes")?)
        },
    );
    checker.expect(
        "the plan's limits show, the weekly one nearly used up",
        |session| {
            let Some(usage) = on_stage(session, ".claude-usage")? else {
                return Ok(false);
            };
            Ok(texts(&usage)
                == [
                    "5-hour limit",
                    "23% · resets in 2 h 10 min",
                    "Weekly limit",
                    "84% · resets in 2 d",
                ]
                && on_stage(session, ".claude-limit-level.high")?.is_some())
        },
    );
    key(&checker.session, "Escape")?;
    checker.expect("Escape closes it, and the card comes back", |session| {
        Ok(closed(session)? && question(session)?.as_deref() == Some("Allow Bash?"))
    });

    println!("claude: putting an ask away");
    press(&mut pointer, &checker.session, CARD, ".claude-card-close")?;
    checker.expect("the card's close button puts it away", |session| {
        Ok(card(session)?.is_none())
    });
    checker.session.gniri_msg(&["claude", "menu"])?;
    checker.expect("the menu opens", |session| {
        Ok(on_stage(session, MENU)?.is_some())
    });
    let board = row(&checker.session, "Board bring-up notes")?;
    press(
        &mut pointer,
        &checker.session,
        "gniri-stage",
        &format!("{board} .claude-session-go"),
    )?;
    checker.expect(
        "a click on a session that asks brings its card back",
        |session| Ok(closed(session)? && question(session)?.as_deref() == Some("Allow Bash?")),
    );
    checker.expect("a permission prompt shows what it is about", |session| {
        Ok(on_card(session, ".claude-card-detail")?.as_deref()
            == Some("make flash PORT=/dev/ttyACM0"))
    });
    press(
        &mut pointer,
        &checker.session,
        CARD,
        ".claude-card-option:1",
    )?;
    checker.expect(
        "No… opens a field for what to do instead, and takes the keyboard",
        |session| {
            Ok(card(session)?
                .is_some_and(|card| tree::select(&card["tree"], ".claude-card-entry").is_ok())
                && card_keyboard(session)?)
        },
    );
    type_text(&checker.session, "use the other port")?;
    key(&checker.session, "Return")?;
    checker.expect("Enter refuses, and says why", |session| {
        sent(
            session,
            "claude: Answer { ask: 8, answer: Deny(Some(\"use the other port\")) }",
        )
    });
    checker.expect("with nothing left to answer, the card goes", |session| {
        Ok(card(session)?.is_none())
    });

    println!("claude: replying");
    press(&mut pointer, &checker.session, "gniri-panel", INDICATOR)?;
    checker.expect("a click on the indicator opens the menu", |session| {
        Ok(on_stage(session, MENU)?.is_some())
    });
    let microscope = row(&checker.session, "Microscope camera")?;
    press(
        &mut pointer,
        &checker.session,
        "gniri-stage",
        &format!("{microscope} .claude-session-expand"),
    )?;
    checker.expect("the arrow shows the turn's answer", |session| {
        Ok(text_of(
            &on_stage(session, MENU)?.unwrap_or_default(),
            &format!("{microscope} .claude-answer"),
        )
        .is_some_and(|answer| answer.starts_with("The Omnibook's sensor")))
    });
    type_text(&checker.session, "thanks")?;
    checker.session.gniri_msg(&["debug", "sync"])?;
    std::thread::sleep(std::time::Duration::from_millis(300));
    checker.session.screenshot(&shots.join("reply.png"))?;
    key(&checker.session, "Return")?;
    checker.expect(
        "Enter sends what is typed as the next prompt and closes the menu",
        |session| {
            Ok(sent(
                session,
                &format!("claude: Reply {{ session: \"{MICROSCOPE}\", text: \"thanks\" }}"),
            )? && closed(session)?)
        },
    );

    checker.session.gniri_msg(&["claude", "menu"])?;
    checker.expect("the session replied to now works", |session| {
        let list = listing(session)?;
        Ok(list.iter().position(|name| name == "Microscope camera")
            > list.iter().position(|name| name == "Working"))
    });
    checker.expect("and its window is no longer urgent", |session| {
        Ok(urgent_windows(session)? == ["✳ Board bring-up notes"]
            && sent(session, "niri: UnsetWindowUrgent")?)
    });
    let microscope = row(&checker.session, "Microscope camera")?;
    press(
        &mut pointer,
        &checker.session,
        "gniri-stage",
        &format!("{microscope} .claude-session-expand"),
    )?;
    type_text(&checker.session, "and the light")?;
    key_with(&checker.session, "ctrl", "Return")?;
    checker.expect(
        "Ctrl+Enter puts it in the prompt and goes to the terminal",
        |session| {
            Ok(sent(
                session,
                &format!("claude: Fill {{ session: \"{MICROSCOPE}\", text: \"and the light\" }}"),
            )? && sent(session, &format!("claude: Seen(\"{MICROSCOPE}\")"))?
                && closed(session)?)
        },
    );

    checker.session.gniri_msg(&["claude", "menu"])?;
    let arrows = row(&checker.session, "Quick search arrow keys")?;
    press(
        &mut pointer,
        &checker.session,
        "gniri-stage",
        &format!("{arrows} .claude-session-expand"),
    )?;
    checker.expect(
        "a session with no answer yet unfolds to the reply field alone",
        |session| {
            let menu = on_stage(session, MENU)?.unwrap_or_default();
            Ok(
                tree::select(&menu, &format!("{arrows} .claude-reply-entry")).is_ok()
                    && tree::select(&menu, &format!("{arrows} .claude-answer-scroll")).is_err(),
            )
        },
    );
    checker.session.gniri_msg(&["claude", "menu"])?;

    println!("claude: going to a session");
    checker.session.gniri_msg(&["claude", "menu"])?;
    checker.expect("the menu opens again", |session| {
        Ok(on_stage(session, MENU)?.is_some())
    });
    let arrows = row(&checker.session, "Quick search arrow keys")?;
    press(
        &mut pointer,
        &checker.session,
        "gniri-stage",
        &format!("{arrows} .claude-session-go"),
    )?;
    checker.expect(
        "a click on a session goes to it and closes the menu",
        |session| Ok(sent(session, &format!("claude: Seen(\"{ARROWS}\")"))? && closed(session)?),
    );

    println!("claude: the quick search");
    const SEARCH: &str = "gniri-quick-search";
    // The titles of the rows of the first section: Claude Code's.
    let titles = |session: &Session| -> Result<Vec<String>> {
        let Some(search) = surface(session, SEARCH)? else {
            return Ok(Vec::new());
        };
        let Ok(section) = tree::select(&search["tree"], ".quick-search-section") else {
            return Ok(Vec::new());
        };
        let mut found = Vec::new();
        tree::walk(section, &mut |node| {
            if tree::classes(node).contains(&"quick-search-title") {
                found.extend(texts(node));
            }
        });
        Ok(found)
    };
    let launched = |session: &Session, words: &[&str]| -> Result<bool> {
        Ok(commands(session)?.iter().any(|command| {
            command.starts_with("launch: ")
                && words
                    .iter()
                    .all(|word| command.contains(&format!("\"{word}\"")))
        }))
    };
    checker.session.gniri_msg(&["search"])?;
    checker
        .session
        .gniri_msg(&["debug", "quick-search", "tray"])?;
    checker.expect(
        "the quick search finds the sessions that run, then those that ran",
        |session| {
            Ok(titles(session)? == ["Fix the tray's submenu labels", "Tray icons blurry at 1.25"])
        },
    );
    press(
        &mut pointer,
        &checker.session,
        SEARCH,
        ".quick-search-row:1",
    )?;
    checker.expect(
        "one that ran is resumed in a terminal, in its folder",
        |session| {
            Ok(launched(
                session,
                &[
                    "/home/you/Code/gniri",
                    "claude",
                    "--resume",
                    "22222222-0000-0000-0000-000000000001",
                ],
            )? && surface(session, SEARCH)?.is_none())
        },
    );
    let prompt = "make the microscope overlay sharper";
    checker.session.gniri_msg(&["search"])?;
    checker
        .session
        .gniri_msg(&["debug", "quick-search", prompt])?;
    checker.expect(
        "a prompt is offered as a new session in the projects used last, the one it names first",
        |session| {
            Ok(titles(session)?
                == [
                    "New Session in microscope",
                    "New Session in gniri",
                    "New Session in bat-c02",
                ])
        },
    );
    press(
        &mut pointer,
        &checker.session,
        SEARCH,
        ".quick-search-row:0",
    )?;
    checker.expect("which starts Claude Code there on it", |session| {
        launched(
            session,
            &["/home/you/Code/Scratch/microscope", "claude", prompt],
        )
    });

    println!("claude: finished turns");
    const PEEK: &str = "gniri-claude-peek";
    let peeks = |session: &Session| -> Result<Vec<String>> {
        let mut titles = Vec::new();
        if let Some(surface) = surface(session, PEEK)? {
            tree::walk(&surface["tree"], &mut |node| {
                if tree::classes(node).contains(&"claude-card-title") {
                    titles.extend(texts(node));
                }
            });
        }
        Ok(titles)
    };
    const BILLS: &str = "11111111-0000-0000-0000-000000000005";
    checker
        .session
        .gniri_msg(&["debug", "claude-turn", BILLS])?;
    checker.expect(
        "a turn that finishes elsewhere pops up under the indicator",
        |session| Ok(peeks(session)? == ["Utility bills"]),
    );
    checker.session.gniri_msg(&[
        "debug",
        "claude-turn",
        ARROWS,
        "--answer",
        "Up and Down now move through the results, and Enter opens the one picked.",
    ])?;
    checker.expect(
        "another stacks on top of it, with the start of its answer",
        |session| {
            Ok(
                peeks(session)? == ["Quick search arrow keys", "Utility bills"]
                    && on_surface(session, PEEK, ".claude-peek-answer")?
                        .is_some_and(|answer| texts(&answer).concat().starts_with("Up and Down")),
            )
        },
    );
    checker.session.gniri_msg(&["debug", "sync"])?;
    checker.session.screenshot(&shots.join("peeks.png"))?;
    press(&mut pointer, &checker.session, PEEK, ".claude-peek-answer")?;
    checker.expect(
        "its answer opens the menu with its session unfolded, and the turns go",
        |session| {
            let Some(menu) = on_stage(session, MENU)? else {
                return Ok(false);
            };
            let arrows = row(session, "Quick search arrow keys")?;
            let unfolded = tree::select(&menu, &format!("{arrows} .claude-session-row"))
                .is_ok_and(|line| tree::classes(line).contains(&"open"));
            Ok(unfolded && surface(session, PEEK)?.is_none())
        },
    );
    key(&checker.session, "Escape")?;

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    drop(pointer);
    session.quit()?;

    println!("claude: clicking the workspace dots");
    let scene = Scene::load("claude-screens")?;
    let fixture = scene.write_fixture("check-claude-screens", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-claude-screens".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
    })?;
    let mut pointer =
        crate::pointer::Pointer::connect(&session.wayland_socket(), (width as u32, height as u32))?;
    let mut checker = Checker {
        session,
        passed,
        failed,
    };
    // The arrows, with what each points at.
    let arrows = |session: &Session| -> Result<Vec<Vec<String>>> {
        let mut found = Vec::new();
        tree::walk(&panel(session)?, &mut |node| {
            let classes = tree::classes(node);
            if classes.contains(&"claude-arrow") {
                found.push(
                    [
                        "left",
                        "right",
                        "up",
                        "down",
                        "claude-waiting",
                        "claude-finished",
                    ]
                    .into_iter()
                    .filter(|class| classes.contains(class))
                    .map(str::to_owned)
                    .collect(),
                );
            }
        });
        Ok(found)
    };
    // Where the first dot and the indicator are.
    let places = |session: &Session| -> Result<[f64; 2]> {
        let panel = panel(session)?;
        let x = |selector| -> Result<f64> {
            Ok(tree::rect(tree::select(&panel, selector)?, "box")?[0])
        };
        Ok([x(".workspace-dot:0")?, x(INDICATOR)?])
    };
    // How far an arrow is from the end of the button it is at.
    let padding = |session: &Session, way: &str| -> Result<f64> {
        let panel = panel(session)?;
        let rect = |selector: &str| tree::rect(tree::select(&panel, selector)?, "box");
        let [start, _, width, _] = rect("#panelActivities")?;
        let [x, _, icon, _] = rect(&format!(".claude-arrow.{way}"))?;
        // The arrow is the middle 6 of its icon's 16 pixels.
        let inset = (icon - 6.0) / 2.0;
        Ok(match way {
            "left" => x + inset - start,
            _ => start + width - (x + icon - inset),
        })
    };
    /// `$claude_card_room`
    const ROOM: f64 = 12.0;
    let peek_under_indicator = |session: &Session| -> Result<bool> {
        let Some(peek) = surface(session, PEEK)? else {
            return Ok(false);
        };
        let left = peek["margins"][0].as_f64().unwrap_or(0.0) + ROOM;
        Ok((left - places(session)?[1]).abs() <= 1.0)
    };
    let active = |session: &Session| -> Result<Option<usize>> {
        let mut dots = Vec::new();
        tree::walk(&panel(session)?, &mut |node| {
            let classes = tree::classes(node);
            if classes.contains(&"workspace-dot") {
                dots.push(classes.contains(&"active"));
            }
        });
        Ok(dots.iter().position(|active| *active))
    };
    let focused = |session: &Session| -> Result<Option<String>> {
        let Response::FocusedWindow(window) = session.request(Request::FocusedWindow)? else {
            bail!("niri did not say which window has the focus");
        };
        Ok(window.and_then(|window| window.title))
    };
    let click =
        |pointer: &mut crate::pointer::Pointer, session: &Session, selector: &str| -> Result<()> {
            session.gniri_msg(&["debug", "sync"])?;
            let bar = panel(session)?;
            let [x, y, width, height] = tree::rect(tree::select(&bar, selector)?, "box")?;
            let at = (x + width / 2.0, y + height / 2.0);
            pointer.move_to((at.0 + 1.0, at.1))?;
            pointer.move_to(at)?;
            std::thread::sleep(std::time::Duration::from_millis(100));
            pointer.click(at)
        };
    scene.play(&checker.session)?;
    let before = places(&checker.session)?;
    checker.expect(
        "an arrow points at the screen where a session waits",
        |session| Ok(arrows(session)? == [["left", "claude-waiting"]]),
    );
    checker.expect("with the button's padding beside it", |session| {
        Ok((padding(session, "left")? - 12.0).abs() <= 0.5)
    });
    checker.expect("the indicator leaves it to the arrow", |session| {
        let indicator = indicator(session)?;
        let classes = tree::classes(&indicator);
        Ok(!classes.contains(&"claude-waiting") && !classes.contains(&"claude-finished"))
    });
    // Finished turns pop up once no card shows.
    press(&mut pointer, &checker.session, CARD, ".claude-card-close")?;
    checker.expect("the other session's card is next", |session| {
        Ok(question(session)?.as_deref() == Some("Allow Bash?"))
    });
    press(&mut pointer, &checker.session, CARD, ".claude-card-close")?;
    checker.expect("and then none", |session| Ok(card(session)?.is_none()));
    const BILLS_TURN: &[&str] = &["debug", "claude-turn", BILLS];
    checker.session.gniri_msg(BILLS_TURN)?;
    checker.expect("and one where a session finished a turn", |session| {
        Ok(arrows(session)? == [["left", "claude-waiting"], ["right", "claude-finished"]])
    });
    checker.expect(
        "the indicator moves over for an arrow after the dots, which stay",
        |session| {
            let [dot, indicator] = places(session)?;
            Ok(dot == before[0]
                && indicator == before[1] + 10.0
                && (padding(session, "right")? - 12.0).abs() <= 0.5)
        },
    );
    checker.expect(
        "the finished turn pops up where it moves to",
        peek_under_indicator,
    );
    checker.session.gniri_msg(&["debug", "sync"])?;
    checker.session.screenshot(&shots.join("arrows.png"))?;
    for (selector, of) in [
        (".claude-arrow.left", "an arrow"),
        (".workspace-dot:1", "a marked dot"),
        (".workspace-dot:2", "a plain dot"),
    ] {
        let rect = |session: &Session| tree::rect(tree::select(&panel(session)?, selector)?, "box");
        let [x, y, width, height] = rect(&checker.session)?;
        let at = (x + width / 2.0, y + height / 2.0);
        pointer.move_to((at.0 + 1.0, at.1))?;
        pointer.move_to(at)?;
        checker.expect(&format!("the pointer highlights {of} alone"), |session| {
            let bar = panel(session)?;
            let mut hovered = 0;
            tree::walk(&bar, &mut |node| {
                hovered += usize::from(tree::classes(node).contains(&"hovered"));
            });
            let marked = tree::classes(tree::select(&bar, selector)?).contains(&"hovered");
            // A dot grows in its place; an arrow's icon does, not its box.
            let grown = rect(session)?[2] > width || of == "an arrow";
            Ok(hovered == 1 && marked && grown)
        });
        let way = of.rsplit(' ').next().unwrap_or_default();
        let name = format!(
            "hover-{}{way}.png",
            if of.contains("marked") { "marked-" } else { "" }
        );
        checker.session.gniri_msg(&["debug", "sync"])?;
        checker.session.screenshot(&shots.join(name))?;
    }
    checker.expect("and moves nothing over for it", |session| {
        let [dot, indicator] = places(session)?;
        Ok(dot == before[0] && indicator == before[1] + 10.0)
    });
    click(&mut pointer, &checker.session, ".claude-arrow.right")?;
    checker.expect("a click on an arrow goes to its session", |session| {
        Ok(sent(session, &format!("claude: Seen(\"{BILLS}\")"))?
            && sent(session, "niri: FocusWindow(1000003)")?)
    });
    checker.expect("whose arrow goes, and the indicator moves back", |session| {
        Ok(arrows(session)? == [["left", "claude-waiting"]] && places(session)? == before)
    });
    click(&mut pointer, &checker.session, ".workspace-dot:1")?;
    checker.expect(
        "a click on a marked dot goes to its session's terminal",
        |session| {
            Ok(active(session)? == Some(1)
                && focused(session)?.as_deref() == Some("✳ Microscope camera"))
        },
    );
    click(&mut pointer, &checker.session, ".workspace-dot:0")?;
    checker.expect("also to one that waits", |session| {
        Ok(active(session)? == Some(0)
            && focused(session)?.as_deref() == Some("✳ Board bring-up notes"))
    });
    checker.expect("whose window is then not urgent", |session| {
        Ok(urgent_windows(session)?.is_empty())
    });
    click(&mut pointer, &checker.session, ".workspace-dot:1")?;
    checker.expect("a click on a plain dot goes to its workspace", |session| {
        Ok(active(session)? == Some(1))
    });
    checker.expect(
        "the window of a session left waiting is urgent again",
        |session| Ok(urgent_windows(session)? == ["✳ Board bring-up notes"]),
    );
    let overview_open = |session: &Session| -> Result<bool> {
        let Response::OverviewState(overview) = session.request(Request::OverviewState)? else {
            bail!("niri did not say whether its overview is open");
        };
        Ok(overview.is_open)
    };
    click(&mut pointer, &checker.session, ".workspace-dot:1")?;
    checker.expect(
        "a click on the active workspace's dot opens the overview",
        overview_open,
    );

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    drop(pointer);
    session.quit()?;

    println!("claude: driving the desktop");
    const PILL: &str = ".computer-use-indicator";
    let fixture = Scene::load("claude-desktop")?.write_fixture("check-claude-desktop", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-claude-desktop".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
    })?;
    let mut pointer =
        crate::pointer::Pointer::connect(&session.wayland_socket(), (width as u32, height as u32))?;
    let mut checker = Checker {
        session,
        passed,
        failed,
    };
    checker.expect("a pill says what Claude does on the desktop", |session| {
        Ok(on_surface(session, "gniri-panel", PILL)?
            .is_some_and(|pill| texts(&pill) == ["type text"]))
    });
    press(&mut pointer, &checker.session, "gniri-panel", PILL)?;
    checker.expect(
        "it opens the Claude menu under it, naming the session that drives",
        |session| {
            let Some(menu) = on_stage(session, MENU)? else {
                return Ok(false);
            };
            let [x, ..] = tree::rect(&menu, "box")?;
            let desktop = tree::select(&menu, ".claude-desktop")?;
            Ok(x > f64::from(width) / 2.0
                && texts(desktop).contains(&"Quick search arrow keys".to_owned())
                && on_surface(session, "gniri-panel", PILL)?
                    .is_some_and(|pill| has_state(&pill, "checked"))
                && !has_state(&indicator(session)?, "checked"))
        },
    );
    press(
        &mut pointer,
        &checker.session,
        "gniri-stage",
        ".claude-desktop-stop",
    )?;
    checker.expect("which takes the desktop back", |session| {
        Ok(
            launched(session, &["niri-computer-use", "stop"])?
                && on_stage(session, MENU)?.is_none(),
        )
    });

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    drop(pointer);
    session.quit()?;
    Ok((passed, failed))
}
