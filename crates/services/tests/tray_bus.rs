// SPDX-License-Identifier: GPL-3.0-or-later

//! The tray against applications standing in for real ones on a private
//! bus: one that registers its item by a name of its own, as Qt and
//! Electron do, with a DBusMenu; one that registers a path, as
//! libappindicator does, and has no `Activate`; and a watcher of another
//! program's that gniri follows and then takes over from.

mod common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_channel::{Receiver, Sender};
use common::{Follower, MockBus, TIMEOUT};
use futures_lite::future::block_on;
use gniri_services::bus::{PATIENCE, within};
use gniri_services::tray::backend::{self, WATCHER, WATCHER_PATH};
use gniri_services::tray::{Command, Point, State, Toggle};
use zbus::object_server::SignalEmitter;
use zbus::{OwnedObjectPath, OwnedVariant, Variant};

type RawPixmap = (i32, i32, Vec<u8>);

/// Never returns while `busy`.
async fn idle(busy: &AtomicBool) {
    if busy.load(Ordering::Relaxed) {
        std::future::pending::<()>().await;
    }
}

/// An item as Qt and Electron make one.
struct Item {
    asked: Sender<String>,
    title: Arc<Mutex<String>>,
    busy: Arc<AtomicBool>,
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl Item {
    async fn activate(&self, x: i32, y: i32) {
        let _ = self.asked.send(format!("Activate {x} {y}")).await;
    }

    async fn secondary_activate(&self, x: i32, y: i32) {
        let _ = self.asked.send(format!("SecondaryActivate {x} {y}")).await;
    }

    async fn scroll(&self, delta: i32, orientation: String) {
        let _ = self
            .asked
            .send(format!("Scroll {delta} {orientation}"))
            .await;
    }

    async fn provide_xdg_activation_token(&self, token: String) {
        let _ = self.asked.send(format!("Token {token}")).await;
    }

    #[zbus(property)]
    fn id(&self) -> String {
        "chrome_status_icon_1".to_owned()
    }

    #[zbus(property)]
    async fn title(&self) -> String {
        idle(&self.busy).await;
        self.title.lock().unwrap().clone()
    }

    #[zbus(property)]
    fn status(&self) -> String {
        "Active".to_owned()
    }

    #[zbus(property)]
    fn icon_name(&self) -> String {
        String::new()
    }

    /// One red pixel, and two by two of blue.
    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<RawPixmap> {
        vec![
            (1, 1, vec![255, 255, 0, 0]),
            (2, 2, [255, 0, 0, 255].repeat(4)),
        ]
    }

    #[zbus(property)]
    fn tool_tip(&self) -> (String, Vec<RawPixmap>, String, String) {
        (
            String::new(),
            Vec::new(),
            "Chat".to_owned(),
            "3 <b>unread</b>".to_owned(),
        )
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn menu(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from("/MenuBar").unwrap()
    }

    #[zbus(signal)]
    async fn new_title(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// An item as libappindicator makes one: no `Activate`, and its menu is
/// opened by any click.
struct Indicator;

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl Indicator {
    fn secondary_activate(&self, _x: i32, _y: i32) {}

    #[zbus(property)]
    fn id(&self) -> String {
        "solaar".to_owned()
    }

    #[zbus(property)]
    fn status(&self) -> String {
        "Active".to_owned()
    }

    #[zbus(property)]
    fn icon_name(&self) -> String {
        "solaar".to_owned()
    }

    #[zbus(property, name = "IconThemePath")]
    fn icon_theme_path(&self) -> String {
        "/usr/share/solaar/icons".to_owned()
    }

    #[zbus(property)]
    fn menu(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from("/org/ayatana/NotificationItem/solaar/Menu").unwrap()
    }
}

/// An item that says it has `Activate`, and then knows nothing of it.
struct Boaster;

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl Boaster {
    fn activate(&self, _x: i32, _y: i32) -> zbus::fdo::Result<()> {
        Err(zbus::fdo::Error::UnknownMethod("no Activate".to_owned()))
    }

    #[zbus(property)]
    fn id(&self) -> String {
        "boaster".to_owned()
    }
}

fn entry(
    id: i32,
    properties: Vec<(&str, Variant<'static>)>,
    children: Vec<OwnedVariant>,
) -> OwnedVariant {
    let properties: HashMap<String, Variant<'static>> = properties
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect();
    let children: Vec<Variant<'static>> = children.into_iter().map(Variant::from).collect();
    let structure = zbus::Structure::from((id, properties, children));
    OwnedVariant::try_from(Variant::Structure(structure)).unwrap()
}

/// A DBusMenu: "Show", a line, "Do Not Disturb" (checked), a submenu
/// "Status" with "Online" (chosen), and "Quit" once it has been asked to
/// grow.
#[derive(Clone)]
struct DbusMenu {
    asked: Sender<String>,
    grown: Arc<AtomicBool>,
    busy: Arc<AtomicBool>,
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl DbusMenu {
    async fn get_layout(
        &self,
        _parent: i32,
        _depth: i32,
        _properties: Vec<String>,
    ) -> (u32, (i32, HashMap<String, OwnedVariant>, Vec<OwnedVariant>)) {
        idle(&self.busy).await;
        let mut children = vec![
            entry(1, vec![("label", Variant::from("_Show"))], Vec::new()),
            entry(2, vec![("type", Variant::from("separator"))], Vec::new()),
            entry(
                3,
                vec![
                    ("label", Variant::from("Do Not Disturb")),
                    ("toggle-type", Variant::from("checkmark")),
                    ("toggle-state", Variant::from(1i32)),
                ],
                Vec::new(),
            ),
            entry(
                4,
                vec![
                    ("label", Variant::from("Status")),
                    ("children-display", Variant::from("submenu")),
                ],
                vec![entry(
                    5,
                    vec![
                        ("label", Variant::from("Online")),
                        ("toggle-type", Variant::from("radio")),
                        ("toggle-state", Variant::from(1i32)),
                        ("enabled", Variant::from(false)),
                    ],
                    Vec::new(),
                )],
            ),
        ];
        if self.grown.load(Ordering::Relaxed) {
            children.push(entry(6, vec![("label", Variant::from("Quit"))], Vec::new()));
        }
        (1, (0, HashMap::new(), children))
    }

    async fn event(&self, id: i32, event: String, _data: OwnedVariant, _time: u32) {
        let _ = self.asked.send(format!("{event} {id}")).await;
    }

    async fn about_to_show(&self, id: i32) -> bool {
        let _ = self.asked.send(format!("AboutToShow {id}")).await;
        false
    }

    #[zbus(signal)]
    async fn layout_updated(
        emitter: &SignalEmitter<'_>,
        revision: u32,
        parent: i32,
    ) -> zbus::Result<()>;
}

/// An application with an [`Item`] and a [`DbusMenu`].
struct Application {
    connection: zbus::Connection,
    asks: Receiver<String>,
    title: Arc<Mutex<String>>,
    menu: DbusMenu,
    item_is_busy: Arc<AtomicBool>,
}

impl Application {
    const NAME: &str = "org.kde.StatusNotifierItem-4242-1";
    const KEY: &str = "org.kde.StatusNotifierItem-4242-1/StatusNotifierItem";

    fn start(bus: &MockBus) -> Self {
        let connection = bus.connection();
        let (asked, asks) = async_channel::unbounded();
        let title = Arc::new(Mutex::new("Chat".to_owned()));
        let item_is_busy: Arc<AtomicBool> = Arc::default();
        let item = Item {
            asked: asked.clone(),
            title: Arc::clone(&title),
            busy: Arc::clone(&item_is_busy),
        };
        let menu = DbusMenu {
            asked,
            grown: Arc::default(),
            busy: Arc::default(),
        };
        let objects = connection.object_server();
        block_on(async {
            objects.at("/StatusNotifierItem", item).await.unwrap();
            objects.at("/MenuBar", menu.clone()).await.unwrap();
            connection.request_name(Self::NAME).await.unwrap();
        });
        Self {
            connection,
            asks,
            title,
            menu,
            item_is_busy,
        }
    }

    fn register(&self) {
        register(&self.connection, Self::NAME);
    }

    fn set_title(&self, title: &str) {
        title.clone_into(&mut self.title.lock().unwrap());
    }

    fn announce_title(&self) {
        let emitter = SignalEmitter::new(&self.connection, "/StatusNotifierItem").unwrap();
        block_on(Item::new_title(&emitter)).unwrap();
    }

    fn announce_menu(&self) {
        let emitter = SignalEmitter::new(&self.connection, "/MenuBar").unwrap();
        block_on(DbusMenu::layout_updated(&emitter, 2, 0)).unwrap();
    }

    /// Waits for the next thing it was asked.
    fn next(&self) -> String {
        next(&self.asks)
    }
}

/// Runs the backend until it is the watcher.
fn watch(bus: &MockBus) -> Follower<State> {
    let tray = Follower::new(bus.run(backend::run));
    bus.wait_for_name(WATCHER);
    tray
}

/// Waits for the next thing an application was asked.
fn next(asks: &Receiver<String>) -> String {
    block_on(within(TIMEOUT, asks.recv()))
        .expect("the application was asked something in time")
        .expect("the application is there")
}

fn register(app: &zbus::Connection, service: &str) {
    block_on(app.call_method(
        Some(WATCHER),
        WATCHER_PATH,
        Some(WATCHER),
        "RegisterStatusNotifierItem",
        &(service),
    ))
    .expect("the watcher takes the item");
}

#[test]
fn an_item_shows_with_its_menu_and_hears_what_is_done_with_it() {
    let Some(bus) = MockBus::start_empty() else {
        return;
    };
    let mut tray = watch(&bus);
    let app = Application::start(&bus);
    app.register();
    let key = Application::KEY.to_owned();
    tray.wait("the item and its menu", |state| {
        state.item(&key).is_some_and(|item| item.menu.is_some())
    });
    let item = tray.state.item(&key).unwrap().clone();
    assert_eq!(item.id, "chrome_status_icon_1");
    assert_eq!(item.name(), "Chat");
    assert!(item.activates, "it answers Activate");
    assert!(!item.click_opens_menu());
    assert_eq!(
        item.pid,
        Some(std::process::id()),
        "the test is the application"
    );
    let tooltip = item.tooltip.as_ref().unwrap();
    assert_eq!(
        (tooltip.title.as_str(), tooltip.text.as_str()),
        ("Chat", "3 <b>unread</b>")
    );
    let pixmap = item.icon.pixmap(2).unwrap();
    assert_eq!((pixmap.width, pixmap.height), (2, 2));
    assert_eq!(&pixmap.data[..4], [255, 0, 0, 255], "ARGB, as sent");
    let menu = item.menu.as_ref().unwrap();
    let labels: Vec<String> = menu.shown().iter().map(|entry| entry.text()).collect();
    assert_eq!(labels, ["Show", "", "Do Not Disturb", "Status"]);
    assert!(menu.find(2).unwrap().separator);
    assert_eq!(menu.find(3).unwrap().toggle, Toggle::Check(true));
    assert!(menu.find(4).unwrap().is_submenu());
    let online = menu.find(5).unwrap();
    assert_eq!(online.toggle, Toggle::Radio(true));
    assert!(!online.enabled);

    // The watcher lists it, and says there is a host.
    let listed: Vec<String> = bus.property(
        WATCHER,
        WATCHER_PATH,
        WATCHER,
        "RegisteredStatusNotifierItems",
    );
    assert_eq!(listed, [key.as_str()]);
    let hosted: bool = bus.property(
        WATCHER,
        WATCHER_PATH,
        WATCHER,
        "IsStatusNotifierHostRegistered",
    );
    assert!(hosted);

    // A change it announces.
    app.set_title("Chat (1)");
    app.announce_title();
    tray.wait("the new title", |state| {
        state
            .item(&key)
            .is_some_and(|item| item.title == "Chat (1)")
    });

    // What the shell asks of it.
    tray.send(Command::Activate {
        key: key.clone(),
        at: Point { x: 10, y: 20 },
        token: Some("token-1".to_owned()),
    });
    assert_eq!(app.next(), "Token token-1", "the token comes first");
    assert_eq!(app.next(), "Activate 10 20");
    tray.send(Command::SecondaryActivate {
        key: key.clone(),
        at: Point { x: 1, y: 2 },
        token: None,
    });
    assert_eq!(app.next(), "SecondaryActivate 1 2");
    tray.send(Command::Scroll {
        key: key.clone(),
        delta: -3,
        horizontal: false,
    });
    assert_eq!(app.next(), "Scroll -3 vertical");
    tray.send(Command::MenuOpened {
        key: key.clone(),
        id: 0,
    });
    assert_eq!(app.next(), "AboutToShow 0");
    assert_eq!(app.next(), "opened 0");
    tray.send(Command::Click {
        key: key.clone(),
        id: 3,
        token: None,
    });
    assert_eq!(app.next(), "clicked 3");
    tray.send(Command::MenuClosed {
        key: key.clone(),
        id: 0,
    });
    assert_eq!(app.next(), "closed 0");

    // The menu changes.
    app.menu.grown.store(true, Ordering::Relaxed);
    app.announce_menu();
    tray.wait("the new entry", |state| {
        state
            .item(&key)
            .and_then(|item| item.menu.as_ref())
            .is_some_and(|menu| menu.find(6).is_some())
    });

    // It registers again, and says nothing of what is new.
    app.set_title("Chat (2)");
    app.menu.grown.store(false, Ordering::Relaxed);
    app.register();
    tray.wait("the item as it is now", |state| {
        state.item(&key).is_some_and(|item| {
            item.title == "Chat (2)"
                && item
                    .menu
                    .as_ref()
                    .is_some_and(|menu| menu.find(6).is_none())
        })
    });

    // The application goes.
    drop(app);
    tray.wait("the item gone", |state| state.items.is_empty());
    let listed: Vec<String> = bus.property(
        WATCHER,
        WATCHER_PATH,
        WATCHER,
        "RegisteredStatusNotifierItems",
    );
    assert!(listed.is_empty());
}

#[test]
fn a_menu_stays_while_its_application_is_busy() {
    let Some(bus) = MockBus::start_empty() else {
        return;
    };
    let mut tray = watch(&bus);
    let app = Application::start(&bus);
    app.register();
    let item = |state: &State| state.item(Application::KEY).cloned().unwrap_or_default();
    tray.wait("the item and its menu", |state| item(state).menu.is_some());

    app.menu.busy.store(true, Ordering::Relaxed);
    app.announce_menu();
    app.set_title("Chat (1)");
    app.announce_title();
    tray.wait("the new title", |state| item(state).title == "Chat (1)");
    assert!(item(&tray.state).menu.is_some());
}

#[test]
fn an_item_that_is_busy_as_it_registers_is_looked_at_again() {
    let Some(bus) = MockBus::start_empty() else {
        return;
    };
    let mut tray = watch(&bus);
    let app = Application::start(&bus);
    app.item_is_busy.store(true, Ordering::Relaxed);
    app.register();
    // No longer than the backend waits for an answer.
    std::thread::sleep(PATIENCE);
    app.item_is_busy.store(false, Ordering::Relaxed);
    tray.wait("the item and its menu", |state| {
        state
            .item(Application::KEY)
            .is_some_and(|item| item.menu.is_some())
    });
}

#[test]
fn an_indicator_registered_by_its_path_opens_its_menu_on_a_click() {
    let Some(bus) = MockBus::start_empty() else {
        return;
    };
    let mut tray = watch(&bus);

    let (asked, _asks) = async_channel::unbounded();
    let app = bus.connection();
    let path = "/org/ayatana/NotificationItem/solaar";
    block_on(async {
        app.object_server().at(path, Indicator).await.unwrap();
        app.object_server()
            .at(
                format!("{path}/Menu"),
                DbusMenu {
                    asked,
                    grown: Arc::default(),
                    busy: Arc::default(),
                },
            )
            .await
            .unwrap();
    });
    register(&app, path);

    let key = format!("{}{path}", app.unique_name().unwrap());
    tray.wait("the indicator and its menu", |state| {
        state.item(&key).is_some_and(|item| item.menu.is_some())
    });
    let item = tray.state.item(&key).unwrap();
    assert!(!item.activates, "libappindicator has no Activate");
    assert!(item.click_opens_menu());
    assert_eq!(item.icon.name.as_deref(), Some("solaar"));
    assert_eq!(
        item.icon_theme_path.as_deref(),
        Some("/usr/share/solaar/icons")
    );
    assert_eq!(item.name(), "solaar", "named by its id without a title");
    assert!(item.app_hints.contains(&"solaar".to_owned()));
}

#[test]
fn an_item_without_the_activate_it_lists_is_found_out() {
    let Some(bus) = MockBus::start_empty() else {
        return;
    };
    let mut tray = watch(&bus);

    let app = bus.connection();
    let path = "/StatusNotifierItem";
    block_on(app.object_server().at(path, Boaster)).unwrap();
    register(&app, path);
    let key = format!("{}{path}", app.unique_name().unwrap());
    tray.wait("the item", |state| {
        state.item(&key).is_some_and(|item| item.activates)
    });

    tray.send(Command::Activate {
        key: key.clone(),
        at: Point::default(),
        token: None,
    });
    tray.wait("the item to be found out", |state| {
        state.item(&key).is_some_and(|item| !item.activates)
    });
}

/// Another program's watcher, listing one item and taking hosts.
struct OtherWatcher {
    items: Vec<String>,
    hosts: Sender<String>,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl OtherWatcher {
    async fn register_status_notifier_host(&self, service: String) {
        let _ = self.hosts.send(service).await;
    }

    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.items.clone()
    }
}

#[test]
fn another_watcher_is_followed_and_then_replaced() {
    let Some(bus) = MockBus::start_empty() else {
        return;
    };
    let app = bus.connection();
    let path = "/org/ayatana/NotificationItem/solaar";
    block_on(app.object_server().at(path, Indicator)).unwrap();
    let key = format!("{}{path}", app.unique_name().unwrap());

    let (hosts, hosted) = async_channel::unbounded();
    let other = bus.connection();
    block_on(async {
        other
            .object_server()
            .at(
                WATCHER_PATH,
                OtherWatcher {
                    items: vec![key.clone()],
                    hosts,
                },
            )
            .await
            .unwrap();
        other.request_name(WATCHER).await.unwrap();
    });

    let mut tray = Follower::<State>::new(bus.run(backend::run));
    let host = next(&hosted);
    assert!(
        host.starts_with("org.kde.StatusNotifierHost-"),
        "gniri hosts for the other watcher: {host}"
    );
    tray.wait("the item the other watcher lists", |state| {
        state.item(&key).is_some()
    });

    // The other program goes: gniri is the watcher now, and the item
    // registering again changes nothing.
    drop(other);
    let deadline = std::time::Instant::now() + TIMEOUT;
    loop {
        let owner = block_on(bus.control.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "NameHasOwner",
            &(WATCHER),
        ))
        .ok()
        .and_then(|reply| reply.body().deserialize::<bool>().ok());
        if owner == Some(true) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "gniri took the watcher's name"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    register(&app, path);
    let listed: Vec<String> = bus.property(
        WATCHER,
        WATCHER_PATH,
        WATCHER,
        "RegisteredStatusNotifierItems",
    );
    assert_eq!(listed, [key.as_str()]);
    assert_eq!(tray.state.items.len(), 1);
}
