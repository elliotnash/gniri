// SPDX-License-Identifier: GPL-3.0-or-later

//! The applications' indicators: which application each belongs to, which
//! show in the bar and which in the overflow's menu, and how their icons
//! are drawn.
//!
//! The bar shows them (`panel/tray.rs`); the stage shows their menus
//! ([`menu`]).

pub mod menu;

use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr;
use std::rc::{Rc, Weak};

use gniri_core::{Store, Subscription};
use gniri_services::apps;
use gniri_services::niri::Window;
use gniri_services::tray::{self, Item, Placed};
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::services::Services;
use crate::widgets::{picture, set_class};

/// `.system-status-icon { icon-size }`: an indicator is drawn this large.
pub const ICON_SIZE: i32 = 16;

/// The application `item` belongs to: the desktop entry of a window of
/// its process, else of one of the names it may go by, else the likeliest
/// of those names.
pub fn app_of(item: &Item, apps: &apps::State, windows: &[Window]) -> String {
    let by_window = item.pid.and_then(|pid| {
        windows
            .iter()
            .filter(|window| window.pid == Some(pid))
            .find_map(|window| apps.app_of_window(window))
    });
    by_window
        .or_else(|| {
            item.app_hints
                .iter()
                .find_map(|hint| apps.app_for_window(hint))
        })
        .map(|app| app.id.clone())
        .or_else(|| item.app_hints.first().cloned())
        .unwrap_or_else(|| item.id.clone())
}

/// The indicators that show, each with the id it is arranged by: its
/// application's, and a number after it for an application's second.
fn identify(services: &Services) -> Vec<(String, Item)> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut identified = |item: &Item, apps: &apps::State, windows: &[Window]| {
        let app = app_of(item, apps, windows);
        let count = seen.entry(app.clone()).or_insert(0);
        *count += 1;
        let id = if *count == 1 {
            app
        } else {
            format!("{app}#{count}")
        };
        (id, item.clone())
    };
    services.tray.state.with(|tray| {
        services.apps.state.with(|apps| {
            services.niri.with(|niri| {
                let shown = tray.items.iter().filter(|item| item.visible());
                shown
                    .map(|item| identified(item, apps, &niri.windows))
                    .collect()
            })
        })
    })
}

/// Where the indicators that show go, each with the id it is arranged by.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Placement {
    pub bar: Vec<(String, Item)>,
    pub overflow: Vec<(String, Item)>,
}

/// A place among the other indicators of the bar, or of the overflow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spot {
    Bar(usize),
    Overflow(usize),
}

/// How many indicators the bar has room for.
pub fn room(services: &Services) -> usize {
    services
        .config
        .with(|config| config.tray.max_icons)
        .try_into()
        .unwrap_or(usize::MAX)
}

pub fn place(services: &Services) -> Placement {
    let shown = identify(services);
    let ids: Vec<String> = shown.iter().map(|(id, _)| id.clone()).collect();
    let placed = services
        .tray_arrangement
        .with(|arrangement| arrangement.place(&ids, room(services)));
    let take = |ids: Vec<String>| {
        ids.into_iter()
            .filter_map(|id| shown.iter().find(|(other, _)| *other == id).cloned())
            .collect()
    };
    Placement {
        bar: take(placed.bar),
        overflow: take(placed.overflow),
    }
}

thread_local! {
    static FOLLOWED: RefCell<Weak<Followed>> = RefCell::default();
}

/// Where the indicators go, worked out once however many bars follow it, for
/// as long as something does.
struct Followed {
    services: Weak<Services>,
    placement: Store<Placement>,
    _subscriptions: Vec<Subscription>,
}

impl Followed {
    fn new(services: &Rc<Services>) -> Self {
        let placement = Store::new(place(services), crate::services::scheduler());
        let update = Rc::new({
            let (services, placement) = (Rc::downgrade(services), placement.clone());
            move || {
                if let Some(services) = services.upgrade() {
                    placement.set(place(&services));
                }
            }
        });
        Self {
            services: Rc::downgrade(services),
            placement,
            _subscriptions: vec![
                services.tray.state.subscribe(calls_back(&update)),
                services.tray_arrangement.subscribe(calls_back(&update)),
                services
                    .config
                    .select(|config| config.tray.clone(), calls_back(&update)),
                services
                    .apps
                    .state
                    .select(|apps| apps.installed.clone(), calls_back(&update)),
                services.niri.select(
                    |niri| {
                        niri.windows
                            .iter()
                            .map(|window| (window.pid, window.app_id.clone()))
                            .collect::<Vec<_>>()
                    },
                    calls_back(&update),
                ),
            ],
        }
    }
}

fn calls_back<T, F: Fn() + 'static>(update: &Rc<F>) -> impl Fn(&T) + use<T, F> {
    let update = Rc::clone(update);
    move |_| update()
}

