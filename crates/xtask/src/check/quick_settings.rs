// SPDX-License-Identifier: GPL-3.0-or-later

use std::time::Duration;

use anyhow::Result;
use niri_ipc::Action;

use super::{
    Checker, Tally, click, click_status_button, commands, has_state, key, on_stage, panel, sent,
    surface, text_of, texts, times_sent,
};
use crate::session::Session;
use crate::tree;

pub(super) fn quick_settings(tally: &mut Tally) -> Result<()> {
    const WIFI: &str = ".quick-toggle-has-menu:0";
    const POWER_MODE: &str = ".quick-toggle-has-menu:2";
    const DARK_STYLE: &str = ".quick-toggle:5";

    let mut checker = Checker::with_scene(tally, "quick-settings")?;
    let status_button_checked = |session: &Session| -> Result<bool> {
        let panel = panel(session)?;
        Ok(has_state(
            tree::select(&panel, "#panelRight .panel-button:0")?,
            "checked",
        ))
    };
    let menu_is_open = |session: &Session| Ok(on_stage(session, ".quick-settings")?.is_some());
    let menu_is_closed = |session: &Session| Ok(surface(session, "gniri-stage")?.is_none());

    println!("quick settings");
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "quick-settings"])?;
    checker.expect("opening the menu maps the stage", menu_is_open);
    checker.expect("and shows the status button pressed", status_button_checked);
    checker.expect("with no VPNs there is no VPN toggle", |session| {
        Ok(on_stage(session, ".quick-settings")?
            .is_some_and(|menu| !texts(&menu).iter().any(|text| text == "VPN")))
    });
    checker
        .session
        .gniri_msg(&["debug", "open-submenu", "power-mode"])?;
    checker.expect(
        "a submenu opens under its toggle and dims the rest",
        |session| {
            let menu = on_stage(session, ".quick-toggle-menu-container")?;
            let bubble = on_stage(session, ".quick-settings")?;
            Ok(menu.is_some()
                && bubble.is_some_and(|bubble| tree::classes(&bubble).contains(&"shaded")))
        },
    );
    checker.session.action(Action::OpenOverview {})?;
    checker.expect("opening the overview closes the menu", menu_is_closed);
    checker.expect("and releases the status button", |session| {
        Ok(!status_button_checked(session)?)
    });
    checker.session.action(Action::CloseOverview {})?;

    println!("volume and brightness keys");
    let display_shows = |session: &Session, icon: &str| -> Result<bool> {
        Ok(surface(session, "gniri-osd")?.is_some_and(|osd| {
            tree::select(&osd["tree"], "GtkImage").is_ok_and(|image| image["icon"] == icon)
        }))
    };
    checker.session.gniri_msg(&["volume", "up"])?;
    checker.expect("volume up asks for one step more", |session| {
        // The scene starts at 0.2545; one step is 0.06.
        sent(session, "audio: SetOutputVolume(0.31")
    });
    checker.expect("and shows the level on the display", |session| {
        display_shows(session, "audio-volume-low-symbolic")
    });
    checker.session.gniri_msg(&["volume", "mute"])?;
    checker.expect("mute asks to mute and shows the muted icon", |session| {
        Ok(sent(session, "audio: SetOutputMuted(true)")?
            && display_shows(session, "audio-volume-muted-symbolic")?)
    });
    checker.session.gniri_msg(&["volume", "up"])?;
    checker.expect("muted, volume up only unmutes", |session| {
        Ok(times_sent(session, "audio: SetOutputMuted(false)")? == 1
            && times_sent(session, "audio: SetOutputVolume")? == 1
            && display_shows(session, "audio-volume-low-symbolic")?)
    });
    checker.session.gniri_msg(&["volume", "mute"])?;
    checker.session.gniri_msg(&["volume", "down"])?;
    checker.expect("and so does volume down", |session| {
        Ok(times_sent(session, "audio: SetOutputMuted(false)")? == 2
            && times_sent(session, "audio: SetOutputVolume")? == 1
            && display_shows(session, "audio-volume-low-symbolic")?)
    });
    checker.session.gniri_msg(&["brightness", "down"])?;
    checker.expect("brightness down asks for one step less", |session| {
        sent(session, "brightness: Set(0.95")
    });
    checker.expect("the display goes away by itself", |session| {
        Ok(surface(session, "gniri-osd")?.is_none())
    });

    println!("quick settings with the pointer");
    click_status_button(&checker.session)?;
    checker.expect("clicking the status button opens the menu", menu_is_open);

    click(&checker.session, DARK_STYLE)?;
    checker.expect("clicking Dark Style asks to turn it off", |session| {
        sent(session, "dark-style: Set(false)")
    });
    checker.expect("and the toggle is no longer checked", |session| {
        Ok(on_stage(session, DARK_STYLE)?.is_some_and(|toggle| !has_state(&toggle, "checked")))
    });

    click(&checker.session, &format!("{WIFI} .quick-toggle"))?;
    checker.expect("clicking Wi-Fi asks to switch it off", |session| {
        sent(session, "network: SetWifiEnabled(false)")
    });

    click(
        &checker.session,
        &format!("{POWER_MODE} .quick-toggle-menu-button"),
    )?;
    let power_mode_open = |session: &Session| -> Result<bool> {
        Ok(on_stage(session, ".quick-toggle-menu")?
            .and_then(|menu| text_of(&menu, ".title"))
            .as_deref()
            == Some("Power Mode"))
    };
    checker.expect(
        "clicking Power Mode's arrow opens its menu",
        power_mode_open,
    );
    click(
        &checker.session,
        &format!("{POWER_MODE} .quick-toggle-menu-button"),
    )?;
    checker.expect("clicking the arrow again closes the menu", |session| {
        Ok(on_stage(session, ".quick-toggle-menu")?.is_none()
            && on_stage(session, ".quick-settings")?.is_some())
    });
    click(
        &checker.session,
        &format!("{POWER_MODE} .quick-toggle-menu-button"),
    )?;
    checker.expect("(and once more opens it)", power_mode_open);
    click(
        &checker.session,
        ".quick-toggle-menu .popup-menu-section .popup-menu-item:1",
    )?;
    checker.expect("choosing Balanced asks for that profile", |session| {
        sent(session, "power: SetProfile(Balanced)")
    });
    checker.expect("closes the submenu and updates the toggle", |session| {
        let closed = on_stage(session, ".quick-toggle-menu")?.is_none();
        let toggle = on_stage(session, POWER_MODE)?;
        Ok(closed
            && toggle.is_some_and(|toggle| {
                text_of(&toggle, ".quick-toggle-subtitle").as_deref() == Some("Balanced")
                    && !has_state(&toggle, "checked")
            }))
    });

    click(&checker.session, ".quick-slider:1 .slider")?;
    checker.expect(
        "clicking the middle of the brightness slider sets it to half",
        |session| {
            // The newest, such as "brightness: Set(0.5)".
            let level = commands(session)?.iter().rev().find_map(|command| {
                command
                    .strip_prefix("brightness: Set(")?
                    .strip_suffix(')')?
                    .parse::<f64>()
                    .ok()
            });
            Ok(level.is_some_and(|level| (level - 0.5).abs() < 0.02))
        },
    );

    checker.session.pointer()?.click((200.0, 500.0))?;
    checker.expect("clicking outside the menu closes it", menu_is_closed);

    click_status_button(&checker.session)?;
    checker.expect("(the menu is open again)", menu_is_open);
    checker
        .session
        .gniri_msg(&["debug", "open-submenu", "wifi"])?;
    checker.expect("opening the Wi-Fi menu looks for networks", |session| {
        Ok(times_sent(session, "network: ScanWifi")? == 1)
    });
    checker.expect_within(
        "and it looks again every 15 s while it is open",
        Duration::from_secs(20),
        |session| Ok(times_sent(session, "network: ScanWifi")? == 2),
    );
    key(&checker.session, "Escape")?;
    checker.expect("Escape closes the submenu first", |session| {
        Ok(on_stage(session, ".quick-toggle-menu")?.is_none()
            && on_stage(session, ".quick-settings")?.is_some())
    });
    key(&checker.session, "Escape")?;
    checker.expect("and then the menu", menu_is_closed);
    click_status_button(&checker.session)?;
    checker.expect("(the menu is open again)", menu_is_open);
    click_status_button(&checker.session)?;
    checker.expect("clicking the status button again closes it", menu_is_closed);
    checker.session.quit()?;

    wifi_behind_a_switch(tally)?;
    bluetooth_devices(tally)
}

