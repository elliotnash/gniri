// SPDX-License-Identifier: GPL-3.0-or-later

use anyhow::{Context, Result};

use super::{Checker, Tally, click, has_state, on_stage, panel, sent, sent_to, text_of, texts_on};
use crate::session::Session;
use crate::tree;

/// The VPN toggle, its menu and its indicator in the bar, over three VPNs
/// that are off. What they ask of NetworkManager is read back from the
/// command log.
pub(super) fn vpn(tally: &mut Tally) -> Result<()> {
    const TOGGLE: &str = ".quick-toggle-has-menu=VPN";
    const ROW: &str = ".quick-toggle-menu .popup-menu-item";

    let mut checker = Checker::with_fixture(
        tally,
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
    // Whether the toggle is checked, its second line and its icon.
    let looks = |session: &Session| -> Result<(bool, Option<String>, String)> {
        let toggle = on_stage(session, TOGGLE)?.context("the menu has no VPN toggle")?;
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
    let last_sent =
        |session: &Session| -> Result<Option<String>> { Ok(sent_to(session, "network")?.pop()) };
    let switches = |session: &Session| -> Result<Vec<bool>> {
        Ok(on_stage(session, ".quick-toggle-menu")?
            .map(|menu| {
                tree::with_class(&menu, "toggle-switch")
                    .into_iter()
                    .map(|switch| has_state(switch, "checked"))
                    .collect()
            })
            .unwrap_or_default())
    };

    println!("VPN");
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "quick-settings"])?;
    checker.expect(
        "the toggle stands for the VPN used last, and is off",
        |session| Ok(looks(session)? == off("Office") && indicator(session)?.is_none()),
    );
    let button = format!("{TOGGLE} .quick-toggle");
    click(&checker.session, &button)?;
    checker.expect("a click connects that VPN", |session| {
        Ok(
            last_sent(session)?.as_deref() == Some("ConnectVpn(\"office\")")
                && looks(session)? == coming_up("Office"),
        )
    });
    checker.expect("and the bar shows it coming up", |session| {
        Ok(indicator(session)?.as_deref() == Some("network-vpn-acquiring-symbolic"))
    });
    click(&checker.session, &button)?;
    checker.expect("another click disconnects it", |session| {
        Ok(
            last_sent(session)?.as_deref() == Some("DisconnectVpn(\"office\")")
                && looks(session)? == off("Office")
                && indicator(session)?.is_none(),
        )
    });

    let arrow = format!("{TOGGLE} .quick-toggle-menu-button");
    click(&checker.session, &arrow)?;
    checker.expect("the arrow opens the list of VPNs", |session| {
        Ok(texts_on(session, "gniri-stage", ".quick-toggle-menu")?
            == ["VPN", "Home Server", "Office", "Travel", "VPN Settings"])
    });
    checker.expect("each with a switch, all off", |session| {
        Ok(switches(session)? == [false, false, false])
    });
    click(&checker.session, &format!("{ROW}:2"))?;
    checker.expect("a row connects its VPN and closes the menu", |session| {
        Ok(
            last_sent(session)?.as_deref() == Some("ConnectVpn(\"travel\")")
                && on_stage(session, ".quick-toggle-menu")?.is_none(),
        )
    });
    checker.expect("the toggle then stands for that one", |session| {
        Ok(looks(session)? == coming_up("Travel"))
    });
    click(&checker.session, &arrow)?;
    checker.expect("and its switch is on", |session| {
        Ok(switches(session)? == [false, false, true])
    });
    click(&checker.session, &format!("{ROW}:0"))?;
    checker.expect("with a second one on the toggle counts them", |session| {
        Ok(
            last_sent(session)?.as_deref() == Some("ConnectVpn(\"home\")")
                && looks(session)?.1.as_deref() == Some("2 connected"),
        )
    });
    click(&checker.session, &button)?;
    checker.expect("a click then disconnects both", |session| {
        let sent = sent_to(session, "network")?;
        Ok(sent.ends_with(&[
            "DisconnectVpn(\"home\")".to_owned(),
            "DisconnectVpn(\"travel\")".to_owned(),
        ]) && !looks(session)?.0)
    });
    click(&checker.session, &arrow)?;
    click(&checker.session, &format!("{ROW}:4"))?;
    checker.expect("VPN Settings opens the settings' network page", |session| {
        sent(session, "launch: [\"gnome-control-center\", \"network\"]")
    });

    checker.session.quit()
}
