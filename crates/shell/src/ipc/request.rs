// SPDX-License-Identifier: GPL-3.0-or-later

use clap::Subcommand;
use serde::{Deserialize, Serialize};

use crate::lock::notifications::Listed;
use crate::menus::{PanelMenu, Submenu};

/// One request: what `gniri msg` takes, and what goes over the socket.
#[derive(Subcommand, Debug, Clone, Serialize, Deserialize)]
pub enum Request {
    /// Change the output volume by one step, or toggle mute, and show the
    /// on-screen display. Bind this to the volume keys.
    Volume { key: VolumeKey },
    /// Change the screen brightness by one step and show the on-screen
    /// display. Bind this to the brightness keys.
    Brightness { step: Step },
    /// Keep the screen awake (Caffeine), or stop doing so.
    Caffeine {
        #[arg(value_enum, default_value = "toggle")]
        switch: Switch,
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
    /// open the Claude menu; or list the sessions or the plan's limits.
    /// Bind `jump` to Super+G and `menu` to Super+Shift+G.
    Claude { request: ClaudeRequest },
    /// Inspect or drive the running shell (for tests).
    Debug {
        #[command(subcommand)]
        request: DebugRequest,
    },
    /// What the lock screen lists of the notifications: answered once it
    /// is not what the lock screen says it has.
    #[command(skip)]
    LockNotifications(Option<Vec<Listed>>),
    /// A dialog of another of gniri's processes (the polkit agent's) is
    /// open for as long as this connection is ([`super::hold`]): what is
    /// under it lets go of the keyboard (`dialogs::Modals`). Never answered.
    #[command(skip)]
    Modal,
}

#[derive(Subcommand, Debug, Clone, Serialize, Deserialize)]
pub enum DebugRequest {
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
        menu: PanelMenu,
        /// Connector name of the output; the focused output if unset.
        #[arg(long)]
        output: Option<String>,
    },
    /// Open a menu inside the quick settings menu.
    OpenSubmenu { submenu: Submenu },
    /// Open the group of one application's notifications in the date menu,
    /// by the key of its source (the name of its widget in the dump).
    OpenGroup { source: String },
    /// Open the menu of an application's indicator in the bar, by its
    /// application's id or its key on the bus; without one, the menu of
    /// the indicators the bar has no room for.
    OpenTrayMenu {
        item: Option<String>,
        /// Connector name of the output; the focused output if unset.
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
    Notify(Notify),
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
    Pairing(Pairing),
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
        timer: IdleTimer,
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
        status: Option<MediaStatus>,
        /// Go to this second of the song.
        #[arg(long)]
        at: Option<f64>,
    },
}

/// A question for [`DebugRequest::Pairing`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, clap::Args)]
pub struct Pairing {
    #[arg(value_enum)]
    pub kind: PairingKind,
    /// The device's name.
    #[arg(long, default_value = "Keyboard K380")]
    pub device: String,
    /// The PIN to show or to compare.
    #[arg(long, default_value = "482193")]
    pub pin: String,
    /// The device is a keyboard.
    #[arg(long)]
    pub keyboard: bool,
}

/// What BlueZ asks ([`gniri_services::bluetooth::agent::Kind`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
pub enum PairingKind {
    EnterPin,
    EnterPasskey,
    ShowPin,
    Confirm,
    Pair,
    Connect,
}

impl Pairing {
    pub fn request(self) -> gniri_services::bluetooth::agent::Request {
        use gniri_services::bluetooth::agent::{Kind, Request};
        Request {
            device: self.device,
            keyboard: self.keyboard,
            kind: match self.kind {
                PairingKind::EnterPin => Kind::EnterPin,
                PairingKind::EnterPasskey => Kind::EnterPasskey,
                PairingKind::ShowPin => Kind::ShowPin(self.pin),
                PairingKind::Confirm => Kind::Confirm(self.pin),
                PairingKind::Pair => Kind::Pair,
                PairingKind::Connect => Kind::Connect,
            },
        }
    }
}

/// A notification for [`DebugRequest::Notify`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, clap::Args)]
pub struct Notify {
    pub summary: String,
    #[arg(default_value = "")]
    pub body: String,
    /// Name of the application it comes from.
    #[arg(long, default_value = "")]
    pub app: String,
    /// The application's icon: a name or a file.
    #[arg(long)]
    pub icon: Option<String>,
    /// A picture shown beside the text: an icon name or a file.
    #[arg(long)]
    pub image: Option<String>,
    #[arg(long, value_enum, default_value = "normal")]
    pub urgency: Urgency,
    /// A button, as KEY=LABEL; "default" as the key makes the notification
    /// itself clickable. May be given several times.
    #[arg(long = "action", value_name = "KEY=LABEL")]
    pub actions: Vec<String>,
    /// Id of a notification to replace.
    #[arg(long)]
    pub replaces: Option<u32>,
    #[arg(long)]
    pub transient: bool,
    #[arg(long)]
    pub resident: bool,
    /// A sound of the sound theme to play when its banner shows.
    #[arg(long)]
    pub sound: Option<String>,
    /// It is about the system: the lock screen shows what it says.
    #[arg(long)]
    pub system: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
pub enum Urgency {
    Low,
    Normal,
    Critical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
pub enum MediaStatus {
    Playing,
    Paused,
    Stopped,
}

/// A point in the idle time ([`gniri_services::idle::Timer`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
pub enum IdleTimer {
    /// The screen dims.
    Dim,
    /// The screens turn off.
    Blank,
    /// The session locks.
    Lock,
    /// The screens turn off while the lock screen shows.
    BlankLocked,
}

impl IdleTimer {
    pub fn timer(self) -> gniri_services::idle::Timer {
        use gniri_services::idle::Timer;
        match self {
            Self::Dim => Timer::Dim,
            Self::Blank => Timer::Blank,
            Self::Lock => Timer::Lock,
            Self::BlankLocked => Timer::BlankLocked,
        }
    }
}

/// What a volume key does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
pub enum VolumeKey {
    Up,
    Down,
    /// Toggle mute.
    Mute,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
pub enum Step {
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
pub enum ClaudeRequest {
    /// Give Claude's card the keyboard while it shows without it; else go
    /// to the session that has waited longest, or from one of those to the
    /// next.
    Jump,
    /// Open the Claude menu, or close it.
    Menu,
    /// List the sessions.
    List,
    /// List how much of the plan's limits is used, 0 to 100. Needs gniri's
    /// plugin.
    Usage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
pub enum Switch {
    On,
    Off,
    Toggle,
}
