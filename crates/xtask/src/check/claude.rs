// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs;

use anyhow::{Result, anyhow, bail};
use niri_ipc::{Action, Request, Response};
use serde_json::Value;

use super::{
    Checker, WALLPAPER, WINDOW, commands, has_state, key, key_until, key_with, on_path, on_stage,
    on_surface, output_size, panel, sent, surface, surface_origin, text_of, texts, type_text,
};
use crate::scene::{self, Scene};
use crate::session::{self, Session, SessionOptions, wait_until_within};
use crate::tree;

/// The Claude indicator and its menu, over the sessions of the `claude`
/// scene.
pub(super) fn claude() -> Result<(usize, usize)> {
    const MENU: &str = ".claude-menu";
    const INDICATOR: &str = ".claude-indicator";
    const MICROSCOPE: &str = "11111111-0000-0000-0000-000000000003";
    const ARROWS: &str = "11111111-0000-0000-0000-000000000004";
    const CARD: &str = "gniri-claude-card";

    if !on_path("wtype") {
        println!("claude: skipped, wtype is not installed");
        return Ok((0, 0));
    }

    let fixture = Scene::load("claude")?.write_fixture("check-claude", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-claude".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
    })?;
    let shots = session::visual_dir()?.join("claude");
    fs::create_dir_all(&shots)?;
    let (width, height) = output_size(&session)?;
    let mut pointer =
        crate::pointer::Pointer::connect(&session.wayland_socket(), (width as u32, height as u32))?;
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };

    // Clicks the widget `selector` picks on the surface `namespace`, once
    // it has the pointer: until the compositor has the surface under the
    // pointer a click goes to what is behind.
    let press = |pointer: &mut crate::pointer::Pointer,
                 session: &Session,
                 namespace: &str,
                 selector: &str|
     -> Result<()> {
        let spot = || -> Result<(f64, f64)> {
            session.gniri_msg(&["debug", "sync"])?;
            let found =
                surface(session, namespace)?.ok_or_else(|| anyhow!("{namespace} is not mapped"))?;
            let (left, top) = surface_origin(session, &found)?;
            let [x, y, width, height] = tree::rect(tree::select(&found["tree"], selector)?, "box")?;
            Ok((left + x + width / 2.0, top + y + height / 2.0))
        };
        let at = spot()?;
        wait_until_within(
            "the pointer to reach the widget",
            std::time::Duration::from_secs(3),
            || {
                pointer.move_to((at.0 + 1.0, at.1))?;
                pointer.move_to(at)?;
                std::thread::sleep(std::time::Duration::from_millis(50));
                Ok(on_surface(session, namespace, selector)?
                    .is_some_and(|widget| has_state(&widget, "hover")))
            },
        )?;
        pointer.click(at)
    };

    let indicator = |session: &Session| -> Result<Value> {
        on_surface(session, "gniri-panel", INDICATOR)?
            .ok_or_else(|| anyhow!("the bar has no Claude indicator"))
    };
    // The menu's headings and the sessions' names, top to bottom.
    let listing = |session: &Session| -> Result<Vec<String>> {
        let Some(menu) = on_stage(session, MENU)? else {
            return Ok(Vec::new());
        };
        let mut found = Vec::new();
        tree::walk(&menu, &mut |node| {
            let classes = tree::classes(node);
            if classes.contains(&"popup-separator-menu-item")
                || classes.contains(&"claude-session-name")
            {
                found.extend(texts(node));
            }
        });
        Ok(found)
    };
    // The selector of the row of the session called `name`.
    let row = |session: &Session, name: &str| -> Result<String> {
        let menu = on_stage(session, MENU)?.ok_or_else(|| anyhow!("no menu is open"))?;
        let mut rows = Vec::new();
        tree::walk(&menu, &mut |node| {
            if tree::classes(node).contains(&"claude-session") {
                rows.push(texts(node).first().cloned().unwrap_or_default());
            }
        });
        let index = rows
            .iter()
            .position(|other| other == name)
            .ok_or_else(|| anyhow!("the menu has no session {name:?}"))?;
        Ok(format!(".claude-session:{index}"))
    };
    let closed = |session: &Session| -> Result<bool> { Ok(on_stage(session, MENU)?.is_none()) };

    let card = |session: &Session| surface(session, CARD);
    let on_card = |session: &Session, selector: &str| -> Result<Option<String>> {
        Ok(card(session)?.and_then(|card| text_of(&card["tree"], selector)))
    };
    let question = |session: &Session| on_card(session, ".claude-card-question");
    let card_keyboard = |session: &Session| -> Result<bool> {
        Ok(card(session)?.is_some_and(|card| card["keyboard"] == true))
    };

    println!("claude: the indicator");
    checker.expect(
        "the indicator is orange while no window shows the sessions that wait",
        |session| Ok(tree::classes(&indicator(session)?).contains(&"claude-waiting")),
    );

    println!("claude: the workspace dots");
    // Stand-ins for the terminals, which open without the focus: another
    // window on each workspace keeps it (the `claude` scene).
    for (workspace, title) in ["✳ Board bring-up notes", "✳ Microscope camera"]
        .into_iter()
        .enumerate()
    {
        if workspace > 0 {
            checker.session.action(Action::FocusWorkspaceDown {})?;
        }
        checker.session.spawn_window(WINDOW)?;
        checker
            .session
            .spawn_debug_window("#3d3846", None, Some(title))?;
    }
    checker.session.action(Action::FocusWorkspaceUp {})?;
    let marks = |session: &Session| -> Result<Vec<&'static str>> {
        let mut found = Vec::new();
        tree::walk(&panel(session)?, &mut |node| {
            let classes = tree::classes(node);
            if classes.contains(&"workspace-dot") {
                found.push(if classes.contains(&"claude-waiting") {
                    "waiting"
                } else if classes.contains(&"claude-finished") {
                    "finished"
                } else {
                    ""
                });
            }
        });
        Ok(found)
    };
    checker.expect(
        "the dot of a workspace where a session waits turns orange, and where one finished takes the accent",
        |session| Ok(marks(session)? == ["waiting", "finished", ""]),
    );
    checker.expect(
        "and their terminals' windows are urgent in niri",
        |session| {
            let mut urgent = urgent_windows(session)?;
            urgent.sort();
            Ok(urgent == ["✳ Board bring-up notes", "✳ Microscope camera"])
        },
    );
    checker.expect(
        "only the active workspace's dot is marked active",
        |session| {
            let mut active = Vec::new();
            tree::walk(&panel(session)?, &mut |node| {
                let classes = tree::classes(node);
                if classes.contains(&"workspace-dot") {
                    active.push(classes.contains(&"active"));
                }
            });
            Ok(active == [true, false, false])
        },
    );
    checker.session.gniri_msg(&["debug", "sync"])?;
    checker.session.screenshot(&shots.join("dots.png"))?;

    println!("claude: the card");
    checker.expect(
        "the oldest ask pops up on a card, which leaves the keyboard alone",
        |session| {
            Ok(
                question(session)?.as_deref() == Some("Which style should the submenu labels use?")
                    && !card_keyboard(session)?,
            )
        },
    );
    checker.expect(
        "it says whose ask it is, and how many there are",
        |session| {
            Ok(on_card(session, ".claude-card-title")?.as_deref()
                == Some("Fix the tray's submenu labels")
                && on_card(session, ".claude-card-count")?.as_deref() == Some("1 of 2"))
        },
    );
    checker.session.gniri_msg(&["debug", "sync"])?;
    checker.session.screenshot(&shots.join("card.png"))?;
    checker.session.gniri_msg(&["claude", "jump"])?;
    checker.expect("Super+G gives it the keyboard", card_keyboard);
    key_until(&checker.session, "2", |session| {
        Ok(question(session)?.as_deref() == Some("Which menus should get it?"))
    })?;
    checker.expect(
        "a number answers the question, and the next one shows",
        |session| Ok(question(session)?.as_deref() == Some("Which menus should get it?")),
    );
    key(&checker.session, "1")?;
    key(&checker.session, "3")?;
    checker.expect(
        "numbers mark the choices of a question that takes several",
        |session| {
            let Some(card) = card(session)? else {
                return Ok(false);
            };
            let mut checked = Vec::new();
            tree::walk(&card["tree"], &mut |node| {
                let classes = tree::classes(node);
                if classes.contains(&"claude-card-option") && classes.contains(&"checked") {
                    checked.extend(texts(node).into_iter().nth(1));
                }
            });
            Ok(checked == ["Tray menus", "Quick settings"])
        },
    );
    checker.session.gniri_msg(&["debug", "sync"])?;
    std::thread::sleep(std::time::Duration::from_millis(300));
    checker
        .session
        .screenshot(&shots.join("card-several.png"))?;
    key(&checker.session, "Return")?;
    checker.expect("Enter sends the answers", |session| {
        sent(
            session,
            "claude: Answer { ask: 7, answer: Questions([\"Bold\", \"Tray menus, Quick settings\"]) }",
        )
    });
    checker.expect(
        "the next ask takes its place, and keeps the keyboard",
        |session| {
            Ok(question(session)?.as_deref() == Some("Allow Bash?") && card_keyboard(session)?)
        },
    );
    key(&checker.session, "Escape")?;
    checker.expect("Escape gives the keyboard back", |session| {
        Ok(question(session)?.is_some() && !card_keyboard(session)?)
    });

    println!("claude: the menu");
    checker.session.gniri_msg(&["claude", "menu"])?;
    checker.expect(
        "Super+Shift+G opens the menu under the indicator, with the keyboard",
        |session| {
            Ok(on_stage(session, MENU)?.is_some()
                && surface(session, "gniri-stage")?.is_some_and(|stage| stage["keyboard"] == true)
                && has_state(&indicator(session)?, "checked"))
        },
    );
    checker.expect("the card makes way for it", |session| {
        Ok(card(session)?.is_none())
    });
    checker.expect("the sessions are listed by what they need", |session| {
        Ok(listing(session)?
            == [
                "Needs You",
                "Fix the tray's submenu labels",
                "Board bring-up notes",
                "Finished",
                "Microscope camera",
                "Working",
                "Quick search arrow keys",
                "Idle",
                "Utility bills",
            ])
    });
    checker.expect(
        "a session waiting says what for, and since when",
        |session| {
            let row = row(session, "Board bring-up notes")?;
            Ok(on_stage(session, &format!("{row} .claude-session-detail"))?
                .and_then(|detail| detail["text"].as_str().map(str::to_owned))
                .as_deref()
                == Some("bat-c02 · permission prompt · 1 min"))
        },
    );
    checker.expect(
        "only sessions the plugin runs in can be replied to",
        |session| {
            let can_reply = |name: &str| -> Result<bool> {
                let row = row(session, name)?;
                Ok(on_stage(session, &format!("{row} .claude-session-expand"))?.is_some())
            };
            Ok(can_reply("Microscope camera")? && !can_reply("Board bring-up notes")?)
        },
    );
    checker.expect(
        "the plan's limits show, the weekly one nearly used up",
        |session| {
            let Some(usage) = on_stage(session, ".claude-usage")? else {
                return Ok(false);
            };
            Ok(texts(&usage)
                == [
                    "5-hour limit",
                    "23% · resets in 2 h 10 min",
                    "Weekly limit",
                    "84% · resets in 2 d",
                ]
                && on_stage(session, ".claude-limit-level.high")?.is_some())
        },
    );
    key(&checker.session, "Escape")?;
    checker.expect("Escape closes it, and the card comes back", |session| {
        Ok(closed(session)? && question(session)?.as_deref() == Some("Allow Bash?"))
    });

    println!("claude: putting an ask away");
    press(&mut pointer, &checker.session, CARD, ".claude-card-close")?;
    checker.expect("the card's close button puts it away", |session| {
        Ok(card(session)?.is_none())
    });
    checker.session.gniri_msg(&["claude", "menu"])?;
    checker.expect("the menu opens", |session| {
        Ok(on_stage(session, MENU)?.is_some())
    });
    let board = row(&checker.session, "Board bring-up notes")?;
    press(
        &mut pointer,
        &checker.session,
        "gniri-stage",
        &format!("{board} .claude-session-go"),
    )?;
    checker.expect(
        "a click on a session that asks brings its card back",
        |session| Ok(closed(session)? && question(session)?.as_deref() == Some("Allow Bash?")),
    );
    checker.expect("a permission prompt shows what it is about", |session| {
        Ok(on_card(session, ".claude-card-detail")?.as_deref()
            == Some("make flash PORT=/dev/ttyACM0"))
    });
    press(
        &mut pointer,
        &checker.session,
        CARD,
        ".claude-card-option:1",
    )?;
    checker.expect(
        "No… opens a field for what to do instead, and takes the keyboard",
        |session| {
            Ok(card(session)?
                .is_some_and(|card| tree::select(&card["tree"], ".claude-card-entry").is_ok())
                && card_keyboard(session)?)
        },
    );
    type_text(&checker.session, "use the other port")?;
    key(&checker.session, "Return")?;
    checker.expect("Enter refuses, and says why", |session| {
        sent(
            session,
            "claude: Answer { ask: 8, answer: Deny(Some(\"use the other port\")) }",
        )
    });
    checker.expect("with nothing left to answer, the card goes", |session| {
        Ok(card(session)?.is_none())
    });

    println!("claude: replying");
    press(&mut pointer, &checker.session, "gniri-panel", INDICATOR)?;
    checker.expect("a click on the indicator opens the menu", |session| {
        Ok(on_stage(session, MENU)?.is_some())
    });
    let microscope = row(&checker.session, "Microscope camera")?;
    press(
        &mut pointer,
        &checker.session,
        "gniri-stage",
        &format!("{microscope} .claude-session-expand"),
    )?;
    checker.expect("the arrow shows the turn's answer", |session| {
        Ok(text_of(
            &on_stage(session, MENU)?.unwrap_or_default(),
            &format!("{microscope} .claude-answer"),
        )
        .is_some_and(|answer| answer.starts_with("The Omnibook's sensor")))
    });
    type_text(&checker.session, "thanks")?;
    checker.session.gniri_msg(&["debug", "sync"])?;
    std::thread::sleep(std::time::Duration::from_millis(300));
    checker.session.screenshot(&shots.join("reply.png"))?;
    key(&checker.session, "Return")?;
    checker.expect(
        "Enter sends what is typed as the next prompt and closes the menu",
        |session| {
            Ok(sent(
                session,
                &format!("claude: Reply {{ session: \"{MICROSCOPE}\", text: \"thanks\" }}"),
            )? && closed(session)?)
        },
    );

    checker.session.gniri_msg(&["claude", "menu"])?;
    checker.expect("the session replied to now works", |session| {
        let list = listing(session)?;
        Ok(list.iter().position(|name| name == "Microscope camera")
            > list.iter().position(|name| name == "Working"))
    });
    checker.expect("and its window is no longer urgent", |session| {
        Ok(urgent_windows(session)? == ["✳ Board bring-up notes"]
            && sent(session, "niri: UnsetWindowUrgent")?)
    });
    let microscope = row(&checker.session, "Microscope camera")?;
    press(
        &mut pointer,
        &checker.session,
        "gniri-stage",
        &format!("{microscope} .claude-session-expand"),
    )?;
    type_text(&checker.session, "and the light")?;
    key_with(&checker.session, "ctrl", "Return")?;
    checker.expect(
        "Ctrl+Enter puts it in the prompt and goes to the terminal",
        |session| {
            Ok(sent(
                session,
                &format!("claude: Fill {{ session: \"{MICROSCOPE}\", text: \"and the light\" }}"),
            )? && sent(session, &format!("claude: Seen(\"{MICROSCOPE}\")"))?
                && closed(session)?)
        },
    );

    checker.session.gniri_msg(&["claude", "menu"])?;
    let arrows = row(&checker.session, "Quick search arrow keys")?;
    press(
        &mut pointer,
        &checker.session,
        "gniri-stage",
        &format!("{arrows} .claude-session-expand"),
    )?;
    checker.expect(
        "a session with no answer yet unfolds to the reply field alone",
        |session| {
            let menu = on_stage(session, MENU)?.unwrap_or_default();
            Ok(
                tree::select(&menu, &format!("{arrows} .claude-reply-entry")).is_ok()
                    && tree::select(&menu, &format!("{arrows} .claude-answer-scroll")).is_err(),
            )
        },
    );
    checker.session.gniri_msg(&["claude", "menu"])?;

    println!("claude: going to a session");
    checker.session.gniri_msg(&["claude", "menu"])?;
    checker.expect("the menu opens again", |session| {
        Ok(on_stage(session, MENU)?.is_some())
    });
    let arrows = row(&checker.session, "Quick search arrow keys")?;
    press(
        &mut pointer,
        &checker.session,
        "gniri-stage",
        &format!("{arrows} .claude-session-go"),
    )?;
    checker.expect(
        "a click on a session goes to it and closes the menu",
        |session| Ok(sent(session, &format!("claude: Seen(\"{ARROWS}\")"))? && closed(session)?),
    );

    println!("claude: the quick search");
    const SEARCH: &str = "gniri-quick-search";
    // The titles of the rows of the first section: Claude Code's.
    let titles = |session: &Session| -> Result<Vec<String>> {
        let Some(search) = surface(session, SEARCH)? else {
            return Ok(Vec::new());
        };
        let Ok(section) = tree::select(&search["tree"], ".quick-search-section") else {
            return Ok(Vec::new());
        };
        let mut found = Vec::new();
        tree::walk(section, &mut |node| {
            if tree::classes(node).contains(&"quick-search-title") {
                found.extend(texts(node));
            }
        });
        Ok(found)
    };
    let launched = |session: &Session, words: &[&str]| -> Result<bool> {
        Ok(commands(session)?.iter().any(|command| {
            command.starts_with("launch: ")
                && words
                    .iter()
                    .all(|word| command.contains(&format!("\"{word}\"")))
        }))
    };
    checker.session.gniri_msg(&["search"])?;
    checker
        .session
        .gniri_msg(&["debug", "quick-search", "tray"])?;
    checker.expect(
        "the quick search finds the sessions that run, then those that ran",
        |session| {
            Ok(titles(session)? == ["Fix the tray's submenu labels", "Tray icons blurry at 1.25"])
        },
    );
    press(
        &mut pointer,
        &checker.session,
        SEARCH,
        ".quick-search-row:1",
    )?;
    checker.expect(
        "one that ran is resumed in a terminal, in its folder",
        |session| {
            Ok(launched(
                session,
                &[
                    "/home/you/Code/gniri",
                    "claude",
                    "--resume",
                    "22222222-0000-0000-0000-000000000001",
                ],
            )? && surface(session, SEARCH)?.is_none())
        },
    );
    let prompt = "make the microscope overlay sharper";
    checker.session.gniri_msg(&["search"])?;
    checker
        .session
        .gniri_msg(&["debug", "quick-search", prompt])?;
    checker.expect(
        "a prompt is offered as a new session in the projects used last, the one it names first",
        |session| {
            Ok(titles(session)?
                == [
                    "New Session in microscope",
                    "New Session in gniri",
                    "New Session in bat-c02",
                ])
        },
    );
    press(
        &mut pointer,
        &checker.session,
        SEARCH,
        ".quick-search-row:0",
    )?;
    checker.expect("which starts Claude Code there on it", |session| {
        launched(
            session,
            &["/home/you/Code/Scratch/microscope", "claude", prompt],
        )
    });

    println!("claude: finished turns");
    const PEEK: &str = "gniri-claude-peek";
    let peeks = |session: &Session| -> Result<Vec<String>> {
        let mut titles = Vec::new();
        if let Some(surface) = surface(session, PEEK)? {
            tree::walk(&surface["tree"], &mut |node| {
                if tree::classes(node).contains(&"claude-card-title") {
                    titles.extend(texts(node));
                }
            });
        }
        Ok(titles)
    };
    const BILLS: &str = "11111111-0000-0000-0000-000000000005";
    checker
        .session
        .gniri_msg(&["debug", "claude-turn", BILLS])?;
    checker.expect(
        "a turn that finishes elsewhere pops up under the indicator",
        |session| Ok(peeks(session)? == ["Utility bills"]),
    );
    checker.session.gniri_msg(&[
        "debug",
        "claude-turn",
        ARROWS,
        "--answer",
        "Up and Down now move through the results, and Enter opens the one picked.",
    ])?;
    checker.expect(
        "another stacks on top of it, with the start of its answer",
        |session| {
            Ok(
                peeks(session)? == ["Quick search arrow keys", "Utility bills"]
                    && on_surface(session, PEEK, ".claude-peek-answer")?
                        .is_some_and(|answer| texts(&answer).concat().starts_with("Up and Down")),
            )
        },
    );
    checker.session.gniri_msg(&["debug", "sync"])?;
    checker.session.screenshot(&shots.join("peeks.png"))?;
    press(&mut pointer, &checker.session, PEEK, ".claude-peek-answer")?;
    checker.expect(
        "its answer opens the menu with its session unfolded, and the turns go",
        |session| {
            let Some(menu) = on_stage(session, MENU)? else {
                return Ok(false);
            };
            let arrows = row(session, "Quick search arrow keys")?;
            let unfolded = tree::select(&menu, &format!("{arrows} .claude-session-row"))
                .is_ok_and(|line| tree::classes(line).contains(&"open"));
            Ok(unfolded && surface(session, PEEK)?.is_none())
        },
    );
    key(&checker.session, "Escape")?;

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    drop(pointer);
    session.quit()?;

    println!("claude: clicking the workspace dots");
    let scene = Scene::load("claude-screens")?;
    let fixture = scene.write_fixture("check-claude-screens", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-claude-screens".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
    })?;
    let mut pointer =
        crate::pointer::Pointer::connect(&session.wayland_socket(), (width as u32, height as u32))?;
    let mut checker = Checker {
        session,
        passed,
        failed,
    };
    // The arrows, with what each points at.
    let arrows = |session: &Session| -> Result<Vec<Vec<String>>> {
        let mut found = Vec::new();
        tree::walk(&panel(session)?, &mut |node| {
            let classes = tree::classes(node);
            if classes.contains(&"claude-arrow") {
                found.push(
                    [
                        "left",
                        "right",
                        "up",
                        "down",
                        "claude-waiting",
                        "claude-finished",
                    ]
                    .into_iter()
                    .filter(|class| classes.contains(class))
                    .map(str::to_owned)
                    .collect(),
                );
            }
        });
        Ok(found)
    };
    // Where the first dot and the indicator are.
    let places = |session: &Session| -> Result<[f64; 2]> {
        let panel = panel(session)?;
        let x = |selector| -> Result<f64> {
            Ok(tree::rect(tree::select(&panel, selector)?, "box")?[0])
        };
        Ok([x(".workspace-dot:0")?, x(INDICATOR)?])
    };
    // How far an arrow is from the end of the button it is at.
    let padding = |session: &Session, way: &str| -> Result<f64> {
        let panel = panel(session)?;
        let rect = |selector: &str| tree::rect(tree::select(&panel, selector)?, "box");
        let [start, _, width, _] = rect("#panelActivities")?;
        let [x, _, icon, _] = rect(&format!(".claude-arrow.{way}"))?;
        // The arrow is the middle 6 of its icon's 16 pixels.
        let inset = (icon - 6.0) / 2.0;
        Ok(match way {
            "left" => x + inset - start,
            _ => start + width - (x + icon - inset),
        })
    };
    /// `$claude_card_room`
    const ROOM: f64 = 12.0;
    let peek_under_indicator = |session: &Session| -> Result<bool> {
        let Some(peek) = surface(session, PEEK)? else {
            return Ok(false);
        };
        let left = peek["margins"][0].as_f64().unwrap_or(0.0) + ROOM;
        Ok((left - places(session)?[1]).abs() <= 1.0)
    };
    let active = |session: &Session| -> Result<Option<usize>> {
        let mut dots = Vec::new();
        tree::walk(&panel(session)?, &mut |node| {
            let classes = tree::classes(node);
            if classes.contains(&"workspace-dot") {
                dots.push(classes.contains(&"active"));
            }
        });
        Ok(dots.iter().position(|active| *active))
    };
    let focused = |session: &Session| -> Result<Option<String>> {
        let Response::FocusedWindow(window) = session.request(Request::FocusedWindow)? else {
            bail!("niri did not say which window has the focus");
        };
        Ok(window.and_then(|window| window.title))
    };
    let click =
        |pointer: &mut crate::pointer::Pointer, session: &Session, selector: &str| -> Result<()> {
            session.gniri_msg(&["debug", "sync"])?;
            let bar = panel(session)?;
            let [x, y, width, height] = tree::rect(tree::select(&bar, selector)?, "box")?;
            let at = (x + width / 2.0, y + height / 2.0);
            pointer.move_to((at.0 + 1.0, at.1))?;
            pointer.move_to(at)?;
            std::thread::sleep(std::time::Duration::from_millis(100));
            pointer.click(at)
        };
    scene.play(&checker.session)?;
    let before = places(&checker.session)?;
    checker.expect(
        "an arrow points at the screen where a session waits",
        |session| Ok(arrows(session)? == [["left", "claude-waiting"]]),
    );
    checker.expect("with the button's padding beside it", |session| {
        Ok((padding(session, "left")? - 12.0).abs() <= 0.5)
    });
    checker.expect("the indicator leaves it to the arrow", |session| {
        let indicator = indicator(session)?;
        let classes = tree::classes(&indicator);
        Ok(!classes.contains(&"claude-waiting") && !classes.contains(&"claude-finished"))
    });
    // Finished turns pop up once no card shows.
    press(&mut pointer, &checker.session, CARD, ".claude-card-close")?;
    checker.expect("the other session's card is next", |session| {
        Ok(question(session)?.as_deref() == Some("Allow Bash?"))
    });
    press(&mut pointer, &checker.session, CARD, ".claude-card-close")?;
    checker.expect("and then none", |session| Ok(card(session)?.is_none()));
    const BILLS_TURN: &[&str] = &["debug", "claude-turn", BILLS];
    checker.session.gniri_msg(BILLS_TURN)?;
    checker.expect("and one where a session finished a turn", |session| {
        Ok(arrows(session)? == [["left", "claude-waiting"], ["right", "claude-finished"]])
    });
    checker.expect(
        "the indicator moves over for an arrow after the dots, which stay",
        |session| {
            let [dot, indicator] = places(session)?;
            Ok(dot == before[0]
                && indicator == before[1] + 10.0
                && (padding(session, "right")? - 12.0).abs() <= 0.5)
        },
    );
    checker.expect(
        "the finished turn pops up where it moves to",
        peek_under_indicator,
    );
    checker.session.gniri_msg(&["debug", "sync"])?;
    checker.session.screenshot(&shots.join("arrows.png"))?;
    for (selector, of) in [
        (".claude-arrow.left", "an arrow"),
        (".workspace-dot:1", "a marked dot"),
        (".workspace-dot:2", "a plain dot"),
    ] {
        let rect = |session: &Session| tree::rect(tree::select(&panel(session)?, selector)?, "box");
        let [x, y, width, height] = rect(&checker.session)?;
        let at = (x + width / 2.0, y + height / 2.0);
        pointer.move_to((at.0 + 1.0, at.1))?;
        pointer.move_to(at)?;
        checker.expect(&format!("the pointer highlights {of} alone"), |session| {
            let bar = panel(session)?;
            let mut hovered = 0;
            tree::walk(&bar, &mut |node| {
                hovered += usize::from(tree::classes(node).contains(&"hovered"));
            });
            let marked = tree::classes(tree::select(&bar, selector)?).contains(&"hovered");
            // A dot grows in its place; an arrow's icon does, not its box.
            let grown = rect(session)?[2] > width || of == "an arrow";
            Ok(hovered == 1 && marked && grown)
        });
        let way = of.rsplit(' ').next().unwrap_or_default();
        let name = format!(
            "hover-{}{way}.png",
            if of.contains("marked") { "marked-" } else { "" }
        );
        checker.session.gniri_msg(&["debug", "sync"])?;
        checker.session.screenshot(&shots.join(name))?;
    }
    checker.expect("and moves nothing over for it", |session| {
        let [dot, indicator] = places(session)?;
        Ok(dot == before[0] && indicator == before[1] + 10.0)
    });
    click(&mut pointer, &checker.session, ".claude-arrow.right")?;
    checker.expect("a click on an arrow goes to its session", |session| {
        Ok(sent(session, &format!("claude: Seen(\"{BILLS}\")"))?
            && sent(session, "niri: FocusWindow(1000003)")?)
    });
    checker.expect("whose arrow goes, and the indicator moves back", |session| {
        Ok(arrows(session)? == [["left", "claude-waiting"]] && places(session)? == before)
    });
    click(&mut pointer, &checker.session, ".workspace-dot:1")?;
    checker.expect(
        "a click on a marked dot goes to its session's terminal",
        |session| {
            Ok(active(session)? == Some(1)
                && focused(session)?.as_deref() == Some("✳ Microscope camera"))
        },
    );
    click(&mut pointer, &checker.session, ".workspace-dot:0")?;
    checker.expect("also to one that waits", |session| {
        Ok(active(session)? == Some(0)
            && focused(session)?.as_deref() == Some("✳ Board bring-up notes"))
    });
    checker.expect("whose window is then not urgent", |session| {
        Ok(urgent_windows(session)?.is_empty())
    });
    click(&mut pointer, &checker.session, ".workspace-dot:1")?;
    checker.expect("a click on a plain dot goes to its workspace", |session| {
        Ok(active(session)? == Some(1))
    });
    checker.expect(
        "the window of a session left waiting is urgent again",
        |session| Ok(urgent_windows(session)? == ["✳ Board bring-up notes"]),
    );
    let overview_open = |session: &Session| -> Result<bool> {
        let Response::OverviewState(overview) = session.request(Request::OverviewState)? else {
            bail!("niri did not say whether its overview is open");
        };
        Ok(overview.is_open)
    };
    click(&mut pointer, &checker.session, ".workspace-dot:1")?;
    checker.expect(
        "a click on the active workspace's dot opens the overview",
        overview_open,
    );

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    drop(pointer);
    session.quit()?;

    println!("claude: driving the desktop");
    const PILL: &str = ".computer-use-indicator";
    let fixture = Scene::load("claude-desktop")?.write_fixture("check-claude-desktop", None)?;
    let session = Session::start(&SessionOptions {
        name: "check-claude-desktop".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: scene::gniri_args(Some(&fixture), Some(WALLPAPER)),
    })?;
    let mut pointer =
        crate::pointer::Pointer::connect(&session.wayland_socket(), (width as u32, height as u32))?;
    let mut checker = Checker {
        session,
        passed,
        failed,
    };
    checker.expect("a pill says what Claude does on the desktop", |session| {
        Ok(on_surface(session, "gniri-panel", PILL)?
            .is_some_and(|pill| texts(&pill) == ["type text"]))
    });
    press(&mut pointer, &checker.session, "gniri-panel", PILL)?;
    checker.expect(
        "it opens the Claude menu under it, naming the session that drives",
        |session| {
            let Some(menu) = on_stage(session, MENU)? else {
                return Ok(false);
            };
            let [x, ..] = tree::rect(&menu, "box")?;
            let desktop = tree::select(&menu, ".claude-desktop")?;
            Ok(x > f64::from(width) / 2.0
                && texts(desktop).contains(&"Quick search arrow keys".to_owned())
                && on_surface(session, "gniri-panel", PILL)?
                    .is_some_and(|pill| has_state(&pill, "checked"))
                && !has_state(&indicator(session)?, "checked"))
        },
    );
    press(
        &mut pointer,
        &checker.session,
        "gniri-stage",
        ".claude-desktop-stop",
    )?;
    checker.expect("which takes the desktop back", |session| {
        Ok(
            launched(session, &["niri-computer-use", "stop"])?
                && on_stage(session, MENU)?.is_none(),
        )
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

/// Whether a command starting with `prefix` has been sent.
/// The titles of the windows niri has as urgent.
fn urgent_windows(session: &Session) -> Result<Vec<String>> {
    let Response::Windows(windows) = session.request(Request::Windows)? else {
        bail!("niri did not list its windows");
    };
    Ok(windows
        .into_iter()
        .filter(|window| window.is_urgent)
        .filter_map(|window| window.title)
        .collect())
}
