// SPDX-License-Identifier: GPL-3.0-or-later

use std::time::Duration;

use anyhow::{Result, bail};
use serde_json::Value;

use super::{
    Checker, TOOLTIP, Tally, area, click, has_state, hover_on, on_stage, on_surface, panel, sent,
    spot, surface, texts_on, times_sent, until_arrived,
};
use crate::session::Session;
use crate::tree;

/// The applications' indicators in the bar, with the `tray` scene's: what
/// shows where, what a click of each button asks of an application, and
/// the menus, the overflow's among them. What the shell asked is read back
/// from the command log; no application is behind the indicators.
pub(super) fn tray(tally: &mut Tally) -> Result<()> {
    const MENU: &str = ".tray-menu";
    /// `-arrow-rise`: how far a menu is from the bar.
    const RISE: f64 = 6.0;
    const PANEL: &str = "gniri-panel";
    const STAGE: &str = "gniri-stage";
    const CHAT: &str = ":1.40/StatusNotifierItem";
    const BATTERY: &str = ":1.41/org/ayatana/NotificationItem/indicator_solaar";
    const VPN: &str = ":1.44/StatusNotifierItem";
    const PRINTER: &str = ":1.45/StatusNotifierItem";

    let mut checker = Checker::with_scene(tally, "tray")?;
    let (width, height) = checker.session.output_size()?;
    // The applications whose indicators the bar has, and "more" for the
    // overflow's button.
    let buttons = |session: &Session| -> Result<Vec<String>> {
        let panel = panel(session)?;
        let mut found = Vec::new();
        tree::walk(&panel, &mut |node| {
            let classes = tree::classes(node);
            if classes.contains(&"tray-button") {
                found.extend(node["name"].as_str().map(str::to_owned));
            } else if classes.contains(&"tray-overflow") {
                found.push("more".to_owned());
            }
        });
        Ok(found)
    };
    let button = |name: &str| match name {
        "more" => ".tray-overflow".to_owned(),
        name => format!("#\"{name}\".tray-button"),
    };
    let button_is = |session: &Session, name: &str, state: &str| -> Result<bool> {
        Ok(on_surface(session, PANEL, &button(name))?.is_some_and(|node| has_state(&node, state)))
    };
    // What the open menu says, top to bottom; nothing while none is open.
    let menu = |session: &Session| texts_on(session, STAGE, MENU);
    let entry = |label: &str| format!(".popup-menu-item=\"{label}\"");
    let press = |session: &Session, name: &str, how: &str| -> Result<()> {
        session.sync()?;
        let at = spot(session, PANEL, &button(name))?;
        let mut pointer = session.pointer()?;
        match how {
            "right" => pointer.right_click(at),
            "middle" => pointer.middle_click(at),
            _ => pointer.click(at),
        }
    };
    let open = |session: &Session, name: &str, how: &str| -> Result<()> {
        let shown = until_arrived(
            session,
            || press(session, name, how),
            |session| Ok(on_stage(session, MENU)?.is_some()),
        )?;
        if !shown {
            bail!("a {how} click on {name:?} opened no menu");
        }
        Ok(())
    };
    let choose = |session: &Session, label: &str| click(session, &entry(label));
    let away = (f64::from(width) / 2.0, f64::from(height) / 2.0);

    println!("tray: the bar");
    checker.expect(
        "four indicators show, in the scene's order, and the overflow's button",
        |session| {
            Ok(buttons(session)?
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
            let icon = |name: &str| -> Result<Value> {
                Ok(
                    on_surface(session, PANEL, &format!("{} GtkImage", button(name)))?
                        .unwrap_or_default()["icon"]
                        .take(),
                )
            };
            Ok(icon("org.example.Chat")? == "mail-unread-symbolic"
                && icon("solaar")? == "battery-good-symbolic"
                && icon("org.example.Sync")? == "emblem-synchronizing"
                && icon("more")? == "view-more-horizontal-symbolic")
        },
    );
    checker.expect("one has its label beside its icon", |session| {
        Ok(texts_on(session, PANEL, &button("org.example.Weather"))? == ["8°"])
    });
    checker.expect(
        "they are left of the system status, the overflow's last",
        |session| {
            let status = area(session, PANEL, ".panel-status-indicators-box")?;
            let [x, _, width, _] = area(session, PANEL, &button("more"))?;
            Ok(x + width <= status[0])
        },
    );
    checker.picture("bar")?;

    println!("tray: clicks");
    press(&checker.session, "org.example.Chat", "left")?;
    checker.expect(
        "a click on an indicator that can be activated activates it",
        |session| sent(session, &format!("tray: Activate {{ key: {CHAT:?}")),
    );
    checker.expect("and opens no menu", |session| {
        std::thread::sleep(Duration::from_millis(200));
        Ok(on_stage(session, MENU)?.is_none())
    });
    press(&checker.session, "org.example.Chat", "middle")?;
    checker.expect("a middle click is its secondary activation", |session| {
        sent(
            session,
            &format!("tray: SecondaryActivate {{ key: {CHAT:?}"),
        )
    });

    open(&checker.session, "org.example.Chat", "right")?;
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
        sent(
            session,
            &format!("tray: MenuOpened {{ key: {CHAT:?}, id: 0 }}"),
        )
    });
    checker.expect("under its button, the rise away, and centred", |session| {
        let [x, y, width, _] = area(session, STAGE, MENU)?;
        let [button_x, button_y, button_width, button_height] =
            area(session, PANEL, &button("org.example.Chat"))?;
        Ok((y - (button_y + button_height + RISE)).abs() < 1.0
            && (x + width / 2.0 - (button_x + button_width / 2.0)).abs() <= 1.0)
    });
    checker.expect("its button looks pressed meanwhile", |session| {
        button_is(session, "org.example.Chat", "checked")
    });
    checker.expect("a checked entry has a check mark", |session| {
        let ornament = format!("{} GtkImage", entry("Do Not Disturb"));
        Ok(on_stage(session, &ornament)?
            .is_some_and(|ornament| ornament["icon"] == "ornament-check-symbolic"))
    });
    checker.expect(
        "a submenu's entry keeps the room for an ornament, lined up with the others",
        |session| {
            let start = |label: &str| -> Result<f64> {
                Ok(area(
                    session,
                    STAGE,
                    &format!("{} GtkLabel=\"{label}\"", entry(label)),
                )?[0])
            };
            Ok((start("Status")? - start("Show Chat")?).abs() < 0.5)
        },
    );

    choose(&checker.session, "Status")?;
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
        sent(
            session,
            &format!("tray: MenuOpened {{ key: {CHAT:?}, id: 5 }}"),
        )
    });
    checker.expect("an entry it cannot choose looks so", |session| {
        Ok(on_stage(session, &entry("Invisible"))?
            .is_some_and(|entry| has_state(&entry, "insensitive")))
    });
    checker.picture("menu")?;
    choose(&checker.session, "Status")?;
    checker.expect("a second click folds it", |session| {
        Ok(!menu(session)?.contains(&"Online".to_owned())
            && sent(
                session,
                &format!("tray: MenuClosed {{ key: {CHAT:?}, id: 5 }}"),
            )?)
    });
    choose(&checker.session, "Status")?;
    choose(&checker.session, "Away")?;
    checker.expect("choosing an entry tells the application", |session| {
        sent(session, &format!("tray: Click {{ key: {CHAT:?}, id: 7"))
    });
    checker.expect(
        "and closes the menu, which the application hears",
        |session| {
            Ok(on_stage(session, MENU)?.is_none()
                && times_sent(
                    session,
                    &format!("tray: MenuClosed {{ key: {CHAT:?}, id: 0 }}"),
                )? == 1
                && !button_is(session, "org.example.Chat", "checked")?)
        },
    );

    open(&checker.session, "solaar", "left")?;
    checker.expect(
        "a click on one that cannot be activated opens its menu",
        |session| {
            Ok(
                menu(session)? == ["MX Master 3: 80%", "About Solaar", "Quit Solaar"]
                    && !sent(session, &format!("tray: Activate {{ key: {BATTERY:?}"))?,
            )
        },
    );
    press(&checker.session, "solaar", "left")?;
    checker.expect("a second click closes it", |session| {
        Ok(on_stage(session, MENU)?.is_none())
    });
    open(&checker.session, "solaar", "left")?;
    open(&checker.session, "org.example.Sync", "right")?;
    checker.expect("another indicator's menu takes its place", |session| {
        Ok(menu(session)? == ["Up to date", "Pause Syncing"])
    });
    checker.session.pointer()?.click(away)?;
    checker.expect("a click beside the menu closes it", |session| {
        Ok(on_stage(session, MENU)?.is_none())
    });

    println!("tray: the overflow");
    open(&checker.session, "more", "left")?;
    checker.expect(
        "the overflow's menu has a row for each indicator the bar has no room for",
        |session| Ok(menu(session)? == ["VPN", "Printer"]),
    );
    checker.expect("its button looks pressed meanwhile", |session| {
        button_is(session, "more", "checked")
    });
    choose(&checker.session, "VPN")?;
    checker.expect("a row unfolds the indicator's menu", |session| {
        Ok(
            menu(session)? == ["VPN", "Connected to Office", "Disconnect", "Printer"]
                && sent(
                    session,
                    &format!("tray: MenuOpened {{ key: {VPN:?}, id: 0 }}"),
                )?,
        )
    });
    checker.picture("overflow")?;
    choose(&checker.session, "Printer")?;
    checker.expect(
        "one with no menu is activated, and the menu closes",
        |session| {
            Ok(
                sent(session, &format!("tray: Activate {{ key: {PRINTER:?}"))?
                    && on_stage(session, MENU)?.is_none()
                    && sent(
                        session,
                        &format!("tray: MenuClosed {{ key: {VPN:?}, id: 0 }}"),
                    )?,
            )
        },
    );

    println!("tray: what an indicator says");
    checker.session.sync()?;
    let chat = spot(&checker.session, PANEL, &button("org.example.Chat"))?;
    checker.session.pointer()?.glide_to(chat)?;
    checker.expect_within(
        "resting on an indicator shows its tooltip under the bar",
        Duration::from_secs(3),
        |session| {
            Ok(texts_on(session, TOOLTIP, ".gniri-tooltip")?
                == ["Chat\n3 unread messages\nfrom 2 people"])
        },
    );
    checker.picture("tooltip")?;
    checker.session.pointer()?.glide_to(away)?;
    checker.expect("leaving it takes the tooltip away", |session| {
        Ok(surface(session, TOOLTIP)?.is_none())
    });

    println!("tray: dragging");
    let bar = |session: &Session| -> Result<Vec<String>> {
        let mut names = buttons(session)?;
        names.retain(|name| name != "more");
        Ok(names)
    };
    // Goes to `to` with the widget `selector` picks as a hand would, and
    // rests there a moment before letting go.
    let drag = |checker: &Checker,
                (namespace, selector): (&str, &str),
                to: (f64, f64),
                picture: Option<&str>|
     -> Result<()> {
        let session = &checker.session;
        hover_on(session, namespace, selector)?;
        session.pointer()?.press()?;
        session.pointer()?.glide_to(to)?;
        std::thread::sleep(Duration::from_millis(150));
        session.pointer()?.nudge_to(to)?;
        session.sync()?;
        if let Some(name) = picture {
            checker.picture(name)?;
        }
        session.pointer()?.release()
    };
    // Over the bar, before its first indicator: the first place, however
    // the bar makes room (it grows towards its start).
    let first_place = |session: &Session| -> Result<(f64, f64)> {
        session.sync()?;
        let [x, y, _, height] = area(session, PANEL, ".tray-box")?;
        Ok((x - 60.0, y + height / 2.0))
    };

    let [x, y, width, height] = area(&checker.session, PANEL, &button("org.example.Weather"))?;
    drag(
        &checker,
        (PANEL, &button("org.example.Chat")),
        (x + width - 4.0, y + height / 2.0),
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
            times_sent(session, &format!("tray: Activate {{ key: {CHAT:?}"))? == 1
                && on_stage(session, MENU)?.is_none(),
        )
    });
    checker.session.sync()?;
    let more = spot(&checker.session, PANEL, &button("more"))?;
    drag(&checker, (PANEL, &button("solaar")), more, Some("drag-bar"))?;
    checker.expect("one let go of on \"⋯\" leaves the bar", |session| {
        Ok(bar(session)?
            == [
                "org.example.Sync",
                "org.example.Weather",
                "org.example.Chat",
            ])
    });
    open(&checker.session, "more", "left")?;
    checker.expect("for the head of the overflow", |session| {
        Ok(menu(session)? == ["Solaar", "VPN", "Printer"])
    });

    let first = first_place(&checker.session)?;
    drag(
        &checker,
        (STAGE, &entry("Printer")),
        first,
        Some("drag-overflow"),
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
    let first = first_place(&checker.session)?;
    drag(&checker, (STAGE, &entry("VPN")), first, None)?;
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
    checker.session.sync()?;
    let (x, y) = spot(&checker.session, STAGE, &entry("Solaar"))?;
    drag(&checker, (STAGE, &entry("Chat")), (x, y + 8.0), None)?;
    checker.expect("a row dragged down the menu goes there", |session| {
        Ok(menu(session)? == ["Solaar", "Chat"])
    });
    checker.session.pointer()?.click(away)?;
    checker.expect("the menu closes as before", |session| {
        Ok(on_stage(session, MENU)?.is_none())
    });

    checker.session.quit()
}
