// SPDX-License-Identifier: GPL-3.0-or-later

//! Every service's state, in one place, for widgets to subscribe to.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::os::fd::{AsRawFd, OwnedFd};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gniri_config::Config;
use gniri_core::files::on_path;
use gniri_core::{Clock, LocalTime, Scheduler, Store};
use gniri_services::desktop_entry::{DesktopEntry, bare_id};
use gniri_services::keyboard::LayoutNames;
use gniri_services::user::User;
use gniri_services::{
    Bus, Fixture, Link, Model, app_actions, apps, audio, bluetooth, brightness, caffeine, claude,
    events, idle, logind, lyrics, mpris, network, night_light, niri, notifications, power, rfkill,
    search, session, state, toggles, tray,
};
use gtk::glib;
use rustix::io::Errno;
use rustix::time::{
    Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec, timerfd_create,
    timerfd_settime,
};

use crate::dialogs::{Modals, end_session};
use crate::menus::Menus;
use crate::overview::Overview;
use crate::quick_search::QuickSearch;
use crate::settings;

/// Runs store notifications from the GLib main loop.
///
/// Default priority, which is ahead of GTK's layout and drawing: a state
/// change reaches the widgets before the frame that would show it.
struct GlibScheduler;

impl Scheduler for GlibScheduler {
    fn schedule(&self, task: Box<dyn FnOnce()>) {
        glib::idle_add_local_full(glib::Priority::DEFAULT, {
            let mut task = Some(task);
            move || {
                if let Some(task) = task.take() {
                    task();
                }
                glib::ControlFlow::Break
            }
        });
    }
}

/// The scheduler every store of this process shares.
pub fn scheduler() -> Rc<dyn Scheduler> {
    Rc::new(GlibScheduler)
}

/// The system's local time.
pub struct SystemClock;

impl SystemClock {
    /// Seconds since the epoch of a local time.
    pub fn unix_of(time: &LocalTime) -> i64 {
        glib::DateTime::from_local(
            time.year,
            i32::from(time.month),
            i32::from(time.day),
            i32::from(time.hour),
            i32::from(time.minute),
            f64::from(time.second),
        )
        .map_or(0, |time| time.to_unix())
    }

    /// The local time of seconds since the epoch.
    pub fn local_of(unix: i64) -> LocalTime {
        let time = glib::DateTime::from_unix_local(unix)
            .or_else(|_| glib::DateTime::now_local())
            .expect("the local time is representable");
        local_time(&time)
    }

    /// How long it is until just after the clock's next second.
    pub fn until_next_second() -> Duration {
        let into = glib::real_time().rem_euclid(1_000_000) as u64;
        Duration::from_micros(1_000_000 - into) + Duration::from_millis(5)
    }
}

fn local_time(time: &glib::DateTime) -> LocalTime {
    LocalTime {
        year: time.year(),
        month: time.month() as u8,
        day: time.day_of_month() as u8,
        hour: time.hour() as u8,
        minute: time.minute() as u8,
        second: time.second() as u8,
    }
}

impl Clock for SystemClock {
    fn now(&self) -> LocalTime {
        local_time(&glib::DateTime::now_local().expect("the local time is representable"))
    }
}

/// The last commands the shell sent, in order, as text, with when they
/// were sent. Under a fixture nothing else happens to a command, so a test
/// can assert on what a click asked for (`gniri msg debug commands`).
#[derive(Clone, Default)]
pub struct CommandLog(Rc<RefCell<VecDeque<(i64, String)>>>);

impl CommandLog {
    /// About a working day of what a shell sends while nobody touches it,
    /// in about a megabyte.
    const KEPT: usize = 10_000;

    pub fn push(&self, service: &str, command: &dyn std::fmt::Debug) {
        let mut entries = self.0.borrow_mut();
        if entries.len() == Self::KEPT {
            entries.pop_front();
        }
        entries.push_back((glib::real_time(), format!("{service}: {command:?}")));
    }

    /// `{"at", "command"}` for each, oldest first; `at` is local time in
    /// ISO 8601.
    pub fn entries(&self) -> Vec<serde_json::Value> {
        self.0
            .borrow()
            .iter()
            .map(|(at, command)| {
                let micros = glib::TimeSpan::from_microseconds(at.rem_euclid(1_000_000));
                let at = glib::DateTime::from_unix_local(at.div_euclid(1_000_000))
                    .and_then(|at| at.add(micros))
                    .and_then(|at| at.format_iso8601())
                    .map(String::from)
                    .unwrap_or_default();
                serde_json::json!({ "at": at, "command": command })
            })
            .collect()
    }
}

/// One service as widgets see it: state to subscribe to and a way to ask
/// for changes.
pub struct Service<M: Model> {
    pub state: Store<M>,
    send: Box<dyn Fn(M::Command)>,
}

impl<M: Model> Service<M> {
    /// A service with no system behind it: a command only changes the state
    /// the way [`Model::predict`] says, and is logged.
    pub fn fake(
        name: &'static str,
        state: M,
        scheduler: &Rc<dyn Scheduler>,
        log: &CommandLog,
    ) -> Self {
        let state = Store::new(state, Rc::clone(scheduler));
        let send = {
            let (state, log) = (state.clone(), log.clone());
            move |command: M::Command| {
                log.push(name, &command);
                state.update(|current| current.predict(&command));
            }
        };
        Self {
            state,
            send: Box::new(send),
        }
    }

    /// A service fed by a running backend. Commands are predicted at once,
    /// so widgets respond without waiting for the system, and whatever the
    /// backend reports afterwards is the truth. Once the backend has
    /// stopped, commands are dropped instead, and the first one says so.
    pub fn live(
        name: &'static str,
        link: Link<M>,
        scheduler: &Rc<dyn Scheduler>,
        log: &CommandLog,
    ) -> Self
    where
        M: Default,
    {
        Self::live_then(name, link, scheduler, log, || {})
    }

