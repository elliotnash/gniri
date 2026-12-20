// SPDX-License-Identifier: GPL-3.0-or-later

//! The niri compositor: workspaces, windows, overview, keyboard layouts,
//! screencasts.
//!
//! niri's IPC is a Unix socket (`$NIRI_SOCKET`) speaking JSON. One connection
//! carries the event stream, read on its own thread; requests each open a
//! short-lived second connection.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use niri_ipc::socket::Socket;
use niri_ipc::state::{EventStreamState, EventStreamStatePart};
use niri_ipc::{Action, CastKind, Event, Reply, Request, Response, WorkspaceReferenceArg};
use serde::Deserialize;
use serde_json::Value;

/// What the shell needs to know about the compositor.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct State {
    /// False until the first events arrive, and again if the stream ends.
    pub connected: bool,
    /// Every workspace on every output, ordered by output then position.
    pub workspaces: Vec<Workspace>,
    pub overview_open: bool,
    /// Connector name of the output with the focused workspace.
    pub focused_output: Option<String>,
    /// Names of the configured keyboard layouts, such as "English (US)".
    pub keyboard_layouts: Vec<String>,
    /// Index into `keyboard_layouts` of the layout in use.
    pub keyboard_layout: usize,
    /// PipeWire sessions that are sharing the screen or a window right now.
    pub screencast_sessions: Vec<u64>,
    /// Every open window, oldest first as far as niri's ids tell.
    pub windows: Vec<Window>,
    /// The window each output shows in front, where it shows one.
    pub front: Vec<Front>,
}

/// The size of the window an output shows in front, with what niri draws
/// around it, in logical pixels.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Front {
    /// Connector name of the output.
    pub output: String,
    pub width: f64,
    pub height: f64,
}

/// An application's window.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Window {
    pub id: u64,
    /// The Wayland application id, which names the desktop entry of a
    /// well-behaved application.
    pub app_id: Option<String>,
    pub title: Option<String>,
    pub focused: bool,
    /// When it last had the focus, on the monotonic clock: seconds and
    /// nanoseconds. Unset for a window that never had it.
    pub focus_time: Option<(u64, u32)>,
    /// The process it belongs to, where niri knows it.
    pub pid: Option<u32>,
    /// The Flatpak its process runs in, if any.
    pub sandbox: Option<String>,
    pub workspace_id: Option<u64>,
    /// Asks for attention, as after presenting itself without the focus.
    pub urgent: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Workspace {
    pub id: u64,
    /// Position on its output, starting at 1.
    pub index: u8,
    pub name: Option<String>,
    /// Connector name of the output it is on, such as "eDP-1".
    pub output: Option<String>,
    /// Shown on its output (each output has exactly one).
    pub active: bool,
    pub urgent: bool,
}

/// Where an output is among the others, in logical pixels.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Screen {
    /// Its connector name.
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// A screen beside a test session's own: nested niri has only one.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OtherScreen {
    pub screen: Screen,
    /// The titles of the windows on its one workspace.
    pub windows: Vec<String>,
}

impl OtherScreen {
    /// No window or workspace of a test session gets this far.
    const FIRST_ID: u64 = 1_000_000;

    pub fn add(others: &[Self], state: &mut State) {
        let mut ids = Self::FIRST_ID..;
        for other in others {
            let workspace = Workspace {
                id: ids.next().unwrap_or_default(),
                index: 1,
                output: Some(other.screen.name.clone()),
                active: true,
                ..Workspace::default()
            };
            for title in &other.windows {
                state.windows.push(Window {
                    id: ids.next().unwrap_or_default(),
                    title: Some(title.clone()),
                    workspace_id: Some(workspace.id),
                    ..Window::default()
                });
            }
            state.workspaces.push(workspace);
        }
    }
}

impl State {
    /// The workspaces on `output`, top to bottom.
    pub fn workspaces_on<'a>(&'a self, output: &'a str) -> impl Iterator<Item = &'a Workspace> {
        self.workspaces
            .iter()
            .filter(move |workspace| workspace.output.as_deref() == Some(output))
    }

