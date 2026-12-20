// SPDX-License-Identifier: GPL-3.0-or-later

use anyhow::Result;

use super::{
    Checker, fixture_session, has_state, key, menu_has_keyboard, on_path, on_surface, surface,
    texts, type_text,
};
use crate::session::Session;

/// The authentication dialog in the process that shows it, `gniri
/// polkit`, with the scene's request in place of polkit and the scene's
/// password in place of polkit's helper.
pub(super) fn authentication_dialog() -> Result<(usize, usize)> {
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
