// SPDX-License-Identifier: GPL-3.0-or-later

//! The config file: read at the start, and again whenever it changes.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

use adw::prelude::*;
use gniri_config::Config;
use gtk::gio;

use crate::Cli;
use crate::services::Services;
use crate::timer::Timer;

/// The config file this process reads: `--config`, else the user's.
fn path(cli: &Cli) -> Option<PathBuf> {
    cli.config.clone().or_else(gniri_config::default_path)
}

pub fn load(cli: &Cli) -> Config {
    let Some(path) = path(cli) else {
        return Config::default();
    };
    Config::load(&path).unwrap_or_else(|error| {
        eprintln!("gniri: {error}");
        eprintln!("gniri: using the default configuration");
        Config::default()
    })
}

/// How long the config file has to stay as it is before it is read again:
/// an editor may write it in several steps.
const SETTLE: Duration = Duration::from_millis(150);

/// Reads the config file again whenever it changes, and takes its
/// settings into use while the shell runs.
///
/// A file with a mistake in it changes nothing: the settings stay as they
/// were, and a notification says what is wrong.
pub struct Watch {
    app: adw::Application,
    services: Rc<Services>,
    path: PathBuf,
    settle: Timer,
    _monitor: Option<gio::FileMonitor>,
    /// A config file kept elsewhere and linked into place (by a dotfile
    /// manager, say) changes where the link points to, not where it is.
    target: RefCell<Option<(PathBuf, gio::FileMonitor)>>,
}

impl Watch {
    pub fn start(app: &adw::Application, cli: &Cli, services: &Rc<Services>) -> Option<Rc<Self>> {
        let path = path(cli)?;
        let watch = Rc::new_cyclic(|watch| Self {
            app: app.clone(),
            services: Rc::clone(services),
            _monitor: Self::monitor(watch, &path),
            path,
            settle: Timer::default(),
            target: RefCell::new(None),
        });
        watch.follow_link();
        Some(watch)
    }

    fn monitor(watch: &Weak<Self>, file: &Path) -> Option<gio::FileMonitor> {
        // A file that is replaced, or only created later, is still this
        // file.
        let monitor = gio::File::for_path(file)
            .monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
            .inspect_err(|error| eprintln!("gniri: cannot watch {}: {error}", file.display()))
            .ok()?;
        let watch = Weak::clone(watch);
        monitor.connect_changed(move |_, _, _, _| {
            if let Some(watch) = watch.upgrade() {
                watch.changed();
            }
        });
        Some(monitor)
    }

    /// Watches what the link points to, which may be another file by now.
    fn follow_link(self: &Rc<Self>) {
        let target = std::fs::canonicalize(&self.path)
            .ok()
            .filter(|target| *target != self.path);
        let watched = self.target.borrow().as_ref().map(|(path, _)| path.clone());
        if target == watched {
            return;
        }
        let monitor = target.and_then(|target| {
            let monitor = Self::monitor(&Rc::downgrade(self), &target)?;
            Some((target, monitor))
        });
        self.target.replace(monitor);
    }

    /// Every change puts the reading off, so that it happens once, after
    /// the last.
    fn changed(self: &Rc<Self>) {
        let watch = Rc::downgrade(self);
        self.settle.set(SETTLE, move || {
            if let Some(watch) = watch.upgrade() {
                watch.follow_link();
                reload(&watch.app, &watch.services, &watch.path);
            }
        });
    }
}

/// A config error on one line, for a notification: where it is and what it
/// is, without the excerpt of the file a parse error comes with.
fn error_summary(error: &str) -> String {
    let mut lines = error.lines().map(str::trim).filter(|line| !line.is_empty());
    let first = lines.next().unwrap_or_default();
    match lines.next_back() {
        Some(last) => format!("{first}: {last}"),
        None => first.to_owned(),
    }
}

/// The id of the notification about a mistake in the config file: a later
/// one replaces it, and a file that is right again takes it away.
const NOTIFICATION: &str = "config-error";

fn reload(app: &adw::Application, services: &Rc<Services>, path: &Path) {
    match Config::load(path) {
        Ok(config) => {
            if !services.sandboxed {
                app.withdraw_notification(NOTIFICATION);
            }
            if services.config.with(|current| *current != config) {
                eprintln!("gniri: {} changed; settings reloaded", path.display());
                services.reload(config);
            }
        }
        Err(error) => {
            eprintln!("gniri: {error}");
            eprintln!("gniri: keeping the settings as they were");
            // A scene has no notification server, and nothing of a scene's
            // goes to the session's.
            if services.sandboxed {
                return;
            }
            let notification = gio::Notification::new("gniri’s settings were not changed");
            notification.set_body(Some(&error_summary(&error.to_string())));
            notification.set_icon(&gio::ThemedIcon::new("dialog-warning-symbolic"));
            app.send_notification(Some(NOTIFICATION), &notification);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_config_error_fits_a_notification() {
        let parse = "/home/someone/.config/gniri/config.toml: TOML parse error at line 2, column 1\n  |\n2 | format24 = true\n  | ^^^^^^^^\nunknown field `format24`, expected one of `format`, `show_date`\n";
        assert_eq!(
            error_summary(parse),
            "/home/someone/.config/gniri/config.toml: TOML parse error at line 2, column 1: \
             unknown field `format24`, expected one of `format`, `show_date`"
        );
        let invalid = "config.toml: night_light.temperature: 9000 is not between 1700 and 4700";
        assert_eq!(error_summary(invalid), invalid);
        assert_eq!(error_summary(""), "");
    }
}