    /// The same, running `ended` once the backend has stopped: its end of
    /// the events is closed.
    pub fn live_then(
        name: &'static str,
        link: Link<M>,
        scheduler: &Rc<dyn Scheduler>,
        log: &CommandLog,
        ended: impl FnOnce() + 'static,
    ) -> Self
    where
        M: Default,
    {
        let state = Store::new(M::default(), Rc::clone(scheduler));
        let Link { events, commands } = link;
        glib::spawn_future_local({
            let state = state.clone();
            async move {
                while let Ok(event) = events.recv().await {
                    state.update(|current| current.apply(event));
                }
                ended();
            }
        });
        let send = {
            let (state, log) = (state.clone(), log.clone());
            let told = Cell::new(false);
            move |command: M::Command| {
                log.push(name, &command);
                // The channel is unbounded: this only fails once the
                // backend has stopped. Then nothing will happen, so the
                // state keeps what the system last said instead of a
                // prediction no event will ever correct.
                if commands.try_send(command.clone()).is_ok() {
                    state.update(|current| current.predict(&command));
                } else if !told.replace(true) {
                    eprintln!(
                        "gniri: {name}: the backend has stopped; dropping {command:?} and every \
                         command after it"
                    );
                }
            }
        };
        Self {
            state,
            send: Box::new(send),
        }
    }

    pub fn send(&self, command: M::Command) {
        (self.send)(command);
    }

    /// Folds in an event as if the backend had reported it. For the debug
    /// interface, which has no system behind it to make things happen.
    pub fn inject(&self, event: M::Event) {
        self.state.update(|current| current.apply(event));
    }
}

pub struct Services {
    /// The config file's settings. They change while the shell runs
    /// ([`Services::reload`]): read them where they are used, and
    /// subscribe where a widget shows one.
    pub config: Store<Config>,
    /// The current time, updated when what the clock shows would change.
    pub time: Store<LocalTime>,
    pub niri: Store<niri::State>,
    /// Where the outputs are, as [`crate::outputs`] finds them.
    pub screens: Store<Vec<niri::Screen>>,
    other_screens: Vec<niri::OtherScreen>,
    /// Absent when gniri is not running under niri.
    pub niri_client: Option<niri::Client>,
    pub power: Service<power::State>,
    pub audio: Service<audio::State>,
    pub network: Service<network::State>,
    /// The password NetworkManager is asking for, while it asks.
    pub network_agent: Service<network::agent::State>,
    pub bluetooth: Service<bluetooth::State>,
    /// What BlueZ is asking about a pairing, while it asks.
    pub bluetooth_agent: Service<bluetooth::agent::State>,
    pub brightness: Service<brightness::State>,
    pub rfkill: Service<rfkill::State>,
    pub session: Service<session::State>,
    pub dark_style: Service<toggles::State>,
    pub night_light: Service<toggles::State>,
    pub do_not_disturb: Service<toggles::State>,
    /// What keeps the screen awake.
    pub caffeine: Service<caffeine::State>,
    /// The seconds left of Caffeine's timer, while one runs
    /// ([`crate::caffeine`]).
    pub caffeine_left: Store<Option<u32>>,
    pub notifications: Service<notifications::State>,
    pub mpris: Service<mpris::State>,
    /// The lyrics of what the bar shows.
    pub lyrics: Service<lyrics::State>,
    pub idle: Service<idle::State>,
    /// The installed applications.
    pub apps: Service<apps::State>,
    /// What the applications that run export on the session bus.
    pub app_actions: Service<app_actions::State>,
    /// The applications that answer the overview's search, and what they
    /// found.
    pub search: Service<search::State>,
    /// The search providers "Hide Search Category" took out, by desktop
    /// entry id: left out beside those the config file leaves out.
    pub search_hidden: Store<Vec<String>>,
    /// How much each application has been used lately.
    pub usage: Store<apps::Usage>,
    /// Which applications were opened from the searches, by what was typed
    /// (`search.learn`).
    pub choices: Store<apps::Choices>,
    /// The calendar's events.
    pub events: Service<events::State>,
    /// The places there are world clocks for.
    pub world_clocks: Store<Vec<gniri_services::world_clocks::Clock>>,
    /// Claude Code's sessions.
    pub claude: Service<claude::State>,
    /// Which window each Ghostty surface was found in, by surface
    /// ([`crate::claude::window`]).
    pub claude_windows: Store<crate::claude::window::Learned>,
    /// What the card Claude's questions pop up on shows.
    pub claude_card: Store<crate::claude::card::Card>,
    /// The applications' indicators.
    pub tray: Service<tray::State>,
    /// Where indicators were dragged to.
    pub tray_arrangement: Store<tray::Arrangement>,
    /// Keeps `world_clocks` following GNOME Clocks' setting.
    _world_clocks_watch: Vec<gtk::gio::Settings>,
    /// Which menu is open, and where.
    pub menus: Store<Menus>,
    /// What shows on top of niri's overview while it is open.
    pub overview: Store<Overview>,
    /// The quick search, and where it is open.
    pub quick_search: Store<QuickSearch>,
    /// The dialog that asks before logging out, restarting or powering
    /// off, while it is open.
    pub end_session: Store<Option<end_session::Kind>>,
    /// The dialogs that are open, the shell's and the polkit agent's: what
    /// is under them lets go of the keyboard.
    pub modals: Store<Modals>,
    /// Who is logged in.
    pub user: User,
    pub commands: CommandLog,
    /// True under a fixture: nothing the shell does may reach the system.
    pub sandboxed: bool,
    /// The settings application, if it is configured and installed.
    settings_program: RefCell<Option<String>>,
    /// Changes Night Light's colour while it runs.
    night_light_tuner: night_light::backend::Tuner,
    /// Keeps `time` current; absent while a fixture has it stand still.
    ticker: Option<Ticker>,
    layout_names: OnceCell<LayoutNames>,
    /// Has the lyrics looked up of what plays.
    _songs: RefCell<Vec<gniri_core::Subscription>>,
    /// Keeps the notification state in step with the Do Not Disturb toggle.
    _do_not_disturb_link: gniri_core::Subscription,
    /// Writes what is to be found again after a restart to the state file.
    _saving: RefCell<Vec<gniri_core::Subscription>>,
}

