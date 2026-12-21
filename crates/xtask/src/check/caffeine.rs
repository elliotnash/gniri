// SPDX-License-Identifier: GPL-3.0-or-later

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use anyhow::Result;
use niri_ipc::Action;

use super::{
    Checker, Tally, WALLPAPER, WINDOW, click, has_state, on_stage, panel, sent, sent_to, surface,
    text_of, text_on, texts_on,
};
use crate::session;
use crate::session::{Session, SessionOptions};
use crate::tree;

pub(super) fn caffeine(tally: &mut Tally) -> Result<()> {
    const TOGGLE: &str = ".quick-toggle-has-menu:3";
    const CUP: &str = "#panelRight .caffeine-status";

    let mut checker = Checker::with_scene(tally, "caffeine")?;
    let last_sent =
        |session: &Session| -> Result<Option<String>> { Ok(sent_to(session, "caffeine")?.pop()) };
    // Whether it is checked, and its second line.
    let toggle = |session: &Session| -> Result<Option<(bool, Option<String>)>> {
        Ok(on_stage(session, TOGGLE)?.map(|toggle| {
            (
                has_state(&toggle, "checked"),
                text_of(&toggle, ".quick-toggle-subtitle"),
            )
        }))
    };
    // What stands beside the cup, if the cup shows.
    let indicator = |session: &Session| -> Result<Option<Option<String>>> {
        let panel = panel(session)?;
        Ok(tree::select(&panel, CUP)
            .ok()
            .map(|cup| text_of(cup, "GtkLabel")))
    };
    let display = |session: &Session| text_on(session, "gniri-osd", "GtkLabel");

    println!("caffeine");
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "quick-settings"])?;
    checker.expect("it starts off, with nothing in the bar", |session| {
        Ok(toggle(session)? == Some((false, None)) && indicator(session)?.is_none())
    });
    click(&checker.session, &format!("{TOGGLE} .quick-toggle"))?;
    checker.expect("a click switches it on with no end", |session| {
        Ok(
            last_sent(session)?.as_deref() == Some("Switch(Some(On { timer: None }))")
                && toggle(session)? == Some((true, None)),
        )
    });
    checker.expect("the bar shows a cup with nothing beside it", |session| {
        Ok(indicator(session)? == Some(None))
    });
    checker.expect("and the on-screen display says so", |session| {
        Ok(display(session)?.as_deref() == Some("Caffeine enabled"))
    });
    click(&checker.session, &format!("{TOGGLE} .quick-toggle"))?;
    checker.expect("another click switches it off", |session| {
        Ok(last_sent(session)?.as_deref() == Some("Switch(None)")
            && toggle(session)? == Some((false, None))
            && indicator(session)?.is_none()
            && display(session)?.as_deref() == Some("Caffeine disabled"))
    });

    let open_menu =
        |session: &Session| click(session, &format!("{TOGGLE} .quick-toggle-menu-button"));
    open_menu(&checker.session)?;
    checker.expect("the arrow opens the times there are", |session| {
        Ok(texts_on(session, "gniri-stage", ".quick-toggle-menu")?
            == [
                "Caffeine Timer",
                "15 minutes",
                "30 minutes",
                "1 hour",
                "Infinite",
            ])
    });
    click(&checker.session, ".quick-toggle-menu .popup-menu-item:0")?;
    checker.expect("choosing one starts its timer", |session| {
        Ok(last_sent(session)?.is_some_and(|sent| {
            sent.starts_with("Switch(Some(On { timer: Some(Timer { length: 900,")
        }) && on_stage(session, ".quick-toggle-menu")?.is_none())
    });
    checker.expect(
        "what is left shows on the toggle and in the bar",
        |session| {
            let left = Some("15:00".to_owned());
            Ok(toggle(session)? == Some((true, left.clone())) && indicator(session)? == Some(left))
        },
    );
    let checked_entries = |session: &Session| -> Result<Vec<bool>> {
        Ok(on_stage(session, ".quick-toggle-menu .popup-menu-section")?
            .map(|menu| {
                tree::with_class(&menu, "popup-menu-ornament")
                    .into_iter()
                    .map(|ornament| ornament["icon"] == "ornament-check-symbolic")
                    .collect()
            })
            .unwrap_or_default())
    };
    open_menu(&checker.session)?;
    checker.expect("the menu has a mark at the one that runs", |session| {
        Ok(checked_entries(session)? == [true, false, false, false])
    });
    click(&checker.session, ".quick-toggle-menu .popup-menu-item:3")?;
    checker.expect("Infinite takes the timer away", |session| {
        Ok(toggle(session)? == Some((true, None)) && indicator(session)? == Some(None))
    });
    checker.session.gniri_msg(&["debug", "close-menu"])?;

    println!("caffeine from the command line");
    checker.session.gniri_msg(&["caffeine"])?;
    checker.expect("`gniri msg caffeine` switches it off again", |session| {
        Ok(indicator(session)?.is_none())
    });
    checker.session.gniri_msg(&["caffeine", "--for", "90"])?;
    checker.expect("and on, for a time if it is given one", |session| {
        Ok(indicator(session)? == Some(Some("01:30:00".to_owned())))
    });
    let longest = r#"{"Caffeine":{"switch":"On","minutes":4294967295}}"#;
    let mut socket = UnixStream::connect(checker.session.gniri_socket())?;
    writeln!(socket, "{longest}")?;
    let mut answer = String::new();
    BufReader::new(socket).read_line(&mut answer)?;
    checker.expect("a request over the socket may ask for longer", |session| {
        Ok(answer.starts_with("{\"Ok\"")
            && indicator(session)?.is_some_and(|left| left.is_some_and(|left| left.len() > 8)))
    });
    checker.session.gniri_msg(&["caffeine", "off"])?;
    checker.expect("(it is off)", |session| Ok(indicator(session)?.is_none()));
    checker.expect("(and the display is gone)", |session| {
        Ok(display(session)?.is_none())
    });
    // The pipe `2>&1 | head` leaves once head has quit.
    let (unread, closed) = std::io::pipe()?;
    drop(unread);
    let unanswered = checker
        .session
        .gniri_msg_command(&["caffeine"])
        .env("GNIRI_SOCKET", checker.session.runtime_dir().join("nobody"))
        .stderr(closed)
        .status()?;
    checker.expect(
        "with stderr closed, a request nobody answers still fails cleanly",
        move |_| Ok(unanswered.code() == Some(1)),
    );

    println!("caffeine and fullscreen windows");
    checker.session.spawn_window(WINDOW)?;
    checker
        .session
        .action(Action::MaximizeWindowToEdges { id: None })?;
    std::thread::sleep(Duration::from_millis(300));
    checker.expect("a window that leaves the bar its room is none", |session| {
        Ok(indicator(session)?.is_none())
    });
    checker
        .session
        .action(Action::FullscreenWindow { id: None })?;
    checker.expect("a fullscreen window switches it on", |session| {
        Ok(last_sent(session)?.as_deref() == Some("Fullscreen(true)")
            && indicator(session)? == Some(None))
    });
    checker.expect("with nothing on the display", |session| {
        Ok(display(session)?.is_none())
    });
    checker.session.gniri_msg(&["caffeine"])?;
    checker.expect("it can be switched off over the window", |session| {
        Ok(indicator(session)?.is_none())
    });
    checker.session.action(Action::FocusWorkspaceDown {})?;
    checker.expect("out of view the window does not count", |session| {
        Ok(last_sent(session)?.as_deref() == Some("Fullscreen(false)"))
    });
    checker.session.action(Action::FocusWorkspaceUp {})?;
    checker.expect("and back in view it does again", |session| {
        Ok(indicator(session)? == Some(None))
    });
    checker.session.gniri_msg(&["debug", "locked"])?;
    checker.expect("but not behind the lock screen", |session| {
        Ok(last_sent(session)?.as_deref() == Some("Locked(true)"))
    });

    checker.session.quit()?;
    caffeine_for_real(tally)
}

