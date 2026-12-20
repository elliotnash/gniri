// SPDX-License-Identifier: GPL-3.0-or-later

//! Starting programs.

use std::path::Path;

use gniri_core::files::on_path;
use gniri_services::desktop_entry::DesktopEntry;
use gniri_services::{app_actions, apps, mpris};
use gtk::glib;

use super::Services;

impl Services {
    /// The settings application, if it is configured and installed. A scene
    /// starts none, so it need not be installed.
    fn settings_program(&self) -> Option<String> {
        let program = self.config.with(|config| config.commands.settings.clone());
        (!program.is_empty() && (self.sandboxed || on_path(&program))).then_some(program)
    }

    /// Whether there is a settings application to open.
    pub fn has_settings(&self) -> bool {
        self.settings_program().is_some()
    }

    /// Closes any open menu and opens `panel` of the settings application
    /// (its main window for an empty `panel`).
    pub fn open_settings(&self, panel: &str) {
        self.menus.update(|menus| menus.close());
        let Some(program) = self.settings_program() else {
            return;
        };
        let mut command = vec![program.as_str()];
        if !panel.is_empty() {
            command.push(panel);
        }
        self.launch(&command);
    }

    /// Starts a program, detached. Under a fixture it is only logged.
    ///
    /// niri starts it where there is one, as it starts the programs its
    /// key bindings name: the program is then no child of gniri's, and
    /// under systemd it gets a scope of its own instead of living in
    /// gniri's unit.
    pub fn launch(&self, command: &[&str]) {
        self.commands.push("launch", &command);
        let Some((program, arguments)) = command.split_first() else {
            return;
        };
        if self.sandboxed {
            return;
        }
        if let Some(client) = &self.niri_client {
            let command = command.iter().map(|&word| word.to_owned()).collect();
            match client.spawn(command) {
                Ok(()) => return,
                Err(error) => eprintln!("gniri: niri cannot start {program}: {error}"),
            }
        }
        // Not by GIO, whose children would keep the SIGPIPE that Rust ignores.
        match std::process::Command::new(program).args(arguments).spawn() {
            Ok(child) => {
                // So that it does not stay behind as a zombie.
                let pid = glib::Pid(child.id().cast_signed());
                glib::child_watch_add(pid, |_, _| ());
            }
            Err(error) => eprintln!("gniri: cannot start {program}: {error}"),
        }
    }

    /// Starts an installed application by its desktop entry. Returns false
    /// if there is no such entry or it has no command.
    pub fn launch_app(&self, id: &str) -> bool {
        // Under a fixture nothing is started, so nothing need be installed.
        if self.sandboxed {
            self.commands.push("launch-app", &id);
            return true;
        }
        // The list has what the overview shows; an entry that is not for
        // menus (`NoDisplay`) is read from its file.
        let listed = self
            .apps
            .state
            .with(|apps| apps.app(id).map(|app| (app.command(), app.terminal)));
        let (command, terminal) = match listed {
            Some(found) => found,
            None => match DesktopEntry::find(id) {
                Some(entry) => (entry.command(), entry.terminal),
                None => return false,
            },
        };
        let Some(command) = command else {
            return false;
        };
        self.launch_command(id, command, terminal)
    }

    /// Starts an application's command, in a terminal if it wants one.
    /// False if it does and none is installed.
    fn launch_command(&self, id: &str, mut command: Vec<String>, terminal: bool) -> bool {
        if terminal {
            let Some(mut terminal) = apps::terminal_prefix(on_path) else {
                eprintln!("gniri: {id} wants a terminal and none is installed");
                return false;
            };
            terminal.append(&mut command);
            command = terminal;
        }
        let command: Vec<&str> = command.iter().map(String::as_str).collect();
        self.launch(&command);
        true
    }

    /// Opens a new terminal window in `folder` that runs `command`, in the
    /// terminal `[claude] terminal` names. False if there is none.
    pub fn run_in_terminal(&self, folder: &Path, command: &[&str]) -> bool {
        let terminal = self.config.with(|config| config.claude.terminal.clone());
        let terminal = match terminal.is_empty() {
            true => apps::terminal_prefix(on_path),
            false => Some(terminal),
        };
        let Some(terminal) = terminal else {
            eprintln!("gniri: no terminal is installed");
            return false;
        };
        let folder = folder.to_string_lossy();
        // niri starts programs in its own folder.
        let mut words = vec!["env", "-C", &folder];
        words.extend(terminal.iter().map(String::as_str));
        words.extend(command);
        self.launch(&words);
        true
    }

    /// Brings a media player's window up. Its own `Raise` may be refused the
    /// focus; starting the application again is what brings its window up.
    pub fn raise_player(&self, player: &mpris::Player) {
        let started = player
            .app
            .as_deref()
            .is_some_and(|app| self.launch_app(app));
        if !started && player.can_raise {
            self.mpris
                .send(mpris::Command::Raise(player.bus_name.clone()));
        }
    }

    /// Starts an installed application for one of its desktop entry's
    /// `Actions` (`shell_app_launch_action`). Returns false if the entry
    /// has no such action, or no way to run it.
    ///
    /// The action's own command is run where it has one, as the
    /// application's is; an entry that leaves it to the session bus
    /// (`DBusActivatable`) is asked there.
    pub fn launch_app_action(&self, id: &str, action: &str) -> bool {
        if self.sandboxed {
            self.commands
                .push("launch-app-action", &format_args!("{id} {action}"));
            return true;
        }
        let Some(app) = self.apps.state.with(|apps| apps.app(id).cloned()) else {
            return false;
        };
        let Some(found) = app.actions.iter().find(|other| other.id == action) else {
            return false;
        };
        match found.command(&app.name) {
            Some(command) => self.launch_command(id, command, app.terminal),
            None if app.dbus_activatable => {
                self.app_actions
                    .send(app_actions::Command::ActivateDesktopAction {
                        app: app.id.clone(),
                        action: action.to_owned(),
                    });
                true
            }
            None => false,
        }
    }

    /// Whether GNOME Software is there to show an application's details
    /// (`AppMenu._updateDetailsVisibility`).
    pub fn has_software(&self) -> bool {
        const SOFTWARE: &str = "org.gnome.Software";
        self.apps.state.with(|apps| apps.app(SOFTWARE).is_some())
            // Installed, though not for menus. A scene has what it lists.
            || (!self.sandboxed && DesktopEntry::find(SOFTWARE).is_some())
    }

    /// Whether an application with this desktop entry is installed. Always
    /// true under a fixture, where it would not be started anyway.
    pub fn has_app(&self, id: &str) -> bool {
        self.sandboxed || DesktopEntry::find(id).is_some()
    }
}