impl Services {
    /// Starts every service. With a fixture the clock is frozen at its time,
    /// every service takes its state from it and no backend runs.
    ///
    /// `locker_arguments` are what the screen locker is started with
    /// before its subcommand: the options that make it read the same
    /// configuration as this process.
    ///
    /// `niri_lost` runs once if niri's event stream cannot be had or ends.
    pub fn start(
        config: Config,
        fixture: Option<Fixture>,
        locker_arguments: Vec<String>,
        niri_lost: impl FnOnce() + 'static,
    ) -> Rc<Self> {
        let scheduler = scheduler();
        let log = CommandLog::default();

        let fixed = fixture.as_ref().and_then(|fixture| {
            fixture.clock().unwrap_or_else(|error| {
                eprintln!("gniri: fixture {error}");
                None
            })
        });
        let time = match fixed {
            Some(clock) => Store::new(clock.now(), Rc::clone(&scheduler)),
            None => Store::new(SystemClock.now(), Rc::clone(&scheduler)),
        };
        // A scene's clock stands still.
        let ticker = fixed
            .is_none()
            .then(|| Ticker::start(time.clone(), config.clock.show_seconds));

        let niri = Store::new(niri::State::default(), Rc::clone(&scheduler));
        let screens = Store::new(Vec::new(), Rc::clone(&scheduler));
        let other_screens = fixture
            .as_ref()
            .map(|fixture| fixture.other_screens.clone())
            .unwrap_or_default();
        let socket = niri::socket_path();
        match &socket {
            Some(socket) => follow_niri(
                niri.clone(),
                niri::watch(socket),
                other_screens.clone(),
                niri_lost,
            ),
            None => eprintln!("gniri: NIRI_SOCKET is not set; workspaces will not be shown"),
        }

        let sandboxed = fixture.is_some();
        let settings_program = RefCell::new(settings_program(&config, sandboxed));
        let menus = Store::new(Menus::default(), Rc::clone(&scheduler));
        let overview = Store::new(Overview::default(), Rc::clone(&scheduler));
        let end_session = Store::new(None, Rc::clone(&scheduler));
        let (scheduler, log_ref) = (&scheduler, &log);
        let services = match fixture {
            Some(fixture) => {
                let do_not_disturb =
                    Service::fake("do-not-disturb", fixture.do_not_disturb, scheduler, log_ref);
                let notifications =
                    Service::fake("notifications", fixture.notifications, scheduler, log_ref);
                let link = link_do_not_disturb(&do_not_disturb, &notifications);
                let apps = Service::fake(
                    "apps",
                    apps::State {
                        layout: fixture.apps.layout,
                        ..apps::State::default()
                    },
                    scheduler,
                    log_ref,
                );
                // Through the event, which puts a scene's list in order.
                apps.inject(apps::Event::Installed(Arc::unwrap_or_clone(
                    fixture.apps.installed,
                )));
                Self {
                    apps,
                    app_actions: Service::fake(
                        "app-actions",
                        fixture.app_actions,
                        scheduler,
                        log_ref,
                    ),
                    events: Service::fake(
                        "events",
                        scene_events(&fixture.events),
                        scheduler,
                        log_ref,
                    ),
                    world_clocks: Store::new(fixture.world_clocks, Rc::clone(scheduler)),
                    _world_clocks_watch: Vec::new(),
                    claude: Service::fake("claude", fixture.claude, scheduler, log_ref),
                    claude_windows: Store::new(Default::default(), Rc::clone(scheduler)),
                    claude_card: Store::new(Default::default(), Rc::clone(scheduler)),
                    tray: Service::fake("tray", fixture.tray, scheduler, log_ref),
                    tray_arrangement: Store::new(fixture.tray_arrangement, Rc::clone(scheduler)),
                    search: Service::live(
                        "search",
                        canned_search(
                            fixture.search,
                            search_options(&config, &fixture.search_hidden),
                        ),
                        scheduler,
                        log_ref,
                    ),
                    search_hidden: Store::new(fixture.search_hidden, Rc::clone(scheduler)),
                    usage: Store::new(fixture.usage, Rc::clone(scheduler)),
                    choices: Store::new(fixture.choices, Rc::clone(scheduler)),
                    power: Service::fake("power", fixture.power, scheduler, log_ref),
                    audio: Service::fake("audio", fixture.audio, scheduler, log_ref),
                    network: Service::fake("network", fixture.network, scheduler, log_ref),
                    network_agent: Service::fake(
                        "network-agent",
                        fixture.network_agent,
                        scheduler,
                        log_ref,
                    ),
                    bluetooth: Service::fake("bluetooth", fixture.bluetooth, scheduler, log_ref),
                    bluetooth_agent: Service::fake(
                        "bluetooth-agent",
                        fixture.bluetooth_agent,
                        scheduler,
                        log_ref,
                    ),
                    brightness: Service::fake("brightness", fixture.brightness, scheduler, log_ref),
                    rfkill: Service::fake("rfkill", fixture.rfkill, scheduler, log_ref),
                    session: Service::fake("session", fixture.session, scheduler, log_ref),
                    dark_style: Service::fake("dark-style", fixture.dark_style, scheduler, log_ref),
                    night_light: Service::fake(
                        "night-light",
                        fixture.night_light,
                        scheduler,
                        log_ref,
                    ),
                    do_not_disturb,
                    caffeine: Service::fake("caffeine", fixture.caffeine, scheduler, log_ref),
                    caffeine_left: Store::new(None, Rc::clone(scheduler)),
                    notifications,
                    mpris: Service::fake("mpris", fixture.mpris, scheduler, log_ref),
                    lyrics: Service::fake("lyrics", fixture.lyrics, scheduler, log_ref),
                    idle: Service::fake("idle", fixture.idle, scheduler, log_ref),
                    user: fixture.user,
                    _songs: RefCell::default(),
                    _do_not_disturb_link: link,
                    _saving: RefCell::default(),
                    config: Store::new(config, Rc::clone(scheduler)),
                    night_light_tuner: night_light::backend::Tuner::default(),
                    ticker,
                    time,
                    niri,
                    screens,
                    other_screens,
                    niri_client: socket.map(niri::Client::new),
                    menus,
                    overview,
                    quick_search: Store::new(QuickSearch::default(), Rc::clone(scheduler)),
                    end_session,
                    modals: Store::new(Modals::default(), Rc::clone(scheduler)),
                    commands: log.clone(),
                    sandboxed,
                    settings_program,
                    layout_names: OnceCell::new(),
                }
            }
            None => {
                let mut bus = Bus::system();
                let power = bus.add("power", power::backend::run);
                let network = bus.add("network", network::backend::run);
                let network_agent = bus.add("network agent", network::agent::backend::run);
                let bluetooth = bus.add("bluetooth", bluetooth::backend::run);
                let bluetooth_agent = bus.add("bluetooth agent", bluetooth::agent::backend::run);
                let brightness = bus.add("brightness", brightness::backend::run);
                let session = bus.add("session", {
                    let options = session::backend::Options {
                        session_id: logind::session_id_from_env(),
                        lock_on_suspend: config.lock.on_suspend,
                    };
                    let locker = session::locker::Process::this_program(locker_arguments);
                    move |connection, events, commands| {
                        session::backend::run(
                            connection,
                            events,
                            commands,
                            Box::new(locker),
                            options,
                        )
                    }
                });
                bus.start();

                let mut session_bus = Bus::session();
                let notifications =
                    session_bus.add("notifications", |connection, events, commands| {
                        notifications::backend::run(connection, events, commands, || {
                            SystemClock.now()
                        })
                    });
                let mpris = session_bus.add("mpris", mpris::backend::run);
                let calendar = session_bus.add("events", events::backend::run);
                let world_clocks = Store::new(Vec::new(), Rc::clone(scheduler));
                let world_clocks_watch = settings::world_clocks(&world_clocks);
                // What the shell set itself the last time it ran.
                let saved = state::default_path()
                    .map(|path| state::load(&path))
                    .unwrap_or_default();
                let search = {
                    let options = search_options(&config, &saved.search_hidden);
                    session_bus.add("search", move |connection, events, commands| {
                        search::backend::run(connection, events, commands, options)
                    })
                };
                let search = Service::live("search", search, scheduler, log_ref);
                let app_actions = session_bus.add("app actions", app_actions::backend::run);
                let tray = session_bus.add("tray", tray::backend::run);
                let caffeine = session_bus.add("caffeine", caffeine::backend::run);
                let (night_light, night_light_tuner) =
                    night_light::backend::spawn(config.night_light.temperature);
                session_bus.start();
                let notifications =
                    Service::live("notifications", notifications, scheduler, log_ref);
                // GNOME keeps this in a setting; here it is in the state
                // file.
                let do_not_disturb = Service::fake(
                    "do-not-disturb",
                    toggles::State {
                        available: true,
                        on: saved.do_not_disturb,
                    },
                    scheduler,
                    log_ref,
                );
                let link = link_do_not_disturb(&do_not_disturb, &notifications);
                let apps = Service::live("apps", apps::backend::spawn(), scheduler, log_ref);
                apps.state
                    .update(|state| state.layout = saved.apps.clone().unwrap_or_default());
                let night_light = Service::live("night-light", night_light, scheduler, log_ref);
                if saved.night_light {
                    night_light.send(toggles::Command::Set(true));
                }
                let caffeine = Service::live("caffeine", caffeine, scheduler, log_ref);
                // A timer goes on from where it was, unless it has run out
                // since.
                if let Some(on) = saved.caffeine.filter(|on| {
                    config.caffeine.restore
                        && on
                            .timer
                            .is_none_or(|timer| timer.left(unix_now()).is_some())
                }) {
                    caffeine.send(caffeine::Command::Switch(Some(on)));
                }
                Self {
                    apps,
                    app_actions: Service::live("app-actions", app_actions, scheduler, log_ref),
                    events: Service::live("events", calendar, scheduler, log_ref),
                    world_clocks,
                    _world_clocks_watch: world_clocks_watch,
                    claude: Service::live("claude", claude::backend::spawn(), scheduler, log_ref),
                    claude_windows: Store::new(Default::default(), Rc::clone(scheduler)),
                    claude_card: Store::new(Default::default(), Rc::clone(scheduler)),
                    tray: Service::live("tray", tray, scheduler, log_ref),
                    tray_arrangement: Store::new(saved.tray.clone(), Rc::clone(scheduler)),
                    search,
                    search_hidden: Store::new(saved.search_hidden.clone(), Rc::clone(scheduler)),
                    usage: Store::new(saved.usage.clone(), Rc::clone(scheduler)),
                    choices: Store::new(saved.choices.clone(), Rc::clone(scheduler)),
                    power: Service::live("power", power, scheduler, log_ref),
                    audio: Service::live("audio", audio::backend::spawn(), scheduler, log_ref),
                    network: Service::live("network", network, scheduler, log_ref),
                    network_agent: Service::live(
                        "network-agent",
                        network_agent,
                        scheduler,
                        log_ref,
                    ),
                    bluetooth: Service::live("bluetooth", bluetooth, scheduler, log_ref),
                    bluetooth_agent: Service::live(
                        "bluetooth-agent",
                        bluetooth_agent,
                        scheduler,
                        log_ref,
                    ),
                    brightness: Service::live("brightness", brightness, scheduler, log_ref),
                    rfkill: Service::live("rfkill", rfkill::backend::spawn(), scheduler, log_ref),
                    session: Service::live("session", session, scheduler, log_ref),
                    dark_style: Service::live(
                        "dark-style",
                        settings::dark_style(),
                        scheduler,
                        log_ref,
                    ),
                    night_light,
                    night_light_tuner,
                    do_not_disturb,
                    caffeine,
                    caffeine_left: Store::new(None, Rc::clone(scheduler)),
                    notifications,
                    mpris: Service::live("mpris", mpris, scheduler, log_ref),
                    lyrics: Service::live("lyrics", lyrics::backend::spawn(), scheduler, log_ref),
                    idle: Service::live(
                        "idle",
                        idle::backend::spawn(idle::timers(&idle_settings(&config))),
                        scheduler,
                        log_ref,
                    ),
                    user: User::current(),
                    _songs: RefCell::default(),
                    _do_not_disturb_link: link,
                    _saving: RefCell::default(),
                    config: Store::new(config, Rc::clone(scheduler)),
                    ticker,
                    time,
                    niri,
                    screens,
                    other_screens,
                    niri_client: socket.map(niri::Client::new),
                    menus,
                    overview,
                    quick_search: Store::new(QuickSearch::default(), Rc::clone(scheduler)),
                    end_session,
                    modals: Store::new(Modals::default(), Rc::clone(scheduler)),
                    commands: log.clone(),
                    sandboxed,
                    settings_program,
                    layout_names: OnceCell::new(),
                }
            }
        };
        let services = Rc::new(services);
        services.follow_songs();
        if !services.sandboxed
            && let Some(path) = state::default_path()
        {
            services.keep_saving(path);
        }
        services
    }

