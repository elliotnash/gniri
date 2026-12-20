// SPDX-License-Identifier: GPL-3.0-or-later

use anyhow::{Context, Result};

use super::{
    Checker, click_with, commands, fixture_session, has_state, on_stage, output_size, panel, sent,
    surface, text_of, texts,
};
use crate::session::Session;
use crate::tree;

/// The VPN toggle, its menu and its indicator in the bar, over three VPNs
/// that are off. What they ask of NetworkManager is read back from the
/// command log.
pub(super) fn vpn() -> Result<(usize, usize)> {
    const ROW: &str = ".quick-toggle-menu .popup-menu-item";

    let session = fixture_session(
        "check-vpn",
        r#"
        time = "2026-11-14T08:28:00"

        [network]
        primary = { kind = "wifi", strength = 70 }
        wifi = { enabled = true, networks = [
            { ssid = "home", strength = 70, secure = true, known = true, status = "connected" },
        ] }
        vpns = [
            { uuid = "home", name = "Home Server", last_used = 1_700_000_000 },
            { uuid = "office", name = "Office", last_used = 1_800_000_000 },
            { uuid = "travel", name = "Travel" },
        ]
        "#,
    )?;
    let (width, height) = output_size(&session)?;
    let mut pointer =
        crate::pointer::Pointer::connect(&session.wayland_socket(), (width as u32, height as u32))?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    // The selector that picks the toggle titled "VPN".
    let toggle = |session: &Session| -> Result<String> {
        let stage = surface(session, "gniri-stage")?.context("the menu is not open")?;
        (0..10)
            .map(|index| format!(".quick-toggle-has-menu:{index}"))
            .find(|selector| {
                tree::select(&stage["tree"], selector).is_ok_and(|toggle| {
                    text_of(toggle, ".quick-toggle-title").as_deref() == Some("VPN")
                })
            })
            .context("the menu has no VPN toggle")
    };
    // Whether the toggle is checked, its second line and its icon.
    let looks = |session: &Session| -> Result<(bool, Option<String>, String)> {
        let toggle = on_stage(session, &toggle(session)?)?.context("the toggle went")?;
        let icon = tree::select(&toggle, ".quick-toggle-icon")?["icon"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        Ok((
            has_state(&toggle, "checked"),
            text_of(&toggle, ".quick-toggle-subtitle"),
            icon,
        ))
    };
    let off = |name: &str| {
        (
            false,
            Some(name.to_owned()),
            "network-vpn-disabled-symbolic".to_owned(),
        )
    };
    let coming_up = |name: &str| {
        (
            true,
            Some(name.to_owned()),
            "network-vpn-acquiring-symbolic".to_owned(),
        )
    };
    // The VPN icon in the bar, if one shows.
    let indicator = |session: &Session| -> Result<Option<String>> {
        let panel = panel(session)?;
        let mut found = None;
        tree::walk(&panel, &mut |node| {
            if let Some(icon) = node["icon"].as_str()
                && icon.starts_with("network-vpn")
            {
                found = Some(icon.to_owned());
            }
        });
        Ok(found)
    };
    let network_sent = |session: &Session| -> Result<Vec<String>> {
        Ok(commands(session)?
            .into_iter()
            .filter_map(|command| command.strip_prefix("network: ").map(str::to_owned))
            .collect())
    };
    let last_sent =
        |session: &Session| -> Result<Option<String>> { Ok(network_sent(session)?.pop()) };
    let switches = |session: &Session| -> Result<Vec<bool>> {
        let mut on = Vec::new();
        if let Some(menu) = on_stage(session, ".quick-toggle-menu")? {
            tree::walk(&menu, &mut |node| {
                if tree::classes(node).contains(&"toggle-switch") {
                    on.push(has_state(node, "checked"));
                }
            });
        }
        Ok(on)
    };

    println!("VPN");
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "quick-settings"])?;
    checker.expect(
        "the toggle stands for the VPN used last, and is off",
        |session| Ok(looks(session)? == off("Office") && indicator(session)?.is_none()),
    );
    let button = format!("{} .quick-toggle", toggle(&checker.session)?);
    click_with(&checker.session, &mut pointer, &button)?;
    checker.expect("a click connects that VPN", |session| {
        Ok(
            last_sent(session)?.as_deref() == Some("ConnectVpn(\"office\")")
                && looks(session)? == coming_up("Office"),
        )
    });
    checker.expect("and the bar shows it coming up", |session| {
        Ok(indicator(session)?.as_deref() == Some("network-vpn-acquiring-symbolic"))
    });
    click_with(&checker.session, &mut pointer, &button)?;
    checker.expect("another click disconnects it", |session| {
        Ok(
            last_sent(session)?.as_deref() == Some("DisconnectVpn(\"office\")")
                && looks(session)? == off("Office")
                && indicator(session)?.is_none(),
        )
    });

    let arrow = format!("{} .quick-toggle-menu-button", toggle(&checker.session)?);
    click_with(&checker.session, &mut pointer, &arrow)?;
    checker.expect("the arrow opens the list of VPNs", |session| {
        Ok(
            on_stage(session, ".quick-toggle-menu")?.is_some_and(|menu| {
                texts(&menu) == ["VPN", "Home Server", "Office", "Travel", "VPN Settings"]
            }),
        )
    });
    checker.expect("each with a switch, all off", |session| {
        Ok(switches(session)? == [false, false, false])
    });
    click_with(&checker.session, &mut pointer, &format!("{ROW}:2"))?;
    checker.expect("a row connects its VPN and closes the menu", |session| {
        Ok(
            last_sent(session)?.as_deref() == Some("ConnectVpn(\"travel\")")
                && on_stage(session, ".quick-toggle-menu")?.is_none(),
        )
    });
    checker.expect("the toggle then stands for that one", |session| {
        Ok(looks(session)? == coming_up("Travel"))
    });
    click_with(&checker.session, &mut pointer, &arrow)?;
    checker.expect("and its switch is on", |session| {
        Ok(switches(session)? == [false, false, true])
    });
    click_with(&checker.session, &mut pointer, &format!("{ROW}:0"))?;
    checker.expect("with a second one on the toggle counts them", |session| {
        Ok(
            last_sent(session)?.as_deref() == Some("ConnectVpn(\"home\")")
                && looks(session)?.1.as_deref() == Some("2 connected"),
        )
    });
    click_with(&checker.session, &mut pointer, &button)?;
    checker.expect("a click then disconnects both", |session| {
        let sent = network_sent(session)?;
        Ok(sent.ends_with(&[
            "DisconnectVpn(\"home\")".to_owned(),
            "DisconnectVpn(\"travel\")".to_owned(),
        ]) && !looks(session)?.0)
    });
    click_with(&checker.session, &mut pointer, &arrow)?;
    click_with(&checker.session, &mut pointer, &format!("{ROW}:4"))?;
    checker.expect("VPN Settings opens the settings' network page", |session| {
        sent(session, "launch: [\"gnome-control-center\", \"network\"]")
    });

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}
