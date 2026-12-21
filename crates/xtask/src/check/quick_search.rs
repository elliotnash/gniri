// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use niri_ipc::{Action, Request, Response};
use serde_json::Value;

use super::{
    Checker, TOOLTIP, Tally, WINDOW, click, click_on, commands, count_on, has_keyboard,
    holding_ctrl, hover_on, key, key_until, key_with, on_stage, on_surface, out_of_fade, sent,
    surface, text_on, texts, texts_on, texts_with_class, type_into, type_text, wtype,
};
use crate::session::{Session, wait_until_within};
use crate::tree;

pub(super) fn quick_search(tally: &mut Tally) -> Result<()> {
    const SURFACE: &str = "gniri-quick-search";
    const ENTRY: &str = ".quick-search-entry GtkText";
    let on = |session: &Session, selector: &str| on_surface(session, SURFACE, selector);
    let is_open = |session: &Session| Ok(surface(session, SURFACE)?.is_some());
    let is_closed = |session: &Session| Ok(surface(session, SURFACE)?.is_none());
    let entry_text = |session: &Session| text_on(session, SURFACE, ENTRY);
    // What the tooltip says, if it is open and under the button.
    let tip_under = |session: &Session, selector: &str| -> Result<Option<String>> {
        let (Some(button), Some(tip)) = (on(session, selector)?, surface(session, TOOLTIP)?) else {
            return Ok(None);
        };
        let number = |value: &Value| value.as_f64().unwrap_or_default();
        let [x, y, width, height] = tree::rect(&button, "box")?;
        let (left, top) = (number(&tip["margins"][0]), number(&tip["margins"][1]));
        let centred = (left + number(&tip["width"]) / 2.0 - x - width / 2.0).abs() <= 1.0;
        let under = (top - y - height - 6.0).abs() <= 1.0;
        let open = tree::select(&tip["tree"], ".gniri-tooltip.open").is_ok();
        Ok((centred && under && open).then(|| texts(&tip["tree"]).concat()))
    };
    let no_tip = |session: &Session| Ok(surface(session, TOOLTIP)?.is_none());
    // What the keys are on.
    let selected =
        |session: &Session| texts_on(session, SURFACE, ".quick-search-results .selected");
    let all = |session: &Session, class: &str| texts_with_class(session, SURFACE, class);
    let clear_of_fade = |session: &Session| -> Result<bool> {
        let (Some(scroll), Some(results), Some(chosen)) = (
            on(session, ".quick-search-scroll")?,
            on(session, ".quick-search-results")?,
            on(session, ".quick-search-results .selected")?,
        ) else {
            return Ok(false);
        };
        out_of_fade(&scroll, &results, &chosen)
    };
    let titles = |session: &Session| all(session, "quick-search-section-title");
    let filter = |session: &Session| -> Result<Option<String>> {
        Ok(texts_on(session, SURFACE, ".quick-search-filter.selected")?
            .into_iter()
            .next())
    };
    let open_with = |session: &Session, text: &str| -> Result<()> {
        if is_closed(session)? {
            session.gniri_msg(&["search"])?;
        }
        type_into(session, (SURFACE, ENTRY), "quick-search", text)
    };

    let mut checker = Checker::with_scene(tally, "quick-search")?;
    checker
        .session
        .spawn_app_window(WINDOW, "org.gnome.TextEditor")?;
    checker
        .session
        .spawn_app_window(WINDOW, "org.gnome.Settings")?;

    println!("quick-search: finding");
    checker.session.gniri_msg(&["search"])?;
    checker.expect("gniri msg search opens it", is_open);
    checker.expect(
        "with nothing typed it shows the applications used last, the most lately first",
        |session| Ok(all(session, "quick-search-app")? == ["Files", "Settings", "Text Editor"]),
    );
    open_with(&checker.session, "set")?;
    checker.expect(
        "typing finds an application, a window, and what the providers have",
        |session| Ok(titles(session)? == ["Windows", "Settings", "Files"]),
    );
    checker.expect(
        "each section that found something has a filter",
        |session| {
            Ok(all(session, "quick-search-filter")? == ["Apps", "Windows", "Settings", "Files"])
        },
    );
    checker.expect("the providers are asked what was typed", |session| {
        sent(session, "search: Search([\"set\"])")
    });
    checker.expect("the first result is the one Enter would take", |session| {
        Ok(selected(session)? == ["Settings"])
    });

    println!("quick-search: keys");
    key(&checker.session, "Down")?;
    checker.expect("Down goes under the applications", |session| {
        Ok(selected(session)?.first().map(String::as_str) == Some("gniri debug window"))
    });
    key_with(&checker.session, "ctrl", "Down")?;
    checker.expect("Ctrl+Down goes to the next section's header", |session| {
        Ok(selected(session)? == ["Settings"]
            && on(session, ".quick-search-section-header.selected")?.is_some())
    });
    key_with(&checker.session, "ctrl", "Down")?;
    checker.expect("and on to the one after", |session| {
        Ok(selected(session)? == ["Files", "Show All"])
    });
    checker.expect(
        "and scrolls it clear of the fade at the results' edge",
        clear_of_fade,
    );
    checker.picture("scrolled")?;
    const ANOTHER: &str = "Another Settings window";
    let shows_another = |session: &Session| -> Result<bool> {
        Ok(texts_on(session, SURFACE, ".quick-search-results")?.contains(&ANOTHER.to_owned()))
    };
    checker.session.spawn_debug_window(&[
        "--color",
        WINDOW,
        "--app-id",
        "org.gnome.Settings",
        "--title",
        ANOTHER,
    ])?;
    checker.expect(
        "and keeps it clear when a window found above it opens",
        |session| {
            Ok(shows_another(session)?
                && selected(session)? == ["Files", "Show All"]
                && clear_of_fade(session)?)
        },
    );
    let Response::Windows(windows) = checker.session.request(Request::Windows)? else {
        bail!("niri did not list its windows");
    };
    let another = windows
        .iter()
        .find(|window| window.title.as_deref() == Some(ANOTHER))
        .context("the other Settings window")?;
    checker.session.action(Action::CloseWindow {
        id: Some(another.id),
    })?;
    checker.expect("(the window has gone)", |session| {
        Ok(!shows_another(session)? && clear_of_fade(session)?)
    });
    key(&checker.session, "Return")?;
    checker.expect(
        "Enter on Show All shows the section alone, with its filter chosen",
        |session| {
            Ok(titles(session)? == ["Files"]
                && filter(session)?.as_deref() == Some("Files")
                && all(session, "quick-search-show-all")? == ["Hide All"])
        },
    );
    checker.expect("and asks its provider for everything it has", |session| {
        Ok(
            sent(session, "search: Expand(Some(\"org.gnome.Nautilus\"))")?
                && count_on(session, SURFACE, "", "quick-search-row")? == 8,
        )
    });
    key(&checker.session, "Escape")?;
    checker.expect("Escape lets go of the filter first", |session| {
        Ok(filter(session)?.is_none()
            && titles(session)? == ["Windows", "Settings", "Files"]
            && sent(session, "search: Expand(None)")?)
    });
    key(&checker.session, "Tab")?;
    checker.expect("Tab chooses the first filter", |session| {
        Ok(filter(session)?.as_deref() == Some("Apps"))
    });
    key(&checker.session, "Tab")?;
    checker.expect("and then the next", |session| {
        Ok(filter(session)?.as_deref() == Some("Windows") && titles(session)? == ["Windows"])
    });
    key_with(&checker.session, "shift", "Tab")?;
    key_with(&checker.session, "shift", "Tab")?;
    checker.expect("Shift+Tab goes back to every section", |session| {
        Ok(filter(session)?.is_none())
    });
    key(&checker.session, "Escape")?;
    checker.expect("Escape then empties the entry", |session| {
        Ok(entry_text(session)?.as_deref() == Some("") && is_open(session)?)
    });
    key(&checker.session, "Escape")?;
    checker.expect("and then closes the quick search", is_closed);

    println!("quick-search: Enter");
    open_with(&checker.session, "set")?;
    key(&checker.session, "Return")?;
    checker.expect(
        "Enter on a running application shows its window",
        |session| sent(session, "niri: FocusWindow("),
    );
    checker.expect("and closes the quick search", is_closed);
    // The scene's providers answer every search alike.
    open_with(&checker.session, "zzz")?;
    checker.expect("the last row searches the web", |session| {
        Ok(all(session, "quick-search-web")? == ["Search the web for “zzz”"])
    });
    for _ in 0..20 {
        if on(&checker.session, ".quick-search-web.selected")?.is_some() {
            break;
        }
        key(&checker.session, "Down")?;
        checker.session.sync()?;
    }
    key(&checker.session, "Return")?;
    checker.expect("Enter there opens the browser on the search", |session| {
        sent(
            session,
            "launch: [\"xdg-open\", \"https://www.google.com/search?q=zzz\"]",
        )
    });
    checker.expect("(closed)", is_closed);

    println!("quick-search: paths");
    let files = checker.session.runtime_dir().join("a folder");
    fs::create_dir_all(&files)?;
    fs::write(files.join("notes.txt"), "")?;
    let files = files.display().to_string();
    let uri = format!("file://{}", files.replace(' ', "%20"));
    let type_path = |session: &Session, path: &str| -> Result<()> {
        session.gniri_msg(&["debug", "quick-search", path])?;
        wait_until_within(
            "the quick search to have the keyboard",
            Duration::from_secs(5),
            || has_keyboard(session, SURFACE),
        )
    };
    type_path(&checker.session, &format!("'{files}/'\n"))?;
    checker.expect(
        "a path that was copied with its quotes finds its folder, first of the files",
        |session| {
            Ok(
                selected(session)?.first().map(String::as_str) == Some("a folder")
                    && titles(session)? == ["Files", "Settings"],
            )
        },
    );
    checker.picture("path")?;
    key(&checker.session, "Return")?;
    checker.expect("Enter opens it", |session| {
        sent(session, &format!("launch: [\"gio\", \"open\", \"{uri}\"]"))
    });
    checker.expect("and closes the quick search", is_closed);
    type_path(&checker.session, &format!("{uri}/notes.txt"))?;
    checker.expect("so does the address of a file", |session| {
        Ok(selected(session)?.first().map(String::as_str) == Some("notes.txt"))
    });
    key_with(&checker.session, "ctrl", "Return")?;
    let shown_in_files = |session: &Session, uri: &str| -> Result<bool> {
        let shown = format!("FileManager1.ShowItems\", \"['{uri}']\"");
        Ok(commands(session)?
            .iter()
            .any(|command| command.contains(&shown)))
    };
    checker.expect("Ctrl+Enter shows it in Files", |session| {
        shown_in_files(session, &format!("{uri}/notes.txt"))
    });
    checker.expect("(closed)", is_closed);
    type_path(&checker.session, &files)?;
    checker.expect("(the folder is found)", |session| {
        Ok(selected(session)?.first().map(String::as_str) == Some("a folder"))
    });
    key(&checker.session, "Down")?;
    checker.expect("(on what Files found)", |session| {
        Ok(selected(session)? == ["settings.toml", "~/Projects/shell"])
    });
    key_with(&checker.session, "ctrl", "Return")?;
    checker.expect("as it does what Files itself found", |session| {
        Ok(shown_in_files(session, "file:///home/user/settings.toml")?
            && !sent(session, "search: Activate")?)
    });
    checker.expect("(closed)", is_closed);
    type_path(&checker.session, &format!("{files}/old/notes.txt"))?;
    checker.expect(
        "what is not there leads to the nearest folder, and says so",
        |session| {
            Ok(selected(session)? == ["a folder", "“old/notes.txt” was not found in this folder"])
        },
    );
    checker.picture("path-missing")?;
    type_path(&checker.session, "a folder/notes.txt")?;
    checker.expect("a path from nowhere in particular is a search", |session| {
        Ok(titles(session)? == ["Settings", "Files"]
            && selected(session)?.first().map(String::as_str) == Some("Bluetooth"))
    });
    key(&checker.session, "Escape")?;
    key(&checker.session, "Escape")?;
    checker.expect("(closed)", is_closed);

    println!("quick-search: the applications");
    checker.session.gniri_msg(&["search"])?;
    checker.expect("(open)", is_open);
    key_until(&checker.session, "Right", |session| {
        Ok(selected(session)? == ["Settings"])
    })?;
    checker.expect(
        "with nothing typed Right goes to the second of them",
        |session| Ok(selected(session)? == ["Settings"]),
    );
    open_with(&checker.session, "s")?;
    checker.expect("(a search finds three)", |session| {
        Ok(
            all(session, "quick-search-app")? == ["Settings", "Software", "Files"]
                && selected(session)? == ["Settings"],
        )
    });
    key(&checker.session, "Right")?;
    checker.expect("Right at the end of the text does too", |session| {
        Ok(selected(session)? == ["Software"])
    });
    key(&checker.session, "Home")?;
    checker.expect(
        "Home goes back to the first, and into the text",
        |session| Ok(selected(session)? == ["Settings"]),
    );
    key(&checker.session, "Right")?;
    checker.session.sync()?;
    checker.expect("where Right moves the cursor", |session| {
        Ok(selected(session)? == ["Settings"])
    });
    key(&checker.session, "Right")?;
    checker.expect("until it is at the end again", |session| {
        Ok(selected(session)? == ["Software"])
    });
    key(&checker.session, "Left")?;
    key(&checker.session, "Left")?;
    type_text(&checker.session, "x")?;
    checker.expect(
        "Left goes back to the first, and from there into the text",
        |session| Ok(entry_text(session)?.as_deref() == Some("xs")),
    );
    key(&checker.session, "BackSpace")?;
    key(&checker.session, "End")?;
    checker.expect("(the three are back)", |session| {
        Ok(all(session, "quick-search-app")? == ["Settings", "Software", "Files"])
    });
    key_with(&checker.session, "shift", "Left")?;
    key(&checker.session, "Right")?;
    checker.session.sync()?;
    checker.expect(
        "Shift+Left selects text, which Right then only lets go of",
        |session| Ok(selected(session)? == ["Settings"]),
    );
    let numbers = |session: &Session| all(session, "search-number");
    let session = &checker.session;
    let mut held = false;
    holding_ctrl(session, || {
        held = wait_until_within("the numbers", Duration::from_millis(1500), || {
            Ok(numbers(session)? == ["1", "2", "3"])
        })
        .is_ok();
        // Once they have faded in.
        std::thread::sleep(Duration::from_millis(400));
        checker.picture("numbers")
    })?;
    checker.expect("Ctrl shows their numbers", |_| Ok(held));
    checker.expect("and they go as it is let go", |session| {
        Ok(numbers(session)?.is_empty())
    });
    key_with(&checker.session, "ctrl", "4")?;
    checker.session.sync()?;
    checker.expect("a number that none of them has does nothing", |session| {
        Ok(is_open(session)? && entry_text(session)?.as_deref() == Some("s"))
    });
    // The worst match of them, so that only its use can put it first.
    key_with(&checker.session, "ctrl", "3")?;
    checker.expect("Ctrl+3 opens the third", |session| {
        sent(session, "launch-app: \"org.gnome.Nautilus\"")
    });
    checker.expect("and closes the quick search", is_closed);
    open_with(&checker.session, "s")?;
    checker.expect("which is the first the next time", |session| {
        Ok(
            all(session, "quick-search-app")? == ["Files", "Settings", "Software"]
                && selected(session)? == ["Files"],
        )
    });
    key(&checker.session, "Escape")?;
    key(&checker.session, "Escape")?;
    checker.expect("(closed)", is_closed);

    println!("quick-search: keys that come all at once");
    checker.session.gniri_msg(&["search"])?;
    checker.expect("(open, on what was used last)", |session| {
        Ok(has_keyboard(session, SURFACE)? && selected(session)? == ["Files"])
    });
    while_stopped(&checker.session, || {
        wtype(&checker.session, &["c", "-k", "Return"])
    })?;
    checker.expect("(closed)", is_closed);
    checker.expect("Enter opens what was typed just before it", |session| {
        sent(session, "launch-app: \"org.gnome.Calculator\"")
    });

    println!("quick-search: menus");
    open_with(&checker.session, "set")?;
    key_with(&checker.session, "ctrl", "Down")?;
    key_with(&checker.session, "ctrl", "Down")?;
    checker.expect("(on the Settings header)", |session| {
        Ok(selected(session)? == ["Settings"])
    });
    key(&checker.session, "Return")?;
    checker.expect(
        "Enter on a header that cannot show more opens its menu",
        |session| {
            Ok(on_stage(session, ".quick-search-menu")?
                .is_some_and(|menu| texts(&menu) == ["Search in Settings", "Hide Search Category"]))
        },
    );
    checker.expect(
        "which has the keyboard, the quick search letting go",
        |session| Ok(has_keyboard(session, "gniri-stage")? && !has_keyboard(session, SURFACE)?),
    );
    checker.picture("section-menu")?;
    key(&checker.session, "Down")?;
    key(&checker.session, "Return")?;
    checker.expect("Hide Search Category takes the section away", |session| {
        Ok(titles(session)? == ["Windows", "Files"]
            && on_stage(session, ".quick-search-menu")?.is_none())
    });
    checker.expect("and its provider is no longer asked", |session| {
        sent(
            session,
            "search: Configure(Options { enabled: true, disabled: [\"org.gnome.Settings\"] })",
        )
    });
    checker.expect("the quick search has the keyboard again", |session| {
        has_keyboard(session, SURFACE)
    });
    type_text(&checker.session, "u")?;
    checker.expect("and what is typed goes to the entry", |session| {
        Ok(entry_text(session)?.as_deref() == Some("setu"))
    });
    key(&checker.session, "BackSpace")?;
    for (button, does) in [
        (".quick-search-section-menu", "More options"),
        (".quick-search-clear", "Clear"),
        (".quick-search-help", "Search help"),
    ] {
        hover_on(&checker.session, SURFACE, button)?;
        checker.expect(&format!("resting on {button} says {does:?}"), |session| {
            Ok(tip_under(session, button)?.as_deref() == Some(does))
        });
    }
    checker.picture("tooltip-help")?;
    click_on(&checker.session, SURFACE, ".quick-search-help")?;
    checker.expect("a click takes that away", no_tip);
    checker.expect(
        "the help lists the keys and the hidden categories",
        |session| {
            Ok(
                on_stage(session, ".quick-search-help-menu")?.is_some_and(|menu| {
                    let texts = texts(&menu);
                    ["Keyboard Controls", "Hidden Categories", "Settings", "Show"]
                        .iter()
                        .all(|wanted| texts.iter().any(|text| text == wanted))
                }),
            )
        },
    );
    checker.picture("help")?;
    click(&checker.session, ".quick-search-show-category")?;
    checker.expect("Show puts the category back", |session| {
        Ok(titles(session)? == ["Windows", "Settings", "Files"])
    });
    key(&checker.session, "Escape")?;
    checker.expect("Escape closes the help, and not the search", |session| {
        Ok(on_stage(session, ".quick-search-help-menu")?.is_none()
            && entry_text(session)?.as_deref() == Some("set"))
    });
    checker.session.pointer()?.click((20.0, 400.0))?;
    checker.expect("a click beside the card closes it", is_closed);
    println!("quick-search: a dialog");
    checker.expect("(closed)", is_closed);
    open_with(&checker.session, "dia")?;
    checker
        .session
        .gniri_msg(&["debug", "pairing", "enter-pin"])?;
    checker.expect("a dialog that opens over it has the keyboard", |session| {
        Ok(has_keyboard(session, "gniri-dialog")? && !has_keyboard(session, SURFACE)?)
    });
    key(&checker.session, "Escape")?;
    checker.expect(
        "Escape closes the dialog, and the quick search has the keyboard again",
        |session| {
            Ok(surface(session, "gniri-dialog")?.is_none() && has_keyboard(session, SURFACE)?)
        },
    );
    type_text(&checker.session, "l")?;
    checker.expect("and what is typed goes to its entry", |session| {
        Ok(entry_text(session)?.as_deref() == Some("dial"))
    });
    checker.session.gniri_msg(&["search"])?;
    checker.expect("(closed)", is_closed);
    checker
        .session
        .gniri_msg(&["debug", "pairing", "enter-pin"])?;
    checker.expect("(a dialog is open)", |session| {
        Ok(surface(session, "gniri-dialog")?.is_some())
    });
    let refused = checker.session.gniri_msg(&["search"]).is_err();
    checker.expect(
        "it does not open under a dialog, which would keep the keyboard",
        move |session| Ok(refused && is_closed(session)?),
    );
    let dialog_closed = |session: &Session| Ok(surface(session, "gniri-dialog")?.is_none());
    key_until(&checker.session, "Escape", dialog_closed)?;
    checker.expect("(the dialog is closed)", dialog_closed);

    println!("quick-search: the overview and the lock");
    checker.expect("(closed)", is_closed);
    checker.session.action(Action::OpenOverview {})?;
    checker.expect("(the overview is open)", |session| {
        session.overview_is_open()
    });
    checker.session.gniri_msg(&["debug", "search", "s"])?;
    checker.expect(
        "what was opened from the quick search is first there too",
        |session| {
            Ok(
                on_surface(session, "gniri-overview", ".grid-search-results")?
                    .is_some_and(|row| texts(&row) == ["Files", "Settings", "Software"]),
            )
        },
    );
    checker.session.gniri_msg(&["debug", "search", "calc"])?;
    checker.session.gniri_msg(&["search"])?;
    checker.expect(
        "opened from the overview, it takes what was typed there",
        |session| {
            Ok(entry_text(session)?.as_deref() == Some("calc") && !session.overview_is_open()?)
        },
    );
    checker.session.action(Action::OpenOverview {})?;
    checker.expect("opening the overview closes it", is_closed);
    checker.session.action(Action::CloseOverview {})?;
    open_with(&checker.session, "lock")?;
    checker.expect("the system's actions are found by their words", |session| {
        Ok(selected(session)? == ["Lock Screen"])
    });
    key(&checker.session, "Return")?;
    checker.expect("Enter on one does it", |session| {
        sent(session, "session: Lock")
    });
    checker.session.gniri_msg(&["debug", "locked", "--off"])?;
    checker.session.gniri_msg(&["search"])?;
    checker.expect("(open)", is_open);
    checker.session.gniri_msg(&["debug", "locked"])?;
    checker.expect("locking the screen closes it", is_closed);

    checker.session.quit()?;

    println!("quick-search: more filters than fit");
    let mut checker = Checker::with_scene(tally, "quick-search-filters")?;
    let width = |session: &Session, selector: &str| -> Result<Option<f64>> {
        on(session, selector)?
            .map(|node| Ok(tree::rect(&node, "box")?[2]))
            .transpose()
    };
    let card_keeps_its_width =
        |session: &Session| Ok(width(session, ".quick-search")? == Some(640.0));
    checker
        .session
        .gniri_msg(&["debug", "quick-search", "set"])?;
    checker.expect("(the filters run past the card)", |session| {
        Ok(
            match (
                width(session, ".quick-search-filters")?,
                width(session, ".quick-search-filters-scroll")?,
            ) {
                (Some(chips), Some(room)) => chips > room,
                _ => false,
            },
        )
    });
    checker.expect("the card keeps its width", card_keeps_its_width);
    checker.picture("filters")?;
    let chips = all(&checker.session, "quick-search-filter")?;
    for _ in &chips {
        key(&checker.session, "Tab")?;
    }
    checker.expect("Tab to the last filter scrolls it into sight", |session| {
        let (Some(scroll), Some(chosen)) = (
            on(session, ".quick-search-filters-scroll")?,
            on(session, ".quick-search-filter.selected")?,
        ) else {
            return Ok(false);
        };
        let [left, _, room, _] = tree::rect(&scroll, "box")?;
        let [x, _, chip, _] = tree::rect(&chosen, "box")?;
        Ok(texts(&chosen).last() == chips.last()
            && x >= left - 0.5
            && x + chip <= left + room + 0.5)
    });
    checker.expect("and the card still keeps its width", card_keeps_its_width);
    checker.picture("filters-last")?;
    checker.session.quit()?;

    println!("quick-search: a calculation");
    let mut checker = Checker::with_scene(tally, "quick-search-calculation")?;
    type_path(&checker.session, "(708-32)/4")?;
    hover_on(&checker.session, SURFACE, ".quick-search-card-button")?;
    checker.expect("resting on its button says what it does", |session| {
        Ok(tip_under(session, ".quick-search-card-button")?.as_deref()
            == Some("Open in Calculator"))
    });
    checker.picture("tooltip")?;
    checker
        .session
        .gniri_msg(&["debug", "quick-search", "(708-32)/8"])?;
    hover_on(&checker.session, SURFACE, ".quick-search-expression")?;
    checker.expect("and leaving it takes that away", no_tip);
    type_path(&checker.session, "(708-32)/4")?;
    click_on(&checker.session, SURFACE, ".quick-search-card-button")?;
    checker.expect("its button opens Calculator on it", |session| {
        Ok(sent(session, "search: LaunchSearch")? && !sent(session, "search: Activate")?)
    });
    checker.expect("(closed)", is_closed);
    type_path(&checker.session, "(708-32)/4")?;
    click_on(&checker.session, SURFACE, ".quick-search-expression")?;
    checker.expect("and the rest of the card copies the answer", |session| {
        sent(session, "search: Activate")
    });
    checker.session.quit()
}

/// Stops gniri while `during` runs, as a busy machine does, so that
/// everything reaches it at once.
fn while_stopped(session: &Session, during: impl FnOnce() -> Result<()>) -> Result<()> {
    let signal = |name: &str| -> Result<()> {
        let status = Command::new("kill")
            .args([name, &session.gniri_pid().to_string()])
            .status()
            .context("running kill")?;
        if !status.success() {
            bail!("gniri could not be signalled");
        }
        Ok(())
    };
    signal("-STOP")?;
    let done = during();
    signal("-CONT")?;
    done
}
