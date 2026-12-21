// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs;

use anyhow::Result;

use super::{
    BAR, Checker, Tally, area, click_on, hover_on, key, key_until, key_with, near, on_surface,
    pixel, surface, text_of, texts, type_into, type_text,
};
use crate::session::Session;

/// Locks the nested session for real; only the fixture's password ends it.
pub(super) fn lock_screen(tally: &mut Tally) -> Result<()> {
    const CLOCK: &str = ".unlock-dialog-clock";
    const PROMPT: &str = ".login-dialog-prompt-layout";
    const MESSAGE: &str = ".login-dialog-message";

    let mut checker = Checker::with_fixture(
        tally,
        r#"
        time = "2026-11-13T22:08:00"
        user = { name = "user", real_name = "Example User" }
        lock = { password = "sesame" }
        "#,
    )?;
    let log = checker.session.log("lock")?;
    let on_lock = |session: &Session, selector: &str| on_surface(session, "gniri-lock", selector);

    println!("lock screen");
    checker.expect("(the desktop shows before)", |session| {
        Ok(near(pixel(session, BAR.0, BAR.1)?, [53, 53, 55]))
    });
    // What arrives while the session is locked waits for the lock screen to
    // list it.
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
        // Newest first; what is about the system in full, the rest as a
        // count.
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

    // The first letter brings the prompt up and is not lost.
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
    checker.session.quit()?;

    whatever_is_pressed(tally)
}

/// The password is taken whatever was pressed or sent before it.
fn whatever_is_pressed(tally: &mut Tally) -> Result<()> {
    const LOCK: &str = "gniri-lock";
    const ENTRY: &str = ".login-dialog-prompt-entry";
    const LIST: &str = "#unlockDialogNotifications";
    const PROMPT: &str = ".login-dialog-prompt-layout";

    let mut checker = Checker::with_fixture(
        tally,
        r#"
        time = "2026-11-13T22:08:00"
        user = { name = "user", real_name = "Example User" }
        lock = { password = "sesame" }

        [[mpris.players]]
        bus_name = "org.mpris.MediaPlayer2.example"
        name = "Music"
        status = "playing"
        title = "A Song"
        artists = ["An Artist"]
        can_play = true
        can_go_next = true
        can_go_previous = true
        "#,
    )?;
    println!("a password after anything else");

    let quick_search = ("gniri-quick-search", ".quick-search-entry GtkText");
    checker.session.gniri_msg(&["search"])?;
    type_into(&checker.session, quick_search, "quick-search", "sesame")?;
    key_with(&checker.session, "ctrl", "a")?;
    key_with(&checker.session, "ctrl", "c")?;
    key(&checker.session, "Escape")?;
    checker.session.gniri_msg(&["debug", "locked"])?;

    let prompt_is_up = |session: &Session| Ok(on_surface(session, LOCK, PROMPT)?.is_some());
    type Act = fn(&Session) -> Result<()>;
    let acts: [(&str, Act); 5] = [
        ("a click on a player's button", |session| {
            click_on(session, LOCK, ".message-media-control:1")
        }),
        ("Tab", |session| key(session, "Tab")),
        ("the menu key", |session| key(session, "Menu")),
        ("a right click on the entry", |session| {
            let at = hover_on(session, LOCK, ENTRY)?;
            session.pointer()?.right_click(at)
        }),
        ("a click on the arrow with nothing typed", |session| {
            click_on(session, LOCK, ".next-button")
        }),
    ];
    for (what, act) in acts {
        let mut locker = checker.session.start_helper("lock")?;
        key_until(&checker.session, "Return", prompt_is_up)?;
        act(&checker.session)?;
        checker.session.sync()?;
        type_text(&checker.session, "sesame")?;
        key(&checker.session, "Return")?;
        checker.expect(&format!("after {what}"), |session| {
            Ok(!session.helper_runs("lock"))
        });
        // Another takes over from one that still has the session.
        let _ = locker.kill();
        locker.wait()?;
    }

    let mut locker = checker.session.start_helper("lock")?;
    key_until(&checker.session, "Return", prompt_is_up)?;
    key_with(&checker.session, "ctrl", "v")?;
    key(&checker.session, "Return")?;
    // Long enough for a pasted password to have unlocked.
    std::thread::sleep(std::time::Duration::from_millis(500));
    checker.expect("what was copied before cannot be pasted", |session| {
        Ok(session.helper_runs("lock"))
    });
    type_text(&checker.session, "sesame")?;
    key(&checker.session, "Return")?;
    checker.expect("(unlocked)", |session| Ok(!session.helper_runs("lock")));
    locker.wait()?;

    let endless = "Endless".repeat(100);
    checker
        .session
        .gniri_msg(&["debug", "notify", "--app", &endless, "Ada", "Hello?"])?;
    checker.session.gniri_msg(&[
        "debug", "notify", "--app", "Updates", "--system", &endless, &endless,
    ])?;
    let mut locker = checker.session.start_helper("lock")?;
    checker.expect("no name or text is wider than its place", |session| {
        let listed = on_surface(session, LOCK, LIST)?.is_some_and(|list| {
            texts(&list)
                .iter()
                .any(|text| text.starts_with("EndlessEndless"))
        });
        Ok(listed && area(session, LOCK, LIST)?[2] < 600.0)
    });
    key_until(&checker.session, "Return", prompt_is_up)?;
    type_text(&checker.session, "sesame")?;
    key(&checker.session, "Return")?;
    checker.expect("(unlocked)", |session| Ok(!session.helper_runs("lock")));
    locker.wait()?;

    checker.session.quit()
}