    /// Whether a window covers all of `output`, which is `width` by
    /// `height` logical pixels.
    ///
    /// niri does not say which windows are fullscreen, but how large each
    /// is: as large as the output, for one that is. Any other window leaves
    /// room for the panel.
    pub fn covers(&self, output: &str, width: f64, height: f64) -> bool {
        // With a fractional scale one of the two may be rounded.
        let same = |a: f64, b: f64| (a - b).abs() <= 1.0;
        self.front.iter().any(|front| {
            front.output == output && same(front.width, width) && same(front.height, height)
        })
    }
}

/// Folds niri's event stream into a [`State`].
#[derive(Default)]
pub struct Tracker {
    raw: EventStreamState,
    /// The Flatpak of each window's process.
    sandboxes: HashMap<u32, Option<String>>,
}

impl Tracker {
    /// Takes one event in. [`Tracker::state`] is what it all comes to.
    pub fn apply(&mut self, mut event: Event) {
        // niri-ipc panics on news of anything it has not heard of before,
        // and `read_events` skips what it cannot read.
        let workspaces = &self.raw.workspaces.workspaces;
        let windows = &self.raw.windows.windows;
        let known = match &mut event {
            Event::WorkspaceActivated { id, .. }
            | Event::WorkspaceActiveWindowChanged {
                workspace_id: id, ..
            } => workspaces.contains_key(id),
            Event::WindowClosed { id } => windows.contains_key(id),
            Event::WindowLayoutsChanged { changes } => {
                changes.retain(|(id, _)| windows.contains_key(id));
                true
            }
            Event::KeyboardLayoutSwitched { .. } => {
                self.raw.keyboard_layouts.keyboard_layouts.is_some()
            }
            Event::CastStopped { stream_id } => self.raw.casts.casts.contains_key(stream_id),
            _ => true,
        };
        if known {
            let _ = self.raw.apply(event);
        }
    }

    pub fn state(&mut self) -> State {
        let mut workspaces: Vec<Workspace> = self
            .raw
            .workspaces
            .workspaces
            .values()
            .map(|workspace| Workspace {
                id: workspace.id,
                index: workspace.idx,
                name: workspace.name.clone(),
                output: workspace.output.clone(),
                active: workspace.is_active,
                urgent: workspace.is_urgent,
            })
            .collect();
        workspaces.sort_by(|a, b| (&a.output, a.index).cmp(&(&b.output, b.index)));
        let focused_output = self
            .raw
            .workspaces
            .workspaces
            .values()
            .find(|workspace| workspace.is_focused)
            .and_then(|workspace| workspace.output.clone());

        let (keyboard_layouts, keyboard_layout) = match &self.raw.keyboard_layouts.keyboard_layouts
        {
            Some(layouts) => (layouts.names.clone(), usize::from(layouts.current_idx)),
            None => (Vec::new(), 0),
        };

        let mut screencast_sessions: Vec<u64> = self
            .raw
            .casts
            .casts
            .values()
            .filter(|cast| cast.is_active)
            .map(|cast| cast.session_id)
            .collect();
        screencast_sessions.sort_unstable();
        screencast_sessions.dedup();

        let sandboxes = &mut self.sandboxes;
        let mut windows: Vec<Window> = self
            .raw
            .windows
            .windows
            .values()
            .map(|window| {
                let pid = window.pid.and_then(|pid| u32::try_from(pid).ok());
                Window {
                    id: window.id,
                    app_id: window.app_id.clone().filter(|id| !id.is_empty()),
                    title: window.title.clone(),
                    focused: window.is_focused,
                    focus_time: window.focus_timestamp.map(|time| (time.secs, time.nanos)),
                    pid,
                    sandbox: pid.and_then(|pid| {
                        sandboxes
                            .entry(pid)
                            .or_insert_with(|| crate::process_app::sandboxed(pid))
                            .clone()
                    }),
                    workspace_id: window.workspace_id,
                    urgent: window.is_urgent,
                }
            })
            .collect();
        sandboxes.retain(|pid, _| windows.iter().any(|window| window.pid == Some(*pid)));
        windows.sort_by_key(|window| window.id);

        let mut front: Vec<Front> = self
            .raw
            .workspaces
            .workspaces
            .values()
            .filter(|workspace| workspace.is_active)
            .filter_map(|workspace| {
                let window = self.window_in_front(workspace)?;
                let (width, height) = window.layout.tile_size;
                Some(Front {
                    output: workspace.output.clone()?,
                    width,
                    height,
                })
            })
            .collect();
        front.sort_by(|a, b| a.output.cmp(&b.output));

        State {
            connected: true,
            workspaces,
            overview_open: self.raw.overview.is_open,
            focused_output,
            keyboard_layouts,
            keyboard_layout,
            screencast_sessions,
            windows,
            front,
        }
    }

