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
use std::time::Duration;

use gniri_config::Config;
use gniri_core::{Clock, LocalTime, Scheduler, Store, Subscription};
use gniri_services::keyboard::LayoutNames;
use gniri_services::user::User;
use gniri_services::{
    Bus, Fixture, Link, Model, app_actions, apps, audio, bluetooth, brightness, caffeine, claude,
    events, idle, logind, lyrics, mpris, network, night_light, niri, notifications, power, rfkill,
    search, session, state, toggles, tray,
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
    /// What the services have to do with each other and the state file.
    _links: RefCell<Vec<Subscription>>,
}

impl Services {
    /// Starts every service. With a fixture the clock is frozen at its time,
    /// every service takes its state from it and no backend runs.
    ///
    /// `locker_arguments` go before the screen locker's subcommand, for it to
    /// read the same configuration as this process.
    ///
    /// `niri_lost` runs once if niri's event stream cannot be had or ends.
    pub fn start(
        config: Config,
        fixture: Option<&Fixture>,
        locker_arguments: Vec<String>,
        niri_lost: impl FnOnce() + 'static,
    ) -> Rc<Self> {
        let make = Maker {
            fixture,
            scheduler: scheduler(),
            log: CommandLog::default(),
        };
        let (mut system_bus, mut session_bus) = (Bus::system(), Bus::session());
        let state_file = state::default_path().filter(|_| fixture.is_none());
        let saved = match fixture {
            Some(fixture) => state::Saved {
                apps: Some(fixture.apps.layout.clone()),
                search_hidden: fixture.search_hidden.clone(),
                usage: fixture.usage.clone(),
                choices: fixture.choices.clone(),
                tray: fixture.tray_arrangement.clone(),
                ..state::Saved::default()
            },
            None => state_file.as_deref().map(state::load).unwrap_or_default(),
        };

        let frozen = fixture.and_then(|fixture| {
            fixture.clock().unwrap_or_else(|error| {
                eprintln!("gniri: fixture {error}");
                None
            })
        });
        let time = make.store(frozen.map_or_else(|| SystemClock.now(), |clock| clock.now()));
        let ticker = frozen
            .is_none()
            .then(|| Ticker::start(time.clone(), config.clock.show_seconds));

        let niri = make.store(niri::State::default());
        let other_screens = fixture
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

        let apps = make.service("apps", |_| apps::State::default(), apps::backend::spawn);
        apps.state
            .update(|state| state.layout = saved.apps.unwrap_or_default());
        if let Some(fixture) = fixture {
            // Through the event, which puts a scene's list in order.
            let installed = fixture.apps.installed.to_vec();
            apps.inject(apps::Event::Installed(installed));
        }

        let options = search_options(&config, &saved.search_hidden);
        let search = make.live(
            "search",
            match fixture {
                Some(fixture) => scene::search(fixture.search.clone(), options),
                None => session_bus.add("search", move |connection, events, commands| {
                    search::backend::run(connection, events, commands, options)
                }),
            },
        );

        let mut night_light_tuner = night_light::backend::Tuner::default();
        let night_light = make.service(
            "night-light",
            |fixture| fixture.night_light,
            || {
                let (link, tuner) = night_light::backend::spawn(config.night_light.temperature);
                night_light_tuner = tuner;
                link
            },
        );

        let world_clocks = make.store(Vec::new());
        let world_clocks_watch = match fixture {
            Some(fixture) => {
                world_clocks.set(fixture.world_clocks.clone());
                Vec::new()
            }
            None => settings::world_clocks(&world_clocks),
        };

        let services = Rc::new(Self {
            time,
            niri,
            screens: make.store(Vec::new()),
            other_screens,
            niri_client: socket.map(niri::Client::new),
            power: make.service(
                "power",
                |fixture| fixture.power.clone(),
                || system_bus.add("power", power::backend::run),
            ),
            audio: make.service(
                "audio",
                |fixture| fixture.audio.clone(),
                audio::backend::spawn,
            ),
            network: make.service(
                "network",
                |fixture| fixture.network.clone(),
                || system_bus.add("network", network::backend::run),
            ),
            network_agent: make.service(
                "network-agent",
                |fixture| fixture.network_agent.clone(),
                || system_bus.add("network-agent", network::agent::backend::run),
            ),
            bluetooth: make.service(
                "bluetooth",
                |fixture| fixture.bluetooth.clone(),
                || system_bus.add("bluetooth", bluetooth::backend::run),
            ),
            bluetooth_agent: make.service(
                "bluetooth-agent",
                |fixture| fixture.bluetooth_agent.clone(),
                || system_bus.add("bluetooth-agent", bluetooth::agent::backend::run),
            ),
            brightness: make.service(
                "brightness",
                |fixture| fixture.brightness.clone(),
                || system_bus.add("brightness", brightness::backend::run),
            ),
            rfkill: make.service(
                "rfkill",
                |fixture| fixture.rfkill.clone(),
                rfkill::backend::spawn,
            ),
            session: make.service(
                "session",
                |fixture| fixture.session.clone(),
                || {
                    let options = session::backend::Options {
                        session_id: logind::session_id_from_env(),
                        lock_on_suspend: config.lock.on_suspend,
                    };
                    let locker = session::locker::Process::this_program(locker_arguments);
                    system_bus.add("session", move |connection, events, commands| {
                        session::backend::run(
                            connection,
                            events,
                            commands,
                            Box::new(locker),
                            options,
                        )
                    })
                },
            ),
            dark_style: make.service(
                "dark-style",
                |fixture| fixture.dark_style,
                settings::dark_style,
            ),
            night_light,
            // The state file has it, not the system.
            do_not_disturb: make.fake(
                "do-not-disturb",
                match fixture {
                    Some(fixture) => fixture.do_not_disturb,
                    None => toggles::State {
                        available: true,
                        on: saved.do_not_disturb,
                    },
                },
            ),
            caffeine: make.service(
                "caffeine",
                |fixture| fixture.caffeine.clone(),
                || session_bus.add("caffeine", caffeine::backend::run),
            ),
            caffeine_left: make.store(None),
            notifications: make.service(
                "notifications",
                |fixture| fixture.notifications.clone(),
                || {
                    session_bus.add("notifications", |connection, events, commands| {
                        notifications::backend::run(connection, events, commands, || {
                            SystemClock.now()
                        })
                    })
                },
            ),
            mpris: make.service(
                "mpris",
                |fixture| fixture.mpris.clone(),
                || session_bus.add("mpris", mpris::backend::run),
            ),
            lyrics: make.service(
                "lyrics",
                |fixture| fixture.lyrics.clone(),
                lyrics::backend::spawn,
            ),
            idle: make.service(
                "idle",
                |fixture| fixture.idle.clone(),
                || idle::backend::spawn(idle::timers(&idle_settings(&config))),
            ),
            apps,
            app_actions: make.service(
                "app-actions",
                |fixture| fixture.app_actions.clone(),
                || session_bus.add("app-actions", app_actions::backend::run),
            ),
            search,
            search_hidden: make.store(saved.search_hidden),
            usage: make.store(saved.usage),
            choices: make.store(saved.choices),
            events: make.service(
                "events",
                |fixture| scene::events(&fixture.events),
                || session_bus.add("events", events::backend::run),
            ),
            world_clocks,
            claude: make.service(
                "claude",
                |fixture| fixture.claude.clone(),
                claude::backend::spawn,
            ),
            claude_windows: make.store(Default::default()),
            claude_card: make.store(Default::default()),
            tray: make.service(
                "tray",
                |fixture| fixture.tray.clone(),
                || session_bus.add("tray", tray::backend::run),
            ),
            tray_arrangement: make.store(saved.tray),
            _world_clocks_watch: world_clocks_watch,
            menus: make.store(Menus::default()),
            overview: make.store(Overview::default()),
            quick_search: make.store(QuickSearch::default()),
            end_session: make.store(None),
            modals: make.store(Modals::default()),
            user: fixture.map_or_else(User::current, |fixture| fixture.user.clone()),
            sandboxed: fixture.is_some(),
            settings_program: RefCell::new(settings_program(&config, fixture.is_some())),
            night_light_tuner,
            ticker,
            layout_names: OnceCell::new(),
            _links: RefCell::default(),
            config: make.store(config),
            commands: make.log,
        });
        system_bus.start();
        session_bus.start();

        if saved.night_light {
            services.night_light.send(toggles::Command::Set(true));
        }
        // A timer goes on from where it was, unless it has run out since.
        let restore = services.config.with(|config| config.caffeine.restore);
        if let Some(on) = saved.caffeine.filter(|on| {
            restore
                && on
                    .timer
                    .is_none_or(|timer| timer.left(services.unix_now()).is_some())
        }) {
            services.caffeine.send(caffeine::Command::Switch(Some(on)));
        }
        let mut links = vec![link_do_not_disturb(
            &services.do_not_disturb,
            &services.notifications,
        )];
        links.extend(services.follow_songs());
        if let Some(path) = state_file {
            links.extend(saving::keep(&services, path));
        }
        services._links.replace(links);
        services
    }

