// SPDX-License-Identifier: GPL-3.0-or-later

use anyhow::Result;

use super::{
    Checker, click_on, commands, fixture_session, key_until, on_path, on_stage, on_surface, sent,
    surface, texts,
};
use crate::session::Session;

/// The dialog that asks before ending the session, and what idleness
/// does, with a fixture for services: what the shell asks of logind, niri
/// and the backlight is read back from the command log, and nothing is
/// powered off.
pub(super) fn end_session_and_idle() -> Result<(usize, usize)> {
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
