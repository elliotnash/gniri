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

use std::io::Write;
use std::path::PathBuf;

use clap::{Parser, Subcommand};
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
        message: Message,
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

#[derive(Subcommand, Debug, Clone)]
enum Message {
    /// Change the output volume by one step, or toggle mute, and show the
    /// on-screen display. Bind this to the volume keys.
    Volume { key: ipc::VolumeKey },
    /// Change the screen brightness by one step and show the on-screen
    /// display. Bind this to the brightness keys.
    Brightness { step: ipc::Step },
    /// Keep the screen awake (Caffeine), or stop doing so.
    Caffeine {
        #[arg(value_enum, default_value = "toggle")]
        switch: ipc::Switch,
        /// Switch it on for this long only.
        #[arg(
            long = "for",
            value_name = "MINUTES",
            value_parser = clap::value_parser!(u32).range(1..=i64::from(gniri_config::CAFFEINE_LONGEST))
        )]
        minutes: Option<u32>,
    },
    /// Lock the screen.
    Lock,
    /// Ask whether to log out, and do it after a minute without an answer.
    LogOut,
    /// Ask whether to restart.
    Restart,
    /// Ask whether to power off.
    PowerOff,
    /// Show the app grid, opening the overview for it, or close the
    /// overview if the grid is showing. GNOME has this on Super+A.
    Apps,
    /// Open the quick search on the focused output, or close it. Bind this
    /// to Super+Space.
    Search,
    /// Give Claude's card the keyboard, or go to the Claude Code session
    /// that has waited longest for you, or from one of those to the next;
    /// open the Claude menu; or list the sessions. Bind `jump` to Super+G
    /// and `menu` to Super+Shift+G.
    Claude { request: ipc::ClaudeRequest },
    /// Inspect or drive the running shell (for tests).
    Debug {
        #[command(subcommand)]
        request: DebugRequest,
    },
}

#[derive(Subcommand, Debug, Clone)]
enum DebugRequest {
    /// Print every mapped widget of every surface as JSON.
    DumpTree,
    /// Return once everything asked for so far is on screen.
    Sync,
    /// Print the last 10,000 commands the shell has sent to its services,
    /// each with when it was sent, as JSON.
    Commands,
    /// Print how many frames each surface has drawn since this was last
    /// asked, and the microseconds they took, as JSON.
    Frames,
    /// Open a panel menu.
    OpenMenu {
        menu: menus::PanelMenu,
        /// Connector name of the output; the first with a panel if unset.
        #[arg(long)]
        output: Option<String>,
    },
    /// Open a menu inside the quick settings menu.
    OpenSubmenu { submenu: menus::Submenu },
    /// Open the group of one application's notifications in the date menu,
    /// by the key of its source (the name of its widget in the dump).
    OpenGroup { source: String },
    /// Open the menu of an application's indicator in the bar, by its
    /// application's id or its key on the bus; without one, the menu of
    /// the indicators the bar has no room for.
    OpenTrayMenu {
        item: Option<String>,
        /// Connector name of the output; the first with a panel if unset.
        #[arg(long)]
        output: Option<String>,
    },
    /// Close whatever menu is open.
    CloseMenu,
    /// Show the on-screen display with a given icon, label and level.
    Osd {
        icon: String,
        #[arg(long)]
        label: Option<String>,
        /// 0.0 to 1.0.
        #[arg(long)]
        level: Option<f64>,
    },
    /// Deliver a notification as if an application had sent it, and print
    /// its id.
    Notify(ipc::Notify),
    /// Close the end-session dialog, as its Cancel button does.
    CloseDialog,
    /// Show the app grid, or the windows again, in the open overview.
    ShowApps {
        /// Go back to the windows.
        #[arg(long)]
        off: bool,
    },
    /// Search for a text in the open overview, as if it had been typed.
    Search {
        text: String,
        /// As a script of GNOME Shell's would start a search: the entry
        /// without the keyboard focus, no result highlighted.
        #[arg(long)]
        quiet: bool,
    },
    /// Turn to a page of the app grid, counting from 0.
    Page { page: usize },
    /// Open the quick search with a text typed in it.
    QuickSearch {
        #[arg(default_value = "")]
        text: String,
        /// Connector name of the output; the focused output if unset.
        #[arg(long)]
        output: Option<String>,
    },
    /// Open an app folder's dialog, by the folder's id, as a click on its
    /// icon does.
    OpenFolder { folder: String },
    /// Close the folder's dialog.
    CloseFolder,
    /// Ask a Bluetooth pairing question, as if BlueZ had asked.
    Pairing(ipc::Pairing),
    /// Behave as if every output had been unplugged, or with `--back` as
    /// if they had been plugged in again.
    Unplug {
        #[arg(long)]
        back: bool,
    },
    /// Report the session locked, or with `--off` unlocked, as logind
    /// would. The lock screen itself is `gniri lock`.
    Locked {
        #[arg(long)]
        off: bool,
    },
    /// Report an idle timer as passed, as the compositor would after that
    /// long without input.
    Idle {
        timer: ipc::IdleTimer,
        /// Report input coming back instead.
        #[arg(long)]
        resumed: bool,
    },
    /// Have a Claude Code session work and finish a turn, by its id.
    ClaudeTurn {
        session: String,
        /// What it says at the end of the turn.
        #[arg(long)]
        answer: Option<String>,
    },
    /// Have the scene's media player do something. Its song goes on once it
    /// is told to play.
    Media {
        status: Option<ipc::MediaStatus>,
        /// Go to this second of the song.
        #[arg(long)]
        at: Option<f64>,
    },
}