/// With no fixture: niri has its `org.freedesktop.ScreenSaver` on the
/// session's bus, and the screen fades unless gniri has niri hold the idle
/// time still.
fn caffeine_for_real(tally: &mut Tally) -> Result<()> {
    const IDLE: Duration = Duration::from_secs(2);
    /// `BLANK_LOCKED_AFTER`: counted from the last input.
    const LOCKED_BLANK: Duration = Duration::from_secs(15);

    let mut checker = Checker::start(
        tally,
        SessionOptions {
            // The real backlight and the real session are not to be touched.
            config: Some(format!(
                "[idle]\nblank_after = {}\ndim = false\n\
                 [lock]\nautomatic = false\non_suspend = false\n\
                 [caffeine]\nrestore = true\n",
                IDLE.as_secs()
            )),
            wallpaper: Some(WALLPAPER.to_owned()),
            niri_config: session::niri_config("idle"),
            ..Default::default()
        },
    )?;
    let fading = |session: &Session| Ok(surface(session, "gniri-fade")?.is_some());

    println!("caffeine with niri's own idle time");
    checker.expect_within("left alone, the screen fades", IDLE * 3, fading);
    checker.session.gniri_msg(&["caffeine", "on"])?;
    checker.expect("switching it on brings the screen back", |session| {
        Ok(!fading(session)?)
    });
    std::thread::sleep(IDLE * 2);
    checker.expect("and it stays, however long nobody is there", |session| {
        Ok(!fading(session)?)
    });
    checker.session.gniri_msg(&["caffeine", "off"])?;
    checker.expect_within("until it is switched off", IDLE * 3, fading);

    // In seconds.
    let left = |session: &Session| -> Result<Option<u32>> {
        let panel = panel(session)?;
        Ok(tree::select(&panel, "#panelRight .caffeine-status")
            .ok()
            .and_then(|cup| text_of(cup, "GtkLabel"))
            .and_then(|text| {
                text.split(':')
                    .try_fold(0, |all, part| Some(all * 60 + part.parse::<u32>().ok()?))
            }))
    };
    checker
        .session
        .gniri_msg(&["caffeine", "on", "--for", "30"])?;
    checker.expect("a timer counts down", |session| {
        Ok(left(session)?.is_some_and(|left| (1790..1800).contains(&left)))
    });
    checker.session.restart_shell()?;
    checker.expect("and goes on after a restart, if it is to", |session| {
        Ok(left(session)?.is_some_and(|left| (1700..1799).contains(&left)))
    });
    std::thread::sleep(IDLE * 2);
    checker.expect("with the screen held again", |session| {
        Ok(!fading(session)?)
    });

    // Last, as nothing here turns the nested screen on again. Another
    // program holds the idle time too, and does not give it back.
    checker.session.spawn_debug_window(&["--inhibit-idle"])?;
    checker.session.gniri_msg(&["debug", "locked"])?;
    checker.expect_within(
        "behind the lock screen it turns off all the same, whatever holds the idle time",
        LOCKED_BLANK + IDLE * 3,
        |session| sent(session, "niri: PowerOffMonitors"),
    );
    checker.expect("and the timer goes on", |session| {
        Ok(left(session)?.is_some())
    });

    checker.session.quit()
}
