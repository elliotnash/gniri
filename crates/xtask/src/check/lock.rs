// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs;

use anyhow::Result;

use super::{
    BAR, Checker, fixture_session, key, key_until, near, on_path, on_surface, pixel, surface,
    text_of, texts, type_text,
};
use crate::session::{self, Session};

/// The lock screen, locking the nested session for real: the compositor
/// hides everything else, keys reach only the lock surface, and only the
/// fixture's password ends it. No PAM: a scene's lock screen never asks it.
pub(super) fn lock_screen() -> Result<(usize, usize)> {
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
