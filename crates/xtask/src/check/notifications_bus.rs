// SPDX-License-Identifier: GPL-3.0-or-later

use anyhow::Result;
use niri_ipc::Action;

use super::{BANNER_TIME, Checker, WALLPAPER, count_on_stage, on_path, panel, surface, text_of};
use crate::scene::{self};
use crate::session::{Session, SessionOptions};
use crate::tree;

/// The notification server itself: a session with no fixture, so gniri
/// serves `org.freedesktop.Notifications` on the session's private bus, and
/// `notify-send` as any application would use it.
pub(super) fn notifications_over_the_bus() -> Result<(usize, usize)> {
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
