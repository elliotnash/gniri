// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs;
use std::path::Path;

use anyhow::{Result, anyhow, bail};
use serde_json::Value;

use super::{
    Checker, TOOLTIP, WALLPAPER, commands, has_state, on_stage, on_surface, output_size, panel,
    sent, surface, texts,
};
use crate::scene::{self, Scene};
use crate::session::{self, Session, SessionOptions, wait_until_within};
use crate::tree;

/// The applications' indicators in the bar, with the `tray` scene's: what
/// shows where, what a click of each button asks of an application, and
/// the menus, the overflow's among them. What the shell asked is read back
/// from the command log; no application is behind the indicators.
pub(super) fn tray() -> Result<(usize, usize)> {
    const MENU: &str = ".tray-menu";
    /// `-arrow-rise`: how far a menu is from the bar.
    const RISE: f64 = 6.0;
    const CHAT: &str = ":1.40/StatusNotifierItem";
    const BATTERY: &str = ":1.41/org/ayatana/NotificationItem/indicator_solaar";
    const VPN: &str = ":1.44/StatusNotifierItem";
    const PRINTER: &str = ":1.45/StatusNotifierItem";

    let fixture = Scene::load("tray")?.write_fixture("check-tray", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-tray".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
    })?;
    let (width, height) = output_size(&session)?;
    let mut pointer =
        crate::pointer::Pointer::connect(&session.wayland_socket(), (width as u32, height as u32))?;
    let shots = session::visual_dir()?.join("tray");
    fs::create_dir_all(&shots)?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };

    // The bar's buttons of the tray, by the name each has in the dump:
    // its application's, or "more" for the overflow's.
    let buttons = |session: &Session| -> Result<Vec<(String, Value)>> {
        let panel = panel(session)?;
        let mut found = Vec::new();
        tree::walk(&panel, &mut |node| {
            let classes = tree::classes(node);
            if classes.contains(&"tray-button") {
                found.push((
                    node["name"].as_str().unwrap_or_default().to_owned(),
                    node.clone(),
                ));
            } else if classes.contains(&"tray-overflow") {
                found.push(("more".to_owned(), node.clone()));
            }
        });
        Ok(found)
    };
    let button = |session: &Session, name: &str| -> Result<Value> {
        buttons(session)?
            .into_iter()
            .find(|(other, _)| other == name)
            .map(|(_, node)| node)
            .ok_or_else(|| anyhow!("the bar has no indicator {name:?}"))
    };
    let spot = |session: &Session, name: &str| -> Result<(f64, f64)> {
        session.gniri_msg(&["debug", "sync"])?;
        let [x, y, width, height] = tree::rect(&button(session, name)?, "box")?;
        Ok((x + width / 2.0, y + height / 2.0))
    };
    // What the open menu says, top to bottom; nothing while none is open.
    let menu = |session: &Session| -> Result<Vec<String>> {
        Ok(on_stage(session, MENU)?
            .map(|menu| texts(&menu))
            .unwrap_or_default())
    };
    // The entry called `label` of the open menu.
    let entry = |session: &Session, label: &str| -> Result<Value> {
        let menu = on_stage(session, MENU)?.ok_or_else(|| anyhow!("no menu is open"))?;
        let mut found = None;
        tree::walk(&menu, &mut |node| {
            if found.is_none()
                && tree::classes(node).contains(&"popup-menu-item")
                && texts(node) == [label]
            {
                found = Some(node.clone());
            }
        });
        found.ok_or_else(|| anyhow!("the menu has no {label:?}"))
    };
    let sent_now = |session: &Session, wanted: &str| -> Result<bool> { sent(session, wanted) };
    let count = |session: &Session, wanted: &str| -> Result<usize> {
        Ok(commands(session)?
            .iter()
            .filter(|command| command.starts_with(wanted))
            .count())
    };
    // Clicks with `button` on the indicator `name` until a menu shows (or,
    // with `menu` false, once): a click on a surface only just laid out
    // can miss.
    let press = |pointer: &mut crate::pointer::Pointer,
                 session: &Session,
                 name: &str,
                 how: &str|
     -> Result<()> {
        session.gniri_msg(&["debug", "sync"])?;
        let at = spot(session, name)?;
        match how {
            "right" => pointer.right_click(at),
            "middle" => pointer.middle_click(at),
            _ => pointer.click(at),
        }
    };
    let open = |pointer: &mut crate::pointer::Pointer,
                session: &Session,
                name: &str,
                how: &str|
     -> Result<()> {
        for _ in 0..3 {
            press(pointer, session, name, how)?;
            let shown = wait_until_within(
                "the menu to show",
                std::time::Duration::from_secs(1),
                || Ok(on_stage(session, MENU)?.is_some()),
            );
            if shown.is_ok() {
                session.gniri_msg(&["debug", "sync"])?;
                return Ok(());
            }
        }
        bail!("a {how} click on {name:?} opened no menu")
    };
    // Clicks the entry called `label` of the open menu, once it has the
    // pointer: until the compositor has the stage under the pointer a
    // click goes to what is behind.
    let choose =
        |pointer: &mut crate::pointer::Pointer, session: &Session, label: &str| -> Result<()> {
            session.gniri_msg(&["debug", "sync"])?;
            let [x, y, width, height] = tree::rect(&entry(session, label)?, "box")?;
            let spot = (x + width / 2.0, y + height / 2.0);
            wait_until_within(
                "the pointer to reach the entry",
                std::time::Duration::from_secs(3),
                || {
                    pointer.move_to((spot.0 + 1.0, spot.1))?;
                    pointer.move_to(spot)?;
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    Ok(has_state(&entry(session, label)?, "hover"))
                },
            )?;
            pointer.click(spot)
        };
    let away = (f64::from(width) / 2.0, f64::from(height) / 2.0);

    println!("tray: the bar");
    checker.expect(
        "four indicators show, in the scene's order, and the overflow's button",
        |session| {
            let names: Vec<String> = buttons(session)?
                .into_iter()
                .map(|(name, _)| name)
                .collect();
            Ok(names
                == [
                    "org.example.Chat",
                    "solaar",
                    "org.example.Sync",
                    "org.example.Weather",
                    "more",
                ])
        },
    );
    checker.expect(
        "each is drawn with its icon's symbolic form, where the theme has one",
        |session| {
            let icon = |name: &str| -> Result<String> {
                let mut icon = String::new();
                tree::walk(&button(session, name)?, &mut |node| {
                    if icon.is_empty()
                        && let Some(name) = node["icon"].as_str()
                    {
                        icon = name.to_owned();
                    }
                });
                Ok(icon)
            };
            Ok(icon("org.example.Chat")? == "mail-unread-symbolic"
                && icon("solaar")? == "battery-good-symbolic"
                && icon("org.example.Sync")? == "emblem-synchronizing"
                && icon("more")? == "view-more-horizontal-symbolic")
        },
    );
    checker.expect("one has its label beside its icon", |session| {
        Ok(texts(&button(session, "org.example.Weather")?) == ["8°"])
    });
    checker.expect(
        "they are left of the system status, the overflow's last",
        |session| {
            let panel = panel(session)?;
            let status = tree::rect(tree::select(&panel, ".panel-status-indicators-box")?, "box")?;
            let [x, _, width, _] = tree::rect(&button(session, "more")?, "box")?;
            Ok(x + width <= status[0])
        },
    );
    checker.session.screenshot(&shots.join("bar.png"))?;

    println!("tray: clicks");
    press(&mut pointer, &checker.session, "org.example.Chat", "left")?;
    checker.expect(
        "a click on an indicator that can be activated activates it",
        |session| sent_now(session, &format!("tray: Activate {{ key: {CHAT:?}")),
    );
    checker.expect("and opens no menu", |session| {
        std::thread::sleep(std::time::Duration::from_millis(200));
        Ok(on_stage(session, MENU)?.is_none())
    });
    press(&mut pointer, &checker.session, "org.example.Chat", "middle")?;
    checker.expect("a middle click is its secondary activation", |session| {
        sent_now(
            session,
            &format!("tray: SecondaryActivate {{ key: {CHAT:?}"),
        )
    });

    open(&mut pointer, &checker.session, "org.example.Chat", "right")?;
    checker.expect("a right click opens its menu", |session| {
        Ok(menu(session)?
            == [
                "Show Chat",
                "Do Not Disturb",
                "Mute Sounds",
                "Status",
                "Settings",
                "Quit",
            ])
    });
    checker.expect("and tells the application", |session| {
        sent_now(
            session,
            &format!("tray: MenuOpened {{ key: {CHAT:?}, id: 0 }}"),
        )
    });
    checker.expect("under its button, the rise away, and centred", |session| {
        let menu = on_stage(session, MENU)?.ok_or_else(|| anyhow!("no menu is open"))?;
        let [x, y, width, _] = tree::rect(&menu, "box")?;
        let [button_x, button_y, button_width, button_height] =
            tree::rect(&button(session, "org.example.Chat")?, "box")?;
        Ok((y - (button_y + button_height + RISE)).abs() < 1.0
            && (x + width / 2.0 - (button_x + button_width / 2.0)).abs() <= 1.0)
    });
    checker.expect("its button looks pressed meanwhile", |session| {
        Ok(has_state(&button(session, "org.example.Chat")?, "checked"))
    });
    checker.expect("a checked entry has a check mark", |session| {
        let mut icons = Vec::new();
        tree::walk(&entry(session, "Do Not Disturb")?, &mut |node| {
            icons.extend(node["icon"].as_str().map(str::to_owned));
        });
        Ok(icons == ["ornament-check-symbolic"])
    });
    checker.expect(
        "a submenu's entry keeps the room for an ornament, lined up with the others",
        |session| {
            let start = |label: &str| -> Result<f64> {
                let mut found = None;
                tree::walk(&entry(session, label)?, &mut |node| {
                    if found.is_none() && node["text"].as_str() == Some(label) {
                        found = Some(node.clone());
                    }
                });
                let label = found.ok_or_else(|| anyhow!("{label:?} has no label"))?;
                Ok(tree::rect(&label, "box")?[0])
            };
            Ok((start("Status")? - start("Show Chat")?).abs() < 0.5)
        },
    );

    choose(&mut pointer, &checker.session, "Status")?;
    checker.expect("a submenu unfolds under its entry", |session| {
        Ok(menu(session)?
            == [
                "Show Chat",
                "Do Not Disturb",
                "Mute Sounds",
                "Status",
                "Online",
                "Away",
                "Invisible",
                "Settings",
                "Quit",
            ])
    });
    checker.expect("and the application hears it opened", |session| {
        sent_now(
            session,
            &format!("tray: MenuOpened {{ key: {CHAT:?}, id: 5 }}"),
        )
    });
    checker.expect("an entry it cannot choose looks so", |session| {
        Ok(has_state(&entry(session, "Invisible")?, "insensitive"))
    });
    checker.session.screenshot(&shots.join("menu.png"))?;
    choose(&mut pointer, &checker.session, "Status")?;
    checker.expect("a second click folds it", |session| {
        Ok(!menu(session)?.contains(&"Online".to_owned())
            && sent_now(
                session,
                &format!("tray: MenuClosed {{ key: {CHAT:?}, id: 5 }}"),
            )?)
    });
    choose(&mut pointer, &checker.session, "Status")?;
    choose(&mut pointer, &checker.session, "Away")?;
    checker.expect("choosing an entry tells the application", |session| {
        sent_now(session, &format!("tray: Click {{ key: {CHAT:?}, id: 7"))
    });
    checker.expect(
        "and closes the menu, which the application hears",
        |session| {
            Ok(on_stage(session, MENU)?.is_none()
                && count(
                    session,
                    &format!("tray: MenuClosed {{ key: {CHAT:?}, id: 0 }}"),
                )? == 1
                && !has_state(&button(session, "org.example.Chat")?, "checked"))
        },
    );

    open(&mut pointer, &checker.session, "solaar", "left")?;
    checker.expect(
        "a click on one that cannot be activated opens its menu",
        |session| {
            Ok(
                menu(session)? == ["MX Master 3: 80%", "About Solaar", "Quit Solaar"]
                    && !sent_now(session, &format!("tray: Activate {{ key: {BATTERY:?}"))?,
            )
        },
    );
    press(&mut pointer, &checker.session, "solaar", "left")?;
    checker.expect("a second click closes it", |session| {
        Ok(on_stage(session, MENU)?.is_none())
    });
    open(&mut pointer, &checker.session, "solaar", "left")?;
    open(&mut pointer, &checker.session, "org.example.Sync", "right")?;
    checker.expect("another indicator's menu takes its place", |session| {
        Ok(menu(session)? == ["Up to date", "Pause Syncing"])
    });
    pointer.click(away)?;
    checker.expect("a click beside the menu closes it", |session| {
        Ok(on_stage(session, MENU)?.is_none())
    });

    println!("tray: the overflow");
    open(&mut pointer, &checker.session, "more", "left")?;
    checker.expect(
        "the overflow's menu has a row for each indicator the bar has no room for",
        |session| Ok(menu(session)? == ["VPN", "Printer"]),
    );
    checker.expect("its button looks pressed meanwhile", |session| {
        Ok(has_state(&button(session, "more")?, "checked"))
    });
    choose(&mut pointer, &checker.session, "VPN")?;
    checker.expect("a row unfolds the indicator's menu", |session| {
        Ok(
            menu(session)? == ["VPN", "Connected to Office", "Disconnect", "Printer"]
                && sent_now(
                    session,
                    &format!("tray: MenuOpened {{ key: {VPN:?}, id: 0 }}"),
                )?,
        )
    });
    checker.session.screenshot(&shots.join("overflow.png"))?;
    choose(&mut pointer, &checker.session, "Printer")?;
    checker.expect(
        "one with no menu is activated, and the menu closes",
        |session| {
            Ok(
                sent_now(session, &format!("tray: Activate {{ key: {PRINTER:?}"))?
                    && on_stage(session, MENU)?.is_none()
                    && sent_now(
                        session,
                        &format!("tray: MenuClosed {{ key: {VPN:?}, id: 0 }}"),
                    )?,
            )
        },
    );

    println!("tray: what an indicator says");
    checker.session.gniri_msg(&["debug", "sync"])?;
    let chat = spot(&checker.session, "org.example.Chat")?;
    pointer.glide_to(chat)?;
    checker.expect_within(
        "resting on an indicator shows its tooltip under the bar",
        std::time::Duration::from_secs(3),
        |session| {
            Ok(on_surface(session, TOOLTIP, ".gniri-tooltip")?
                .is_some_and(|label| texts(&label) == ["Chat\n3 unread messages\nfrom 2 people"]))
        },
    );
    checker.session.screenshot(&shots.join("tooltip.png"))?;
    pointer.glide_to(away)?;
    checker.expect("leaving it takes the tooltip away", |session| {
        Ok(surface(session, TOOLTIP)?.is_none())
    });

    println!("tray: dragging");
    let bar = |session: &Session| -> Result<Vec<String>> {
        Ok(buttons(session)?
            .into_iter()
            .map(|(name, _)| name)
            .filter(|name| name != "more")
            .collect())
    };
    // Presses on `from` once what is there shows the pointer on it
    // (`hovered`), goes to `to` as a hand would and lets go.
    let drag = |pointer: &mut crate::pointer::Pointer,
                session: &Session,
                from: (f64, f64),
                hovered: &dyn Fn(&Session) -> Result<bool>,
                to: (f64, f64),
                shot: Option<&Path>|
     -> Result<()> {
        session.gniri_msg(&["debug", "sync"])?;
        wait_until_within(
            "the pointer to reach what is dragged",
            std::time::Duration::from_secs(3),
            || {
                pointer.move_to((from.0 + 1.0, from.1))?;
                pointer.move_to(from)?;
                std::thread::sleep(std::time::Duration::from_millis(50));
                hovered(session)
            },
        )?;
        pointer.press()?;
        pointer.glide_to(to)?;
        // Resting there a moment, as a hand would before letting go.
        std::thread::sleep(std::time::Duration::from_millis(150));
        pointer.move_to((to.0 + 1.0, to.1))?;
        pointer.move_to(to)?;
        session.gniri_msg(&["debug", "sync"])?;
        if let Some(shot) = shot {
            session.screenshot(shot)?;
        }
        pointer.release()
    };
    // Where things are once they are laid out: a menu rebuilt a moment ago
    // has rows that have no place yet.
    let right_of = |session: &Session, name: &str| -> Result<(f64, f64)> {
        session.gniri_msg(&["debug", "sync"])?;
        let [x, y, width, height] = tree::rect(&button(session, name)?, "box")?;
        Ok((x + width - 4.0, y + height / 2.0))
    };
    // Over the bar, before its first indicator: the first place, however
    // the bar makes room (it grows towards its start).
    let first_place = |session: &Session| -> Result<(f64, f64)> {
        session.gniri_msg(&["debug", "sync"])?;
        let panel = panel(session)?;
        let [x, y, _, height] = tree::rect(tree::select(&panel, ".tray-box")?, "box")?;
        Ok((x - 60.0, y + height / 2.0))
    };
    let on_button = |name: &'static str| {
        move |session: &Session| -> Result<bool> { Ok(has_state(&button(session, name)?, "hover")) }
    };
    let on_row = |label: &'static str| {
        move |session: &Session| -> Result<bool> { Ok(has_state(&entry(session, label)?, "hover")) }
    };
    let row = |session: &Session, label: &str| -> Result<(f64, f64)> {
        session.gniri_msg(&["debug", "sync"])?;
        let [x, y, width, height] = tree::rect(&entry(session, label)?, "box")?;
        Ok((x + width / 2.0, y + height / 2.0))
    };

    let (from, to) = (
        spot(&checker.session, "org.example.Chat")?,
        right_of(&checker.session, "org.example.Weather")?,
    );
    drag(
        &mut pointer,
        &checker.session,
        from,
        &on_button("org.example.Chat"),
        to,
        None,
    )?;
    checker.expect("an indicator dragged along the bar goes there", |session| {
        Ok(bar(session)?
            == [
                "solaar",
                "org.example.Sync",
                "org.example.Weather",
                "org.example.Chat",
            ])
    });
    checker.expect("and is neither activated nor opened", |session| {
        Ok(
            count(session, &format!("tray: Activate {{ key: {CHAT:?}"))? == 1
                && on_stage(session, MENU)?.is_none(),
        )
    });
    let (from, to) = (
        spot(&checker.session, "solaar")?,
        spot(&checker.session, "more")?,
    );
    drag(
        &mut pointer,
        &checker.session,
        from,
        &on_button("solaar"),
        to,
        Some(&shots.join("drag-bar.png")),
    )?;
    checker.expect("one let go of on \"⋯\" leaves the bar", |session| {
        Ok(bar(session)?
            == [
                "org.example.Sync",
                "org.example.Weather",
                "org.example.Chat",
            ])
    });
    open(&mut pointer, &checker.session, "more", "left")?;
    checker.expect("for the head of the overflow", |session| {
        Ok(menu(session)? == ["Solaar", "VPN", "Printer"])
    });

    let (from, to) = (
        row(&checker.session, "Printer")?,
        first_place(&checker.session)?,
    );
    drag(
        &mut pointer,
        &checker.session,
        from,
        &on_row("Printer"),
        to,
        Some(&shots.join("drag-overflow.png")),
    )?;
    checker.expect(
        "a row of the overflow's menu dragged onto the bar goes there",
        |session| {
            Ok(bar(session)?
                == [
                    "org.example.Printer",
                    "org.example.Sync",
                    "org.example.Weather",
                    "org.example.Chat",
                ])
        },
    );
    checker.expect("and the menu shows what is left", |session| {
        Ok(menu(session)? == ["Solaar", "VPN"])
    });
    let (from, to) = (
        row(&checker.session, "VPN")?,
        first_place(&checker.session)?,
    );
    drag(
        &mut pointer,
        &checker.session,
        from,
        &on_row("VPN"),
        to,
        None,
    )?;
    checker.expect(
        "onto a full bar it pushes the bar's last indicator out",
        |session| {
            Ok(bar(session)?
                == [
                    "org.example.Vpn",
                    "org.example.Printer",
                    "org.example.Sync",
                    "org.example.Weather",
                ]
                && menu(session)? == ["Chat", "Solaar"])
        },
    );
    let (from, below) = (
        row(&checker.session, "Chat")?,
        row(&checker.session, "Solaar")?,
    );
    drag(
        &mut pointer,
        &checker.session,
        from,
        &on_row("Chat"),
        (below.0, below.1 + 8.0),
        None,
    )?;
    checker.expect("a row dragged down the menu goes there", |session| {
        Ok(menu(session)? == ["Solaar", "Chat"])
    });
    pointer.click(away)?;
    checker.expect("the menu closes as before", |session| {
        Ok(on_stage(session, MENU)?.is_none())
    });

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}