    /// Asks for the lyrics of the song the bar shows, while it shows them.
    fn follow_songs(self: &Rc<Self>) {
        let look = {
            let services = Rc::downgrade(self);
            let asked = RefCell::new(lyrics::Command::Stop);
            move || {
                let Some(services) = services.upgrade() else {
                    return;
                };
                let providers = services.config.with(lyrics_providers);
                let song = services
                    .mpris
                    .state
                    .with(|state| state.current().and_then(lyrics::Song::of))
                    .filter(|_| !providers.is_empty());
                let command = match song {
                    Some(song) => lyrics::Command::Look { song, providers },
                    None => lyrics::Command::Stop,
                };
                if *asked.borrow() != command {
                    asked.replace(command.clone());
                    services.lyrics.send(command);
                }
            }
        };
        let look: Rc<dyn Fn()> = Rc::new(look);
        self._songs.replace(vec![
            self.mpris
                .state
                .select(|state| state.current().and_then(lyrics::Song::of), {
                    let look = Rc::clone(&look);
                    move |_| look()
                }),
            self.config.select(lyrics_providers, move |_| look()),
        ]);
    }

    /// Writes the state file whenever something in it changes. Under a
    /// fixture nothing is written: a scene's state is the scene's.
    fn keep_saving(self: &Rc<Self>, path: std::path::PathBuf) {
        let changes = state::keep(path);
        let save = {
            let services = Rc::downgrade(self);
            move || {
                let Some(services) = services.upgrade() else {
                    return;
                };
                let layout = services.apps.state.with(|apps| apps.layout.clone());
                let night_light = services
                    .night_light
                    .state
                    .with(|state| state.available.then_some(state.on));
                let now = state::Saved {
                    do_not_disturb: services.do_not_disturb.state.with(|state| state.on),
                    night_light: night_light.unwrap_or_default(),
                    caffeine: services
                        .caffeine
                        .state
                        .with(|state| state.on)
                        .filter(|_| services.config.with(|config| config.caffeine.restore)),
                    apps: (layout != apps::Layout::default()).then_some(layout),
                    search_hidden: services.search_hidden.get(),
                    usage: services.usage.get(),
                    choices: services.choices.get(),
                    tray: services.tray_arrangement.get(),
                };
                let _ = changes.send(Box::new(move |saved| {
                    *saved = state::Saved {
                        // While it is not available nothing says whether it
                        // was on.
                        night_light: night_light.unwrap_or(saved.night_light),
                        ..now
                    };
                }));
            }
        };
        // `select` calls back at once with the present value; that is no
        // change to write down.
        let after_first = |save: Rc<dyn Fn()>| {
            let first = Cell::new(true);
            move || {
                if !first.replace(false) {
                    save();
                }
            }
        };
        let save: Rc<dyn Fn()> = Rc::new(save);
        let subscriptions = vec![
            self.apps.state.select(|apps| apps.layout.clone(), {
                let save = after_first(Rc::clone(&save));
                move |_| save()
            }),
            self.do_not_disturb.state.select(|state| state.on, {
                let save = after_first(Rc::clone(&save));
                move |_| save()
            }),
            self.caffeine.state.select(|state| state.on, {
                let save = after_first(Rc::clone(&save));
                move |_| save()
            }),
            self.config.select(|config| config.caffeine.restore, {
                let save = after_first(Rc::clone(&save));
                move |_| save()
            }),
            self.search_hidden.select(Clone::clone, {
                let save = after_first(Rc::clone(&save));
                move |_| save()
            }),
            self.usage.select(Clone::clone, {
                let save = after_first(Rc::clone(&save));
                move |_| save()
            }),
            self.choices.select(Clone::clone, {
                let save = after_first(Rc::clone(&save));
                move |_| save()
            }),
            self.tray_arrangement.select(Clone::clone, {
                let save = after_first(Rc::clone(&save));
                move |_| save()
            }),
            self.night_light
                .state
                .select(|state| state.available.then_some(state.on), {
                    let save = after_first(Rc::clone(&save));
                    move |_| save()
                }),
        ];
        self._saving.replace(subscriptions);
    }

