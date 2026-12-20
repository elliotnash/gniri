// SPDX-License-Identifier: GPL-3.0-or-later

//! Application setup: one `adw::Application` owning every surface.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gniri_config::Config;
use gniri_core::Subscription;
use gniri_services::{Fixture, bluetooth, network};
use gtk::{gdk, gio, glib};

use crate::Cli;
use crate::applications;
use crate::caffeine;
use crate::config_file;
use crate::debug;
use crate::dialogs;
use crate::idle;
use crate::ipc;
use crate::keys;
use crate::menus::Menus;
use crate::monitors;
use crate::outputs::Outputs;
use crate::overview::Overview;
use crate::polkit;
use crate::quick_search;
use crate::ready;
use crate::searching;
use crate::services::Services;
use crate::style;
use crate::surfaces::wallpaper::WallpaperSource;

/// Reverse-DNS application ID. Not final; change here before publishing.
const APP_ID: &str = "dev.gniri.Shell";

/// The ID of this process's application.
///
/// `GNIRI_INSTANCE` adds a suffix so a nested test instance can run beside a
/// real one without the two fighting over the same D-Bus name.
fn application_id(role: ipc::Role) -> String {
    let id = match role {
        ipc::Role::Shell => APP_ID.to_owned(),
        ipc::Role::Lock => format!("{APP_ID}.Lock"),
        ipc::Role::Polkit => format!("{APP_ID}.Polkit"),
    };
    match std::env::var("GNIRI_INSTANCE") {
        Ok(instance) if !instance.is_empty() => format!("{id}.{instance}"),
        _ => id,
    }
}

/// Everything that must live as long as the application.
struct Running {
    _outputs: Rc<Outputs>,
    _dialogs: dialogs::Host,
    _quick_search: crate::surfaces::quick_search::Host,
    _ipc: Option<ipc::Server>,
    _subscriptions: Vec<Subscription>,
    _polkit: Option<polkit::Process>,
    _config_watch: Option<Rc<config_file::Watch>>,
    _apps_watch: Option<gio::AppInfoMonitor>,
    _claude: crate::claude::Watch,
    _claude_cards: crate::claude::card::Cards,
    _claude_peeks: crate::claude::peek::Peeks,
}

pub fn run(cli: Cli) -> glib::ExitCode {
    // Read both files before anything is shown, so a mistake in them is the
    // first thing on stderr. A broken config falls back to the defaults; a
    // broken fixture is fatal, since the screenshot would be meaningless.
    let config = config_file::load(&cli);
    let fixture = match cli.fixture.as_deref().map(Fixture::load).transpose() {
        Ok(fixture) => fixture,
        Err(error) => {
            eprintln!("gniri: {error}");
            return glib::ExitCode::FAILURE;
        }
    };

    let app = application(ipc::Role::Shell);
    // systemd stops gniri with SIGTERM, sent to the shell alone
    // (`KillMode=process` keeps the lock screen). Quitting, rather than
    // dying of it, stops the polkit agent with the shell.
    for signal in [libc::SIGTERM, libc::SIGINT] {
        glib_unix::unix_signal_add_local(signal, {
            let app = app.clone();
            move || {
                app.quit();
                glib::ControlFlow::Continue
            }
        });
    }
    let running: Rc<RefCell<Option<Running>>> = Rc::default();
    let setup = RefCell::new(Some((config, fixture)));
    app.connect_activate({
        let running = Rc::clone(&running);
        move |app| {
            // `activate` can fire again; build everything only once.
            if let Some((config, fixture)) = setup.borrow_mut().take() {
                *running.borrow_mut() = activate(app, &cli, config, fixture);
            }
        }
    });
    app.connect_shutdown(move |_| drop(running.take()));
    crate::watchdog::start();
    // Pass no arguments: clap already consumed them.
    let status = app.run_with_args::<&str>(&[]);
    match EXIT_STATUS.with(std::cell::Cell::get) {
        0 => status,
        failed => glib::ExitCode::from(failed),
    }
}

