// SPDX-License-Identifier: GPL-3.0-or-later

use std::process::Command;

use anyhow::{Context, Result};

use super::{Checker, Tally, WALLPAPER, panel, surface, texts};
use crate::session::{Language, Session, SessionOptions};

/// gniri in German. What a text should read is asked of gettext: the check
/// is that gniri finds GNOME's translations, whatever they say this year.
pub(super) fn another_language(tally: &mut Tally) -> Result<()> {
    const GERMAN: &str = "de_DE.UTF-8";

    println!("another language");
    let locales = Command::new("locale").arg("-a").output()?.stdout;
    let has_german = String::from_utf8_lossy(&locales)
        .lines()
        .any(|locale| locale.eq_ignore_ascii_case("de_DE.utf8"));
    // gettext goes by the list of languages in any locale but C's; the names
    // of days and months are the locale's.
    let locale = if has_german { GERMAN } else { "en_US.UTF-8" };
    let german = |command: &mut Command| -> Result<String> {
        let output = command
            .env("LC_ALL", locale)
            .env("LANGUAGE", "de")
            .output()
            .context("running gettext")?;
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let text =
        |original: &str| german(Command::new("gettext").args(["-d", "gnome-shell", original]));
    let no_events = text("No Events")?;
    if no_events == "No Events" {
        println!("  skip GNOME Shell's German translation is not installed");
        return Ok(());
    }
    let no_notifications = text("No Notifications")?;
    let dark_style = text("Dark Style")?;
    let today = text("Today")?;
    let power_off = german(Command::new("ngettext").args([
        "-d",
        "gnome-shell",
        "The system will power off automatically in %d second",
        "The system will power off automatically in %d seconds",
        "60",
    ]))?
    .replace("%d", "60");

    let mut checker = Checker::start(
        tally,
        SessionOptions {
            fixture: Some(
                r#"
        time = "2026-11-14T08:28:00"
        session = { can_power_off = true }
        dark_style = { available = true }
        do_not_disturb = { available = true }
        "#
                .to_owned(),
            ),
            wallpaper: Some(WALLPAPER.to_owned()),
            language: Language {
                locale: locale.to_owned(),
                languages: Some("de".to_owned()),
            },
            ..Default::default()
        },
    )?;
    let stage_has = |session: &Session, wanted: &[&str]| -> Result<bool> {
        let Some(stage) = surface(session, "gniri-stage")? else {
            return Ok(false);
        };
        let texts = texts(&stage["tree"]);
        Ok(wanted
            .iter()
            .all(|wanted| texts.iter().any(|text| text == wanted)))
    };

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
    if has_german {
        checker.expect("its date is written out in German", |session| {
            stage_has(session, &["Samstag", "14. November 2026"])
        });
    } else {
        println!("  skip the names of days: the locale {GERMAN} is not installed");
    }
    checker.expect("nothing of it is left in English", |session| {
        let Some(stage) = surface(session, "gniri-stage")? else {
            return Ok(false);
        };
        let texts = texts(&stage["tree"]);
        Ok(!["No Events", "No Notifications", "Today"]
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

    checker.session.quit()
}