    /// Asks for the lyrics of the song the bar shows, while it shows them.
    fn follow_songs(self: &Rc<Self>) -> Vec<Subscription> {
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
        vec![
            self.mpris
                .state
                .select(|state| state.current().and_then(lyrics::Song::of), {
                    let look = Rc::clone(&look);
                    move |_| look()
                }),
            self.config.select(lyrics_providers, move |_| look()),
        ]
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

/// Makes services: stand-ins under a fixture, else those of the system.
struct Maker<'a> {
    fixture: Option<&'a Fixture>,
    scheduler: Rc<dyn Scheduler>,
    log: CommandLog,
}

impl Maker<'_> {
    fn store<T: Clone + PartialEq + 'static>(&self, initial: T) -> Store<T> {
        Store::new(initial, Rc::clone(&self.scheduler))
    }

    fn fake<M: Model>(&self, name: &'static str, state: M) -> Service<M> {
        Service::fake(name, state, &self.scheduler, &self.log)
    }

    fn live<M: Model + Default>(&self, name: &'static str, link: Link<M>) -> Service<M> {
        Service::live(name, link, &self.scheduler, &self.log)
    }

    fn service<M: Model + Default>(
        &self,
        name: &'static str,
        scene: impl FnOnce(&Fixture) -> M,
        backend: impl FnOnce() -> Link<M>,
    ) -> Service<M> {
        match self.fixture {
            Some(fixture) => self.fake(name, scene(fixture)),
            None => self.live(name, backend()),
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
) -> Subscription {
    let notifications = notifications.state.clone();
    toggle.state.select(
        |state| state.on,
        move |on| notifications.update(|state| state.do_not_disturb = *on),
    )
}