/// An application for one of gniri's processes, themed as the shell is.
fn application(role: ipc::Role) -> adw::Application {
    let app = adw::Application::builder()
        .application_id(application_id(role))
        // We parsed the command line ourselves; GApplication must not.
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    // Before the application starts GTK and libadwaita itself.
    crate::outside_css::init_gtk_without();
    app.connect_startup(|_| {
        // GTK has set the locale by now; nothing has been written yet.
        crate::i18n::init();
        style::load();
    });
    app
}

/// What a helper process keeps alive while it runs.
pub type Kept = Box<dyn std::any::Any>;

/// Runs `gniri lock` or `gniri polkit`: an application of its own that
/// reads the same configuration, looks the same, and in a test scene
/// answers the requests that inspect it.
///
/// `activate` builds the process's surfaces once. Returning `None` ends
/// the process. The exit status is whatever [`quit_with`] was told, or
/// success.
pub fn run_helper(
    cli: Cli,
    role: ipc::Role,
    activate: impl Fn(&adw::Application, &Config, Option<&Fixture>) -> Option<Kept> + 'static,
) -> glib::ExitCode {
    let config = config_file::load(&cli);
    let fixture = match cli.fixture.as_deref().map(Fixture::load).transpose() {
        Ok(fixture) => fixture,
        Err(error) => {
            eprintln!("gniri: {error}");
            return glib::ExitCode::FAILURE;
        }
    };

    let app = application(role);
    let kept: Rc<RefCell<Vec<Kept>>> = Rc::default();
    let activated = std::cell::Cell::new(false);
    app.connect_activate({
        let kept = Rc::clone(&kept);
        move |app| {
            if activated.replace(true) {
                return;
            }
            if fixture.is_some() {
                if !fixture.as_ref().is_some_and(|fixture| fixture.animations)
                    && let Some(settings) = gtk::Settings::default()
                {
                    settings.set_gtk_enable_animations(false);
                }
                // Only a scene's process can be looked into: the real lock
                // screen and the real agent take no requests.
                let served = ipc::serve(role, {
                    let app = app.clone();
                    move |request| -> ipc::Pending {
                        match request {
                            ipc::Request::Sync => Box::pin(ready::sync(app.clone())),
                            ipc::Request::DumpTree => {
                                let reply = serde_json::to_value(debug::dump::dump(&app))
                                    .map_err(|error| error.to_string());
                                Box::pin(async move { reply })
                            }
                            _ => Box::pin(async {
                                Err("this process only answers dump-tree and sync".to_owned())
                            }),
                        }
                    }
                });
                if let Some(served) = served {
                    kept.borrow_mut().push(Box::new(served));
                }
            }
            if cli.no_pointer {
                crate::surfaces::layer::ignore_pointer();
            }
            kept.borrow_mut().push(Box::new(style::follow(
                config.appearance.style,
                fixture.as_ref(),
            )));
            match activate(app, &config, fixture.as_ref()) {
                Some(state) => {
                    kept.borrow_mut().push(state);
                    std::mem::forget(app.hold());
                }
                None => app.quit(),
            }
        }
    });
    app.connect_shutdown(move |_| drop(kept.take()));
    app.run_with_args::<&str>(&[]);
    EXIT_STATUS.with(|status| glib::ExitCode::from(status.get()))
}

