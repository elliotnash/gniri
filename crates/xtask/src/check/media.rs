// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs;

use anyhow::{Context, Result, anyhow};
use serde_json::Value;

use super::{Checker, WALLPAPER, commands, has_state, on_surface, output_size, panel, sent, texts};
use crate::scene::{self, Scene};
use crate::session::{self, Session, SessionOptions, wait_until_within};
use crate::tree;

/// What is playing, beside the clock, with the `media` scene's player. No
/// player is behind it: what the shell asked is read back from the command
/// log, and `gniri msg debug media` says what the player does.
pub(super) fn media() -> Result<(usize, usize)> {
    const PILL: &str = ".media-button";
    const CLOCK: &str = ".clock-display .clock";
    const PLAYER: &str = "org.mpris.MediaPlayer2.example";
    const TITLE: &str = "Low Tide";

    let logs = session::visual_dir()?.join("logs");
    let config = logs.join("check-media.toml");
    let base = fs::read_to_string(scene::scenes_dir().join("config.toml"))?;
    let configure = |shown: bool, lyrics: bool| -> Result<()> {
        let partial = config.with_extension("partial");
        let panel = format!("[lyrics]\nenabled = {lyrics}\n[panel]\nmedia = {shown}");
        fs::write(&partial, base.replace("[panel]", &panel))?;
        fs::rename(&partial, &config).context("writing the check's config file")
    };
    configure(true, true)?;
    let fixture = Scene::load("media-motion")?.write_fixture("check-media", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-media".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: vec![
            "--config".to_owned(),
            config.display().to_string(),
            "--fixture".to_owned(),
            fixture.display().to_string(),
            "--wallpaper".to_owned(),
            WALLPAPER.to_owned(),
        ],
    })?;
    let (width, height) = output_size(&session)?;
    let mut pointer =
        crate::pointer::Pointer::connect(&session.wayland_socket(), (width as u32, height as u32))?;
    let away = (f64::from(width) / 2.0, f64::from(height) / 2.0);
    let shots = session::visual_dir()?.join("media");
    fs::create_dir_all(&shots)?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };

    let pill = |session: &Session| on_surface(session, "gniri-panel", PILL);
    let line = |session: &Session| -> Result<String> {
        Ok(pill(session)?
            .map(|pill| texts(&pill).join(" / "))
            .unwrap_or_default())
    };
    let middle = |node: &Value| -> Result<(f64, f64)> {
        let [x, y, width, height] = tree::rect(node, "box")?;
        Ok((x + width / 2.0, y + height / 2.0))
    };
    let clock_is_centred = |session: &Session| -> Result<bool> {
        let (x, _) = middle(tree::select(&panel(session)?, CLOCK)?)?;
        Ok((x - f64::from(width) / 2.0).abs() <= 1.0)
    };
    let sent_times = |session: &Session, command: &str| -> Result<usize> {
        let command = format!("mpris: {command}(\"{PLAYER}\")");
        Ok(commands(session)?
            .iter()
            .filter(|sent| **sent == command)
            .count())
    };
    // Puts the pointer on what `selector` picks in the pill, and waits for
    // it to light up.
    let hover = |pointer: &mut crate::pointer::Pointer,
                 session: &Session,
                 selector: &str|
     -> Result<(f64, f64)> {
        let mut spot = away;
        wait_until_within(
            "the pointer to reach the pill",
            std::time::Duration::from_secs(3),
            || {
                let found = on_surface(session, "gniri-panel", selector)?
                    .ok_or_else(|| anyhow!("the bar has no {selector:?}"))?;
                spot = middle(&found)?;
                pointer.move_to((spot.0 + 1.0, spot.1))?;
                pointer.move_to(spot)?;
                std::thread::sleep(std::time::Duration::from_millis(30));
                Ok(on_surface(session, "gniri-panel", selector)?
                    .is_some_and(|found| has_state(&found, "hover")))
            },
        )?;
        Ok(spot)
    };

    let go = |session: &Session, arguments: &[&str]| -> Result<()> {
        let mut message = vec!["debug", "media"];
        message.extend(arguments);
        session.gniri_msg(&message).map(|_| ())
    };

    println!("media: what shows");
    checker.expect("the line that is sung shows before the clock", |session| {
        let panel = panel(session)?;
        let [pill, clock] = [PILL, CLOCK].map(|selector| {
            tree::select(&panel, selector).and_then(|node| tree::rect(node, "box"))
        });
        let ([x, _, wide, _], [clock, _, clock_wide, _]) = (pill?, clock?);
        let around = (x + clock + clock_wide) / 2.0;
        let line = line(session)?;
        Ok(!line.is_empty()
            && line != TITLE
            && x + wide <= clock + 0.5
            && (around - f64::from(width) / 2.0).abs() <= 1.5)
    });

    checker.expect("the bar gives the words the room they ask for", |session| {
        let words = on_surface(session, "gniri-panel", ".media-words")?
            .ok_or_else(|| anyhow!("the pill has no words"))?;
        let [_, _, wide, _] = tree::rect(&words, "box")?;
        let natural = tree::select(&words, "GtkLabel")?["natural"][0]
            .as_f64()
            .ok_or_else(|| anyhow!("the words have no width"))?;
        Ok(wide >= natural.min(200.0))
    });

    println!("media: clicks");
    hover(&mut pointer, &checker.session, PILL)?;
    checker.session.settle()?;
    checker.session.screenshot(&shots.join("hover.png"))?;
    for (index, command, icon) in [
        (0, "Previous", "media-skip-backward-symbolic"),
        (1, "PlayPause", "media-playback-pause-symbolic"),
        (2, "Next", "media-skip-forward-symbolic"),
    ] {
        let button = format!(".media-controls GtkButton:{index}");
        let shown = on_surface(
            &checker.session,
            "gniri-panel",
            &format!("{button} GtkImage"),
        )?;
        let spot = hover(&mut pointer, &checker.session, &button)?;
        pointer.click(spot)?;
        checker.expect(&format!("its button asks for {command}"), |session| {
            Ok(sent_times(session, command)? == 1
                && shown.as_ref().is_some_and(|shown| shown["icon"] == icon))
        });
    }
    let paused = |session: &Session| -> Result<bool> {
        Ok(pill(session)?.is_some_and(|pill| tree::classes(&pill).contains(&"paused")))
    };
    checker.expect("paused, it stays, dimmed", |session| paused(session));
    let spot = hover(&mut pointer, &checker.session, ".media-cover")?;
    pointer.click(spot)?;
    checker.expect("a click on the cover plays on", |session| {
        Ok(sent_times(session, "PlayPause")? == 2 && !paused(session)?)
    });
    checker.expect("none of these brought the player up", |session| {
        Ok(!sent(session, "launch-app")?)
    });
    // The start of the line, which the buttons do not cover.
    hover(&mut pointer, &checker.session, PILL)?;
    let words = on_surface(&checker.session, "gniri-panel", ".media-words")?
        .ok_or_else(|| anyhow!("the pill has no words"))?;
    let [x, y, _, high] = tree::rect(&words, "box")?;
    pointer.click((x + 8.0, y + high / 2.0))?;
    checker.expect("a click on the words does", |session| {
        sent(session, "launch-app: \"org.gnome.Music\"")
    });
    pointer.move_to(away)?;

    println!("media: under the pointer");
    // A line much longer than its room.
    go(&checker.session, &["paused", "--at", "8"])?;
    checker.expect("a long line scrolls in the room there is", |session| {
        let label = on_surface(session, "gniri-panel", ".media-words GtkLabel")?;
        Ok(label.is_some_and(|label| label["natural"][0].as_f64() > Some(250.0)))
    });
    let clock = tree::rect(tree::select(&panel(&checker.session)?, ".clock")?, "box")?;
    let at_clock = (clock[0] + 6.0, clock[1] + clock[3] / 2.0);
    checker.expect("the clock beside it has the pointer to itself", |session| {
        pointer.move_to((at_clock.0 + 1.0, at_clock.1))?;
        pointer.move_to(at_clock)?;
        let clock = on_surface(session, "gniri-panel", CLOCK)?;
        Ok(clock.is_some_and(|clock| has_state(&clock, "hover"))
            && pill(session)?.is_some_and(|pill| !has_state(&pill, "hover")))
    });
    let place = |session: &Session, selector: &str| -> Result<[f64; 4]> {
        tree::rect(tree::select(&panel(session)?, selector)?, "box")
    };
    let both = |session: &Session| -> Result<[[f64; 4]; 2]> {
        Ok([place(session, PILL)?, place(session, CLOCK)?])
    };
    let held = both(&checker.session)?;
    go(&checker.session, &["paused", "--at", "2.5"])?;
    checker.expect(
        "with the pointer there, a short title moves neither",
        |session| Ok(line(session)? == TITLE && both(session)? == held),
    );
    hover(&mut pointer, &checker.session, PILL)?;
    checker.expect("nor does the way from one to the other", |session| {
        Ok(both(session)? == held)
    });
    pointer.move_to(away)?;
    checker.expect(
        "with the pointer gone, the title takes its own room",
        |session| Ok(both(session)?[0][2] < held[0][2] - 50.0),
    );
    const BUTTON: &str = ".media-controls GtkButton:2";
    hover(&mut pointer, &checker.session, BUTTON)?;
    checker.session.settle()?;
    let (held, button) = (both(&checker.session)?, place(&checker.session, BUTTON)?);
    go(&checker.session, &["paused", "--at", "8"])?;
    checker.expect(
        "a long line leaves the button under the pointer",
        |session| {
            Ok(line(session)? != TITLE
                && both(session)? == held
                && place(session, BUTTON)? == button)
        },
    );
    pointer.move_to(away)?;
    checker.expect("and gets its room once the pointer is gone", |session| {
        Ok(both(session)?[0][2] > held[0][2] + 50.0)
    });

    println!("media: as the song goes on");
    go(&checker.session, &["paused", "--at", "2.5"])?;
    checker.expect("the title shows until somebody sings", |session| {
        Ok(line(session)? == TITLE)
    });
    go(&checker.session, &["playing"])?;
    let mut first = String::new();
    checker.expect("then the first line does, by itself", |session| {
        first = line(session)?;
        Ok(!first.is_empty() && !first.contains(TITLE))
    });
    checker.expect_within(
        "and the next one after it",
        std::time::Duration::from_secs(6),
        |session| {
            let line = line(session)?;
            Ok(!line.is_empty() && !line.contains(&first))
        },
    );
    go(&checker.session, &["paused", "--at", "26"])?;
    checker.expect("the title is back where nobody does", |session| {
        Ok(line(session)? == TITLE)
    });
    const VERSE: &str = "Every window on the street is lit";
    go(&checker.session, &["paused", "--at", "29.2"])?;
    checker.expect("a line is there before it is sung", |session| {
        Ok(line(session)? == VERSE)
    });
    go(&checker.session, &["paused", "--at", "30"])?;
    checker.expect("one whose words have no times shows, too", |session| {
        Ok(line(session)? == VERSE)
    });

    println!("media: lyrics");
    let looked_up = |session: &Session| -> Result<usize> {
        Ok(commands(session)?
            .iter()
            .filter(|sent| sent.starts_with("lyrics: Look") && sent.contains(TITLE))
            .count())
    };
    checker.expect("the song is looked up once", |session| {
        Ok(looked_up(session)? == 1)
    });
    configure(true, false)?;
    checker.expect("without `lyrics`, the title shows", |session| {
        Ok(line(session)? == TITLE && sent(session, "lyrics: Stop")?)
    });
    configure(true, true)?;
    checker.expect("and with it, the line again", |session| {
        Ok(line(session)? == VERSE && looked_up(session)? == 2)
    });

    println!("media: coming and going");
    go(&checker.session, &["stopped"])?;
    checker.expect(
        "stopped, it goes, and the clock has the middle",
        |session| Ok(pill(session)?.is_none() && clock_is_centred(session)?),
    );
    go(&checker.session, &["paused"])?;
    checker.expect("one that does not play does not show", |session| {
        Ok(pill(session)?.is_none())
    });
    go(&checker.session, &["playing"])?;
    checker.expect("playing again, it is back", |session| {
        Ok(pill(session)?.is_some() && !clock_is_centred(session)?)
    });
    configure(false, true)?;
    checker.expect("`media = false` takes it away", |session| {
        Ok(pill(session)?.is_none() && clock_is_centred(session)?)
    });
    configure(true, true)?;
    checker.expect("and `true` brings it back", |session| {
        Ok(pill(session)?.is_some())
    });

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}
