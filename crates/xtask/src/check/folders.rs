// SPDX-License-Identifier: GPL-3.0-or-later

use std::time::Duration;

use anyhow::{Result, anyhow};
use niri_ipc::Action;

use super::{
    Checker, Tally, commands, key, on_surface, overview_spot, surface, surface_origin, tile_names,
    type_text,
};
use crate::session::{self, Session};
use crate::tree;

/// App folders, and dragging icons in the overview.
pub(super) fn folders_and_dragging(tally: &mut Tally) -> Result<()> {
    const GRID: &str = ".app-display";
    const DIALOG: &str = ".app-folder-dialog";
    const DASH: &str = "#dash";
    /// Long enough for the icons to make room, or another to show a folder
    /// would be made, before letting go.
    const REST: Duration = Duration::from_millis(800);

    let mut checker = Checker::with_scene(tally, "app-grid-folders")?;
    let (width, height) = checker.session.output_size()?;
    let grid = |session: &Session| tile_names(session, GRID);
    let dialog = |session: &Session| tile_names(session, DIALOG);
    let dash = |session: &Session| tile_names(session, DASH);
    let arranged = |session: &Session| -> Result<usize> {
        Ok(commands(session)?
            .iter()
            .filter(|command| command.starts_with("apps: Arrange"))
            .count())
    };
    checker.session.action(Action::OpenOverview {})?;
    checker.session.gniri_msg(&["debug", "show-apps"])?;
    println!("folders");
    checker.expect("folders are in the grid where they were put", |session| {
        Ok(grid(session)?.starts_with(&[
            "Maps".to_owned(),
            "Utilities".to_owned(),
            "Boxes".to_owned(),
            "Office".to_owned(),
        ]))
    });
    checker.expect("and what is in them is not beside them", |session| {
        Ok(!grid(session)?
            .iter()
            .any(|name| name == "Fonts" || name == "Writer"))
    });
    checker.session.gniri_msg(&["debug", "sync"])?;
    let spot = overview_spot(&checker.session, GRID, "Utilities")?;
    checker.session.pointer()?.click(spot)?;
    checker.expect("a click on a folder opens it", |session| {
        Ok(dialog(session)?
            == [
                "Document Viewer",
                "Fonts",
                "Image Viewer",
                "Passwords",
                "Zip Archives",
            ])
    });
    checker.expect("under its name, in the user's language", |session| {
        Ok(on_surface(session, "gniri-overview", ".folder-name-label")?
            .and_then(|label| label["text"].as_str().map(str::to_owned))
            .is_some_and(|name| !name.is_empty()))
    });
    checker
        .session
        .pointer()?
        .click((20.0, f64::from(height) / 2.0))?;
    checker.expect("a click beside it closes it", |session| {
        Ok(dialog(session)?.is_empty())
    });

    println!("dragging in the grid");
    checker.session.gniri_msg(&["debug", "sync"])?;
    let (camera, characters) = (
        overview_spot(&checker.session, GRID, "Camera")?,
        overview_spot(&checker.session, GRID, "Characters")?,
    );
    // Held over the other one a moment: it shows the folder it would
    // make. The picture is for looking at
    // (target/visual/drag-folder-preview.png).
    checker.session.pointer()?.move_to(camera)?;
    checker.session.pointer()?.press()?;
    std::thread::sleep(Duration::from_millis(50));
    checker.session.pointer()?.glide_to(characters)?;
    std::thread::sleep(REST);
    checker.expect("held over another, that one shows the folder", |session| {
        Ok(on_surface(session, "gniri-overview", ".overview-tile.drop")?.is_some())
    });
    checker
        .session
        .screenshot(&session::visual_dir()?.join("drag-folder-preview.png"))?;
    checker.session.pointer()?.release()?;
    checker.expect(
        "an application dropped on another makes a folder of the two",
        |session| {
            let grid = grid(session)?;
            Ok(grid.get(4).is_some_and(|name| name == "Unnamed Folder")
                && !grid
                    .iter()
                    .any(|name| name == "Camera" || name == "Characters"))
        },
    );
    checker.expect("and the arrangement is the shell's to keep", |session| {
        Ok(arranged(session)? == 1)
    });

    checker.session.gniri_msg(&["debug", "sync"])?;
    let maps = overview_spot(&checker.session, GRID, "Maps")?;
    let boxes = overview_spot(&checker.session, GRID, "Boxes")?;
    // Beside Boxes, towards the icon after it: the place after it.
    let tile = 145.0_f64.min(f64::from(width) / 10.0);
    checker.session.pointer()?.move_to(maps)?;
    checker.session.pointer()?.press()?;
    std::thread::sleep(Duration::from_millis(50));
    checker
        .session
        .pointer()?
        .glide_to((boxes.0 + tile * 0.45, boxes.1))?;
    std::thread::sleep(REST);
    // Room made where it would go (target/visual/drag-room.png).
    checker
        .session
        .screenshot(&session::visual_dir()?.join("drag-room.png"))?;
    checker.session.pointer()?.release()?;
    checker.expect("one dropped beside another goes there", |session| {
        Ok(grid(session)?.starts_with(&[
            "Utilities".to_owned(),
            "Boxes".to_owned(),
            "Maps".to_owned(),
        ]))
    });

    checker.session.gniri_msg(&["debug", "sync"])?;
    let clocks = overview_spot(&checker.session, GRID, "Clocks")?;
    let office = overview_spot(&checker.session, GRID, "Office")?;
    checker.session.pointer()?.drag(clocks, office, REST)?;
    checker.expect("one dropped on a folder goes into it", |session| {
        Ok(!grid(session)?.iter().any(|name| name == "Clocks"))
    });
    checker
        .session
        .gniri_msg(&["debug", "open-folder", "folder-1"])?;
    checker.expect("last, after what was there", |session| {
        Ok(dialog(session)? == ["Writer", "Spreadsheets", "Presentations", "Clocks"])
    });

    println!("a folder's dialog");
    checker.session.gniri_msg(&["debug", "sync"])?;
    let spreadsheets = overview_spot(&checker.session, DIALOG, "Spreadsheets")?;
    let writer = overview_spot(&checker.session, DIALOG, "Writer")?;
    checker
        .session
        .pointer()?
        .drag(spreadsheets, (writer.0 - tile * 0.45, writer.1), REST)?;
    checker.expect("its applications are put in another order", |session| {
        Ok(dialog(session)? == ["Spreadsheets", "Writer", "Presentations", "Clocks"])
    });
    checker.session.gniri_msg(&["debug", "sync"])?;
    let presentations = overview_spot(&checker.session, DIALOG, "Presentations")?;
    // Out of the dialog, long enough for it to close, and into the grid.
    checker.session.pointer()?.move_to(presentations)?;
    checker.session.pointer()?.press()?;
    std::thread::sleep(Duration::from_millis(50));
    checker
        .session
        .pointer()?
        .glide_to((30.0, f64::from(height) / 2.0))?;
    std::thread::sleep(Duration::from_millis(900));
    checker.expect("dragged out of it, it closes", |session| {
        Ok(dialog(session)?.is_empty())
    });
    checker.session.pointer()?.release()?;
    checker.expect("and the application is in the grid again", |session| {
        Ok(grid(session)?.iter().any(|name| name == "Presentations"))
    });

    checker
        .session
        .gniri_msg(&["debug", "open-folder", "folder-1"])?;
    checker.session.gniri_msg(&["debug", "sync"])?;
    let edit = {
        let found = surface(&checker.session, "gniri-overview")?
            .ok_or_else(|| anyhow!("the overview is not mapped"))?;
        let (left, top) = surface_origin(&checker.session, &found)?;
        let [x, y, w, h] = tree::rect(
            tree::select(&found["tree"], ".folder-name-container .icon-button")?,
            "box",
        )?;
        (left + x + w / 2.0, top + y + h / 2.0)
    };
    checker.session.pointer()?.click(edit)?;
    checker.expect("its name can be changed", |session| {
        Ok(on_surface(session, "gniri-overview", ".folder-name-entry")?.is_some())
    });
    type_text(&checker.session, "Work")?;
    key(&checker.session, "Return")?;
    checker.expect("and the new name is the folder's", |session| {
        Ok(on_surface(session, "gniri-overview", ".folder-name-label")?
            .is_some_and(|label| label["text"] == "Work"))
    });
    key(&checker.session, "Escape")?;
    checker.expect("in the grid too", |session| {
        Ok(dialog(session)?.is_empty() && grid(session)?.iter().any(|name| name == "Work"))
    });
    println!("the dash");
    checker.session.gniri_msg(&["debug", "sync"])?;
    let favorites = dash(&checker.session)?.len();
    let help = overview_spot(&checker.session, GRID, "Help")?;
    let first = overview_spot(&checker.session, DASH, "Zen Browser")?;
    checker
        .session
        .pointer()?
        .drag(help, (first.0 + 10.0, first.1), REST)?;
    checker.expect(
        "an application dragged to the dash is pinned there",
        |session| {
            let dash = dash(session)?;
            Ok(dash.len() == favorites + 1 && dash.get(1).is_some_and(|name| name == "Help"))
        },
    );
    checker.expect("and is no longer in the grid", |session| {
        Ok(!grid(session)?.iter().any(|name| name == "Help"))
    });
    checker.session.gniri_msg(&["debug", "sync"])?;
    let pinned = overview_spot(&checker.session, DASH, "Help")?;
    let show_apps = {
        let found = surface(&checker.session, "gniri-overview")?
            .ok_or_else(|| anyhow!("the overview is not mapped"))?;
        let (left, top) = surface_origin(&checker.session, &found)?;
        let [x, y, w, h] = tree::rect(tree::select(&found["tree"], ".show-apps")?, "box")?;
        (left + x + w / 2.0, top + y + h / 2.0)
    };
    checker.session.pointer()?.drag(pinned, show_apps, REST)?;
    checker.expect("dropped on the apps button, it is unpinned", |session| {
        Ok(dash(session)?.len() == favorites && grid(session)?.iter().any(|name| name == "Help"))
    });

    println!("a drag let go of nowhere");
    checker.session.gniri_msg(&["debug", "sync"])?;
    let before = arranged(&checker.session)?;
    let order = grid(&checker.session)?;
    let boxes = overview_spot(&checker.session, GRID, "Boxes")?;
    // The search entry takes nothing.
    checker
        .session
        .pointer()?
        .drag(boxes, (f64::from(width) / 2.0, 70.0), REST)?;
    checker.expect("changes nothing", |session| {
        Ok(arranged(session)? == before && grid(session)? == order)
    });

    checker.session.quit()
}
