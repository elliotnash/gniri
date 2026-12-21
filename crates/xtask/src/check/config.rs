// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs;
use std::os::unix::fs::symlink;
use std::time::Duration;

use anyhow::Result;
use niri_ipc::Action;

use super::{
    BAR, Checker, Tally, click, commands, count_on, key, key_until, near, on_stage, on_surface,
    panel, pixel, sent, surface, text_of, text_on, texts,
};
use crate::session::{Session, SessionOptions};
use crate::tree;

pub(super) fn config_reload(tally: &mut Tally) -> Result<()> {
    const SURFACE: &str = "gniri-overview";
    const CLOCK: &str = ".clock-display .clock";
    const PERCENTAGE: &str = "#panelRight .power-status GtkLabel";
    /// A pixel of the desktop with nothing of gniri's on it.
    const DESKTOP: (u32, u32) = (800, 600);
    const DARK_BAR: [u8; 3] = [53, 53, 55];
    /// 75% of rgb(198,198,198) over the grey wallpaper.
    const LIGHT_BAR: [u8; 3] = [180, 180, 180];
    const BASE: &str = r##"
        [idle]
        blank_after = 0
        [lock]
        automatic = false
        on_suspend = false
    "##;

    let with_base = |settings: &str| format!("{BASE}\n{settings}");
    let write = |session: &Session, settings: &str| session.configure(&with_base(settings));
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
    let mut checker = Checker::start(
        tally,
        SessionOptions {
            config: Some(with_base(START)),
            fixture: Some(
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
        "#
                .to_owned(),
            ),
            ..Default::default()
        },
    )?;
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
    write(
        &checker.session,
        &START.replace("12h", "24h").replace(
            "show_battery_percentage = true",
            "show_battery_percentage = false",
        ),
    )?;
    checker.expect("the clock takes a changed format at once", |session| {
        Ok(clock(session)?.is_some_and(|text| text.ends_with("08:28")))
    });
    checker.expect("and the battery's number goes", |session| {
        Ok(tree::select(&panel(session)?, PERCENTAGE).is_err())
    });
    write(
        &checker.session,
        &START.replace("style = \"dark\"", "style = \"light\""),
    )?;
    checker.expect("the light style is taken at once", |session| {
        Ok(near(pixel(session, BAR.0, BAR.1)?, LIGHT_BAR))
    });
    write(&checker.session, START)?;
    checker.expect("and the dark one again", |session| {
        Ok(near(pixel(session, BAR.0, BAR.1)?, DARK_BAR))
    });
    write(&checker.session, &START.replace("#808080", "#3584e4"))?;
    checker.expect("another wallpaper colour is drawn", |session| {
        Ok(near(desktop(session)?, [53, 132, 228]))
    });
    checker.expect("with the clock back as it was", |session| {
        Ok(clock(session)?.is_some_and(|text| text.ends_with("8:28 AM")))
    });

    write(
        &checker.session,
        &START.replace(
            "show_battery_percentage = true",
            "outputs = [\"some-other-output\"]",
        ),
    )?;
    checker.expect(
        "an output taken off the panel's list loses its panel",
        |session| Ok(surface(session, "gniri-panel")?.is_none()),
    );
    checker.session.action(Action::OpenOverview {})?;
    std::thread::sleep(Duration::from_millis(300));
    checker.expect("and with it the dash", |session| {
        Ok(session.overview_is_open()? && surface(session, SURFACE)?.is_none())
    });
    write(&checker.session, START)?;
    checker.expect("back on the list, it has both again", |session| {
        Ok(surface(session, "gniri-panel")?.is_some() && tiles(session)? == 2)
    });
    write(
        &checker.session,
        &START.replace(
            "\"org.gnome.Calculator\"]",
            "\"org.gnome.Calculator\", \"org.gnome.TextEditor\"]",
        ),
    )?;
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
    write(
        &checker.session,
        &format!("{START}\n[date_menu]\nworld_clocks = false"),
    )?;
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
    checker.session.configure(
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

    println!("config file: what a search remembers");
    let finds = |session: &Session, names: &[&str]| -> Result<bool> {
        Ok(
            on_surface(session, "gniri-quick-search", ".quick-search-apps")?
                .is_some_and(|row| texts(&row) == names),
        )
    };
    // "e" starts a word of the one and is only inside the other's, so the
    // other is not first before it has been used.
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
    write(
        &checker.session,
        &format!("{START}\n[search]\nlearn = false"),
    )?;
    std::thread::sleep(Duration::from_millis(700));
    checker.session.gniri_msg(&["search"])?;
    checker.session.gniri_msg(&["debug", "quick-search", "e"])?;
    checker.expect("without search.learn it is not", |session| {
        finds(session, &["Text Editor", "Files"])
    });
    checker.session.gniri_msg(&["search"])?;
    write(&checker.session, START)?;
    std::thread::sleep(Duration::from_millis(700));
    checker.session.gniri_msg(&["search"])?;
    checker.session.gniri_msg(&["debug", "quick-search", "e"])?;
    checker.expect("nor once it is back: it was forgotten", |session| {
        finds(session, &["Text Editor", "Files"])
    });
    checker.session.gniri_msg(&["search"])?;
    println!("config file: mistakes");
    let before = commands(&checker.session)?.len();
    write(
        &checker.session,
        "[clock]\nformat = \"13h\"\n[dash]\nfavorites = []",
    )?;
    std::thread::sleep(Duration::from_millis(700));
    checker.expect("a file with a mistake changes nothing", |session| {
        Ok(
            clock(session)?.is_some_and(|text| text.ends_with("8:28 AM"))
                && commands(session)?.len() == before,
        )
    });
    write(&checker.session, &START.replace("12h", "24h"))?;
    checker.expect("and the next good one is taken", |session| {
        Ok(clock(session)?.is_some_and(|text| text.ends_with("08:28")))
    });
    fs::remove_file(checker.session.config_file())?;
    checker.expect(
        "without the file the settings are the defaults",
        |session| {
            Ok(surface(session, "gniri-wallpaper")?.is_none()
                && tree::select(&panel(session)?, PERCENTAGE).is_err())
        },
    );
    write(&checker.session, START)?;
    checker.expect("and a file made later is found", |session| {
        Ok(surface(session, "gniri-wallpaper")?.is_some()
            && clock(session)?.is_some_and(|text| text.ends_with("8:28 AM")))
    });

    println!("config file: a link to a file kept elsewhere");
    let file = checker.session.config_file();
    let kept = |name: &str| file.with_file_name(name);
    let point_to = |name: &str| -> Result<()> {
        let link = kept("link");
        symlink(kept(name), &link)?;
        Ok(fs::rename(link, &file)?)
    };
    fs::write(kept("first.toml"), with_base(&START.replace("12h", "24h")))?;
    fs::write(kept("second.toml"), with_base(START))?;
    point_to("first.toml")?;
    checker.expect("a link's file is read", |session| {
        Ok(clock(session)?.is_some_and(|text| text.ends_with("08:28")))
    });
    point_to("second.toml")?;
    checker.expect("so is another it is pointed to", |session| {
        Ok(clock(session)?.is_some_and(|text| text.ends_with("8:28 AM")))
    });
    fs::write(kept("second.toml"), with_base(&START.replace("12h", "24h")))?;
    checker.expect("and an edit of that one is noticed", |session| {
        Ok(clock(session)?.is_some_and(|text| text.ends_with("08:28")))
    });

    checker.session.quit()?;

    // With real services gniri is the notification server on the session's
    // bus, and tells of a mistake itself.
    let mut checker = Checker::start(
        tally,
        SessionOptions {
            config: Some(with_base(START)),
            ..Default::default()
        },
    )?;
    // The server takes a moment to claim its name.
    std::thread::sleep(Duration::from_millis(500));
    write(&checker.session, "[clock]\nformat24 = true")?;
    checker.expect("a mistake is told of in a notification", |session| {
        Ok(
            text_on(session, "gniri-banner", ".message-title")?.as_deref()
                == Some("gniri’s settings were not changed")
                && text_on(session, "gniri-banner", ".message-body")?
                    .is_some_and(|body| body.contains("format24")),
        )
    });
    write(&checker.session, START)?;
    checker.expect("which goes when the file is right again", |session| {
        Ok(surface(session, "gniri-banner")?.is_none())
    });

    println!("config file: the default style");
    write(&checker.session, &START.replace("style = \"dark\"", ""))?;
    checker.expect("the shell is light while Dark Style is off", |session| {
        Ok(near(pixel(session, BAR.0, BAR.1)?, LIGHT_BAR))
    });
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "quick-settings"])?;
    const DARK_STYLE: &str = ".quick-toggle=\"Dark Style\"";
    click(&checker.session, DARK_STYLE)?;
    checker.expect("turning it on makes the shell dark", |session| {
        Ok(near(pixel(session, BAR.0, BAR.1)?, DARK_BAR))
    });
    click(&checker.session, DARK_STYLE)?;
    checker.expect("and turning it off, light again", |session| {
        Ok(near(pixel(session, BAR.0, BAR.1)?, LIGHT_BAR))
    });
    checker.session.quit()
}