impl Message {
    fn request(&self) -> ipc::Request {
        match self.clone() {
            Self::Volume { key } => ipc::Request::Volume(key),
            Self::Brightness { step } => ipc::Request::Brightness(step),
            Self::Caffeine { switch, minutes } => ipc::Request::Caffeine {
                switch,
                length: minutes.map(|minutes| minutes * 60),
            },
            Self::Lock => ipc::Request::Lock,
            Self::LogOut => ipc::Request::EndSession(dialogs::end_session::Kind::LogOut),
            Self::Restart => ipc::Request::EndSession(dialogs::end_session::Kind::Restart),
            Self::PowerOff => ipc::Request::EndSession(dialogs::end_session::Kind::PowerOff),
            Self::Apps => ipc::Request::Apps,
            Self::Search => ipc::Request::QuickSearch,
            Self::Claude { request } => ipc::Request::Claude(request),
            Self::Debug { request } => match request {
                DebugRequest::DumpTree => ipc::Request::DumpTree,
                DebugRequest::Sync => ipc::Request::Sync,
                DebugRequest::Commands => ipc::Request::Commands,
                DebugRequest::Frames => ipc::Request::Frames,
                DebugRequest::OpenMenu { menu, output } => ipc::Request::OpenMenu { menu, output },
                DebugRequest::OpenSubmenu { submenu } => ipc::Request::OpenSubmenu(submenu),
                DebugRequest::OpenGroup { source } => ipc::Request::OpenGroup(source),
                DebugRequest::OpenTrayMenu { item, output } => {
                    ipc::Request::OpenTrayMenu { item, output }
                }
                DebugRequest::CloseMenu => ipc::Request::CloseMenu,
                DebugRequest::Osd { icon, label, level } => {
                    ipc::Request::Osd { icon, label, level }
                }
                DebugRequest::Notify(notify) => ipc::Request::Notify(notify),
                DebugRequest::CloseDialog => ipc::Request::CloseDialog,
                DebugRequest::Idle { timer, resumed } => ipc::Request::Idle { timer, resumed },
                DebugRequest::Locked { off } => ipc::Request::Locked(!off),
                DebugRequest::ShowApps { off } => ipc::Request::ShowApps(!off),
                DebugRequest::Search { text, quiet } => ipc::Request::Search { text, quiet },
                DebugRequest::Page { page } => ipc::Request::Page(page),
                DebugRequest::QuickSearch { text, output } => {
                    ipc::Request::QuickSearchText { text, output }
                }
                DebugRequest::OpenFolder { folder } => ipc::Request::Folder(Some(folder)),
                DebugRequest::CloseFolder => ipc::Request::Folder(None),
                DebugRequest::Pairing(pairing) => ipc::Request::Pairing(pairing),
                DebugRequest::Unplug { back } => ipc::Request::Outputs(back),
                DebugRequest::ClaudeTurn { session, answer } => {
                    ipc::Request::ClaudeTurn { session, answer }
                }
                DebugRequest::Media { status, at } => ipc::Request::Media { status, at },
            },
        }
    }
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
        }) => {
            let busy = busy.map(std::time::Duration::from_millis);
            debug::window::run(color, app_id.as_deref(), title, busy)
        }
        Some(Command::Claude(command)) => {
            use gniri_services::claude::{client, socket_path};
            let Some(socket) = socket_path() else {
                return glib::ExitCode::SUCCESS;
            };
            match command {
                Claude::Hook => {
                    let mut input = String::new();
                    let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut input);
                    if let Some(decision) = client::hook(&input, &socket) {
                        println!("{decision}");
                    }
                }
                Claude::Bridge { pid } => client::bridge(
                    *pid,
                    &socket,
                    std::io::BufReader::new(std::io::stdin()),
                    std::io::stdout(),
                ),
            }
            glib::ExitCode::SUCCESS
        }
        Some(Command::Msg { to, message }) => match ipc::send(*to, &message.request()) {
            Ok(value) => {
                if !value.is_null() {
                    // `println!` panics where the output is closed early, as
                    // `head` does.
                    let _ = writeln!(std::io::stdout(), "{value:#}");
                }
                glib::ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("gniri: {error}");
                glib::ExitCode::FAILURE
            }
        },
    }
}
