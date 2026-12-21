// SPDX-License-Identifier: GPL-3.0-or-later

//! Application setup: one `adw::Application` owning every surface.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gniri_config::Config;
use gniri_core::Subscription;
use gniri_services::Fixture;
use gtk::{gdk, gio, glib};

use crate::Cli;
use crate::applications;
use crate::caffeine;
use crate::config_file;
use crate::debug;
use crate::dialogs;
use crate::idle;
use crate::ipc;
use crate::menus::Menus;
use crate::outputs::Outputs;
use crate::overview::Overview;
use crate::polkit;
use crate::quick_search;
use crate::ready;
use crate::requests;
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
    let Some((config, fixture)) = read_files(&cli) else {
        return glib::ExitCode::FAILURE;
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

/// Reads both files before anything is shown, so a mistake in them is the
/// first thing on stderr. A broken config falls back to the defaults; a
/// broken fixture is fatal, since the screenshot would be meaningless.
fn read_files(cli: &Cli) -> Option<(Config, Option<Fixture>)> {
    let config = config_file::load(cli);
    match cli.fixture.as_deref().map(Fixture::load).transpose() {
        Ok(fixture) => Some((config, fixture)),
        Err(error) => {
            eprintln!("gniri: {error}");
            None
        }
    }
}

/// What a scene and `--no-pointer` ask of each of gniri's processes.
fn hold_still(cli: &Cli, fixture: Option<&Fixture>) {
    // A fixture is for reproducible screenshots: nothing may be half way
    // through an animation or a blink of the text cursor when one is taken,
    // and no list may have the scrollbar that GTK shows for two seconds
    // after the list changes.
    if fixture.is_some_and(|fixture| !fixture.animations) {
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_enable_animations(false);
            settings.set_gtk_cursor_blink(false);
        }
        draw_cursors_on_activation();
        style::set_rule(
            "still-scrollbars",
            "scrollbar.overlay-indicator { opacity: 0; }",
        );
    }
    if cli.no_pointer {
        crate::surfaces::layer::ignore_pointer();
    }
}

/// GTK draws the cursor of a field whose window takes the keyboard only
/// when the blink next changes it, which a cursor that doesn't blink never
/// does.
fn draw_cursors_on_activation() {
    let follow = |windows: &gio::ListModel, first: u32, count: u32| {
        for window in (first..first + count).filter_map(|index| windows.item(index)) {
            if let Ok(window) = window.downcast::<gtk::Window>() {
                window.connect_is_active_notify(|window| {
                    if let Some(field) = GtkWindowExt::focus(window) {
                        field.queue_draw();
                    }
                });
            }
        }
    };
    let windows = gtk::Window::toplevels();
    follow(&windows, 0, windows.n_items());
    windows.connect_items_changed(move |windows, first, _, added| follow(windows, first, added));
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
    let Some((config, fixture)) = read_files(&cli) else {
        return glib::ExitCode::FAILURE;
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
            hold_still(&cli, fixture.as_ref());
            // Only a scene's process can be looked into: the real lock screen
            // and the real agent take no requests.
            if fixture.is_some() {
                let served = ipc::serve(role, {
                    let app = app.clone();
                    move |request| debug::inspect(&app, &request)
                });
                if let Some(served) = served {
                    kept.borrow_mut().push(Box::new(served));
                }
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

    hold_still(cli, fixture.as_ref());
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
        move |request| requests::answer(&app, &services, &outputs, request)
    });

    // Layer surfaces are not windows that keep an application running.
    std::mem::forget(app.hold());

    let mut subscriptions = vec![
        follow_overview(&services),
        follow_dialog(&services),
        follow_lock(&services),
        services.config.select(
            |config| config.appearance.style,
            move |style| appearance.set_style(*style),
        ),
        crate::quick_settings::scan_while_open(&services),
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

/// Menus and the quick search close under the lock screen; the dialogs close
/// themselves (`dialogs::host`).
fn follow_lock(services: &Rc<Services>) -> Subscription {
    let services = Rc::clone(services);
    services.session.state.clone().select(
        |session| session.locked,
        move |locked| {
            if !*locked {
                return;
            }
            services.menus.update(Menus::close);
            quick_search::close(&services);
        },
    )
}
