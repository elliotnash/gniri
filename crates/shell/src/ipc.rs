// SPDX-License-Identifier: GPL-3.0-or-later

//! `gniri msg`: requests to the running shell over a Unix socket.
//!
//! One request per connection: the client writes a line of JSON, the shell
//! answers with a line of JSON and closes. [`Request::Modal`] alone is not
//! answered: the shell holds it until the client closes. The socket is
//! `$XDG_RUNTIME_DIR/gniri.<wayland display>.sock`, so each compositor
//! session has its own, and `$GNIRI_SOCKET` overrides it.
//!
//! The lock screen and the polkit agent are processes of their own. In a
//! test scene, and only there, each answers the requests that inspect it
//! on a socket of its own ([`Role`]).

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use gniri_core::files;
use gtk::prelude::*;
use gtk::{gio, glib};
use serde::{Deserialize, Serialize};

use crate::dialogs::end_session;
use crate::menus::{PanelMenu, Submenu};

/// Which of gniri's processes a request is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Role {
    #[default]
    Shell,
    /// `gniri lock`
    Lock,
    /// `gniri polkit`
    Polkit,
}

impl Role {
    /// What the socket's name starts with.
    fn socket_prefix(self) -> &'static str {
        match self {
            Self::Shell => "gniri",
            Self::Lock => "gniri-lock",
            Self::Polkit => "gniri-polkit",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Request {
    /// Describe every mapped widget of every surface (`debug::dump`).
    DumpTree,
    /// Reply once everything asked for so far is on screen: every mapped
    /// surface has drawn a frame after this request arrived.
    Sync,
    /// List the last commands the shell has sent to its services, each
    /// with when it was sent.
    Commands,
    /// What each surface has drawn since this was last asked
    /// (`debug::frames`).
    Frames,
    /// Open a panel menu, on `output` or the first output with a panel.
    OpenMenu {
        menu: PanelMenu,
        output: Option<String>,
    },
    /// Open a menu inside the quick settings menu.
    OpenSubmenu(Submenu),
    /// Open the group of one application's notifications in the date menu.
    OpenGroup(String),
    /// Open the menu of an application's indicator in the bar, by its key
    /// or its application, or the overflow's menu if `item` is `None`.
    OpenTrayMenu {
        item: Option<String>,
        output: Option<String>,
    },
    /// Close whatever menu is open.
    CloseMenu,
    Volume(VolumeKey),
    Brightness(Step),
    /// Switch Caffeine, with `length` for that many seconds.
    Caffeine {
        switch: Switch,
        length: Option<u32>,
    },
    /// Lock the screen.
    Lock,
    /// Open the dialog that asks before ending the session.
    EndSession(end_session::Kind),
    /// Close that dialog, as its Cancel button does.
    CloseDialog,
    /// Report the session as locked or not, as logind would.
    Locked(bool),
    /// Have a Claude Code session work and finish a turn.
    ClaudeTurn {
        session: String,
        answer: Option<String>,
    },
    /// Have the scene's media player do something, or go to a second of its
    /// song.
    Media {
        status: Option<MediaStatus>,
        at: Option<f64>,
    },
    /// Report an idle timer as passed, or as over, as the compositor would.
    Idle {
        timer: IdleTimer,
        resumed: bool,
    },
    /// Show the on-screen display with exactly this, as GNOME Shell's
    /// `ShowOSD` D-Bus method does.
    Osd {
        icon: String,
        label: Option<String>,
        level: Option<f64>,
    },
    /// Deliver a notification as if an application had sent it. Answers
    /// with its id.
    Notify(Notify),
    /// Show the app grid, opening the overview for it; with the grid
    /// showing, close the overview.
    Apps,
    /// Show the app grid (or with false the windows) in the open overview.
    ShowApps(bool),
    /// Put a text in the overview's search entry. `quiet` shows it as
    /// GNOME Shell shows a search that a script started.
    Search {
        text: String,
        quiet: bool,
    },
    /// Turn to a page of the app grid.
    Page(usize),
    /// Open the quick search on the focused output, with what is typed in
    /// the overview's search if that is open; close it if it is open.
    QuickSearch,
    /// Claude Code's sessions.
    Claude(ClaudeRequest),
    /// Open the quick search, on `output` or the focused output, with
    /// `text` typed in it as if it had been typed.
    QuickSearchText {
        text: String,
        output: Option<String>,
    },
    /// What the lock screen lists of the notifications: answered once it
    /// is not what the lock screen says it has.
    LockNotifications(Option<Vec<crate::lock::notifications::Listed>>),
    /// Open an app folder's dialog, by the folder's id; `None` closes it.
    Folder(Option<String>),
    /// Ask a Bluetooth pairing question, as if BlueZ had asked the agent.
    Pairing(Pairing),
    /// Take every output's surfaces away as if all outputs had been
    /// unplugged (false), or build them again (true).
    Outputs(bool),
    /// A dialog of another of gniri's processes (the polkit agent's) is
    /// open for as long as this connection is ([`hold`]): it is on the
    /// shell's stack of dialogs, and what is under it lets go of the
    /// keyboard (`dialogs::Modals`). Never answered.
    Modal,
}

/// A question for [`Request::Pairing`].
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

/// A notification for [`Request::Notify`].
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
pub enum Switch {
    On,
    Off,
    Toggle,
}

/// What the shell answers: the result, or why it could not be produced.
pub type Reply = Result<serde_json::Value, String>;

pub fn socket_path(role: Role) -> Option<PathBuf> {
    if role == Role::Shell
        && let Some(path) = std::env::var_os("GNIRI_SOCKET").filter(|path| !path.is_empty())
    {
        return Some(PathBuf::from(path));
    }
    let runtime = files::runtime_dir()?;
    let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-0".to_owned());
    // The display may itself be a path; only its last part names it.
    let display = display.rsplit('/').next().unwrap_or("wayland-0").to_owned();
    Some(runtime.join(format!("{}.{display}.sock", role.socket_prefix())))
}

/// Sends one request to the running process of `role` and waits for the
/// reply.
pub fn send(role: Role, request: &Request) -> Result<serde_json::Value, String> {
    let path = socket_path(role).ok_or("XDG_RUNTIME_DIR is not set")?;
    let mut stream = UnixStream::connect(&path)
        .map_err(|error| format!("cannot reach gniri at {}: {error}", path.display()))?;
    let mut line = serde_json::to_string(request).map_err(|error| error.to_string())?;
    line.push('\n');
    stream
        .write_all(line.as_bytes())
        .map_err(|error| error.to_string())?;

    let mut answer = String::new();
    let read = BufReader::new(stream)
        .read_line(&mut answer)
        .map_err(|error| error.to_string())?;
    if read == 0 {
        return Err("the running gniri quit without an answer".to_owned());
    }
    let reply: Reply =
        serde_json::from_str(&answer).map_err(|error| format!("unreadable reply: {error}"))?;
    reply
}

/// Sends `request` to the running process of `role` and keeps the
/// connection, which the request lasts as long as ([`Request::Modal`]).
/// `None` if nothing answers there. It neither waits for nor reads an
/// answer, so it does not block.
pub fn hold(role: Role, request: &Request) -> Option<UnixStream> {
    let path = socket_path(role)?;
    let mut stream = UnixStream::connect(path).ok()?;
    let mut line = serde_json::to_string(request).ok()?;
    line.push('\n');
    stream.write_all(line.as_bytes()).ok()?;
    Some(stream)
}

/// A reply that may take a while to be ready.
pub type Pending = std::pin::Pin<Box<dyn std::future::Future<Output = Reply>>>;

/// Answers requests until it is dropped.
pub struct Server {
    _service: gio::SocketService,
    path: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Starts answering requests. `handle` runs on the main loop.
///
/// Returns `None` (after saying why on stderr) if the socket cannot be set
/// up: the shell works without.
pub fn serve(role: Role, handle: impl Fn(Request) -> Pending + 'static) -> Option<Server> {
    let path = socket_path(role)?;
    // A socket file left by a shell that crashed would block the bind. If
    // nothing answers on it, it is stale.
    if path.exists() {
        if UnixStream::connect(&path).is_ok() {
            eprintln!(
                "gniri: another gniri already answers on {}; `gniri msg` will reach that one",
                path.display()
            );
            return None;
        }
        let _ = std::fs::remove_file(&path);
    }

    let service = gio::SocketService::new();
    let address = gio::UnixSocketAddress::new(&path);
    if let Err(error) = service.add_address(
        &address,
        gio::SocketType::Stream,
        gio::SocketProtocol::Default,
        None::<&glib::Object>,
    ) {
        eprintln!("gniri: cannot listen on {}: {error}", path.display());
        return None;
    }

    let handle = std::rc::Rc::new(handle);
    service.connect_incoming(move |_, connection, _| {
        let connection = connection.clone();
        let handle = std::rc::Rc::clone(&handle);
        glib::spawn_future_local(async move {
            let input = gio::DataInputStream::new(&connection.input_stream());
            let reply: Reply = match input.read_line_utf8_future(glib::Priority::DEFAULT).await {
                Ok(Some(line)) => match serde_json::from_str::<Request>(&line) {
                    Ok(Request::Modal) => {
                        // What the handler made of it lasts until the
                        // client closes the connection, or ends.
                        let held = handle(Request::Modal);
                        let priority = glib::Priority::DEFAULT;
                        while let Ok(Some(_)) = input.read_line_utf8_future(priority).await {}
                        drop(held);
                        return;
                    }
                    Ok(request) => handle(request).await,
                    Err(error) => Err(format!("not a request: {error}")),
                },
                Ok(None) => return,
                Err(error) => Err(error.to_string()),
            };
            let mut line = serde_json::to_string(&reply).unwrap_or_else(|error| {
                format!("{{\"Err\":\"cannot encode the reply: {error}\"}}")
            });
            line.push('\n');
            let _ = connection
                .output_stream()
                .write_all_future(line.into_bytes(), glib::Priority::DEFAULT)
                .await;
            let _ = connection.close_future(glib::Priority::DEFAULT).await;
        });
        true
    });
    Some(Server {
        _service: service,
        path,
    })
}
