// SPDX-License-Identifier: GPL-3.0-or-later

//! A nested niri running gniri, in a window of the current Wayland session or
//! with `--headless` in a headless mutter (host.rs). It has a D-Bus session
//! bus of its own, so that gniri can own names the desktop around it already
//! holds, and an `XDG_RUNTIME_DIR` of its own (runtime.rs).

use std::cell::{RefCell, RefMut};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use niri_ipc::socket::Socket;
use niri_ipc::{Action, Event, Request, Response};

use crate::host;
use crate::pointer::Pointer;
use crate::processes::Group;
use crate::runtime::{self, RuntimeDir};

const CONFIG: &str = "gniri.toml";

const READY_TIMEOUT: Duration = Duration::from_secs(15);
const SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(5);

pub struct SessionOptions {
    /// Names its log files.
    pub name: String,
    /// What gniri shows in place of the system's state, as TOML.
    pub fixture: Option<String>,
    /// As TOML, for a session that changes it ([`Session::configure`]);
    /// otherwise the one all test runs share.
    pub config: Option<String>,
    /// An image or a colour.
    pub wallpaper: Option<String>,
    /// Whether the shell reacts to the pointer.
    pub pointer: bool,
    pub niri_config: PathBuf,
    /// `GSK_RENDERER`.
    pub renderer: String,
    pub language: Language,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            name: String::new(),
            fixture: None,
            config: None,
            wallpaper: None,
            pointer: true,
            niri_config: niri_config("test"),
            renderer: "vulkan".to_owned(),
            language: Language::english(),
        }
    }
}

pub fn niri_config(name: &str) -> PathBuf {
    workspace_root().join(format!("tests/visual/niri/{name}.kdl"))
}

pub struct Session {
    /// `dbus-run-session`, whose child is niri, whose child is gniri.
    process: Group,
    gniri_pid: u32,
    gniri: PathBuf,
    gniri_socket: PathBuf,
    /// The helpers are given the same.
    gniri_args: Vec<String>,
    /// Names the log files of this run.
    name: String,
    /// Those started so far (`lock`, `polkit`), which have widgets of their
    /// own to dump.
    helpers: RefCell<Vec<String>>,
    pub niri_socket: PathBuf,
    /// The name of a socket in the session's runtime directory; the host's
    /// may have the same name in the user's.
    wayland_display: String,
    pointer: RefCell<Option<Pointer>>,
    environment: Environment,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Language {
    pub locale: String,
    pub languages: Option<String>,
}

impl Language {
    /// The reference was captured in American English.
    pub fn english() -> Self {
        Self {
            locale: "en_US.UTF-8".to_owned(),
            languages: None,
        }
    }