    /// The window `workspace` has in view: its active one, or under a
    /// floating one (a dialog, say) the tiled one that was active last.
    fn window_in_front(&self, workspace: &niri_ipc::Workspace) -> Option<&niri_ipc::Window> {
        let windows = &self.raw.windows.windows;
        let active = windows.get(&workspace.active_window_id?)?;
        if !active.is_floating {
            return Some(active);
        }
        windows
            .values()
            .filter(|window| window.workspace_id == Some(workspace.id) && !window.is_floating)
            .max_by_key(|window| window.focus_timestamp.map(|time| (time.secs, time.nanos)))
    }
}

/// What the event thread sends to the main loop.
#[derive(Debug)]
pub enum Message {
    Event(Event),
    /// The stream ended; no more messages follow.
    Disconnected(String),
}

/// Where niri listens, from `$NIRI_SOCKET`.
pub fn socket_path() -> Option<PathBuf> {
    std::env::var_os("NIRI_SOCKET")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
}

/// Starts reading niri's event stream on a new thread.
///
/// niri sends the complete current state as the first events, so the
/// receiver needs no separate initial query.
pub fn watch(socket: &Path) -> async_channel::Receiver<Message> {
    let (sender, receiver) = async_channel::unbounded();
    let socket = socket.to_owned();
    let spawned = crate::thread::spawn("niri-events", {
        let sender = sender.clone();
        move || {
            let reason = match read_events(&socket, &sender) {
                Ok(()) => return, // The receiver went away.
                Err(reason) => reason,
            };
            let _ = sender.send_blocking(Message::Disconnected(reason));
        }
    });
    if !spawned {
        let reason = "there is no thread to read its events".to_owned();
        let _ = sender.send_blocking(Message::Disconnected(reason));
    }
    receiver
}

/// Reads the event stream itself rather than through [`Socket`], which
/// gives no hold on an event it cannot make sense of.
fn read_events(socket: &Path, sender: &async_channel::Sender<Message>) -> Result<(), String> {
    let mut stream =
        UnixStream::connect(socket).map_err(|error| format!("cannot connect: {error}"))?;
    let mut request =
        serde_json::to_string(&Request::EventStream).map_err(|error| error.to_string())?;
    request.push('\n');
    stream
        .write_all(request.as_bytes())
        .map_err(|error| error.to_string())?;
    // There is nothing more to say. Not being able to say so is no harm.
    let _ = stream.shutdown(Shutdown::Write);

    let mut lines = BufReader::new(stream);
    let mut line = String::new();
    let mut next = move || {
        line.clear();
        match lines.read_line(&mut line) {
            Ok(0) => Err("niri closed the connection".to_owned()),
            Ok(_) => Ok(line.clone()),
            Err(error) => Err(error.to_string()),
        }
    };
    match serde_json::from_str::<Reply>(&next()?) {
        Ok(Ok(Response::Handled)) => {}
        Ok(Ok(other)) => return Err(format!("unexpected reply to EventStream: {other:?}")),
        Ok(Err(message)) => return Err(message),
        Err(error) => return Err(error.to_string()),
    }
    loop {
        let event = match parse_event(&next()?) {
            Ok(event) => event,
            // A newer niri sends events that this niri-ipc does not know
            // (one of them, `TouchpadToggled`, to everyone who connects).
            Err(error) => {
                eprintln!("gniri: skipped an event from niri: {error}");
                continue;
            }
        };
        if sender.send_blocking(Message::Event(event)).is_err() {
            return Ok(());
        }
    }
}