/// Calls `changed` with where the indicators go, now and whenever that, or
/// something about one of them but its menu, changes.
pub fn follow(services: &Rc<Services>, changed: impl Fn(&Placement) + 'static) -> Subscription {
    let followed = followed(services);
    followed.placement.clone().select(
        |placement| Placement {
            bar: without_menus(&placement.bar),
            overflow: without_menus(&placement.overflow),
        },
        move |placement| {
            // What is followed is kept by what follows it.
            let _kept = &followed;
            changed(placement);
        },
    )
}

/// As [`follow`], and also when a menu changes.
pub fn follow_with_menus(
    services: &Rc<Services>,
    changed: impl Fn(&Placement) + 'static,
) -> Subscription {
    let followed = followed(services);
    followed.placement.clone().observe(move |placement| {
        let _kept = &followed;
        changed(placement);
    })
}

fn without_menus(placed: &[(String, Item)]) -> Vec<(String, Item)> {
    placed
        .iter()
        .map(|(id, item)| {
            let item = Item {
                menu: None,
                ..item.clone()
            };
            (id.clone(), item)
        })
        .collect()
}

fn followed(services: &Rc<Services>) -> Rc<Followed> {
    FOLLOWED.with(|followed| {
        let known = followed
            .borrow()
            .upgrade()
            .filter(|known| ptr::eq(known.services.as_ptr(), Rc::as_ptr(services)));
        known.unwrap_or_else(|| {
            let new = Rc::new(Followed::new(services));
            followed.replace(Rc::downgrade(&new));
            new
        })
    })
}

/// Writes down that the indicator arranged as `id` was let go of at `spot`.
pub fn move_to(services: &Services, id: &str, spot: Spot) {
    let placement = place(services);
    let ids = |placed: &[(String, Item)]| placed.iter().map(|(id, _)| id.clone()).collect();
    let placed = Placed {
        bar: ids(&placement.bar),
        overflow: ids(&placement.overflow),
    };
    let (to_bar, index) = match spot {
        Spot::Bar(index) => (true, index),
        Spot::Overflow(index) => (false, index),
    };
    let room = room(services);
    services.tray_arrangement.update(|arrangement| {
        *arrangement = arrangement.moved(&placed, id, to_bar, index, room);
    });
}

/// A token the application may raise a window with.
pub fn activation_token() -> Option<String> {
    let context = gdk::Display::default()?.app_launch_context();
    context
        .startup_notify_id(None::<&gio::AppInfo>, &[])
        .map(Into::into)
}

/// Where on the screen the middle of `widget`'s bottom edge is: what an
/// application is told was clicked.
pub fn point_under(widget: &impl IsA<gtk::Widget>) -> tray::Point {
    let widget = widget.as_ref();
    let Some(native) = widget.native() else {
        return tray::Point::default();
    };
    let corner = native
        .surface()
        .and_then(|surface| surface.display().monitor_at_surface(&surface))
        .map(|monitor| monitor.geometry())
        .map_or((0, 0), |geometry| (geometry.x(), geometry.y()));
    let bounds = crate::widgets::sliding::at_rest(widget);
    let (x, y) = bounds.map_or((0.0, 0.0), |bounds| {
        (
            bounds.x() + bounds.width() / 2.0,
            bounds.y() + bounds.height(),
        )
    });
    tray::Point {
        x: corner.0 + x as i32,
        y: corner.1 + y as i32,
    }
}

thread_local! {
    /// Icon themes that look in an item's own directory first, by that
    /// directory.
    static THEMES: RefCell<HashMap<String, gtk::IconTheme>> = RefCell::default();
}

/// The icon theme with `directory` before the display's own places.
fn theme_with(display: &gdk::Display, directory: &str) -> gtk::IconTheme {
    THEMES.with(|themes| {
        themes
            .borrow_mut()
            .entry(directory.to_owned())
            .or_insert_with(|| {
                let default = gtk::IconTheme::for_display(display);
                let theme = gtk::IconTheme::new();
                let mut path: Vec<std::path::PathBuf> = vec![directory.into()];
                path.extend(default.search_path());
                let path: Vec<&std::path::Path> = path.iter().map(AsRef::as_ref).collect();
                theme.set_search_path(&path);
                theme.set_theme_name(Some(&default.theme_name()));
                theme.set_display(Some(display));
                theme
            })
            .clone()
    })
}

/// The texture of a picture an item sent.
fn texture(pixmap: &tray::Pixmap) -> gdk::Texture {
    gdk::MemoryTexture::new(
        pixmap.width,
        pixmap.height,
        gdk::MemoryFormat::A8r8g8b8,
        &glib::Bytes::from(&pixmap.data[..]),
        pixmap.width as usize * 4,
    )
    .upcast()
}

/// What an indicator's icon is chosen from: its icon, and its own directory
/// of icons.
type Source = (tray::Icon, Option<String>);

/// An indicator's icon. It is chosen anew when the scale it is drawn at
/// changes, as a picture is too small or too large then: a widget that is not
/// in a window yet goes by the scale of the first output.
pub struct Icon {
    pub image: gtk::Image,
    shown: Rc<RefCell<Option<Source>>>,
}