    fn apply(&self, command: &mut Command) {
        command.env("LC_ALL", &self.locale);
        match &self.languages {
            Some(languages) => command.env("LANGUAGE", languages),
            None => command.env_remove("LANGUAGE"),
        };
    }
}

/// gniri keeps the user's GTK stylesheet out; if it did not, this would make
/// every widget wrong.
const USER_CSS: &str = "* { min-height: 97px; border-radius: 0; color: red; }\n";

fn config_home(runtime: &Path) -> Result<PathBuf> {
    let directory = runtime.join("config");
    fs::create_dir_all(directory.join("gtk-4.0"))?;
    fs::write(directory.join("gtk-4.0/gtk.css"), USER_CSS)?;
    Ok(directory)
}

struct Environment {
    runtime: RuntimeDir,
    renderer: String,
    language: Language,
}

impl Environment {
    fn apply(&self, command: &mut Command) -> Result<()> {
        let runtime = self.runtime.path();
        command
            .env("GNIRI_INSTANCE", "test")
            .env("GNIRI_STRICT_CSS", "1")
            .env("GSK_RENDERER", &self.renderer)
            // No accessibility bus on the private session bus.
            .env("GTK_A11Y", "none")
            .env("GSETTINGS_BACKEND", "memory")
            .env("XDG_CONFIG_HOME", config_home(runtime)?)
            .env("XDG_STATE_HOME", runtime.join("state"))
            .env("XDG_DATA_DIRS", data_dirs(runtime)?);
        // The user's Claude Code sessions don't show, unless the caller
        // points to some.
        if std::env::var_os("GNIRI_CLAUDE_DIR").is_none() {
            command.env("GNIRI_CLAUDE_DIR", runtime.join("claude"));
        }
        self.language.apply(command);
        self.runtime.apply(command);
        Ok(())
    }
}

/// Runs `program` with its output in `log`: niri gives what it starts no way
/// to redirect it.
fn logged(log: &Path, program: &Path, arguments: &[String]) -> Result<Vec<String>> {
    let text = |path: &Path| -> Result<String> {
        Ok(path
            .to_str()
            .with_context(|| format!("non-UTF-8 path {}", path.display()))?
            .to_owned())
    };
    let mut command = [
        "sh",
        "-c",
        r#"log="$1"; shift; exec "$@" >"$log" 2>&1"#,
        "sh",
    ]
    .map(str::to_owned)
    .to_vec();
    command.push(text(log)?);
    command.push(text(program)?);
    command.extend_from_slice(arguments);
    Ok(command)
}

fn log_file(session: &str, process: &str) -> Result<PathBuf> {
    Ok(visual_dir()?.join(format!("logs/{session}-{process}.log")))
}

/// Moved into place, as an editor saves, so that nobody reads half of it.
fn replace_file(path: &Path, contents: &str) -> Result<()> {
    let partial = path.with_extension("partial");
    fs::write(&partial, contents)?;
    fs::rename(&partial, path).with_context(|| format!("writing {}", path.display()))
}

fn data_dir(runtime: &Path) -> PathBuf {
    runtime.join("data")
}

/// The user's, after a directory of the session's own.
fn data_dirs(runtime: &Path) -> Result<OsString> {
    let own = data_dir(runtime);
    fs::create_dir_all(own.join("applications"))?;
    let users = std::env::var_os("XDG_DATA_DIRS")
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    Ok(std::env::join_paths(
        std::iter::once(own).chain(std::env::split_paths(&users)),
    )?)
}

pub fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("xtask lives in <root>/crates/xtask")
        .to_path_buf()
}

pub fn shared_config() -> PathBuf {
    workspace_root().join("tests/visual/scenes/config.toml")
}

/// Where pictures, logs and reports go.
pub fn visual_dir() -> Result<PathBuf> {
    let dir = workspace_root().join("target/visual");
    fs::create_dir_all(dir.join("logs"))?;
    Ok(dir)
}

/// Nested niri only draws while the host shows its window. Behind GNOME's
/// lock screen it stops completely, IPC included, so a run would hang until
/// the timeout. Behind gniri's it goes on slowly.
fn check_host_is_showing() -> Result<()> {
    if !session_bus_has("org.gnome.ScreenSaver") {
        if host_session_is_locked() && PATIENCE.swap(LOCKED_PATIENCE, Ordering::Relaxed) == 1 {
            eprintln!(
                "xtask: the screen is locked: the nested session runs slowly, \
                 and every wait is {LOCKED_PATIENCE} times as long"
            );
        }
        return Ok(());
    }
    let output = Command::new("gdbus")
        .args(["call", "--session", "--dest", "org.gnome.ScreenSaver"])
        .args(["--object-path", "/org/gnome/ScreenSaver"])
        .args(["--method", "org.gnome.ScreenSaver.GetActive"])
        .output();
    match output {
        Ok(output) if output.status.success() && output.stdout.starts_with(b"(true") => bail!(
            "the screen is locked or blanked. Nested niri cannot render behind the lock \
             screen; unlock the session and run this again."
        ),
        _ => Ok(()),
    }
}