/// Reads one event, which may have screencasts of kinds that only a newer
/// niri has (`ExtImageCopyCapture` is one). Whatever the kind, the screen is
/// being captured and the panel has to say so; nothing here asks for the
/// kind, so they pass for the one that is most like them.
fn parse_event(line: &str) -> serde_json::Result<Event> {
    serde_json::from_str(line).or_else(|error| {
        let Ok(mut event) = serde_json::from_str::<Value>(line) else {
            return Err(error);
        };
        if let Some(casts) = event.pointer_mut("/CastsChanged/casts") {
            casts
                .as_array_mut()
                .into_iter()
                .flatten()
                .for_each(make_kind_known);
        } else if let Some(cast) = event.pointer_mut("/CastStartedOrChanged/cast") {
            make_kind_known(cast);
        }
        serde_json::from_value(event).map_err(|_| error)
    })
}

fn make_kind_known(cast: &mut Value) {
    if let Some(kind) = cast.get_mut("kind")
        && CastKind::deserialize(&*kind).is_err()
    {
        *kind = Value::from("WlrScreencopy");
    }
}

/// Sends requests to niri.
#[derive(Clone, Debug)]
pub struct Client {
    socket: PathBuf,
}

impl Client {
    pub fn new(socket: PathBuf) -> Self {
        Self { socket }
    }

