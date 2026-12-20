// SPDX-License-Identifier: GPL-3.0-or-later

use anyhow::Result;

use super::{Checker, WALLPAPER, click, count_on_stage, on_path, on_stage, texts};
use crate::scene::{self, Scene};
use crate::session::{Session, SessionOptions};

/// The date menu's calendar events and world clocks, from the
/// `date-menu-events` scene: the calendar server and GNOME Clocks are
/// stood in for by the fixture.
pub(super) fn calendar_and_clocks() -> Result<(usize, usize)> {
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