/// Where `gnome-session-inhibit` is installed but the session is another's,
/// it fails without running anything.
fn gnome_session_manager_runs() -> bool {
    on_path("gnome-session-inhibit") && session_bus_has("org.gnome.SessionManager")
}

/// Asked of the bus: a call to a name nobody has waits for the bus to give up
/// on starting its owner.
fn session_bus_has(name: &str) -> bool {
    Command::new("gdbus")
        .args(["call", "--session", "--dest", "org.freedesktop.DBus"])
        .args(["--object-path", "/org/freedesktop/DBus"])
        .args(["--method", "org.freedesktop.DBus.NameHasOwner"])
        .arg(name)
        .output()
        .is_ok_and(|output| output.stdout.starts_with(b"(true"))
}

/// What nested niri asks for, in the host's logical pixels, and what the
/// comparisons with the reference assume.
const NESTED_SIZE: (i32, i32) = (1280, 800);

fn host_niri_socket() -> Option<PathBuf> {
    if host::display().is_some() {
        return None;
    }
    std::env::var_os("NIRI_SOCKET")
        .filter(|socket| !socket.is_empty())
        .map(PathBuf::from)
}

fn parent_of(pid: i32) -> Option<u32> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // After the name, which is in parentheses and may hold anything: the
    // state, then the parent.
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

/// A host that is niri lays a new window out as a column. This takes the
/// nested session's out of the columns, gives it the size it asked for and
/// returns its id, once it is there.
fn size_nested_window(session: u32) -> Option<u64> {
    let Some(Response::Windows(windows)) = ask_host(Request::Windows) else {
        return None;
    };
    // `dbus-run-session` is the session's process, niri its child.
    let window = windows
        .iter()
        .find(|window| window.pid.and_then(parent_of) == Some(session))?;
    let id = Some(window.id);
    for action in [
        Action::MoveWindowToFloating { id },
        Action::SetWindowWidth {
            id,
            change: niri_ipc::SizeChange::SetFixed(NESTED_SIZE.0),
        },
        Action::SetWindowHeight {
            id,
            change: niri_ipc::SizeChange::SetFixed(NESTED_SIZE.1),
        },
    ] {
        ask_host(Request::Action(action))?;
    }
    id
}

fn grow_host_window(window: u64, by: (i32, i32)) {
    let id = Some(window);
    let _ = ask_host(Request::Action(Action::SetWindowWidth {
        id,
        change: niri_ipc::SizeChange::AdjustFixed(by.0),
    }));
    let _ = ask_host(Request::Action(Action::SetWindowHeight {
        id,
        change: niri_ipc::SizeChange::AdjustFixed(by.1),
    }));
}

fn ask_host(request: Request) -> Option<Response> {
    Socket::connect_to(host_niri_socket()?)
        .ok()?
        .send(request)
        .ok()?
        .ok()
}

/// How many times as long [`wait_until_within`] waits as it was asked to.
static PATIENCE: AtomicU32 = AtomicU32::new(1);
/// While the host's screen is locked.
const LOCKED_PATIENCE: u32 = 5;

fn host_session_is_locked() -> bool {
    let Some(session) = std::env::var_os("XDG_SESSION_ID") else {
        return false;
    };
    Command::new("loginctl")
        .arg("show-session")
        .arg(session)
        .args(["--property", "LockedHint", "--value"])
        .output()
        .is_ok_and(|output| output.stdout.starts_with(b"yes"))
}

pub fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
}

static RELEASE: AtomicBool = AtomicBool::new(false);

/// Has sessions run a release build, with the symbols a profiler needs.
pub fn build_for_release() {
    RELEASE.store(true, Ordering::Relaxed);
}