fn bluetooth_devices(tally: &mut Tally) -> Result<()> {
    let mut checker = Checker::with_scene(tally, "quick-settings-bluetooth")?;

    println!("Bluetooth devices");
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "quick-settings"])?;
    checker
        .session
        .gniri_msg(&["debug", "open-submenu", "bluetooth"])?;
    let rows = |session: &Session| super::texts_on(session, "gniri-stage", ".quick-toggle-menu");
    checker.expect(
        "a device that reports its battery shows its level",
        |session| {
            Ok(rows(session)?
                .windows(3)
                .any(|row| row == ["Headphones", "80%", "Disconnect"]))
        },
    );
    checker.expect("one that does not shows none", |session| {
        Ok(rows(session)?
            .windows(2)
            .any(|row| row == ["Mouse", "Connect"]))
    });

    checker.session.quit()
}

fn wifi_behind_a_switch(tally: &mut Tally) -> Result<()> {
    const WIFI: &str = ".quick-toggle-has-menu:0";

    let mut checker = Checker::with_fixture(
        tally,
        r#"
        time = "2026-11-14T08:28:00"
        network = { wifi = { enabled = false, hardware_enabled = false } }
        "#,
    )?;

    println!("Wi-Fi behind a hardware switch");
    checker
        .session
        .gniri_msg(&["debug", "open-menu", "quick-settings"])?;
    checker.expect("the Wi-Fi toggle cannot be used", |session| {
        Ok(on_stage(session, WIFI)?.is_some_and(|toggle| {
            text_of(&toggle, ".quick-toggle-title").as_deref() == Some("Wi-Fi")
                && has_state(&toggle, "insensitive")
        }))
    });
    let at = super::spot(
        &checker.session,
        "gniri-stage",
        &format!("{WIFI} .quick-toggle"),
    )?;
    checker.session.pointer()?.click(at)?;
    // Long enough for a click to have been answered.
    std::thread::sleep(std::time::Duration::from_millis(300));
    checker.expect("so a click asks nothing", |session| {
        Ok(!sent(session, "network: SetWifiEnabled")?)
    });

    checker.session.quit()
}
