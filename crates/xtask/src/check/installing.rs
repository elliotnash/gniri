// SPDX-License-Identifier: GPL-3.0-or-later

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use niri_ipc::Action;

use super::{Checker, on_surface, surface, texts};
use crate::session::{self, Session, SessionOptions};
use crate::tree;

/// Applications installed, changed and removed while the quick search is
/// open and the overview has not been.
pub(super) fn installing() -> Result<(usize, usize)> {
    const SEARCH: &str = "gniri-quick-search";
    const OVERVIEW: &str = "gniri-overview";
    const ICON: &str = "gniri-check-quokka";

    println!("installing");
    let config = session::visual_dir()?.join("logs/check-installing.toml");
    fs::write(
        &config,
        r#"
        [idle]
        blank_after = 0
        [lock]
        automatic = false
        on_suspend = false
        [search]
        providers = false
        [dash]
        favorites = ["quokka-one"]
        "#,
    )?;
    let session = Session::start(&SessionOptions {
        name: "check-installing".to_owned(),
        niri_config: None,
        renderer: "vulkan".to_owned(),
        gniri_args: vec!["--config".to_owned(), config.display().to_string()],
    })?;
    let data = session.data_dir();
    let mut checker = Checker {
        session,
        passed: 0,
        failed: 0,
    };
    // Written beside it and moved into place, as a package manager does.
    let put = |path: &Path, contents: &str| -> Result<()> {
        fs::create_dir_all(path.parent().context("a file is in a directory")?)?;
        let partial = path.with_extension("partial");
        fs::write(&partial, contents)?;
        fs::rename(&partial, path).context("putting a file into place")
    };
    let entry = |id: &str| data.join(format!("applications/{id}.desktop"));
    let install = |id: &str, name: &str| {
        put(
            &entry(id),
            &format!("[Desktop Entry]\nType=Application\nName={name}\nExec=true\nIcon={ICON}\n"),
        )
    };
    let finds = |session: &Session, name: &str| -> Result<bool> {
        Ok(on_surface(session, SEARCH, ".quick-search-results")?
            .is_some_and(|results| texts(&results).iter().any(|text| text == name)))
    };

    checker.session.gniri_msg(&["search"])?;
    checker
        .session
        .gniri_msg(&["debug", "quick-search", "quokka"])?;
    checker.expect(
        "an application is not found before it is there",
        |session| Ok(surface(session, SEARCH)?.is_some() && !finds(session, "Quokka One")?),
    );
    install("quokka-one", "Quokka One")?;
    checker.expect("installed, it shows up in the open search", |session| {
        finds(session, "Quokka One")
    });
    install("quokka-two", "Quokka Two")?;
    checker.expect("so does the next", |session| finds(session, "Quokka Two"));
    install("quokka-two", "Quokka Three")?;
    checker.expect("a changed entry shows as it is now", |session| {
        Ok(finds(session, "Quokka Three")? && !finds(session, "Quokka Two")?)
    });
    fs::remove_file(entry("quokka-two"))?;
    checker.expect("and a removed one goes", |session| {
        Ok(finds(session, "Quokka One")? && !finds(session, "Quokka Three")?)
    });

    let dash_icon = |session: &Session| -> Result<Option<String>> {
        let Some(dash) = on_surface(session, OVERVIEW, "#dash")? else {
            return Ok(None);
        };
        let mut icon = None;
        tree::walk(&dash, &mut |node| {
            if node["name"] == "Quokka One" {
                tree::walk(node, &mut |node| {
                    icon = icon
                        .take()
                        .or_else(|| node["icon"].as_str().map(str::to_owned));
                });
            }
        });
        Ok(icon)
    };
    checker.session.action(Action::OpenOverview {})?;
    checker.expect(
        "a favorite is in the dash, with the icon of those without one",
        |session| Ok(dash_icon(session)?.as_deref() == Some("application-x-executable")),
    );
    put(
        &data.join(format!("icons/hicolor/scalable/apps/{ICON}.svg")),
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect width="64" height="64" fill="#f0f"/></svg>"##,
    )?;
    // What `update-desktop-database` writes at the end of an installation.
    put(&data.join("applications/mimeinfo.cache"), "[MIME Cache]\n")?;
    checker.expect("and with its own once that is installed", |session| {
        Ok(dash_icon(session)?.as_deref() == Some(ICON))
    });

    let Checker {
        session,
        passed,
        failed,
    } = checker;
    session.quit()?;
    Ok((passed, failed))
}
