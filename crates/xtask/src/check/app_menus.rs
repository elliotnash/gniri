// SPDX-License-Identifier: GPL-3.0-or-later

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use niri_ipc::Action;
use serde_json::Value;

use super::{
    Checker, Tally, WINDOW, area, click, count_on, count_on_stage, has_state, key, key_until,
    on_stage, sent, spot, surface, texts, texts_on, tile, tile_names, times_sent, type_into,
    until_arrived,
};
use crate::session::Session;
use crate::tree;

/// The menus of the applications' icons, with the `app-menu` scene's
/// applications and the harness's own pointer, which has a second button.
/// What an item asked for is read back from the command log; nothing is
/// started, but the scene's windows are real and close when asked.
pub(super) fn app_menus(tally: &mut Tally) -> Result<()> {
    const OVERVIEW: &str = "gniri-overview";
    const DASH: &str = "#dash";
    const GRID: &str = ".app-display";
    const RESULTS: &str = "#searchResults";
    const MENU: &str = ".app-menu";
    /// `-arrow-rise`: how far a menu is from its icon.
    const RISE: f64 = 6.0;

    let mut checker = Checker::with_scene(tally, "app-menu")?;
    let (_, height) = checker.session.output_size()?;
    let dash = |session: &Session| tile_names(session, DASH);
    let grid = |session: &Session| tile_names(session, GRID);
    // What the open menu says, top to bottom; nothing while none is open.
    let menu = |session: &Session| -> Result<Vec<String>> {
        let mut entries = texts_on(session, "gniri-stage", MENU)?;
        // The scene's windows all have the one title.
        entries.retain(|text| text != "gniri debug window");
        Ok(entries)
    };
    let is = |found: Vec<String>, wanted: &[&str]| found == wanted;
    let item = |label: &str| format!(".popup-menu-item=\"{label}\"");
    let item_has_focus = |session: &Session, label: &str| -> Result<bool> {
        Ok(on_stage(session, &item(label))?.is_some_and(|item| has_state(&item, "focus")))
    };
    let marked = |session: &Session| count_on(session, OVERVIEW, "", "menu-open");
    let open = |session: &Session, within: &str, name: &str| -> Result<()> {
        let shown = until_arrived(
            session,
            || {
                let icon = spot(session, OVERVIEW, &tile(within, name))?;
                session.pointer()?.right_click(icon)
            },
            |session| Ok(on_stage(session, MENU)?.is_some()),
        )?;
        if !shown {
            bail!("a right click on {name:?} opened no menu");
        }
        Ok(())
    };
    let choose = |session: &Session, label: &str| click(session, &item(label));

    for app in [
        "app.zen_browser.zen",
        "com.mitchellh.ghostty",
        "org.gnome.Settings",
    ] {
        checker.session.spawn_app_window(WINDOW, Some(app))?;
    }
    checker.session.action(Action::OpenOverview {})?;
    checker.expect(
        "the dash has its favourites and what else runs",
        |session| {
            Ok(is(
                dash(session)?,
                &[
                    "Zen Browser",
                    "Calendar",
                    "Files",
                    "Software",
                    "Text Editor",
                    "Calculator",
                    "Ghostty",
                    "Settings",
                ],
            ))
        },
    );

    println!("app menus: the dash");
    open(&checker.session, DASH, "Zen Browser")?;
    checker.expect(
        "a right click on a favourite that runs opens its menu",
        |session| {
            Ok(is(
                menu(session)?,
                &["Open Windows", "New Window", "Unpin", "App Details", "Quit"],
            ))
        },
    );
    checker.expect("with its window in it", |session| {
        Ok(on_stage(session, MENU)?
            .is_some_and(|menu| texts(&menu).contains(&"gniri debug window".to_owned())))
    });
    checker.expect("above the item, the rise away, and centred", |session| {
        let [x, y, width, height] = area(session, "gniri-stage", MENU)?;
        let [item_x, item_y, item_width, _] = area(session, OVERVIEW, &tile(DASH, "Zen Browser"))?;
        Ok((y + height - (item_y - RISE)).abs() < 1.0
            && (x + width / 2.0 - (item_x + item_width / 2.0)).abs() <= 1.0)
    });
    checker.expect("the item looks pointed at meanwhile", |session| {
        Ok(marked(session)? == 1)
    });
    checker.picture("dash")?;

    // A separator is no item: GNOME makes it with `reactive: false`, and
    // the pointer over it lights nothing up. The menu's box having the
    // pointer says it is there; GTK gives `:hover` to every widget under
    // the pointer, so a separator that took it would have it too.
    let separators = |session: &Session| -> Result<Vec<Value>> {
        let menu = on_stage(session, MENU)?.ok_or_else(|| anyhow!("no menu is open"))?;
        Ok(tree::with_class(&menu, "popup-separator-menu-item")
            .into_iter()
            .cloned()
            .collect())
    };
    let lines = separators(&checker.session)?;
    checker.expect(
        "the menu has a heading and a line between its items",
        |_| Ok(lines.len() >= 2),
    );
    for (index, line) in lines.iter().enumerate() {
        let [x, y, width, height] = tree::rect(line, "box")?;
        checker
            .session
            .pointer()?
            .move_to((x + width / 2.0, y + height / 2.0))?;
        let what = match texts(line).first() {
            Some(heading) => format!("the heading {heading:?} does not light up under the pointer"),
            None => "a line between items does not light up under the pointer".to_owned(),
        };
        checker.expect(&what, |session| {
            let menu = on_stage(session, MENU)?.ok_or_else(|| anyhow!("no menu is open"))?;
            let pointed = has_state(tree::select(&menu, ".app-menu-items")?, "hover");
            Ok(pointed && !has_state(&separators(session)?[index], "hover"))
        });
    }
    checker.picture("dash-separator")?;

    checker
        .session
        .pointer()?
        .click((40.0, f64::from(height) / 2.0))?;
    checker.expect("a click beside the menu closes it", |session| {
        Ok(on_stage(session, MENU)?.is_none() && marked(session)? == 0)
    });
    checker.expect("and leaves the overview open", Session::overview_is_open);

    open(&checker.session, DASH, "Zen Browser")?;
    choose(&checker.session, "Unpin")?;
    checker.expect(
        "Unpin takes it out of the favourites; it runs, so it stays",
        |session| {
            let dash = dash(session)?;
            Ok(on_stage(session, MENU)?.is_none()
                && dash.first().is_some_and(|name| name == "Calendar")
                && dash.iter().skip(5).any(|name| name == "Zen Browser"))
        },
    );
    open(&checker.session, DASH, "Zen Browser")?;
    checker.expect("its menu then offers to pin it", |session| {
        Ok(menu(session)?.contains(&"Pin to Dash".to_owned()))
    });
    choose(&checker.session, "Pin to Dash")?;
    checker.expect(
        "Pin to Dash puts it after the other favourites",
        |session| {
            Ok(dash(session)?
                .get(5)
                .is_some_and(|name| name == "Zen Browser"))
        },
    );

    open(&checker.session, DASH, "Files")?;
    checker.expect(
        "one that does not run has its entry's actions, no windows and no Quit",
        |session| {
            Ok(is(
                menu(session)?,
                &["New Window", "Search for Files", "Unpin", "App Details"],
            ))
        },
    );
    choose(&checker.session, "Search for Files")?;
    checker.expect("an action starts the application for it", |session| {
        sent(session, "launch-app-action: org.gnome.Nautilus search")
    });
    checker.expect("and leaves the overview", |session| {
        Ok(!session.overview_is_open()?)
    });

    checker.session.action(Action::OpenOverview {})?;
    open(&checker.session, DASH, "Settings")?;
    checker.expect(
        "the one instance of an application that offers no new window has none",
        |session| {
            Ok(is(
                menu(session)?,
                &["Open Windows", "Pin to Dash", "App Details", "Quit"],
            ))
        },
    );
    choose(&checker.session, "Quit")?;
    checker.expect("Quit asks an application that is on the bus", |session| {
        sent(
            session,
            "app-actions: Activate { app: \"org.gnome.Settings\", action: \"quit\"",
        )
    });
    checker.expect("and the overview stays", Session::overview_is_open);

    open(&checker.session, DASH, "Ghostty")?;
    checker.expect(
        "an application that is not on the bus can have another window",
        |session| Ok(menu(session)?.contains(&"New Window".to_owned())),
    );
    choose(&checker.session, "New Window")?;
    checker.expect("which starts it once more", |session| {
        sent(session, "launch-app: \"com.mitchellh.ghostty\"")
    });
    checker.session.action(Action::OpenOverview {})?;
    open(&checker.session, DASH, "Ghostty")?;
    choose(&checker.session, "Quit")?;
    checker.expect(
        "Quit closes its windows, and it leaves the dash",
        |session| {
            Ok(sent(session, "niri: CloseWindow(")?
                && !dash(session)?.iter().any(|name| name == "Ghostty"))
        },
    );

    println!("app menus: a long press");
    checker.session.sync()?;
    let started = times_sent(&checker.session, "launch-app")?;
    let calendar = spot(&checker.session, OVERVIEW, &tile(DASH, "Calendar"))?;
    checker.session.pointer()?.move_to(calendar)?;
    std::thread::sleep(Duration::from_millis(60));
    checker.session.pointer()?.press()?;
    checker.expect("holding an icon down opens its menu", |session| {
        Ok(is(menu(session)?, &["New Window", "Unpin", "App Details"]))
    });
    checker.session.pointer()?.release()?;
    checker.expect("and letting go does not start it", |session| {
        Ok(times_sent(session, "launch-app")? == started && on_stage(session, MENU)?.is_some())
    });
    key_until(&checker.session, "Escape", |session| {
        Ok(on_stage(session, MENU)?.is_none())
    })?;
    checker.expect("Escape closes the menu, not the overview", |session| {
        Ok(on_stage(session, MENU)?.is_none() && session.overview_is_open()?)
    });

    println!("app menus: the app grid");
    checker.session.gniri_msg(&["debug", "show-apps"])?;
    checker.expect("the grid shows", |session| {
        Ok(grid(session)?.iter().any(|name| name == "Maps"))
    });
    open(&checker.session, GRID, "Maps")?;
    checker.expect("an icon of the grid has a menu too", |session| {
        Ok(is(
            menu(session)?,
            &["New Window", "Pin to Dash", "App Details"],
        ))
    });
    checker.expect(
        "beside the icon, the rise away, and level with it",
        |session| {
            let [x, y, _, height] = area(session, "gniri-stage", MENU)?;
            let [icon_x, icon_y, icon_width, icon_height] =
                area(session, OVERVIEW, &tile(GRID, "Maps"))?;
            Ok((x - (icon_x + icon_width + RISE)).abs() < 1.0
                && (y + height / 2.0 - (icon_y + icon_height / 2.0)).abs() <= 1.0)
        },
    );
    checker.picture("grid")?;
    choose(&checker.session, "Pin to Dash")?;
    checker.expect(
        "Pin to Dash moves it from the grid to the dash",
        |session| {
            Ok(dash(session)?.iter().any(|name| name == "Maps")
                && !grid(session)?.iter().any(|name| name == "Maps"))
        },
    );
    open(&checker.session, GRID, "Notes")?;
    checker.session.action(Action::CloseOverview {})?;
    checker.expect("a menu goes with the overview", |session| {
        Ok(surface(session, "gniri-stage")?.is_none())
    });

    println!("app menus: a search, and the keyboard");
    checker.session.action(Action::OpenOverview {})?;
    checker.session.gniri_msg(&["debug", "search", "notes"])?;
    checker.expect("a search finds an application", |session| {
        Ok(tile_names(session, RESULTS)? == ["Notes"])
    });
    open(&checker.session, RESULTS, "Notes")?;
    checker.expect("whose icon has its menu there as well", |session| {
        Ok(is(
            menu(session)?,
            &["New Window", "Pin to Dash", "App Details"],
        ))
    });
    checker.picture("search")?;
    key_until(&checker.session, "Escape", |session| {
        Ok(on_stage(session, MENU)?.is_none())
    })?;
    checker.expect("Escape leaves the search as it was", |session| {
        Ok(on_stage(session, MENU)?.is_none() && tile_names(session, RESULTS)? == ["Notes"])
    });
    // Typed, so that the result is the keyboard's to act on.
    type_into(
        &checker.session,
        (OVERVIEW, ".search-entry GtkText"),
        "search",
        "notes",
    )?;
    key_until(&checker.session, "Menu", |session| {
        Ok(on_stage(session, MENU)?.is_some())
    })?;
    checker.expect(
        "the Menu key opens the menu of the result Enter would take",
        |session| {
            Ok(is(
                menu(session)?,
                &["New Window", "Pin to Dash", "App Details"],
            ))
        },
    );
    checker.expect("with the keyboard on its first item", |session| {
        item_has_focus(session, "New Window")
    });
    key_until(&checker.session, "Down", |session| {
        item_has_focus(session, "Pin to Dash")
    })?;
    checker.expect("an arrow key moves it to the next", |session| {
        Ok(item_has_focus(session, "Pin to Dash")? && !item_has_focus(session, "New Window")?)
    });
    key(&checker.session, "Return")?;
    checker.expect("and Enter chooses that one", |session| {
        Ok(on_stage(session, MENU)?.is_none()
            && dash(session)?.iter().any(|name| name == "Notes")
            && session.overview_is_open()?)
    });
    // A menu the pointer opened has the keyboard on nothing until a key
    // is pressed.
    open(&checker.session, DASH, "Notes")?;
    checker.expect(
        "a menu the pointer opened shows no item as chosen",
        |session| {
            Ok(count_on_stage(session, "popup-menu-item")? > 0 && {
                let stage =
                    surface(session, "gniri-stage")?.ok_or_else(|| anyhow!("no menu is open"))?;
                let mut focused = 0;
                tree::walk(&stage["tree"], &mut |node| {
                    if has_state(node, "focus") {
                        focused += 1;
                    }
                });
                focused == 0
            })
        },
    );
    key_until(&checker.session, "Down", |session| {
        item_has_focus(session, "New Window")
    })?;
    checker.expect("and an arrow key starts at the first", |session| {
        item_has_focus(session, "New Window")
    });
    key(&checker.session, "Return")?;
    checker.expect("which Enter then chooses", |session| {
        Ok(sent(session, "launch-app: \"org.example.Notes\"")? && !session.overview_is_open()?)
    });

    println!("app menus: a window");
    checker.session.action(Action::OpenOverview {})?;
    open(&checker.session, DASH, "Zen Browser")?;
    choose(&checker.session, "gniri debug window")?;
    checker.expect("a window's item goes to the window", |session| {
        Ok(sent(session, "niri: FocusWindow(")? && !session.overview_is_open()?)
    });

    checker.session.quit()
}
