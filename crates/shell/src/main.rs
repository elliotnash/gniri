// SPDX-License-Identifier: GPL-3.0-or-later

//! gniri: a desktop shell for the niri compositor.

mod app;
mod app_menu;
mod applications;
mod caffeine;
mod claude;
mod config_file;
mod date_menu;
mod debug;
mod dialogs;
mod i18n;
mod idle;
mod ipc;
mod keys;
mod lock;
mod menus;
mod messages;
mod monitors;
mod outputs;
mod outside_css;
mod overview;
mod panel;
mod polkit;
mod quick_search;
mod quick_settings;
mod ready;
mod requests;
mod search_keys;
mod searching;
mod services;
mod settings;
mod sound;
mod style;
mod surfaces;
mod timer;
mod tray;
mod watchdog;
mod widgets;

use std::io::{BufReader, Write};
use std::path::PathBuf;

use clap::{Parser, Subcommand};
use gniri_services::claude as claude_service;
use gtk::glib;

/// One binary, several processes: with no subcommand it is the shell itself.
#[derive(Parser, Debug, Clone)]
#[command(name = "gniri", version, about)]
pub struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// Config file to read instead of ~/.config/gniri/config.toml.
    #[arg(long, value_name = "FILE")]
    config: Option<PathBuf>,

    /// Wallpaper: an image file, or a colour such as "#808080". Overrides
    /// the config file.
    #[arg(long, value_name = "FILE|COLOUR")]
    wallpaper: Option<String>,

    /// Freeze the clock and take service state from a scene file, for
    /// reproducible screenshots.
    #[arg(long, value_name = "FILE")]
    fixture: Option<PathBuf>,

    /// Take no pointer input, so that a screenshot does not depend on where
    /// the pointer is.
    #[arg(long)]
    no_pointer: bool,
}

impl Cli {
    /// The options that make `gniri lock` and `gniri polkit` read what this
    /// process reads.
    fn helper_arguments(&self) -> Vec<String> {
        let mut arguments = Vec::new();
        if let Some(config) = &self.config {
            arguments.extend(["--config".to_owned(), config.display().to_string()]);
        }
        if let Some(wallpaper) = &self.wallpaper {
            arguments.extend(["--wallpaper".to_owned(), wallpaper.clone()]);
        }
        arguments
    }
}

#[derive(Subcommand, Debug, Clone)]
enum Command {
    /// Send a request to the running shell.
    Msg {
        /// The process to ask. The lock screen and the polkit agent only
        /// answer in a test scene.
        #[arg(long, value_enum, default_value = "shell")]
        to: ipc::Role,
        #[command(subcommand)]
        request: ipc::Request,
    },
    /// Lock the screen and ask for the password. The shell starts this
    /// when the session is to be locked; `gniri msg lock` asks it to.
    Lock,
    /// Run the polkit authentication agent. The shell starts this itself.
    Polkit {
        /// End once standard input closes: the shell gives its agent a
        /// pipe there, so that the agent ends with it.
        #[arg(long, hide = true)]
        with_shell: bool,
    },
    /// What gniri's plugin for Claude Code runs. See README.md.
    #[command(subcommand, hide = true)]
    Claude(Claude),
    /// Open a plain flat-coloured window (for tests).
    DebugWindow {
        #[arg(long, default_value = "#f6f5f4")]
        color: String,
        /// The application the window says it is of, such as
        /// "org.gnome.Settings".
        #[arg(long)]
        app_id: Option<String>,
        #[arg(long, default_value = "gniri debug window")]
        title: String,
        /// Put a sign that changes this often in front of the title, as a
        /// terminal does that Claude Code works in.
        #[arg(long, value_name = "MILLISECONDS")]
        busy: Option<u64>,
        /// Hold idleness off over D-Bus while it is open, as a browser
        /// playing a video does.
        #[arg(long)]
        inhibit_idle: bool,
    },
}

#[derive(Subcommand, Debug, Clone)]
enum Claude {
    /// Claude Code's `PermissionRequest` hook: shows the question or
    /// prompt in the shell and prints the answer given there.
    Hook,
    /// Relays between a session and the shell for as long as standard
    /// input stays open.
    Bridge {
        /// The session's process.
        #[arg(long)]
        pid: u32,
    },
}

fn main() -> glib::ExitCode {
    let cli = Cli::parse();
    match &cli.command {
        None => app::run(cli),
        Some(Command::Lock) => lock::run(cli),
        Some(Command::Polkit { with_shell }) => {
            let with_shell = *with_shell;
            polkit::run(cli, with_shell)
        }
        Some(Command::DebugWindow {
            color,
            app_id,
            title,
            busy,
            inhibit_idle,
        }) => {
            let busy = busy.map(std::time::Duration::from_millis);
            debug::window::run(color, app_id.as_deref(), title, busy, *inhibit_idle)
        }
        Some(Command::Claude(command)) => {
            run_for_claude(command);
            glib::ExitCode::SUCCESS
        }
        // `println!` and `eprintln!` panic where the output is closed early,
        // as `head` does.
        Some(Command::Msg { to, request }) => match ipc::send(*to, request) {
            Ok(value) => {
                if !value.is_null() {
                    let _ = writeln!(std::io::stdout(), "{value:#}");
                }
                glib::ExitCode::SUCCESS
            }
            Err(error) => {
                let _ = writeln!(std::io::stderr(), "gniri: {error}");
                glib::ExitCode::FAILURE
            }
        },
    }
}

fn run_for_claude(command: &Claude) {
    let Some(socket) = claude_service::socket_path() else {
        return;
    };
    let input = std::io::stdin();
    match command {
        Claude::Hook => {
            let input = std::io::read_to_string(input).unwrap_or_default();
            if let Some(decision) = claude_service::client::hook(&input, &socket) {
                let _ = writeln!(std::io::stdout(), "{decision}");
            }
        }
        Claude::Bridge { pid } => {
            let (input, output) = (BufReader::new(input), std::io::stdout());
            claude_service::client::bridge(*pid, &socket, input, output);
        }
    }
}
