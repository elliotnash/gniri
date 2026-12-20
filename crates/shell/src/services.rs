// SPDX-License-Identifier: GPL-3.0-or-later

//! Every service's state, in one place, for widgets to subscribe to.

mod clock;
mod compositor;
mod launching;
mod saving;
mod scene;
mod service;

use std::cell::{OnceCell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gniri_config::Config;
use gniri_core::{Clock, LocalTime, Store};
use gniri_services::keyboard::LayoutNames;
use gniri_services::user::User;
use gniri_services::{
    Bus, Fixture, app_actions, apps, audio, bluetooth, brightness, caffeine, claude, events, idle,
    logind, lyrics, mpris, network, night_light, niri, notifications, power, rfkill, search,
    session, state, toggles, tray,
};
use gtk::{gio, glib};

pub use self::clock::{SystemClock, Ticker};
use self::compositor::follow_niri;
use self::launching::settings_program;
pub use self::service::{CommandLog, Service, scheduler};
use crate::dialogs::{Modals, end_session};
use crate::menus::Menus;
use crate::overview::Overview;
use crate::quick_search::QuickSearch;
use crate::settings;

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
    _world_clocks_watch: Vec<gio::Settings>,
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
                        scene::events(&fixture.events),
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
                        scene::search(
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

    pub fn set_screens(&self, mut screens: Vec<niri::Screen>) {
        screens.extend(self.other_screens.iter().map(|other| other.screen.clone()));
        if self.screens.with(|current| *current != screens) {
            self.screens.set(screens);
        }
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
}

/// The system's time, in seconds since the epoch.
fn unix_now() -> i64 {
    glib::DateTime::now_utc().map_or(0, |now| now.to_unix())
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