thread_local! {
    /// What [`run_helper`] exits with, and [`run`] if it is not 0.
    static EXIT_STATUS: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

/// Ends the process with `status`.
pub fn quit_with(app: &adw::Application, status: u8) {
    EXIT_STATUS.with(|current| current.set(status));
    app.quit();
}

/// The wallpaper to draw: `--wallpaper` if given, else the config file's.
pub fn wallpaper_source(cli: &Cli, config: &Config) -> Option<WallpaperSource> {
    if let Some(spec) = &cli.wallpaper {
        return match WallpaperSource::parse(spec) {
            Ok(source) => Some(source),
            Err(error) => {
                eprintln!("gniri: ignoring --wallpaper: {error}");
                None
            }
        };
    }
    if let Some(image) = &config.wallpaper.image {
        if image.is_file() {
            return Some(WallpaperSource::Image(image.clone()));
        }
        eprintln!("gniri: wallpaper image {} does not exist", image.display());
    }
    let colour = config.wallpaper.color.as_deref()?;
    gdk::RGBA::parse(colour).ok().map(WallpaperSource::Colour)
}

fn activate(
    app: &adw::Application,
    cli: &Cli,
    config: Config,
    fixture: Option<Fixture>,
) -> Option<Running> {
    if !gtk4_layer_shell::is_supported() {
        eprintln!("gniri: the compositor does not support layer-shell");
        app.quit();
        return None;
    }

    // A fixture is for reproducible screenshots: nothing may be half way
    // through an animation when one is taken.
    if fixture.as_ref().is_some_and(|fixture| !fixture.animations)
        && let Some(settings) = gtk::Settings::default()
    {
        settings.set_gtk_enable_animations(false);
    }

    if cli.no_pointer {
        crate::surfaces::layer::ignore_pointer();
    }
    // Not under a fixture: a scene starts the agent it wants to look at.
    let polkit = fixture
        .is_none()
        .then(|| polkit::Process::start(cli.helper_arguments()));
    // Before anything is built: nothing is to show in the wrong style
    // first.
    let appearance = style::follow(config.appearance.style, fixture.as_ref());
    // Without niri's events the shell cannot show the overview. A niri
    // that has restarted listens on a new socket, and only a new process
    // is given its path: so quit with a failure, which under systemd
    // starts one.
    let services = Services::start(config, fixture.as_ref(), cli.helper_arguments(), {
        let app = app.clone();
        move || quit_with(&app, 1)
    });

    let wallpaper_for = {
        let cli = cli.clone();
        move |config: &Config| wallpaper_source(&cli, config)
    };
    let outputs = Outputs::start(app, &services, wallpaper_for);
    ready::announce(outputs.windows());
    let config_watch = config_file::Watch::start(app, cli, &services);
    let apps_watch = (!services.sandboxed).then(|| applications::watch_installed(&services));

    let dialogs = dialogs::host(app, &services);
    let ipc = ipc::serve(ipc::Role::Shell, {
        let (app, services, outputs) = (app.clone(), Rc::clone(&services), Rc::clone(&outputs));
        move |request| -> ipc::Pending {
            match request {
                ipc::Request::Sync => Box::pin(ready::sync(app.clone())),
                ipc::Request::LockNotifications(known) => Box::pin(
                    crate::lock::notifications::answer(Rc::clone(&services), known),
                ),
                ipc::Request::Outputs(plugged) => {
                    monitors::set_unplugged(!plugged);
                    Box::pin(async { Ok(serde_json::Value::Null) })
                }
                // The polkit agent's dialog, on the stack until `serve`
                // drops this, when the agent closes the connection.
                ipc::Request::Modal => {
                    let grab = dialogs::ModalGrab::push(&services.modals);
                    Box::pin(async move {
                        let _grab = grab;
                        std::future::pending().await
                    })
                }
                request => {
                    let reply = handle(&app, &services, &outputs, request);
                    Box::pin(async move { reply })
                }
            }
        }
    });

    // Layer surfaces do not count as application windows that keep the
    // process alive on every platform; hold the application explicitly.
    std::mem::forget(app.hold());

    let mut subscriptions = vec![
        follow_overview(&services),
        follow_dialog(&services),
        follow_lock(&services),
        services.config.select(
            |config| config.appearance.style,
            move |style| appearance.set_style(*style),
        ),
    ];
    subscriptions.extend(searching::start(&services));
    if !services.sandboxed {
        subscriptions.push(applications::track_running(&services));
    }
    subscriptions.extend(idle::start(&services, app));
    subscriptions.extend(caffeine::start(&services, &outputs));
    let claude = crate::claude::start(&services);
    let claude_cards = crate::claude::card::start(app, &services, &outputs);
    let claude_peeks = crate::claude::peek::start(app, &services, &outputs);

    Some(Running {
        _outputs: outputs,
        _dialogs: dialogs,
        _quick_search: crate::surfaces::quick_search::host(app, &services),
        _ipc: ipc,
        _subscriptions: subscriptions,
        _polkit: polkit,
        _config_watch: config_watch,
        _apps_watch: apps_watch,
        _claude: claude,
        _claude_cards: claude_cards,
        _claude_peeks: claude_peeks,
    })
}

/// Opening niri's overview closes what was open, and closing it has gniri's
/// part of it forget what it showed.
fn follow_overview(services: &Rc<Services>) -> Subscription {
    let services = Rc::clone(services);
    services.niri.clone().select(
        |niri| niri.overview_open,
        move |open| {
            if *open {
                services.menus.update(Menus::close);
                quick_search::close(&services);
            } else {
                services.overview.set(Overview::default());
                // The menu of an icon goes with the icon.
                services.menus.update(|menus| {
                    if menus.app().is_some() {
                        menus.close();
                    }
                });
            }
        },
    )
}

fn follow_dialog(services: &Rc<Services>) -> Subscription {
    let menus = services.menus.clone();
    services.end_session.select(Option::is_some, move |open| {
        if *open {
            menus.update(Menus::close);
        }
    })
}

/// Nothing stays open, or asks, under the lock screen.
fn follow_lock(services: &Rc<Services>) -> Subscription {
    let services = Rc::clone(services);
    services.session.state.clone().select(
        |session| session.locked,
        move |locked| {
            if !*locked {
                return;
            }
            services.menus.update(Menus::close);
            services.end_session.set(None);
            quick_search::close(&services);
            let network = &services.network_agent;
            if network.state.with(|state| state.request.is_some()) {
                network.send(network::agent::Command::Cancel);
            }
            let bluetooth = &services.bluetooth_agent;
            if bluetooth.state.with(|state| state.request.is_some()) {
                bluetooth.send(bluetooth::agent::Command::Reject);
            }
        },
    )
}

/// Opens the quick search on `output`, or the output with niri's focused
/// workspace, with `query` typed. Open already, it stays where it is and
/// `query` is typed into it.
fn open_quick_search(
    services: &Services,
    outputs: &Outputs,
    output: Option<String>,
    query: &str,
) -> ipc::Reply {
    let output = output
        .or_else(|| services.quick_search.with(|state| state.output.clone()))
        .or_else(|| outputs.focused_output())
        .ok_or("there is no output")?;
    if services.session.state.with(|session| session.locked) {
        return Err("the screen is locked".to_owned());
    }
    // GNOME's keybindings do nothing under a dialog. Opened, the quick
    // search would be drawn over the dialog without the keyboard, which
    // stays with the dialog.
    if services.modals.with(dialogs::Modals::any)
        && !services
            .quick_search
            .with(crate::quick_search::QuickSearch::is_open)
    {
        return Err("a dialog is open".to_owned());
    }
    services.quick_search.update(|state| {
        if state.output.as_deref() == Some(output.as_str()) {
            state.set_query(query);
        } else {
            state.open(&output, query);
        }
    });
    Ok(serde_json::Value::Null)
}

/// Answers one `gniri msg` request.
fn handle(
    app: &adw::Application,
    services: &Rc<Services>,
    outputs: &Rc<Outputs>,
    request: ipc::Request,
) -> ipc::Reply {
    use serde_json::Value;
    match request {
        ipc::Request::DumpTree => {
            serde_json::to_value(debug::dump::dump(app)).map_err(|error| error.to_string())
        }
        // Answered by `sync`, which has to wait, and by the caller.
        ipc::Request::Sync
        | ipc::Request::Outputs(_)
        | ipc::Request::LockNotifications(_)
        | ipc::Request::Modal => Ok(Value::Null),
        ipc::Request::Commands => Ok(Value::Array(services.commands.entries())),
        ipc::Request::Frames => {
            serde_json::to_value(debug::frames::take(app)).map_err(|error| error.to_string())
        }
        ipc::Request::OpenMenu { menu, output } => {
            let output = output.or_else(|| outputs.default_output());
            services
                .menus
                .update(|menus| menus.open(menu, output.as_deref()));
            Ok(Value::Null)
        }
        ipc::Request::OpenSubmenu(submenu) => {
            if services.menus.with(|menus| menus.open.is_none()) {
                return Err("no menu is open".to_owned());
            }
            services
                .menus
                .update(|menus| menus.set_submenu(Some(submenu)));
            Ok(Value::Null)
        }
        ipc::Request::OpenGroup(source) => {
            if !services.menus.with(Menus::date_menu) {
                return Err("the date menu is not open".to_owned());
            }
            services.menus.update(|menus| menus.set_group(Some(source)));
            Ok(Value::Null)
        }
        ipc::Request::OpenTrayMenu { item, output } => {
            let output = output.or_else(|| outputs.default_output());
            crate::panel::open_tray_menu(output.as_deref(), item.as_deref())?;
            Ok(Value::Null)
        }
        ipc::Request::CloseMenu => {
            services.menus.update(|menus| menus.close());
            Ok(Value::Null)
        }
        ipc::Request::Volume(key) => {
            let command = services.audio.state.with(|state| match key {
                ipc::VolumeKey::Up => state.step_output(1),
                ipc::VolumeKey::Down => state.step_output(-1),
                ipc::VolumeKey::Mute => state.toggle_output_mute(),
            });
            let command = command.ok_or("there is no sound output")?;
            services.audio.send(command);
            // The state now holds the predicted result; show that.
            if let Some(content) = services.audio.state.with(keys::volume_osd) {
                outputs.show_osd(&content);
            }
            Ok(Value::Null)
        }
        ipc::Request::Caffeine { switch, length } => {
            caffeine::request(services, switch, length).map(|()| Value::Null)
        }
        ipc::Request::Osd { icon, label, level } => {
            outputs.show_osd(&crate::surfaces::osd::Content {
                icon,
                label,
                level: level.map(|level| (level, level.max(1.0))),
            });
            Ok(Value::Null)
        }
        ipc::Request::Notify(notify) => Ok(Value::from(debug::notify(services, notify))),
        ipc::Request::Lock => {
            services
                .session
                .send(gniri_services::session::Command::Lock);
            Ok(Value::Null)
        }
        ipc::Request::EndSession(kind) => {
            services.end_session.update(|open| *open = Some(kind));
            Ok(Value::Null)
        }
        ipc::Request::CloseDialog => {
            services.end_session.update(|open| *open = None);
            // The agents' dialogs go as when their request is withdrawn.
            services
                .network_agent
                .inject(gniri_services::network::agent::Event::End);
            services
                .bluetooth_agent
                .inject(gniri_services::bluetooth::agent::Event::End);
            Ok(Value::Null)
        }
        ipc::Request::Locked(locked) => {
            services
                .session
                .inject(gniri_services::session::Event::Locked(locked));
            Ok(Value::Null)
        }
        ipc::Request::ClaudeTurn { session, answer } => {
            use gniri_services::claude::{Event, Status};
            let mut sessions = services.claude.state.with(|state| state.sessions.clone());
            let Some(turn) = sessions.iter_mut().find(|other| other.id == session) else {
                return Err(format!("there is no session {session}"));
            };
            turn.status = Status::Working;
            turn.unread = false;
            services.claude.inject(Event::Sessions(sessions.clone()));
            if let Some(turn) = sessions.iter_mut().find(|other| other.id == session) {
                turn.status = Status::Idle;
                turn.unread = true;
                turn.since = services.unix_now() * 1000;
                if answer.is_some() {
                    turn.answer = answer;
                }
            }
            services.claude.inject(Event::Sessions(sessions));
            Ok(Value::Null)
        }
        ipc::Request::Media { status, at } => debug::media(services, status, at),
        ipc::Request::Idle { timer, resumed } => {
            use gniri_services::idle::Event;
            let timer = timer.timer();
            services.idle.inject(if resumed {
                Event::Resumed(timer)
            } else {
                Event::Idle(timer)
            });
            Ok(Value::Null)
        }
        ipc::Request::Apps => {
            let showing = services.niri.with(|niri| niri.overview_open)
                && services
                    .overview
                    .with(|overview| overview.apps && !overview.searching());
            if showing {
                services.close_overview();
            } else {
                services.overview.update(|overview| overview.set_apps(true));
                services.niri_action(niri_ipc::Action::OpenOverview {});
            }
            Ok(Value::Null)
        }
        ipc::Request::ShowApps(apps) => {
            services.overview.update(|overview| overview.set_apps(apps));
            Ok(Value::Null)
        }
        ipc::Request::Search { text, quiet } => {
            services.overview.update(|overview| {
                overview.set_query(&text);
                overview.quiet = quiet;
            });
            Ok(Value::Null)
        }
        ipc::Request::Claude(ipc::ClaudeRequest::Jump) => {
            if !crate::claude::card::engage(services) {
                crate::claude::window::jump_next(services);
            }
            Ok(Value::Null)
        }
        ipc::Request::Claude(ipc::ClaudeRequest::Menu) => {
            if let Some(spot) = outputs.claude_indicator() {
                let menu = crate::menus::ClaudeMenu {
                    source: spot.indicator,
                    keyboard: true,
                    unfold: None,
                };
                services
                    .menus
                    .update(|menus| menus.toggle_claude(menu, spot.output.as_deref()));
            }
            Ok(Value::Null)
        }
        ipc::Request::Claude(ipc::ClaudeRequest::List) => services
            .claude
            .state
            .with(|state| serde_json::to_value(&state.sessions))
            .map_err(|error| error.to_string()),
        ipc::Request::QuickSearch => {
            if services
                .quick_search
                .with(crate::quick_search::QuickSearch::is_open)
            {
                crate::quick_search::close(services);
                return Ok(Value::Null);
            }
            // What was typed in the overview carries over; the overview
            // closes, as the quick search is not drawn over it.
            let query = if services.niri.with(|niri| niri.overview_open) {
                services.close_overview();
                services.overview.with(|overview| overview.query.clone())
            } else {
                String::new()
            };
            open_quick_search(services, outputs, None, &query)
        }
        ipc::Request::QuickSearchText { text, output } => {
            open_quick_search(services, outputs, output, &text)
        }
        ipc::Request::Page(page) => {
            services.overview.update(|overview| overview.page = page);
            Ok(Value::Null)
        }
        ipc::Request::Folder(folder) => {
            services.overview.update(|overview| match &folder {
                Some(folder) => overview.open_folder(folder),
                None => overview.close_folder(),
            });
            Ok(Value::Null)
        }
        ipc::Request::Pairing(pairing) => {
            use gniri_services::bluetooth::agent::Event;
            services
                .bluetooth_agent
                .inject(Event::Begin(pairing.request()));
            Ok(Value::Null)
        }
        ipc::Request::Brightness(step) => {
            let steps = match step {
                ipc::Step::Up => 1,
                ipc::Step::Down => -1,
            };
            let command = services
                .brightness
                .state
                .with(|state| state.step(steps))
                .ok_or("this screen's brightness cannot be set")?;
            services.brightness.send(command);
            if let Some(content) = services.brightness.state.with(keys::brightness_osd) {
                outputs.show_osd(&content);
            }
            Ok(Value::Null)
        }
    }
}
