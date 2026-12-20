// SPDX-License-Identifier: GPL-3.0-or-later

use anyhow::{Context, Result, bail};
use niri_ipc::Action;

use super::{
    Checker, WALLPAPER, click, click_status_button, commands, has_state, on_path, on_stage, panel,
    pointer, pointer_to, sent, surface, text_of, texts,
};
use crate::scene::{self, Scene};
use crate::session::{Session, SessionOptions};
use crate::tree;

/// The quick settings menu and the on-screen display, in a session of
/// their own whose services are the `quick-settings` scene's fixture:
/// nothing a click does here reaches the system, and what it asked for can
/// be read back from the command log.
pub(super) fn quick_settings() -> Result<(usize, usize)> {
    const WIFI: &str = ".quick-toggle-has-menu:0";
    const POWER_MODE: &str = ".quick-toggle-has-menu:2";
    const DARK_STYLE: &str = ".quick-toggle:5";

    let fixture = Scene::load("quick-settings")?.write_fixture("check-menu", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-menu".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
    })?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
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
    checker.session.gniri_msg(&["volume", "up"])?;
    checker.expect("volume up asks for one step more", |session| {
        // The scene starts at 0.2545; one step is 0.06.
        sent(session, "audio: SetOutputVolume(0.31")
    });
    checker.expect("and shows the level on the display", |session| {
        Ok(surface(session, "gniri-osd")?.is_some_and(|osd| {
            tree::select(&osd["tree"], "GtkImage")
                .is_ok_and(|icon| icon["icon"] == "audio-volume-low-symbolic")
        }))
    });
    checker.session.gniri_msg(&["volume", "mute"])?;
    checker.expect("mute asks to mute and shows the muted icon", |session| {
        Ok(sent(session, "audio: SetOutputMuted(true)")?
            && surface(session, "gniri-osd")?.is_some_and(|osd| {
                tree::select(&osd["tree"], "GtkImage")
                    .is_ok_and(|icon| icon["icon"] == "audio-volume-muted-symbolic")
            }))
    });
    checker.session.gniri_msg(&["brightness", "down"])?;
    checker.expect("brightness down asks for one step less", |session| {
        sent(session, "brightness: Set(0.95")
    });
    checker.expect("the display goes away by itself", |session| {
        Ok(surface(session, "gniri-osd")?.is_none())
    });

    println!("quick settings with the pointer");
    if on_path("wlrctl") {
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
                // The newest brightness command, such as "brightness: Set(0.5)".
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

        // Well away from the menu. Nothing there shows the pointer
        // arriving, so give the compositor a moment to move it.
        pointer_to(&checker.session, 200, 500)?;
        std::thread::sleep(std::time::Duration::from_millis(200));
        pointer(&checker.session, &["click", "left"])?;
        checker.expect("clicking outside the menu closes it", menu_is_closed);

        if on_path("wtype") {
            click_status_button(&checker.session)?;
            checker.expect("(the menu is open again)", menu_is_open);
            checker
                .session
                .gniri_msg(&["debug", "open-submenu", "wifi"])?;
            let escape = |session: &Session| -> Result<()> {
                let status = session
                    .client_command("wtype")
                    .args(["-k", "Escape"])
                    .status()
                    .context("running wtype")?;
                if !status.success() {
                    bail!("wtype failed");
                }
                Ok(())
            };
            escape(&checker.session)?;
            checker.expect("Escape closes the submenu first", |session| {
                Ok(on_stage(session, ".quick-toggle-menu")?.is_none()
                    && on_stage(session, ".quick-settings")?.is_some())
            });
            escape(&checker.session)?;
            checker.expect("and then the menu", menu_is_closed);
        } else {
            println!("  skip wtype is not installed");
        }

        click_status_button(&checker.session)?;
        checker.expect("(the menu is open again)", menu_is_open);
        click_status_button(&checker.session)?;
        checker.expect("clicking the status button again closes it", menu_is_closed);
    } else {
        println!("  skip wlrctl is not installed");
    }

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}