    /// The dash's applications: the config file's list, or what the user
    /// has dragged it into since.
    pub fn favorites(&self) -> Vec<String> {
        let config = self.config.with(|config| config.dash.favorites.clone());
        self.apps.state.with(|apps| apps.favorites(&config))
    }

    /// Takes a new arrangement of the applications into use.
    pub fn arrange(&self, layout: apps::Layout) {
        if self.apps.state.with(|apps| apps.layout != layout) {
            self.apps.send(apps::Command::Arrange(layout));
        }
    }

    /// Takes a changed config file's settings into use.
    ///
    /// What widgets show follows through [`Services::config`]; the
    /// backends that were started with a setting are told its new value.
    /// Under a fixture those are stand-ins, and the commands are only
    /// logged.
    pub fn reload(&self, config: Config) {
        let old = self.config.get();
        if config == old {
            return;
        }
        if (&config.idle, config.lock.automatic, config.lock.delay)
            != (&old.idle, old.lock.automatic, old.lock.delay)
        {
            let timers = idle::timers(&idle_settings(&config));
            self.idle.send(idle::Command::SetTimers(timers));
        }
        if config.lock.on_suspend != old.lock.on_suspend {
            self.session
                .send(session::Command::SetLockOnSuspend(config.lock.on_suspend));
        }
        if config.night_light != old.night_light {
            self.commands.push(
                "night-light",
                &format_args!("SetTemperature({})", config.night_light.temperature),
            );
            self.night_light_tuner
                .set_temperature(config.night_light.temperature);
        }
        if config.search != old.search {
            let hidden = self.search_hidden.get();
            self.search
                .send(search::Command::Configure(search_options(&config, &hidden)));
        }
        if config.clock.show_seconds != old.clock.show_seconds
            && let Some(ticker) = &self.ticker
        {
            ticker.set_pace(config.clock.show_seconds);
        }
        if config.commands != old.commands {
            self.settings_program
                .replace(settings_program(&config, self.sandboxed));
        }
        self.config.set(config);
    }

