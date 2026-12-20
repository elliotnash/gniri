// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use niri_ipc::{Action, Request, Response};

use super::{
    BAR, BAR_OVER_WORKSPACE, Checker, WALLPAPER, WINDOW, dots, has_state, near, on_path, panel,
    panel_shows_overview, pixel, pointer, pointer_to, surface,
};
use crate::scene::{self};
use crate::session::{self, Session, SessionOptions};
use crate::tree;

/// The panel: workspace dots, the overview, fullscreen windows and the
/// pointer, with real services behind it.
pub(super) fn panel_and_overview() -> Result<(usize, usize)> {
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
