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

mod request;

use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use gniri_core::files;
use gtk::prelude::*;
use gtk::{gio, glib};

pub use self::request::{
    ClaudeRequest, DebugRequest, MediaStatus, Notify, Request, Step, Switch, Urgency, VolumeKey,
};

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
    let mut stream = UnixStream::connect(&path).map_err(|error| match error.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => {
            format!("no gniri answers at {}; is it running?", path.display())
        }
        _ => format!("cannot reach gniri at {}: {error}", path.display()),
    })?;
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
    let Some(path) = socket_path(role) else {
        eprintln!("gniri: XDG_RUNTIME_DIR is not set, so `gniri msg` cannot reach this gniri");
        return None;
    };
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