    /// The XKB registry's short layout names, read on first use: most people
    /// have one layout and never need it.
    pub fn layout_names(&self) -> &LayoutNames {
        self.layout_names.get_or_init(LayoutNames::load_system)
    }

    /// Whether there is a settings application to open.
    pub fn has_settings(&self) -> bool {
        self.settings_program.borrow().is_some()
    }

    /// Closes any open menu and opens `panel` of the settings application
    /// (its main window for an empty `panel`).
    pub fn open_settings(&self, panel: &str) {
        self.menus.update(|menus| menus.close());
        let Some(program) = self.settings_program.borrow().clone() else {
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
        match std::process::Command::new(program).args(arguments).spawn() {
            // Wait for it on a thread of its own, so it does not stay
            // behind as a zombie when it exits.
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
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
    pub fn run_in_terminal(&self, folder: &std::path::Path, command: &[&str]) -> bool {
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

    /// Gives a window the keyboard focus, on whatever workspace it is.
    pub fn focus_window(&self, id: u64) {
        self.commands
            .push("niri", &format_args!("FocusWindow({id})"));
        if let Some(client) = &self.niri_client
            && let Err(error) = client.focus_window(id)
        {
            eprintln!("gniri: cannot focus a window: {error}");
        }
    }

    /// Shows a workspace, on whatever output it is.
    pub fn focus_workspace(&self, id: u64) {
        self.commands
            .push("niri", &format_args!("FocusWorkspace({id})"));
        if let Some(client) = &self.niri_client
            && let Err(error) = client.focus_workspace(id)
        {
            eprintln!("gniri: cannot switch workspace: {error}");
        }
    }

    pub fn set_screens(&self, mut screens: Vec<niri::Screen>) {
        screens.extend(self.other_screens.iter().map(|other| other.screen.clone()));
        if self.screens.with(|current| *current != screens) {
            self.screens.set(screens);
        }
    }

    /// Marks a window as wanting the user in niri, or no longer.
    pub fn set_window_urgent(&self, id: u64, urgent: bool) {
        let action = if urgent {
            niri_ipc::Action::SetWindowUrgent { id }
        } else {
            niri_ipc::Action::UnsetWindowUrgent { id }
        };
        self.commands.push("niri", &action);
        self.niri_action(action);
    }

    /// Now, in seconds since the epoch, by the shell's clock: a scene's
    /// stands still.
    pub fn now(&self) -> i64 {
        SystemClock::unix_of(&self.time.get())
    }

    /// The same to the second, which [`Services::time`] only is while the
    /// clock shows seconds.
    pub fn unix_now(&self) -> i64 {
        if self.sandboxed {
            self.now()
        } else {
            unix_now()
        }
    }

    /// Counts a use of an application, for the recent applications and
    /// the order of a search's matches.
    pub fn note_used(&self, id: &str) {
        let now = self.now();
        self.usage.update(|usage| usage.note(id, now));
    }

    /// Remembers that the application `id` was opened from a search with
    /// `query` typed, for it to be first the next time, unless the config
    /// file says not to.
    pub fn note_chosen(&self, query: &str, id: &str) {
        if self.config.with(|config| config.search.learn) {
            let now = self.now();
            self.choices.update(|choices| choices.note(query, id, now));
        }
    }

    /// What the searches order applications by.
    pub fn with_habits<R>(&self, read: impl FnOnce(apps::Habits<'_>) -> R) -> R {
        let now = self.now();
        self.usage.with(|usage| {
            self.choices.with(|choices| {
                read(apps::Habits {
                    usage,
                    choices,
                    now,
                })
            })
        })
    }

    /// Takes a search provider out of the searches ("Hide Search
    /// Category"), or with `hidden` false puts it back.
    pub fn set_search_hidden(&self, provider: &str, hidden: bool) {
        self.search_hidden.update(|list| {
            list.retain(|other| other != provider);
            if hidden {
                list.push(provider.to_owned());
            }
        });
    }

    /// Puts `text` on the clipboard. Under a fixture it is only logged:
    /// the session's clipboard is not a scene's to change.
    pub fn copy(&self, text: &str) {
        self.commands.push("clipboard", &text);
        if self.sandboxed {
            return;
        }
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::gdk::prelude::DisplayExt::clipboard(&display).set_text(text);
        }
    }

    /// Asks a window to close, as its own close button would.
    pub fn close_window(&self, id: u64) {
        self.commands
            .push("niri", &format_args!("CloseWindow({id})"));
        self.niri_action(niri_ipc::Action::CloseWindow { id: Some(id) });
    }

    /// Closes niri's overview, and with it everything gniri shows on it.
    pub fn close_overview(&self) {
        self.niri_action(niri_ipc::Action::CloseOverview {});
    }

    /// Sends an action to niri, reporting a failure on stderr.
    pub fn niri_action(&self, action: niri_ipc::Action) {
        if let Some(client) = &self.niri_client
            && let Err(error) = client.action(action)
        {
            eprintln!("gniri: niri refused an action: {error}");
        }
    }

    /// An action that would end or blank a test's own session: under a
    /// fixture it is only logged.
    fn drastic_niri_action(&self, action: niri_ipc::Action) {
        self.commands.push("niri", &action);
        if !self.sandboxed {
            self.niri_action(action);
        }
    }

    /// Ends the session: niri quits, and with it everything it started.
    pub fn log_out(&self) {
        self.drastic_niri_action(niri_ipc::Action::Quit {
            skip_confirmation: true,
        });
    }

    /// Turns every screen off until the next input.
    pub fn power_off_monitors(&self) {
        self.drastic_niri_action(niri_ipc::Action::PowerOffMonitors {});
    }

    /// Turns the screens back on.
    pub fn power_on_monitors(&self) {
        self.drastic_niri_action(niri_ipc::Action::PowerOnMonitors {});
    }
}

/// The system's time, in seconds since the epoch.
fn unix_now() -> i64 {
    glib::DateTime::now_utc().map_or(0, |now| now.to_unix())
}

/// The settings application to start: the configured one, if it is
/// installed. Under a fixture the program is never started, so it need not
/// be installed for its buttons to show.
fn settings_program(config: &Config, sandboxed: bool) -> Option<String> {
    Some(config.commands.settings.clone())
        .filter(|program| !program.is_empty() && (sandboxed || on_path(program)))
}

/// The `[search]` settings as the search service takes them, with the
/// providers that were hidden from the search left out too.
pub fn search_options(config: &Config, hidden: &[String]) -> search::Options {
    search::Options {
        enabled: config.search.providers,
        disabled: config
            .search
            .disabled
            .iter()
            .chain(hidden)
            .cloned()
            .collect(),
    }
}

/// The `[idle]` and `[lock]` settings as the idle service takes them.
fn idle_settings(config: &Config) -> idle::Settings {
    idle::Settings {
        blank_after: (config.idle.blank_after > 0)
            .then(|| Duration::from_secs(u64::from(config.idle.blank_after))),
        dim: config.idle.dim,
        lock: config.lock.automatic,
        lock_delay: Duration::from_secs(u64::from(config.lock.delay)),
    }
}

/// Who is asked for lyrics: nobody while none would show.
fn lyrics_providers(config: &Config) -> Vec<lyrics::Provider> {
    use gniri_config::LyricsProvider;
    if !config.panel.media || !config.lyrics.enabled {
        return Vec::new();
    }
    let provider = |provider: &LyricsProvider| match provider {
        LyricsProvider::Lrclib => lyrics::Provider::Lrclib,
        LyricsProvider::Lyricsplus => lyrics::Provider::LyricsPlus,
        LyricsProvider::BetterLyrics => lyrics::Provider::BetterLyrics,
    };
    config.lyrics.providers.iter().map(provider).collect()
}

/// Makes the notification state follow the Do Not Disturb toggle, from the
/// toggle's present value on.
fn link_do_not_disturb(
    toggle: &Service<toggles::State>,
    notifications: &Service<notifications::State>,
) -> gniri_core::Subscription {
    let notifications = notifications.state.clone();
    toggle.state.select(
        |state| state.on,
        move |on| notifications.update(|state| state.do_not_disturb = *on),
    )
}

/// A scene's events, at the times it gives in the session's time zone.
fn scene_events(scene: &events::Fixture) -> events::State {
    let unix = |text: &str| {
        LocalTime::parse(text)
            .map(|time| SystemClock::unix_of(&time))
            .unwrap_or_else(|error| {
                eprintln!("gniri: fixture events: {error}");
                0
            })
    };
    events::State {
        has_calendars: scene.has_calendars,
        events: scene
            .events
            .iter()
            .enumerate()
            .map(|(index, event)| events::CalendarEvent {
                id: format!("scene\n{index}\n"),
                summary: event.summary.clone(),
                start: unix(&event.start),
                end: unix(&event.end),
            })
            .collect(),
        range: None,
    }
}

/// A stand-in for the search providers under a fixture: whatever is
/// searched for, each provider of the scene answers with the results the
/// scene gives it, the first few of them unless all are wanted. Those
/// `options` leave out are left out, as the backend leaves them out.
fn canned_search(canned: search::State, options: search::Options) -> Link<search::State> {
    let (link, events, commands) = Link::new();
    glib::spawn_future_local(async move {
        let asked = |options: &search::Options| -> Vec<search::Provider> {
            let left_out = |id: &str| options.disabled.iter().any(|other| bare_id(other) == id);
            canned
                .providers
                .iter()
                .filter(|provider| options.enabled && !left_out(&provider.id))
                .cloned()
                .collect()
        };
        let announce = |providers: &[search::Provider]| {
            search::Event::Providers(
                providers
                    .iter()
                    .map(|provider| search::ProviderInfo {
                        id: provider.id.clone(),
                        name: provider.name.clone(),
                        icon: provider.icon.clone(),
                    })
                    .collect(),
            )
        };
        let mut providers = asked(&options);
        let _ = events.send(announce(&providers)).await;
        let mut terms: Vec<String> = Vec::new();
        let mut expanded: Option<String> = None;
        let answer = |provider: &search::Provider, terms: &[String], all: bool| {
            let limit = if all {
                search::ALL_RESULTS
            } else {
                search::MAX_RESULTS
            };
            search::Event::Results {
                terms: terms.to_vec(),
                provider: provider.id.clone(),
                results: provider.results.iter().take(limit).cloned().collect(),
                total: provider.total.max(provider.results.len()),
            }
        };
        while let Ok(command) = commands.recv().await {
            match command {
                // As the backend does, the providers that are asked now
                // are asked what is being searched for.
                search::Command::Configure(options) => {
                    providers = asked(&options);
                    let _ = events.send(announce(&providers)).await;
                    if !terms.is_empty() {
                        for provider in &providers {
                            let all = expanded.as_ref() == Some(&provider.id);
                            let _ = events.send(answer(provider, &terms, all)).await;
                        }
                    }
                }
                search::Command::Search(new_terms) => {
                    terms = new_terms;
                    if terms.is_empty() {
                        continue;
                    }
                    for provider in &providers {
                        let all = expanded.as_ref() == Some(&provider.id);
                        let _ = events.send(answer(provider, &terms, all)).await;
                    }
                }
                search::Command::Expand(provider) => {
                    expanded = provider;
                    let wanted = providers
                        .iter()
                        .find(|provider| expanded.as_ref() == Some(&provider.id));
                    if let Some(provider) = wanted.filter(|_| !terms.is_empty()) {
                        let _ = events.send(answer(provider, &terms, true)).await;
                    }
                }
                _ => {}
            }
        }
    });
    link
}

/// Keeps a clock's time current.
pub struct Ticker {
    tick: Rc<Tick>,
    source: Option<glib::SourceId>,
}

/// By an alarm of the system's clock. A timeout of the main loop's would
/// stand still while the machine sleeps, and not hear of a clock that is set:
/// the alarm rings for both, as well as on time.
struct Tick {
    time: Store<LocalTime>,
    every_second: Cell<bool>,
    alarm: OwnedFd,
}

impl Ticker {
    /// Updates `time` at each minute boundary, or at each second's with
    /// `every_second`: when what the clock shows would change.
    pub fn start(time: Store<LocalTime>, every_second: bool) -> Self {
        let alarm = timerfd_create(
            TimerfdClockId::Realtime,
            TimerfdFlags::CLOEXEC | TimerfdFlags::NONBLOCK,
        )
        .expect("the system has timers");
        let descriptor = alarm.as_raw_fd();
        let tick = Rc::new(Tick {
            time,
            every_second: Cell::new(every_second),
            alarm,
        });
        tick.run();
        let source = glib_unix::unix_fd_add_local(descriptor, glib::IOCondition::IN, {
            let tick = Rc::clone(&tick);
            move |_, _| tick.run()
        });
        Self {
            tick,
            source: Some(source),
        }
    }

    /// Goes on at the other pace.
    pub fn set_pace(&self, every_second: bool) {
        self.tick.every_second.set(every_second);
        self.tick.run();
    }
}

impl Drop for Ticker {
    fn drop(&mut self) {
        if let Some(source) = self.source.take() {
            source.remove();
        }
    }
}

impl Tick {
    /// Takes the time, and sets the alarm for when it next changes. That also
    /// silences an alarm that rings.
    fn run(&self) -> glib::ControlFlow {
        loop {
            let now = glib::DateTime::now_local().expect("the local time is representable");
            self.time.set(local_time(&now));
            let left = if self.every_second.get() {
                1
            } else {
                60 - now.second()
            };
            let at = Itimerspec {
                it_interval: Timespec::default(),
                it_value: Timespec {
                    tv_sec: now.to_unix() + i64::from(left),
                    tv_nsec: 0,
                },
            };
            let flags = TimerfdTimerFlags::ABSTIME | TimerfdTimerFlags::CANCEL_ON_SET;
            match timerfd_settime(&self.alarm, flags, &at) {
                Ok(_) => return glib::ControlFlow::Continue,
                // The clock was set since it was read.
                Err(Errno::CANCELED) => {}
                Err(error) => {
                    eprintln!("gniri: the clock stands still: {error}");
                    return glib::ControlFlow::Break;
                }
            }
        }
    }
}

fn follow_niri(
    store: Store<niri::State>,
    messages: async_channel::Receiver<niri::Message>,
    others: Vec<niri::OtherScreen>,
    lost: impl FnOnce() + 'static,
) {
    glib::spawn_future_local(async move {
        let mut tracker = niri::Tracker::default();
        while let Ok(first) = messages.recv().await {
            // One change in niri is often several events.
            let queued = std::iter::from_fn(|| messages.try_recv().ok());
            let mut disconnected = None;
            for message in std::iter::once(first).chain(queued) {
                match message {
                    niri::Message::Event(event) => tracker.apply(event),
                    niri::Message::Disconnected(reason) => disconnected = Some(reason),
                }
            }
            let mut state = tracker.state();
            niri::OtherScreen::add(&others, &mut state);
            state.connected = disconnected.is_none();
            store.set(state);
            if let Some(reason) = disconnected {
                eprintln!("gniri: lost the niri event stream: {reason}");
                lost();
                break;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_log_keeps_the_latest_commands_with_when_they_were_sent() {
        let log = CommandLog::default();
        for number in 0..=CommandLog::KEPT {
            log.push("test", &number);
        }
        let entries = log.entries();
        assert_eq!(entries.len(), CommandLog::KEPT);
        assert_eq!(entries[0]["command"], "test: 1");
        assert_eq!(
            entries[CommandLog::KEPT - 1]["command"],
            format!("test: {}", CommandLog::KEPT)
        );
        let at = entries[0]["at"].as_str().unwrap();
        assert!(glib::DateTime::from_iso8601(at, None).is_ok(), "{at}");
    }
}