    /// Performs `action`. Blocks for one local socket round trip.
    pub fn action(&self, action: Action) -> Result<(), String> {
        let mut connection = Socket::connect_to(&self.socket).map_err(|error| error.to_string())?;
        match connection.send(Request::Action(action)) {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(message)) => Err(message),
            Err(error) => Err(error.to_string()),
        }
    }

    /// Connector name of the output with the keyboard focus. Blocks for
    /// one local socket round trip.
    pub fn focused_output(&self) -> Option<String> {
        let mut connection = Socket::connect_to(&self.socket).ok()?;
        match connection.send(Request::FocusedOutput) {
            Ok(Ok(niri_ipc::Response::FocusedOutput(output))) => output.map(|output| output.name),
            _ => None,
        }
    }

    pub fn toggle_overview(&self) -> Result<(), String> {
        self.action(Action::ToggleOverview {})
    }

    pub fn focus_workspace(&self, id: u64) -> Result<(), String> {
        self.action(Action::FocusWorkspace {
            reference: WorkspaceReferenceArg::Id(id),
        })
    }

    pub fn stop_screencast(&self, session_id: u64) -> Result<(), String> {
        self.action(Action::StopCast { session_id })
    }

    /// Starts a program as niri starts the ones its key bindings name: in
    /// the session's environment, and under systemd in a scope of its own.
    pub fn spawn(&self, command: Vec<String>) -> Result<(), String> {
        self.action(Action::Spawn { command })
    }

    /// Gives a window the keyboard focus, switching to its workspace.
    pub fn focus_window(&self, id: u64) -> Result<(), String> {
        self.action(Action::FocusWindow { id })
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;

    use niri_ipc::{Cast, CastTarget, KeyboardLayouts};

    use super::*;

    impl Tracker {
        fn after(&mut self, event: Event) -> State {
            self.apply(event);
            self.state()
        }
    }

    fn workspace(id: u64, idx: u8, output: &str, is_active: bool) -> niri_ipc::Workspace {
        niri_ipc::Workspace {
            id,
            idx,
            name: None,
            output: Some(output.to_owned()),
            is_urgent: false,
            is_active,
            is_focused: is_active && output == "eDP-1",
            active_window_id: None,
        }
    }

    fn window(id: u64) -> niri_ipc::Window {
        niri_ipc::Window {
            id,
            title: None,
            app_id: None,
            pid: None,
            workspace_id: Some(1),
            is_focused: false,
            is_floating: false,
            is_urgent: false,
            layout: niri_ipc::WindowLayout {
                pos_in_scrolling_layout: None,
                tile_size: (0.0, 0.0),
                window_size: (0, 0),
                tile_pos_in_workspace_view: None,
                window_offset_in_tile: (0.0, 0.0),
            },
            focus_timestamp: None,
        }
    }

    fn ids(state: &State, output: &str) -> Vec<(u64, bool)> {
        state
            .workspaces_on(output)
            .map(|workspace| (workspace.id, workspace.active))
            .collect()
    }

    /// What `read_events` sends on, and returns, when niri writes `lines`
    /// and then goes away.
    fn read_from_niri(name: &str, lines: &str) -> (Vec<Event>, Result<(), String>) {
        let path =
            std::env::temp_dir().join(format!("gniri-test-{}-{name}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let reply = format!("{{\"Ok\":\"Handled\"}}\n{lines}");
        let niri = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = String::new();
            BufReader::new(&stream).read_line(&mut request).unwrap();
            stream.write_all(reply.as_bytes()).unwrap();
        });
        let (sender, receiver) = async_channel::unbounded();
        let result = read_events(&path, &sender);
        niri.join().unwrap();
        std::fs::remove_file(&path).unwrap();
        drop(sender);
        let mut events = Vec::new();
        while let Ok(message) = receiver.recv_blocking() {
            match message {
                Message::Event(event) => events.push(event),
                Message::Disconnected(reason) => panic!("{reason}"),
            }
        }
        (events, result)
    }

    const OVERVIEW_OPENED: &str = "{\"OverviewOpenedOrClosed\":{\"is_open\":true}}\n";

    #[test]
    fn every_known_event_is_passed_on_until_niri_goes_away() {
        let lines = format!("{{\"ConfigLoaded\":{{\"failed\":false}}}}\n{OVERVIEW_OPENED}");
        let (events, result) = read_from_niri("known", &lines);
        assert!(matches!(
            events[..],
            [
                Event::ConfigLoaded { failed: false },
                Event::OverviewOpenedOrClosed { is_open: true }
            ]
        ));
        assert!(result.is_err());
    }

    #[test]
    fn events_of_a_newer_niri_are_skipped() {
        let lines = format!(
            "{{\"TouchpadToggled\":{{\"on\":true}}}}\n\
             {{\"CastStartedOrChanged\":{{\"cast\":{{\"kind\":\"PipeWire\"}}}}}}\n\
             {OVERVIEW_OPENED}"
        );
        let (events, result) = read_from_niri("newer", &lines);
        assert!(matches!(
            events[..],
            [Event::OverviewOpenedOrClosed { is_open: true }]
        ));
        assert!(result.is_err());
    }

    /// A cast as niri writes it.
    fn cast_json(stream_id: u64, session_id: u64, kind: &str) -> String {
        format!(
            "{{\"stream_id\":{stream_id},\"session_id\":{session_id},\"kind\":\"{kind}\",\
             \"target\":{{\"Output\":{{\"name\":\"eDP-1\"}}}},\"is_dynamic_target\":false,\
             \"is_active\":true,\"pid\":42,\"pw_node_id\":null}}"
        )
    }

    #[test]
    fn screencasts_of_a_newer_niris_kinds_count() {
        let lines = format!(
            "{{\"CastsChanged\":{{\"casts\":[{},{}]}}}}\n\
             {{\"CastStartedOrChanged\":{{\"cast\":{}}}}}\n\
             {{\"CastStopped\":{{\"stream_id\":1}}}}\n\
             {{\"CastStopped\":{{\"stream_id\":2}}}}\n\
             {{\"CastStopped\":{{\"stream_id\":3}}}}\n",
            cast_json(1, 10, "PipeWire"),
            cast_json(2, 11, "ExtImageCopyCapture"),
            cast_json(3, 11, "ExtImageCopyCaptureCursor"),
        );
        let (events, _) = read_from_niri("cast-kinds", &lines);
        let mut tracker = Tracker::default();
        let sessions: Vec<_> = events
            .into_iter()
            .map(|event| tracker.after(event).screencast_sessions)
            .collect();
        assert_eq!(
            sessions,
            [vec![10, 11], vec![10, 11], vec![11], vec![11], vec![]]
        );
    }

    #[test]
    fn a_known_kind_of_screencast_is_kept() {
        let line = format!(
            "{{\"CastsChanged\":{{\"casts\":[{},{}]}}}}",
            cast_json(1, 10, "PipeWire"),
            cast_json(2, 11, "ExtImageCopyCapture"),
        );
        let Event::CastsChanged { casts } = parse_event(&line).unwrap() else {
            panic!("another event");
        };
        assert_eq!(casts[0].kind, CastKind::PipeWire);
        assert_eq!(casts.len(), 2);
    }

    #[test]
    fn an_event_cut_short_ends_the_stream() {
        let (events, result) = read_from_niri("cut-short", "{\"OverviewOpenedOrCl");
        assert!(events.is_empty());
        assert!(result.is_err());
    }

    #[test]
    fn news_of_what_was_skipped_changes_nothing() {
        let mut tracker = Tracker::default();
        let before = tracker.after(Event::WindowsChanged {
            windows: vec![window(1)],
        });
        let layout = window(1).layout;
        for event in [
            Event::WorkspaceActivated {
                id: 7,
                focused: true,
            },
            Event::WorkspaceActiveWindowChanged {
                workspace_id: 7,
                active_window_id: None,
            },
            Event::WindowClosed { id: 7 },
            Event::WindowLayoutsChanged {
                changes: vec![(7, layout.clone()), (1, layout)],
            },
            Event::KeyboardLayoutSwitched { idx: 1 },
            Event::CastStopped { stream_id: 7 },
        ] {
            assert_eq!(tracker.after(event), before);
        }
    }

    #[test]
    fn starts_disconnected() {
        assert!(!State::default().connected);
    }

    #[test]
    fn workspaces_are_grouped_by_output_in_order() {
        let mut tracker = Tracker::default();
        let state = tracker.after(Event::WorkspacesChanged {
            workspaces: vec![
                workspace(7, 2, "eDP-1", false),
                workspace(9, 1, "HDMI-A-1", true),
                workspace(3, 1, "eDP-1", true),
            ],
        });
        assert!(state.connected);
        assert_eq!(ids(&state, "eDP-1"), [(3, true), (7, false)]);
        assert_eq!(ids(&state, "HDMI-A-1"), [(9, true)]);
        assert!(ids(&state, "DP-2").is_empty());
    }

    #[test]
    fn activating_a_workspace_moves_the_active_flag_on_its_output_only() {
        let mut tracker = Tracker::default();
        tracker.after(Event::WorkspacesChanged {
            workspaces: vec![
                workspace(3, 1, "eDP-1", true),
                workspace(7, 2, "eDP-1", false),
                workspace(9, 1, "HDMI-A-1", true),
            ],
        });
        let state = tracker.after(Event::WorkspaceActivated {
            id: 7,
            focused: true,
        });
        assert_eq!(ids(&state, "eDP-1"), [(3, false), (7, true)]);
        assert_eq!(ids(&state, "HDMI-A-1"), [(9, true)]);
    }

    #[test]
    fn overview_and_keyboard_layouts() {
        let mut tracker = Tracker::default();
        assert!(
            tracker
                .after(Event::OverviewOpenedOrClosed { is_open: true })
                .overview_open
        );
        tracker.after(Event::KeyboardLayoutsChanged {
            keyboard_layouts: KeyboardLayouts {
                names: vec!["English (US)".to_owned(), "German".to_owned()],
                current_idx: 0,
            },
        });
        let state = tracker.after(Event::KeyboardLayoutSwitched { idx: 1 });
        assert_eq!(state.keyboard_layouts, ["English (US)", "German"]);
        assert_eq!(state.keyboard_layout, 1);
        assert!(state.overview_open);
    }

    #[test]
    fn windows_are_listed_by_id_with_their_application_and_focus() {
        let window = |id, app_id: &str, is_focused| niri_ipc::Window {
            app_id: Some(app_id.to_owned()),
            is_focused,
            focus_timestamp: is_focused.then_some(niri_ipc::Timestamp { secs: 5, nanos: 7 }),
            ..window(id)
        };
        let mut tracker = Tracker::default();
        let state = tracker.after(Event::WindowsChanged {
            windows: vec![
                window(9, "org.example.B", true),
                window(4, "org.example.A", false),
                window(6, "", false),
            ],
        });
        let listed: Vec<(u64, Option<&str>, bool)> = state
            .windows
            .iter()
            .map(|window| (window.id, window.app_id.as_deref(), window.focused))
            .collect();
        assert_eq!(
            listed,
            [
                (4, Some("org.example.A"), false),
                (6, None, false),
                (9, Some("org.example.B"), true),
            ]
        );
        assert_eq!(state.windows[2].focus_time, Some((5, 7)));

        let state = tracker.after(Event::WindowClosed { id: 4 });
        assert_eq!(state.windows.len(), 2);
        let state = tracker.after(Event::WindowFocusChanged { id: Some(6) });
        assert!(state.windows[0].focused && !state.windows[1].focused);
        assert_eq!(state.windows[0].workspace_id, Some(1));

        let state = tracker.after(Event::WindowUrgencyChanged {
            id: 9,
            urgent: true,
        });
        assert!(!state.windows[0].urgent && state.windows[1].urgent);
    }

    #[test]
    fn a_window_as_large_as_its_output_covers_it() {
        let window = |id, workspace, tile_size, focused_at, is_floating| {
            let mut window = window(id);
            window.workspace_id = Some(workspace);
            window.is_floating = is_floating;
            window.layout.tile_size = tile_size;
            window.focus_timestamp = Some(niri_ipc::Timestamp {
                secs: focused_at,
                nanos: 0,
            });
            window
        };
        let showing = |shown: u64, active_window: u64| {
            let mut tracker = Tracker::default();
            tracker.after(Event::WindowsChanged {
                windows: vec![
                    window(1, 3, (1645.71, 1028.57), 20, false),
                    window(2, 3, (800.0, 980.0), 10, false),
                    window(5, 3, (400.0, 300.0), 30, true),
                    window(8, 7, (800.0, 980.0), 40, false),
                ],
            });
            tracker.after(Event::WorkspacesChanged {
                workspaces: [3, 7]
                    .map(|id| niri_ipc::Workspace {
                        active_window_id: Some(if id == 7 { 8 } else { active_window }),
                        ..workspace(id, 1, "eDP-1", id == shown)
                    })
                    .to_vec(),
            })
        };
        let covers = |state: &State| state.covers("eDP-1", 1646.0, 1029.0);
        assert!(covers(&showing(3, 1)));
        assert!(!showing(3, 1).covers("DP-1", 1646.0, 1029.0));
        // The window beside it, and a dialog over it.
        assert!(!covers(&showing(3, 2)));
        assert!(covers(&showing(3, 5)));
        // Another workspace is shown.
        assert!(!covers(&showing(7, 1)));
        assert!(!covers(&State::default()));
    }

    #[test]
    fn only_active_casts_count_and_sessions_are_listed_once() {
        let cast = |stream_id, session_id, is_active| Cast {
            stream_id,
            session_id,
            kind: CastKind::PipeWire,
            target: CastTarget::Nothing {},
            is_dynamic_target: false,
            is_active,
            pid: None,
            pw_node_id: None,
        };
        let mut tracker = Tracker::default();
        let state = tracker.after(Event::CastsChanged {
            casts: vec![cast(1, 10, true), cast(2, 10, true), cast(3, 11, false)],
        });
        assert_eq!(state.screencast_sessions, [10]);
        let state = tracker.after(Event::CastStopped { stream_id: 1 });
        assert_eq!(state.screencast_sessions, [10]);
        let state = tracker.after(Event::CastStopped { stream_id: 2 });
        assert!(state.screencast_sessions.is_empty());
    }
}
