// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs;

use anyhow::{Result, anyhow, bail};
use niri_ipc::Action;
use serde_json::Value;

use super::{
    Checker, WALLPAPER, WINDOW, checker_overview_open, commands, count_on, count_on_stage,
    has_state, key, key_until, on_stage, output_size, overview_spot, sent, surface, surface_origin,
    texts, tile_names, type_text,
};
use crate::scene::{self, Scene};
use crate::session::{self, Session, SessionOptions, wait_until_within};
use crate::tree;

/// The menus of the applications' icons, with the `app-menu` scene's
/// applications and the harness's own pointer, which has a second button.
/// What an item asked for is read back from the command log; nothing is
/// started, but the scene's windows are real and close when asked.
pub(super) fn app_menus() -> Result<(usize, usize)> {
    const OVERVIEW: &str = "gniri-overview";
    const DASH: &str = "#dash";
    const GRID: &str = ".app-display";
    const RESULTS: &str = "#searchResults";
    const MENU: &str = ".app-menu";
    /// `-arrow-rise`: how far a menu is from its icon.
    const RISE: f64 = 6.0;

    let fixture = Scene::load("app-menu")?.write_fixture("check-app-menus", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-app-menus".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
    })?;
    let (width, height) = output_size(&session)?;
    let mut pointer =
        crate::pointer::Pointer::connect(&session.wayland_socket(), (width as u32, height as u32))?;
    let shots = session::visual_dir()?.join("app-menus");
    fs::create_dir_all(&shots)?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };

    let dash = |session: &Session| tile_names(session, DASH);
    let grid = |session: &Session| tile_names(session, GRID);
    // What the open menu says, top to bottom; nothing while none is open.
    let menu = |session: &Session| -> Result<Vec<String>> {
        Ok(on_stage(session, MENU)?
            .map(|menu| texts(&menu))
            .unwrap_or_default()
            .into_iter()
            // The scene's windows all have the one title.
            .filter(|text| text != "gniri debug window")
            .collect())
    };
    let is = |found: Vec<String>, wanted: &[&str]| found == wanted;
    // The item called `label` of the open menu.
    let item = |session: &Session, label: &str| -> Result<Value> {
        let stage = surface(session, "gniri-stage")?.ok_or_else(|| anyhow!("no menu is open"))?;
        let mut found = None;
        tree::walk(&stage["tree"], &mut |node| {
            if found.is_none()
                && tree::classes(node).contains(&"popup-menu-item")
                && texts(node) == [label]
            {
                found = Some(node.clone());
            }
        });
        found.ok_or_else(|| anyhow!("the menu has no {label:?}"))
    };
    // The box of the node `selector` picks on a surface, on the output.
    let on_output = |session: &Session, namespace: &str, selector: &str| -> Result<[f64; 4]> {
        let found =
            surface(session, namespace)?.ok_or_else(|| anyhow!("{namespace} is not mapped"))?;
        let (left, top) = surface_origin(session, &found)?;
        let [x, y, width, height] = tree::rect(tree::select(&found["tree"], selector)?, "box")?;
        Ok([left + x, top + y, width, height])
    };
    // The tile called `name` below `within`, on the output.
    let tile = |session: &Session, within: &str, name: &str| -> Result<[f64; 4]> {
        let found =
            surface(session, OVERVIEW)?.ok_or_else(|| anyhow!("the overview is not mapped"))?;
        let (left, top) = surface_origin(session, &found)?;
        let root = tree::select(&found["tree"], within)?;
        let mut found_box = None;
        tree::walk(root, &mut |node| {
            if found_box.is_none()
                && node["name"] == name
                && tree::classes(node).contains(&"overview-tile")
            {
                found_box = tree::rect(node, "box").ok();
            }
        });
        let [x, y, width, height] =
            found_box.ok_or_else(|| anyhow!("no tile called {name:?} shows"))?;
        Ok([left + x, top + y, width, height])
    };
    let marked = |session: &Session| count_on(session, OVERVIEW, "", "menu-open");
    let logged = |session: &Session, prefix: &str| -> Result<usize> {
        Ok(commands(session)?
            .iter()
            .filter(|command| command.starts_with(prefix))
            .count())
    };
    // Right-clicks the icon called `name`, until its menu shows: a click
    // on a surface that was only just laid out can miss.
    let open = |pointer: &mut crate::pointer::Pointer,
                session: &Session,
                within: &str,
                name: &str|
     -> Result<()> {
        for _ in 0..3 {
            session.gniri_msg(&["debug", "sync"])?;
            pointer.right_click(overview_spot(session, within, name)?)?;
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
        bail!("a right click on {name:?} opened no menu")
    };
    // Clicks the item called `label` of the open menu, once the item has
    // the pointer: the stage was only just mapped, and until the
    // compositor has it under the pointer a click goes to what is behind.
    let choose =
        |pointer: &mut crate::pointer::Pointer, session: &Session, label: &str| -> Result<()> {
            session.gniri_msg(&["debug", "sync"])?;
            let [x, y, width, height] = tree::rect(&item(session, label)?, "box")?;
            let spot = (x + width / 2.0, y + height / 2.0);
            wait_until_within(
                "the pointer to reach the item",
                std::time::Duration::from_secs(3),
                || {
                    pointer.move_to((spot.0 + 1.0, spot.1))?;
                    pointer.move_to(spot)?;
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    Ok(has_state(&item(session, label)?, "hover"))
                },
            )?;
            pointer.click(spot)
        };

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
    open(&mut pointer, &checker.session, DASH, "Zen Browser")?;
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
        let [x, y, width, height] = on_output(session, "gniri-stage", MENU)?;
        let [item_x, item_y, item_width, _] = tile(session, DASH, "Zen Browser")?;
        Ok((y + height - (item_y - RISE)).abs() < 1.0
            && (x + width / 2.0 - (item_x + item_width / 2.0)).abs() <= 1.0)
    });
    checker.expect("the item looks pointed at meanwhile", |session| {
        Ok(marked(session)? == 1)
    });
    checker.session.screenshot(&shots.join("dash.png"))?;

    // A separator is no item: GNOME makes it with `reactive: false`, and
    // the pointer over it lights nothing up. The menu's box having the
    // pointer says it is there; GTK gives `:hover` to every widget under
    // the pointer, so a separator that took it would have it too.
    let separators = |session: &Session| -> Result<Vec<Value>> {
        let menu = on_stage(session, MENU)?.ok_or_else(|| anyhow!("no menu is open"))?;
        let mut found = Vec::new();
        tree::walk(&menu, &mut |node| {
            if tree::classes(node).contains(&"popup-separator-menu-item") {
                found.push(node.clone());
            }
        });
        Ok(found)
    };
    let lines = separators(&checker.session)?;
    checker.expect(
        "the menu has a heading and a line between its items",
        |_| Ok(lines.len() >= 2),
    );
    for (index, line) in lines.iter().enumerate() {
        let [x, y, width, height] = tree::rect(line, "box")?;
        pointer.move_to((x + width / 2.0, y + height / 2.0))?;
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
    checker
        .session
        .screenshot(&shots.join("dash-separator.png"))?;

    pointer.click((40.0, f64::from(height) / 2.0))?;
    checker.expect("a click beside the menu closes it", |session| {
        Ok(on_stage(session, MENU)?.is_none() && marked(session)? == 0)
    });
    checker.expect("and leaves the overview open", checker_overview_open);

    open(&mut pointer, &checker.session, DASH, "Zen Browser")?;
    choose(&mut pointer, &checker.session, "Unpin")?;
    checker.expect(
        "Unpin takes it out of the favourites; it runs, so it stays",
        |session| {
            let dash = dash(session)?;
            Ok(on_stage(session, MENU)?.is_none()
                && dash.first().is_some_and(|name| name == "Calendar")
                && dash.iter().skip(5).any(|name| name == "Zen Browser"))
        },
    );
    open(&mut pointer, &checker.session, DASH, "Zen Browser")?;
    checker.expect("its menu then offers to pin it", |session| {
        Ok(menu(session)?.contains(&"Pin to Dash".to_owned()))
    });
    choose(&mut pointer, &checker.session, "Pin to Dash")?;
    checker.expect(
        "Pin to Dash puts it after the other favourites",
        |session| {
            Ok(dash(session)?
                .get(5)
                .is_some_and(|name| name == "Zen Browser"))
        },
    );

    open(&mut pointer, &checker.session, DASH, "Files")?;
    checker.expect(
        "one that does not run has its entry's actions, no windows and no Quit",
        |session| {
            Ok(is(
                menu(session)?,
                &["New Window", "Search for Files", "Unpin", "App Details"],
            ))
        },
    );
    choose(&mut pointer, &checker.session, "Search for Files")?;
    checker.expect("an action starts the application for it", |session| {
        sent(session, "launch-app-action: org.gnome.Nautilus search")
    });
    checker.expect("and leaves the overview", |session| {
        Ok(!session.overview_is_open()?)
    });

    checker.session.action(Action::OpenOverview {})?;
    open(&mut pointer, &checker.session, DASH, "Settings")?;
    checker.expect(
        "the one instance of an application that offers no new window has none",
        |session| {
            Ok(is(
                menu(session)?,
                &["Open Windows", "Pin to Dash", "App Details", "Quit"],
            ))
        },
    );
    choose(&mut pointer, &checker.session, "Quit")?;
    checker.expect("Quit asks an application that is on the bus", |session| {
        sent(
            session,
            "app-actions: Activate { app: \"org.gnome.Settings\", action: \"quit\" }",
        )
    });
    checker.expect("and the overview stays", checker_overview_open);

    open(&mut pointer, &checker.session, DASH, "Ghostty")?;
    checker.expect(
        "an application that is not on the bus can have another window",
        |session| Ok(menu(session)?.contains(&"New Window".to_owned())),
    );
    choose(&mut pointer, &checker.session, "New Window")?;
    checker.expect("which starts it once more", |session| {
        sent(session, "launch-app: \"com.mitchellh.ghostty\"")
    });
    checker.session.action(Action::OpenOverview {})?;
    open(&mut pointer, &checker.session, DASH, "Ghostty")?;
    choose(&mut pointer, &checker.session, "Quit")?;
    checker.expect(
        "Quit closes its windows, and it leaves the dash",
        |session| {
            Ok(sent(session, "niri: CloseWindow(")?
                && !dash(session)?.iter().any(|name| name == "Ghostty"))
        },
    );

    println!("app menus: a long press");
    checker.session.gniri_msg(&["debug", "sync"])?;
    let started = logged(&checker.session, "launch-app")?;
    pointer.move_to(overview_spot(&checker.session, DASH, "Calendar")?)?;
    std::thread::sleep(std::time::Duration::from_millis(60));
    pointer.press()?;
    checker.expect("holding an icon down opens its menu", |session| {
        Ok(is(menu(session)?, &["New Window", "Unpin", "App Details"]))
    });
    pointer.release()?;
    checker.expect("and letting go does not start it", |session| {
        Ok(logged(session, "launch-app")? == started && on_stage(session, MENU)?.is_some())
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
    open(&mut pointer, &checker.session, GRID, "Maps")?;
    checker.expect("an icon of the grid has a menu too", |session| {
        Ok(is(
            menu(session)?,
            &["New Window", "Pin to Dash", "App Details"],
        ))
    });
    checker.expect(
        "beside the icon, the rise away, and level with it",
        |session| {
            let [x, y, _, height] = on_output(session, "gniri-stage", MENU)?;
            let [icon_x, icon_y, icon_width, icon_height] = tile(session, GRID, "Maps")?;
            Ok((x - (icon_x + icon_width + RISE)).abs() < 1.0
                && (y + height / 2.0 - (icon_y + icon_height / 2.0)).abs() <= 1.0)
        },
    );
    checker.session.screenshot(&shots.join("grid.png"))?;
    choose(&mut pointer, &checker.session, "Pin to Dash")?;
    checker.expect(
        "Pin to Dash moves it from the grid to the dash",
        |session| {
            Ok(dash(session)?.iter().any(|name| name == "Maps")
                && !grid(session)?.iter().any(|name| name == "Maps"))
        },
    );
    open(&mut pointer, &checker.session, GRID, "Notes")?;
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
    open(&mut pointer, &checker.session, RESULTS, "Notes")?;
    checker.expect("whose icon has its menu there as well", |session| {
        Ok(is(
            menu(session)?,
            &["New Window", "Pin to Dash", "App Details"],
        ))
    });
    checker.session.screenshot(&shots.join("search.png"))?;
    key_until(&checker.session, "Escape", |session| {
        Ok(on_stage(session, MENU)?.is_none())
    })?;
    checker.expect("Escape leaves the search as it was", |session| {
        Ok(on_stage(session, MENU)?.is_none() && tile_names(session, RESULTS)? == ["Notes"])
    });
    // Typed, so that the result is the keyboard's to act on.
    checker.session.gniri_msg(&["debug", "search", ""])?;
    for _ in 0..4 {
        checker.session.gniri_msg(&["debug", "sync"])?;
        type_text(&checker.session, "notes")?;
        let arrived = wait_until_within(
            "the text to arrive",
            std::time::Duration::from_millis(700),
            || Ok(tile_names(&checker.session, RESULTS)? == ["Notes"]),
        );
        if arrived.is_ok() {
            break;
        }
        checker.session.gniri_msg(&["debug", "search", ""])?;
    }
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
        Ok(has_state(&item(session, "New Window")?, "focus"))
    });
    key_until(&checker.session, "Down", |session| {
        Ok(has_state(&item(session, "Pin to Dash")?, "focus"))
    })?;
    checker.expect("an arrow key moves it to the next", |session| {
        Ok(has_state(&item(session, "Pin to Dash")?, "focus")
            && !has_state(&item(session, "New Window")?, "focus"))
    });
    key(&checker.session, "Return")?;
    checker.expect("and Enter chooses that one", |session| {
        Ok(on_stage(session, MENU)?.is_none()
            && dash(session)?.iter().any(|name| name == "Notes")
            && session.overview_is_open()?)
    });
    // A menu the pointer opened has the keyboard on nothing until a key
    // is pressed.
    open(&mut pointer, &checker.session, DASH, "Notes")?;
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
        Ok(has_state(&item(session, "New Window")?, "focus"))
    })?;
    checker.expect("and an arrow key starts at the first", |session| {
        Ok(has_state(&item(session, "New Window")?, "focus"))
    });
    key(&checker.session, "Return")?;
    checker.expect("which Enter then chooses", |session| {
        Ok(sent(session, "launch-app: \"org.example.Notes\"")? && !session.overview_is_open()?)
    });

    println!("app menus: a window");
    checker.session.action(Action::OpenOverview {})?;
    open(&mut pointer, &checker.session, DASH, "Zen Browser")?;
    choose(&mut pointer, &checker.session, "gniri debug window")?;
    checker.expect("a window's item goes to the window", |session| {
        Ok(sent(session, "niri: FocusWindow(")? && !session.overview_is_open()?)
    });

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    drop(pointer);
    session.quit()?;
    Ok((passed, failed))
}
