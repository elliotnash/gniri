// SPDX-License-Identifier: GPL-3.0-or-later

use std::time::Duration;

use anyhow::Result;

use super::{
    BANNER_TIME, Checker, Tally, area, click, click_on, click_status_button, count_on_stage,
    has_state, key, on_stage, on_surface, panel, sent, sent_to, surface, text_of, text_on,
};
use crate::session::Session;
use crate::tree;

pub(super) fn notifications(tally: &mut Tally) -> Result<()> {
    const BANNER: &str = "gniri-banner";
    const CLOCK: &str = "#panelCenter .panel-button";

    let mut checker = Checker::with_scene(tally, "date-menu")?;
    let notify = |session: &Session, arguments: &[&str]| -> Result<String> {
        let mut all = vec!["debug", "notify"];
        all.extend(arguments);
        Ok(session.gniri_msg(&all)?.trim().to_owned())
    };
    let banner_title = |session: &Session| text_on(session, BANNER, ".message-title");
    let no_banner = |session: &Session| Ok(surface(session, BANNER)?.is_none());
    let menu_is_open = |session: &Session| Ok(on_stage(session, ".datemenu-popover")?.is_some());
    let menu_is_closed = |session: &Session| Ok(surface(session, "gniri-stage")?.is_none());
    let group_titles = |session: &Session| -> Result<Vec<String>> {
        let Some(stage) = surface(session, "gniri-stage")? else {
            return Ok(Vec::new());
        };
        Ok(
            tree::with_class(&stage["tree"], "message-notification-group")
                .into_iter()
                .filter_map(|group| text_of(group, ".message:0 .message-title"))
                .collect(),
        )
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
    std::thread::sleep(Duration::from_millis(4600));
    checker.expect("and stays until it is dealt with", |session| {
        Ok(banner_title(session)?.as_deref() == Some("Battery"))
    });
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
    key(&checker.session, "Escape")?;
    checker.expect("Escape closes the group first", |session| {
        Ok(
            on_stage(session, &format!("{SYSTEM} .message-group-header"))?.is_none()
                && on_stage(session, ".datemenu-popover")?.is_some(),
        )
    });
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
    let long_open = |session: &Session| -> Result<bool> {
        let Some(stage) = surface(session, "gniri-stage")? else {
            return Ok(false);
        };
        Ok(
            tree::with_class(&stage["tree"], "message-notification-group")
                .into_iter()
                .filter(|group| {
                    text_of(group, ".message:0 .message-title").as_deref() == Some("Long")
                })
                .any(|group| {
                    tree::select(group, ".message-expand-button")
                        .is_ok_and(|button| tree::classes(button).contains(&"expanded"))
                }),
        )
    };
    notify(
        &checker.session,
        &["--app", "Writer", "Long", &"Long text. ".repeat(30)],
    )?;
    checker.expect("(listed)", |session| {
        Ok(group_titles(session)?.first().map(String::as_str) == Some("Long"))
    });
    click(
        &checker.session,
        ".message-notification-group:0 .message-expand-button",
    )?;
    checker.expect("a card on its own opens to show all of it", long_open);
    notify(&checker.session, &["--app", "Pinger", "Ping", "Pong"])?;
    checker.expect("and stays open as others arrive", |session| {
        Ok(
            group_titles(session)?.first().map(String::as_str) == Some("Ping")
                && long_open(session)?,
        )
    });
    let width = |session: &Session| -> Result<f64> {
        Ok(area(session, "gniri-stage", ".datemenu-popover")?[2])
    };
    let before = width(&checker.session)?;
    notify(
        &checker.session,
        &["--app", &"Endless".repeat(100), "Named", "At length"],
    )?;
    checker.expect("a long name keeps to the menu's width", |session| {
        Ok(
            group_titles(session)?.first().map(String::as_str) == Some("Named")
                && width(session)? == before,
        )
    });

    click(&checker.session, ".world-clocks-button")?;
    checker.expect(
        "a card starts its application and closes the menu",
        |session| {
            Ok(sent(session, "launch-app: \"org.gnome.clocks\"")?
                && surface(session, "gniri-stage")?.is_none())
        },
    );

    let click_clock = |session: &Session| click_on(session, "gniri-panel", CLOCK);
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
    println!("do not disturb");
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "quick-settings"])?;
    checker.expect("(quick settings are open)", |session| {
        Ok(on_stage(session, ".quick-settings")?.is_some())
    });
    click(&checker.session, ".quick-toggle=\"Do Not Disturb\"")?;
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
        let sounds = sent_to(session, "sound")?;
        Ok(sounds
            .last()
            .is_some_and(|sound| sound.contains("alarm-clock-elapsed"))
            && !sounds.iter().any(|sound| sound.contains("\"bell\"")))
    });
    checker.session.quit()
}
