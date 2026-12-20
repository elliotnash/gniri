// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs;

use anyhow::Result;
use niri_ipc::Action;

use super::{
    Checker, WALLPAPER, WINDOW, click_with, commands, has_state, on_stage, output_size, panel,
    sent, surface, text_of, texts,
};
use crate::scene::{self, Scene};
use crate::session::{self, Session, SessionOptions};
use crate::tree;

/// Caffeine: its toggle, its menu and its indicator over a scene's
/// services, and then the real thing, where niri counts the idle time and
/// is asked to hold it still.
pub(super) fn caffeine() -> Result<(usize, usize)> {
    const TOGGLE: &str = ".quick-toggle-has-menu:3";
    const CUP: &str = "#panelRight .caffeine-status";

    let fixture = Scene::load("caffeine")?.write_fixture("check-caffeine", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-caffeine".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
    })?;
    let (width, height) = output_size(&session)?;
    let mut pointer =
        crate::pointer::Pointer::connect(&session.wayland_socket(), (width as u32, height as u32))?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    let last_sent = |session: &Session| -> Result<Option<String>> {
        Ok(commands(session)?
            .into_iter()
            .rev()
            .find_map(|command| command.strip_prefix("caffeine: ").map(str::to_owned)))
    };
    // Whether the toggle is checked, and its second line.
    let toggle = |session: &Session| -> Result<Option<(bool, Option<String>)>> {
        Ok(on_stage(session, TOGGLE)?.map(|toggle| {
            (
                has_state(&toggle, "checked"),
                text_of(&toggle, ".quick-toggle-subtitle"),
            )
        }))
    };
    // What the bar's indicator says beside its cup, if it shows.
    let indicator = |session: &Session| -> Result<Option<Option<String>>> {
        let panel = panel(session)?;
        Ok(tree::select(&panel, CUP)
            .ok()
            .map(|cup| text_of(cup, "GtkLabel")))
    };
    let display = |session: &Session| -> Result<Option<String>> {
        Ok(surface(session, "gniri-osd")?.and_then(|osd| text_of(&osd["tree"], "GtkLabel")))
    };

    println!("caffeine");
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "quick-settings"])?;
    checker.expect("it starts off, with nothing in the bar", |session| {
        Ok(toggle(session)? == Some((false, None)) && indicator(session)?.is_none())
    });
    click_with(
        &checker.session,
        &mut pointer,
        &format!("{TOGGLE} .quick-toggle"),
    )?;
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
    click_with(
        &checker.session,
        &mut pointer,
        &format!("{TOGGLE} .quick-toggle"),
    )?;
    checker.expect("another click switches it off", |session| {
        Ok(last_sent(session)?.as_deref() == Some("Switch(None)")
            && toggle(session)? == Some((false, None))
            && indicator(session)?.is_none()
            && display(session)?.as_deref() == Some("Caffeine disabled"))
    });

    let open_menu = |session: &Session, pointer: &mut crate::pointer::Pointer| {
        click_with(
            session,
            pointer,
            &format!("{TOGGLE} .quick-toggle-menu-button"),
        )
    };
    open_menu(&checker.session, &mut pointer)?;
    checker.expect("the arrow opens the times there are", |session| {
        Ok(
            on_stage(session, ".quick-toggle-menu")?.is_some_and(|menu| {
                texts(&menu)
                    == [
                        "Caffeine Timer",
                        "15 minutes",
                        "30 minutes",
                        "1 hour",
                        "Infinite",
                    ]
            }),
        )
    });
    click_with(
        &checker.session,
        &mut pointer,
        ".quick-toggle-menu .popup-menu-item:0",
    )?;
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
        let mut checked = Vec::new();
        if let Some(menu) = on_stage(session, ".quick-toggle-menu .popup-menu-section")? {
            tree::walk(&menu, &mut |node| {
                if tree::classes(node).contains(&"popup-menu-ornament") {
                    checked.push(node["icon"] == "ornament-check-symbolic");
                }
            });
        }
        Ok(checked)
    };
    open_menu(&checker.session, &mut pointer)?;
    checker.expect("the menu has a mark at the one that runs", |session| {
        Ok(checked_entries(session)? == [true, false, false, false])
    });
    click_with(
        &checker.session,
        &mut pointer,
        ".quick-toggle-menu .popup-menu-item:3",
    )?;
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
    checker.session.gniri_msg(&["caffeine", "off"])?;
    checker.expect("(it is off)", |session| Ok(indicator(session)?.is_none()));
    checker.expect("(and the display is gone)", |session| {
        Ok(display(session)?.is_none())
    });

    println!("caffeine and fullscreen windows");
    checker.session.spawn_window(WINDOW)?;
    checker
        .session
        .action(Action::MaximizeWindowToEdges { id: None })?;
    std::thread::sleep(std::time::Duration::from_millis(300));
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

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    let (real_passed, real_failed) = caffeine_for_real()?;
    Ok((passed + real_passed, failed + real_failed))
}

/// Caffeine with no fixture: niri has its `org.freedesktop.ScreenSaver` on
/// the nested session's own bus, and the screen fades after two seconds
/// without input unless gniri asked niri to hold the idle time still.
fn caffeine_for_real() -> Result<(usize, usize)> {
    const IDLE: std::time::Duration = std::time::Duration::from_secs(2);

    let logs = session::visual_dir()?.join("logs");
    let niri_config = logs.join("check-caffeine.kdl");
    let nested = session::workspace_root().join("tests/visual/niri/test.kdl");
    // niri only takes its names on the bus in a session of its own, unless
    // it is told to.
    fs::write(
        &niri_config,
        format!(
            "include \"{}\"\ndebug {{\n    dbus-interfaces-in-non-session-instances\n}}\n",
            nested.display()
        ),
    )?;
    let config = logs.join("check-caffeine.toml");
    // Nothing here may reach the real screen or the real session: no
    // dimming, no lock.
    fs::write(
        &config,
        format!(
            "[idle]\nblank_after = {}\ndim = false\n\
             [lock]\nautomatic = false\non_suspend = false\n\
             [caffeine]\nrestore = true\n",
            IDLE.as_secs()
        ),
    )?;
    let session = Session::start(&SessionOptions {
        name: "check-caffeine-niri".to_owned(),
        niri_config: Some(niri_config),
        renderer: "vulkan".to_owned(),
        gniri_args: vec![
            "--config".to_owned(),
            config.display().to_string(),
            "--wallpaper".to_owned(),
            WALLPAPER.to_owned(),
        ],
    })?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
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

    // The seconds left, by the bar.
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

    // Last: nothing here turns the nested screen on again.
    checker.session.gniri_msg(&["debug", "locked"])?;
    checker.expect_within(
        "behind the lock screen it turns off all the same",
        IDLE * 3,
        |session| sent(session, "niri: PowerOffMonitors"),
    );
    checker.expect("and the timer goes on", |session| {
        Ok(left(session)?.is_some())
    });

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}