impl Icon {
    pub fn new(classes: &[&str]) -> Self {
        let image = gtk::Image::builder().css_classes(classes).build();
        let shown: Rc<RefCell<Option<Source>>> = Rc::default();
        image.connect_scale_factor_notify({
            let shown = Rc::clone(&shown);
            move |image| {
                if let Some((icon, directory)) = shown.borrow().as_ref() {
                    show_icon(image, icon, directory.as_deref());
                }
            }
        });
        Self { image, shown }
    }

    pub fn show(&self, item: &Item) {
        let (icon, directory) = (item.shown_icon(), &item.icon_theme_path);
        let same = self
            .shown
            .borrow()
            .as_ref()
            .is_some_and(|shown| shown.0 == *icon && shown.1 == *directory);
        if !same {
            show_icon(&self.image, icon, directory.as_deref());
            self.shown.replace(Some((icon.clone(), directory.clone())));
        }
    }
}

/// Shows `icon` in `image`: its icon theme name, as the symbolic icon of that
/// name where the theme has one, so that it is drawn as the bar's own icons
/// are; else the picture it has.
fn show_icon(image: &gtk::Image, icon: &tray::Icon, directory: Option<&str>) {
    let symbolic = set_icon(image, icon, directory);
    set_class(image, "symbolic", symbolic);
}

/// Returns whether the icon is a symbolic one.
fn set_icon(image: &gtk::Image, icon: &tray::Icon, directory: Option<&str>) -> bool {
    let display = image.display();
    let size = ICON_SIZE * image.scale_factor();
    if let Some(name) = icon.name.as_deref() {
        if name.starts_with('/') {
            if let Some(texture) = picture::read_file(name.as_ref()) {
                image.set_paintable(Some(&texture));
                return false;
            }
        } else {
            let symbolic = if name.ends_with("-symbolic") {
                name.to_owned()
            } else {
                format!("{name}-symbolic")
            };
            let theme = gtk::IconTheme::for_display(&display);
            // Its own directory first: that is where it means to be found.
            if let Some(directory) = directory {
                let own = theme_with(&display, directory);
                for (candidate, symbolic) in [(symbolic.as_str(), true), (name, false)] {
                    if own.has_icon(candidate) && !theme.has_icon(candidate) {
                        let paintable = own.lookup_icon(
                            candidate,
                            &[],
                            ICON_SIZE,
                            image.scale_factor(),
                            image.direction(),
                            gtk::IconLookupFlags::empty(),
                        );
                        image.set_paintable(Some(&paintable));
                        return symbolic;
                    }
                }
            }
            if theme.has_icon(&symbolic) {
                image.set_icon_name(Some(&symbolic));
                return true;
            }
            if theme.has_icon(name) {
                image.set_icon_name(Some(name));
                return false;
            }
        }
    }
    match icon.pixmap(size) {
        Some(pixmap) => image.set_paintable(Some(&texture(pixmap))),
        None => image.set_icon_name(Some("image-missing")),
    }
    false
}

#[cfg(test)]
mod tests {
    use gniri_services::apps::App;

    use std::sync::Arc;

    use super::*;

    fn app(id: &str, class: Option<&str>) -> App {
        App {
            id: id.to_owned(),
            name: id.to_owned(),
            startup_wm_class: class.map(str::to_owned),
            ..App::default()
        }
    }

    fn electron(pid: u32, hints: &[&str]) -> Item {
        Item {
            key: format!("org.kde.StatusNotifierItem-{pid}-1/StatusNotifierItem"),
            id: "chrome_status_icon_1".to_owned(),
            pid: Some(pid),
            app_hints: hints.iter().map(|hint| (*hint).to_owned()).collect(),
            ..Item::default()
        }
    }

    #[test]
    fn an_indicator_belongs_to_the_application_of_its_process() {
        let apps = apps::State {
            installed: Arc::new(vec![
                app("com.automattic.Beeper", None),
                app("solaar", None),
                app("teams-for-linux", Some("teams-for-linux")),
            ]),
            ..apps::State::default()
        };
        let window = |pid: u32, app_id: &str| Window {
            pid: Some(pid),
            app_id: Some(app_id.to_owned()),
            ..Window::default()
        };
        let windows = [window(7, "teams-for-linux")];
        // Its window says whose it is.
        assert_eq!(
            app_of(&electron(7, &["chrome_status_icon_1"]), &apps, &windows),
            "teams-for-linux"
        );
        // Else its unit or its command does.
        assert_eq!(
            app_of(
                &electron(8, &["com.automattic.Beeper", "beeper"]),
                &apps,
                &windows
            ),
            "com.automattic.Beeper"
        );
        assert_eq!(
            app_of(&electron(9, &["python3", "solaar"]), &apps, &[]),
            "solaar"
        );
        // Else the likeliest name, then its id.
        assert_eq!(app_of(&electron(10, &["unknown"]), &apps, &[]), "unknown");
        assert_eq!(
            app_of(&electron(11, &[]), &apps, &[]),
            "chrome_status_icon_1"
        );
    }
}