pub fn build_gniri() -> Result<PathBuf> {
    let root = workspace_root();
    let release = RELEASE.load(Ordering::Relaxed);
    let mut command = Command::new(env!("CARGO"));
    command.args(["build", "--quiet", "--package", "gniri"]);
    if release {
        command
            .arg("--release")
            .env("CARGO_PROFILE_RELEASE_DEBUG", "line-tables-only");
    }
    let status = command
        .current_dir(&root)
        .status()
        .context("running cargo build")?;
    if !status.success() {
        bail!("building gniri failed");
    }
    let profile = if release { "release" } else { "debug" };
    Ok(root.join("target").join(profile).join("gniri"))
}

impl Session {
    pub fn start(options: SessionOptions) -> Result<Self> {
        // A headless host is always showing.
        let headless = host::display();
        let host_display = match headless {
            Some(display) => display.to_path_buf(),
            None => {
                let display = runtime::user_wayland_socket()?.ok_or_else(|| {
                    anyhow!(
                        "WAYLAND_DISPLAY is not set: nested niri needs a running Wayland \
                         session (or --headless)"
                    )
                })?;
                check_host_is_showing()?;
                display
            }
        };

        let root = workspace_root();
        let gniri = build_gniri()?;
        let niri_log = log_file(&options.name, "niri")?;
        let gniri_log = log_file(&options.name, "gniri")?;

        let environment = Environment {
            runtime: RuntimeDir::create()?,
            renderer: options.renderer,
            language: options.language,
        };
        let runtime = environment.runtime.path();
        let ready_file = runtime.join("ready");
        let mut gniri_args = vec!["--config".to_owned()];
        gniri_args.push(match &options.config {
            Some(config) => {
                let file = runtime.join(CONFIG);
                replace_file(&file, config)?;
                file.display().to_string()
            }
            None => shared_config().display().to_string(),
        });
        if let Some(fixture) = &options.fixture {
            let file = runtime.join("fixture.toml");
            fs::write(&file, fixture)?;
            gniri_args.extend(["--fixture".to_owned(), file.display().to_string()]);
        }
        if let Some(wallpaper) = options.wallpaper {
            gniri_args.extend(["--wallpaper".to_owned(), wallpaper]);
        }
        if !options.pointer {
            gniri_args.push("--no-pointer".to_owned());
        }

        // A long run with nobody at the keyboard would otherwise lock the
        // screen and stall niri halfway through.
        let mut command = if headless.is_none() && gnome_session_manager_runs() {
            let mut command = Command::new("gnome-session-inhibit");
            command
                .args(["--inhibit", "idle", "--reason", "gniri nested test session"])
                .arg("dbus-run-session");
            command
        } else {
            Command::new("dbus-run-session")
        };
        command
            .arg("--")
            .arg("niri")
            .arg("-c")
            .arg(&options.niri_config)
            .arg("--")
            .args(logged(&gniri_log, &gniri, &gniri_args)?)
            .current_dir(&root)
            .env("WAYLAND_DISPLAY", &host_display)
            .env("GNIRI_READY_FILE", &ready_file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(File::create(&niri_log)?);
        environment.apply(&mut command)?;

        let mut process = Group::spawn(&mut command).context("starting dbus-run-session niri")?;

        let started = Instant::now();
        let mut host_window = None;
        let ready = loop {
            if host_window.is_none() {
                host_window = size_nested_window(process.id());
            }
            if let Ok(contents) = fs::read_to_string(&ready_file) {
                break contents;
            }
            if let Some(status) = process.ended()? {
                bail!(
                    "niri exited early ({status}).\n--- {}\n{}\n--- {}\n{}",
                    niri_log.display(),
                    tail(&niri_log),
                    gniri_log.display(),
                    tail(&gniri_log),
                );
            }
            if started.elapsed() > READY_TIMEOUT {
                bail!(
                    "gniri did not become ready within {READY_TIMEOUT:?}.\n--- {}\n{}\n--- {}\n{}",
                    niri_log.display(),
                    tail(&niri_log),
                    gniri_log.display(),
                    tail(&gniri_log),
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        };

        let field = |key: &str| -> Result<String> {
            ready
                .lines()
                .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
                .map(str::to_owned)
                .ok_or_else(|| anyhow!("ready file has no {key}: {ready:?}"))
        };

        let session = Self {
            process,
            gniri_pid: field("pid")?.parse().context("pid in ready file")?,
            gniri,
            gniri_socket: PathBuf::from(field("gniri_socket")?),
            gniri_args,
            name: options.name,
            helpers: RefCell::new(Vec::new()),
            niri_socket: PathBuf::from(field("niri_socket")?),
            wayland_display: field("wayland_display")?,
            pointer: RefCell::new(None),
            environment,
        };
        if host_window.is_some() || headless.is_some() {
            // The window was resized after it was mapped. The host may also
            // have taken its border or a title bar out of what was asked for:
            // then the window is made larger by as much.
            let mut tries = 0;
            let settled = wait_until_within(
                "the nested output to have its size",
                Duration::from_secs(5),
                || {
                    let Ok((width, height)) = session.output_size() else {
                        return Ok(false);
                    };
                    let short = (NESTED_SIZE.0 - width as i32, NESTED_SIZE.1 - height as i32);
                    if short == (0, 0) {
                        return Ok(true);
                    }
                    tries += 1;
                    // Not at every look: the output follows the window a
                    // moment late.
                    if let Some(window) = host_window
                        && tries % 8 == 0
                    {
                        grow_host_window(window, short);
                    }
                    Ok(false)
                },
            );
            if settled.is_err() {
                eprintln!(
                    "xtask: the nested output is not {}x{}; comparisons that assume it will fail",
                    NESTED_SIZE.0, NESTED_SIZE.1
                );
            }
        }
        Ok(session)
    }

    pub fn gniri_pid(&self) -> u32 {
        self.gniri_pid
    }

    pub fn niri_pid(&self) -> Result<u32> {
        fs::read_dir("/proc")?
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
            .find(|process| {
                parent_of(*process as i32) == Some(self.process.id())
                    && fs::read_to_string(format!("/proc/{process}/comm"))
                        .is_ok_and(|name| name.trim() == "niri")
            })
            .ok_or_else(|| anyhow!("the session has no niri"))
    }

    /// Stops the shell, as systemd would, and starts it again with the same
    /// options. Once for a session: the PID stays that of the first.
    pub fn restart_shell(&self) -> Result<()> {
        let status = Command::new("kill")
            .args(["-TERM", &self.gniri_pid.to_string()])
            .status()
            .context("running kill")?;
        if !status.success() {
            bail!("cannot stop gniri");
        }
        wait_until("gniri to stop", || {
            Ok(Self::ask(&self.gniri_socket, "Sync").is_err())
        })?;
        let log = self.log("gniri-again")?;
        self.action(Action::Spawn {
            command: logged(&log, &self.gniri, &self.gniri_args)?,
        })?;
        wait_until_within("gniri to start again", READY_TIMEOUT, || {
            Ok(Self::ask(&self.gniri_socket, "Sync").is_ok())
        })
        .with_context(|| format!("see {}", log.display()))
    }

    /// The first of the session's `XDG_DATA_DIRS`, empty to begin with.
    pub fn data_dir(&self) -> PathBuf {
        data_dir(self.runtime_dir())
    }

    pub fn config_file(&self) -> PathBuf {
        self.runtime_dir().join(CONFIG)
    }

    pub fn configure(&self, config: &str) -> Result<()> {
        replace_file(&self.config_file(), config)
    }

    pub fn log(&self, process: &str) -> Result<PathBuf> {
        log_file(&self.name, process)
    }

    pub fn gniri_socket(&self) -> &Path {
        &self.gniri_socket
    }

    pub fn runtime_dir(&self) -> &Path {
        self.environment.runtime.path()
    }

    pub fn wayland_socket(&self) -> PathBuf {
        self.runtime_dir().join(&self.wayland_display)
    }

    fn connect(&self) -> Result<Socket> {
        Socket::connect_to(&self.niri_socket)
            .with_context(|| format!("connecting to {}", self.niri_socket.display()))
    }

    pub fn action(&self, action: Action) -> Result<()> {
        let reply = self.connect()?.send(Request::Action(action))?;
        reply
            .map(drop)
            .map_err(|message| anyhow!("niri refused the action: {message}"))
    }

    pub fn request(&self, request: Request) -> Result<Response> {
        self.connect()?
            .send(request)?
            .map_err(|message| anyhow!("niri refused the request: {message}"))
    }

    pub fn overview_is_open(&self) -> Result<bool> {
        match self.request(Request::OverviewState)? {
            Response::OverviewState(overview) => Ok(overview.is_open),
            other => bail!("unexpected reply to OverviewState: {other:?}"),
        }
    }

    /// In logical pixels.
    pub fn output_size(&self) -> Result<(u32, u32)> {
        let Response::Outputs(outputs) = self.request(Request::Outputs)? else {
            bail!("unexpected reply to Outputs");
        };
        outputs
            .values()
            .find_map(|output| output.logical)
            .map(|logical| (logical.width, logical.height))
            .ok_or_else(|| anyhow!("the session has no output"))
    }

    /// Made when it is first asked for.
    pub fn pointer(&self) -> Result<RefMut<'_, Pointer>> {
        let mut pointer = self.pointer.borrow_mut();
        if pointer.is_none() {
            let size = self.output_size()?;
            *pointer = Some(Pointer::connect(&self.wayland_socket(), size)?);
        }
        Ok(RefMut::map(pointer, |pointer| {
            pointer.as_mut().expect("it was made above")
        }))
    }

    /// The application id of the window that has the focus.
    pub fn focused_app(&self) -> Result<Option<String>> {
        match self.request(Request::FocusedWindow)? {
            Response::FocusedWindow(window) => Ok(window.and_then(|window| window.app_id)),
            other => bail!("unexpected reply to FocusedWindow: {other:?}"),
        }
    }

    fn window_count(&self) -> Result<usize> {
        match self.request(Request::Windows)? {
            Response::Windows(windows) => Ok(windows.len()),
            other => bail!("unexpected reply to Windows: {other:?}"),
        }
    }

    pub fn spawn_window(&self, colour: &str) -> Result<()> {
        self.spawn_debug_window(&["--color", colour])
    }

    pub fn spawn_app_window(&self, colour: &str, app_id: &str) -> Result<()> {
        self.spawn_debug_window(&["--color", colour, "--app-id", app_id])
    }

    /// Runs `gniri debug-window` and waits until niri has mapped the window.
    pub fn spawn_debug_window(&self, arguments: &[&str]) -> Result<()> {
        let before = self.window_count()?;
        let mut command = vec![self.gniri.display().to_string(), "debug-window".to_owned()];
        command.extend(arguments.iter().map(|&argument| argument.to_owned()));
        self.action(Action::Spawn { command })?;
        wait_until("the debug window to open", || {
            Ok(self.window_count()? > before)
        })
    }

    /// See crates/shell/src/ipc.rs.
    fn helper_socket(&self, helper: &str) -> PathBuf {
        self.runtime_dir()
            .join(format!("gniri-{helper}.{}.sock", self.wayland_display))
    }

    /// What a gniri process answers on its socket.
    fn ask(socket: &Path, request: &str) -> Result<serde_json::Value> {
        let mut stream = UnixStream::connect(socket)
            .with_context(|| format!("connecting to {}", socket.display()))?;
        let request_line = format!("{{\"Debug\":{{\"request\":\"{request}\"}}}}\n");
        stream.write_all(request_line.as_bytes())?;
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line)?;
        let mut reply: serde_json::Value =
            serde_json::from_str(&line).context("gniri's reply is not JSON")?;
        if let Some(error) = reply.get("Err") {
            bail!("gniri answered {request} with an error: {error}");
        }
        Ok(reply["Ok"].take())
    }

    /// Has niri start `gniri <subcommand>`, the lock screen or the polkit
    /// agent, and waits until it answers.
    pub fn spawn_helper(&self, subcommand: &str) -> Result<()> {
        let mut arguments = self.gniri_args.clone();
        arguments.push(subcommand.to_owned());
        let command = logged(&self.log(subcommand)?, &self.gniri, &arguments)?;
        self.helper(subcommand, || self.action(Action::Spawn { command }))
    }

    /// The same as a child of this process, for a caller that is to kill it
    /// and for a locked session, where niri starts nothing.
    pub fn start_helper(&self, subcommand: &str) -> Result<Child> {
        let output = File::create(self.log(subcommand)?)?;
        let mut command = Command::new(&self.gniri);
        command
            .args(&self.gniri_args)
            .arg(subcommand)
            .env("WAYLAND_DISPLAY", &self.wayland_display)
            .env("NIRI_SOCKET", &self.niri_socket)
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(output);
        self.environment.apply(&mut command)?;
        self.helper(subcommand, || {
            command
                .spawn()
                .with_context(|| format!("starting gniri {subcommand}"))
        })
    }

    fn helper<T>(&self, subcommand: &str, start: impl FnOnce() -> Result<T>) -> Result<T> {
        let log = self.log(subcommand)?;
        let socket = self.helper_socket(subcommand);
        // One that was killed left its socket behind.
        let _ = fs::remove_file(&socket);
        let started = start()?;
        wait_until(&format!("gniri {subcommand} to start"), || {
            Ok(Self::ask(&socket, "Sync").is_ok())
        })
        .with_context(|| format!("see {}", log.display()))?;
        let mut helpers = self.helpers.borrow_mut();
        if !helpers.iter().any(|helper| helper == subcommand) {
            helpers.push(subcommand.to_owned());
        }
        Ok(started)
    }

    pub fn helper_runs(&self, subcommand: &str) -> bool {
        Self::ask(&self.helper_socket(subcommand), "Sync").is_ok()
    }

    /// The widgets of the shell and of its helpers.
    pub fn dump_tree(&self) -> Result<serde_json::Value> {
        let mut dump = Self::ask(&self.gniri_socket, "DumpTree")?;
        for helper in self.helpers.borrow().iter() {
            // A helper that has done its work is gone, and so are its
            // widgets.
            let Ok(mut other) = Self::ask(&self.helper_socket(helper), "DumpTree") else {
                continue;
            };
            if let (Some(surfaces), Some(more)) = (
                dump["surfaces"].as_array_mut(),
                other["surfaces"].as_array_mut(),
            ) {
                surfaces.append(more);
            }
        }
        Ok(dump)
    }

    pub fn gniri_msg(&self, arguments: &[&str]) -> Result<String> {
        let output = self
            .gniri_msg_command(arguments)
            .output()
            .context("running gniri msg")?;
        if !output.status.success() {
            bail!(
                "gniri msg {} failed: {}",
                arguments.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    pub fn gniri_msg_command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(&self.gniri);
        command
            .arg("msg")
            .args(arguments)
            .env("GNIRI_SOCKET", &self.gniri_socket);
        command
    }

    /// Waits until the shell has drawn what it was told so far.
    pub fn sync(&self) -> Result<()> {
        self.gniri_msg(&["debug", "sync"]).map(drop)
    }

    /// Waits until the session shows the result of everything done so far.
    ///
    /// niri has acted by then, but gniri hears of that a moment later; then
    /// it draws, and niri composites what it drew. Fixtures turn animations
    /// off, so nothing still moves after.
    pub fn settle(&self) -> Result<()> {
        std::thread::sleep(Duration::from_millis(100));
        self.sync()?;
        for helper in self.helpers.borrow().iter() {
            let _ = Self::ask(&self.helper_socket(helper), "Sync");
        }
        std::thread::sleep(Duration::from_millis(200));
        Ok(())
    }

    pub fn client_command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command.env("WAYLAND_DISPLAY", &self.wayland_display);
        self.environment.runtime.apply(&mut command);
        command
    }

    /// In physical pixels, as PNG.
    pub fn screenshot(&self, path: &Path) -> Result<()> {
        // Under a name nobody else writes to, until it is whole.
        let written = path.with_file_name(format!(".{}.png", self.gniri_pid));

        // Before asking, so that the event can't be missed.
        let mut events = self.connect()?;
        events
            .send(Request::EventStream)?
            .map_err(|message| anyhow!("niri refused the event stream: {message}"))?;
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut read_event = events.read_events();
            loop {
                match read_event() {
                    Ok(Event::ScreenshotCaptured { path }) => {
                        if sender.send(path).is_err() {
                            break;
                        }
                    }
                    Ok(_) => {}
                    // An event of a newer niri than this niri-ipc.
                    Err(error) if error.kind() == ErrorKind::InvalidData => {}
                    Err(_) => break,
                }
            }
        });

        let target = written
            .to_str()
            .ok_or_else(|| anyhow!("non-UTF-8 screenshot path"))?;
        self.action(Action::ScreenshotScreen {
            write_to_disk: true,
            show_pointer: false,
            path: Some(target.to_owned()),
        })?;

        let captured = receiver.recv_timeout(SCREENSHOT_TIMEOUT).map_err(|_| {
            anyhow!("niri did not report a screenshot within {SCREENSHOT_TIMEOUT:?}")
        })?;
        if captured.as_deref() != Some(target) {
            bail!("niri saved the screenshot to {captured:?}, expected {target}");
        }

        // The event can precede the file.
        let started = Instant::now();
        while !written.exists() {
            if started.elapsed() > SCREENSHOT_TIMEOUT {
                bail!("{} was never written", written.display());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        fs::rename(&written, path).with_context(|| format!("writing {}", path.display()))
    }

    /// Blocks until the session ends, or quits it once a signal asks this
    /// process to stop.
    pub fn wait(mut self) -> Result<()> {
        self.process.wait_or_stop()?;
        self.quit()
    }

    pub fn quit(mut self) -> Result<()> {
        self.end(Duration::from_secs(5))
    }

    fn end(&mut self, limit: Duration) -> Result<()> {
        // While there is still a compositor to take its leave of.
        self.pointer.take();
        // niri may close the socket before replying; that still means it quit.
        let _ = self.action(Action::Quit {
            skip_confirmation: true,
        });
        let started = Instant::now();
        while self.process.ended()?.is_none() {
            if started.elapsed() > limit {
                bail!("niri did not exit after quit; killed it");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if matches!(self.process.ended(), Ok(None)) {
            let _ = self.end(Duration::from_millis(500));
        }
    }
}

pub fn wait_until(what: &str, done: impl FnMut() -> Result<bool>) -> Result<()> {
    wait_until_within(what, Duration::from_secs(3), done)
}

pub fn wait_until_within(
    what: &str,
    limit: Duration,
    mut done: impl FnMut() -> Result<bool>,
) -> Result<()> {
    let limit = limit * PATIENCE.load(Ordering::Relaxed);
    let started = Instant::now();
    loop {
        if done()? {
            return Ok(());
        }
        if started.elapsed() > limit {
            bail!("timed out waiting for {what}");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

pub fn tail(path: &Path) -> String {
    match fs::read_to_string(path) {
        Ok(text) => {
            let lines: Vec<&str> = text.lines().collect();
            lines[lines.len().saturating_sub(15)..].join("\n")
        }
        Err(error) => format!("(cannot read: {error})"),
    }
}
