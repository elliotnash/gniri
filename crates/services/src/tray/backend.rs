// SPDX-License-Identifier: GPL-3.0-or-later

//! The StatusNotifierWatcher, served on the session bus, and the host that
//! follows the items registered with it. Port of what
//! `statusNotifierWatcher.js`, `appIndicator.js` and `dbusMenu.js` of
//! GNOME's AppIndicator extension do.
//!
//! Applications register their items with whoever owns
//! `org.kde.StatusNotifierWatcher`. That is gniri where nothing else has
//! the name; where something does (another panel), gniri registers as a
//! host with it and follows the items it lists, and takes the name over
//! if it goes.
//!
//! Each item's properties and its menu are read when it registers and
//! again when it says they changed. An item that does not answer is given
//! up on after a while ([`PATIENCE`]).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use futures_lite::StreamExt;
use futures_lite::future::or;
use serde::Deserialize;
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::{OwnedObjectPath, OwnedVariant, Variant, as_variant};

use super::{
    Command, Event, Icon, Item, Menu, MenuItem, Pixmap, Point, Status, Toggle, Tooltip,
    command_name, locate,
};
use crate::bus::{self, Object, PATIENCE, PROPERTIES, Wakes};
use crate::process_app;
use crate::values::{boolean, bytes, integer, plain, text, texts};

const INTROSPECTABLE: &str = "org.freedesktop.DBus.Introspectable";
pub const WATCHER: &str = "org.kde.StatusNotifierWatcher";
pub const WATCHER_PATH: &str = "/StatusNotifierWatcher";
pub const ITEM: &str = "org.kde.StatusNotifierItem";
pub const MENU: &str = "com.canonical.dbusmenu";

/// When an item that could not be read is tried once more.
const LOOK_AGAIN: Duration = Duration::from_secs(5);

/// What the watcher object passes on.
enum Request {
    /// `RegisterStatusNotifierItem`, and who called it.
    Item {
        service: String,
        sender: Option<String>,
    },
}

/// The object applications register their items with. It only passes
/// calls on to [`run`]; what it lists is kept by the worker.
struct Watcher {
    requests: Sender<Request>,
    registered: Arc<Mutex<Vec<String>>>,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    async fn register_status_notifier_item(
        &self,
        #[zbus(header)] header: Header<'_>,
        service: String,
    ) {
        let sender = header.sender().map(ToString::to_string);
        let _ = self.requests.send(Request::Item { service, sender }).await;
    }

    /// gniri is the host; another may show the same items, and is told
    /// of them by the signals.
    async fn register_status_notifier_host(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        _service: String,
    ) {
        let _ = Self::status_notifier_host_registered(&emitter).await;
    }

    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.registered
            .lock()
            .map(|registered| registered.clone())
            .unwrap_or_default()
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }

    #[zbus(signal)]
    async fn status_notifier_item_registered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_item_unregistered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_registered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// A picture in the protocol's form.
type RawPixmap = (i32, i32, Vec<u8>);
/// GetLayout's answer: a revision, and the root entry with its
/// properties and its children (each an entry of the same form).
type Layout = (u32, (i32, HashMap<String, OwnedVariant>, Vec<OwnedVariant>));

/// An item's properties, as far as gniri reads them, decoded straight
/// from the reply (a pixmap would otherwise be a variant for each byte).
/// One that sends a property of another type than the specification's is
/// read through [`loose_properties`] instead.
#[derive(Debug, Default, Deserialize, zbus::Type)]
#[zbus(signature = "a{sv}")]
#[serde(default, rename_all = "PascalCase")]
struct Properties {
    #[serde(with = "as_variant::optional")]
    id: Option<String>,
    #[serde(with = "as_variant::optional")]
    title: Option<String>,
    #[serde(with = "as_variant::optional")]
    status: Option<String>,
    #[serde(with = "as_variant::optional")]
    icon_theme_path: Option<String>,
    #[serde(with = "as_variant::optional")]
    icon_name: Option<String>,
    #[serde(with = "as_variant::optional")]
    icon_pixmap: Option<Vec<RawPixmap>>,
    #[serde(with = "as_variant::optional")]
    overlay_icon_name: Option<String>,
    #[serde(with = "as_variant::optional")]
    overlay_icon_pixmap: Option<Vec<RawPixmap>>,
    #[serde(with = "as_variant::optional")]
    attention_icon_name: Option<String>,
    #[serde(with = "as_variant::optional")]
    attention_icon_pixmap: Option<Vec<RawPixmap>>,
    #[serde(with = "as_variant::optional")]
    tool_tip: Option<(String, Vec<RawPixmap>, String, String)>,
    #[serde(with = "as_variant::optional")]
    item_is_menu: Option<bool>,
    #[serde(with = "as_variant::optional")]
    menu: Option<OwnedObjectPath>,
    #[serde(rename = "XAyatanaLabel", with = "as_variant::optional")]
    label: Option<String>,
}

/// `a(iiay)`, read loosely.
fn loose_pixmaps(value: &Variant<'_>) -> Vec<RawPixmap> {
    let Variant::Array(array) = plain(value) else {
        return Vec::new();
    };
    array
        .inner()
        .iter()
        .filter_map(|pixmap| match plain(pixmap) {
            Variant::Structure(fields) => match fields.fields() {
                [width, height, data] => Some((
                    i32::try_from(integer(width)?).ok()?,
                    i32::try_from(integer(height)?).ok()?,
                    bytes(data)?,
                )),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// The properties of an item that sends some of them in a type of its own
/// choosing: what can be made sense of is kept.
fn loose_properties(all: &HashMap<String, OwnedVariant>) -> Properties {
    let get = |name: &str| all.get(name).map(|value| &**value);
    let string = |name: &str| get(name).and_then(text);
    let pixmaps = |name: &str| get(name).map(loose_pixmaps);
    let tool_tip = get("ToolTip").and_then(|value| match plain(value) {
        Variant::Structure(fields) => match fields.fields() {
            [_icon, _pixmaps, title, text_] => {
                Some((String::new(), Vec::new(), text(title)?, text(text_)?))
            }
            _ => None,
        },
        // Some send only a text.
        other => text(other).map(|title| (String::new(), Vec::new(), title, String::new())),
    });
    Properties {
        id: string("Id"),
        title: string("Title"),
        status: string("Status"),
        icon_theme_path: string("IconThemePath"),
        icon_name: string("IconName"),
        icon_pixmap: pixmaps("IconPixmap"),
        overlay_icon_name: string("OverlayIconName"),
        overlay_icon_pixmap: pixmaps("OverlayIconPixmap"),
        attention_icon_name: string("AttentionIconName"),
        attention_icon_pixmap: pixmaps("AttentionIconPixmap"),
        tool_tip,
        item_is_menu: get("ItemIsMenu").and_then(boolean),
        menu: string("Menu").and_then(|path| OwnedObjectPath::try_from(path).ok()),
        label: string("XAyatanaLabel"),
    }
}

fn icon(name: Option<String>, pixmaps: Option<Vec<RawPixmap>>) -> Icon {
    Icon {
        name: name.filter(|name| !name.trim().is_empty()),
        pixmaps: pixmaps
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(width, height, data)| Pixmap::new(width, height, data))
            .map(Arc::new)
            .collect(),
    }
}

/// The menu's object path, unless it says there is none.
fn menu_path(properties: &Properties) -> Option<String> {
    let path = properties.menu.as_ref()?.as_str();
    (path != "/" && path != "/NO_DBUSMENU").then(|| path.to_owned())
}

/// The item that `properties` describe, without what is learned
/// elsewhere (its methods, its process).
fn item_of(key: &str, properties: Properties) -> Item {
    let non_empty = |text: Option<String>| text.filter(|text| !text.trim().is_empty());
    let tooltip = properties
        .tool_tip
        .map(|(_icon, _pixmaps, title, text)| Tooltip { title, text })
        .filter(|tooltip| !tooltip.is_empty());
    Item {
        key: key.to_owned(),
        id: properties.id.unwrap_or_default(),
        title: properties.title.unwrap_or_default(),
        status: properties
            .status
            .as_deref()
            .map_or(Status::Active, Status::from_property),
        icon: icon(properties.icon_name, properties.icon_pixmap),
        attention_icon: icon(
            properties.attention_icon_name,
            properties.attention_icon_pixmap,
        ),
        overlay_icon: icon(properties.overlay_icon_name, properties.overlay_icon_pixmap),
        icon_theme_path: non_empty(properties.icon_theme_path),
        tooltip,
        label: non_empty(properties.label),
        item_is_menu: properties.item_is_menu.unwrap_or(false),
        ..Item::default()
    }
}

/// One entry of a menu from GetLayout's `(ia{sv}av)`.
fn menu_item(value: &Variant<'_>) -> Option<MenuItem> {
    let Variant::Structure(fields) = plain(value) else {
        return None;
    };
    let [id, properties, children] = fields.fields() else {
        return None;
    };
    let mut item = MenuItem {
        id: i32::try_from(integer(id)?).ok()?,
        ..MenuItem::default()
    };
    let mut toggle_type = None;
    let mut toggle_state = 0;
    if let Variant::Dict(properties) = plain(properties) {
        for (name, value) in properties.iter() {
            let Some(name) = text(name) else { continue };
            match name.as_str() {
                "type" => item.separator = text(value).as_deref() == Some("separator"),
                "label" => item.label = text(value).unwrap_or_default(),
                "enabled" => item.enabled = boolean(value).unwrap_or(true),
                "visible" => item.visible = boolean(value).unwrap_or(true),
                "icon-name" => item.icon_name = text(value).filter(|name| !name.is_empty()),
                "icon-data" => {
                    item.icon_data = bytes(value).filter(|data| !data.is_empty()).map(Arc::new);
                }
                "toggle-type" => toggle_type = text(value),
                "toggle-state" => toggle_state = integer(value).unwrap_or(0),
                "children-display" => item.submenu = text(value).as_deref() == Some("submenu"),
                _ => {}
            }
        }
    }
    item.toggle = match toggle_type.as_deref() {
        Some("checkmark") => Toggle::Check(toggle_state == 1),
        Some("radio") => Toggle::Radio(toggle_state == 1),
        _ => Toggle::None,
    };
    if let Variant::Array(children) = plain(children) {
        item.children = children.inner().iter().filter_map(menu_item).collect();
    }
    Some(item)
}

/// The names in an introspection's `interface` called `interface`.
fn methods(xml: &str, interface: &str) -> Vec<String> {
    // Introspection data has a DOCTYPE, which the parser refuses unless
    // told otherwise.
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..roxmltree::ParsingOptions::default()
    };
    let Ok(document) = roxmltree::Document::parse_with_options(xml, options) else {
        return Vec::new();
    };
    document
        .descendants()
        .filter(|node| node.has_tag_name("interface") && node.attribute("name") == Some(interface))
        .flat_map(|node| node.children())
        .filter(|node| node.has_tag_name("method"))
        .filter_map(|node| node.attribute("name").map(str::to_owned))
        .collect()
}

/// The names a process's application may go by: its sandbox's, its
/// systemd unit's and its command's.
fn process_hints(pid: u32) -> Vec<String> {
    let mut hints: Vec<String> = process_app::sandboxed(pid)
        .into_iter()
        .chain(process_app::of_unit(pid))
        .collect();
    if let Ok(line) = std::fs::read(format!("/proc/{pid}/cmdline")) {
        let arguments: Vec<String> = line
            .split(|byte| *byte == 0)
            .filter(|argument| !argument.is_empty())
            .map(|argument| String::from_utf8_lossy(argument).into_owned())
            .collect();
        if let Some(name) = command_name(&arguments) {
            hints.push(name);
        }
    }
    hints
}

/// What the host knows of one item besides what the shell is told.
struct Tracked {
    key: String,
    /// The name it is called by: the one it registered, which may be one
    /// it owns or its connection's own.
    bus_name: String,
    path: String,
    /// Its connection's own name, which its signals come from.
    owner: String,
    menu_path: Option<String>,
    /// It takes an activation token before it is asked to raise a window
    /// (`ProvideXdgActivationToken`, KDE's addition).
    takes_tokens: bool,
    /// What it was last reported as, its menu aside.
    reported: Item,
    menu: Option<Menu>,
}

enum Work {
    /// An item to follow: as registered with gniri's watcher (a name or
    /// a path, and the caller), or as listed by another (name and path).
    Register {
        service: String,
        sender: Option<String>,
    },
    /// Another watcher says an item has gone.
    Unregister(String),
    /// A bus name has a new owner, or none.
    Owner {
        name: String,
        owned: bool,
    },
    /// An item said something about it changed.
    Refresh {
        owner: String,
        path: String,
    },
    /// A menu said its entries changed.
    RefreshMenu {
        owner: String,
        path: String,
    },
    /// At the items that could not be read.
    LookAgain,
    Command(Command),
}

impl Work {
    /// Whether `self` does what `other` does, so one of them can be left
    /// out: an item that animates its icon says so many times a second.
    fn repeats(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Refresh { owner, path },
                Self::Refresh {
                    owner: other_owner,
                    path: other_path,
                },
            )
            | (
                Self::RefreshMenu { owner, path },
                Self::RefreshMenu {
                    owner: other_owner,
                    path: other_path,
                },
            ) => owner == other_owner && path == other_path,
            _ => false,
        }
    }
}

struct Worker {
    connection: zbus::Connection,
    events: Sender<Event>,
    items: Vec<Tracked>,
    /// What the watcher object lists.
    registered: Arc<Mutex<Vec<String>>>,
    /// gniri owns the watcher's name; else another does, whose list is
    /// followed.
    watching: bool,
    /// The name gniri hosts under.
    host: String,
    /// The keys of the items that could not be read, or not their menus,
    /// and when to try again.
    unread: Vec<String>,
    look_at: Option<Instant>,
}

impl Worker {
    async fn call<B>(
        &self,
        object: Object<'_>,
        method: &str,
        body: &B,
    ) -> zbus::Result<zbus::Message>
    where
        B: serde::Serialize + zbus::DynamicType,
    {
        bus::call(&self.connection, object, method, body, PATIENCE).await
    }

    /// Calls a method for its effect, and says so if that fails.
    async fn tell<B>(&self, tracked: &Tracked, interface: &str, method: &str, body: &B)
    where
        B: serde::Serialize + zbus::DynamicType,
    {
        let path = if interface == MENU {
            tracked.menu_path.as_deref().unwrap_or("/")
        } else {
            tracked.path.as_str()
        };
        let object = (tracked.bus_name.as_str(), path, interface);
        if let Err(error) = self.call(object, method, body).await {
            eprintln!("gniri: tray: {}: {method}: {error}", tracked.key);
        }
    }

    async fn properties(&self, bus_name: &str, path: &str) -> Option<Properties> {
        let reply = self
            .call((bus_name, path, PROPERTIES), "GetAll", &(ITEM))
            .await
            .ok()?;
        let body = reply.body();
        match body.deserialize::<Properties>() {
            Ok(properties) => Some(properties),
            Err(_) => body
                .deserialize::<HashMap<String, OwnedVariant>>()
                .ok()
                .map(|all| loose_properties(&all)),
        }
    }

    async fn layout(&self, bus_name: &str, path: &str) -> Option<Menu> {
        let no_properties: Vec<&str> = Vec::new();
        let reply = self
            .call(
                (bus_name, path, MENU),
                "GetLayout",
                &(0i32, -1i32, no_properties),
            )
            .await
            .ok()?;
        let body = reply.body();
        let (_revision, root): Layout = body.deserialize().ok()?;
        let (_id, _properties, children) = root;
        Some(Menu {
            items: children
                .iter()
                .filter_map(|child| menu_item(child))
                .collect(),
        })
    }

    fn index(&self, key: &str) -> Option<usize> {
        self.items.iter().position(|tracked| tracked.key == key)
    }

    fn find(&self, owner: &str, path: &str) -> Option<usize> {
        self.items
            .iter()
            .position(|tracked| tracked.owner == owner && tracked.path == path)
    }

    /// Sends an event. False once the shell has gone.
    async fn send(&self, event: Event) -> bool {
        self.events.send(event).await.is_ok()
    }

    fn list(&self) {
        if let Ok(mut registered) = self.registered.lock() {
            *registered = self.items.iter().map(|item| item.key.clone()).collect();
        }
    }

    async fn emit(&self, key: &str, registered: bool) {
        if !self.watching {
            return;
        }
        let Ok(emitter) = SignalEmitter::new(&self.connection, WATCHER_PATH) else {
            return;
        };
        let _ = if registered {
            Watcher::status_notifier_item_registered(&emitter, key).await
        } else {
            Watcher::status_notifier_item_unregistered(&emitter, key).await
        };
    }

    async fn register(&mut self, service: &str, sender: Option<&str>) -> bool {
        let Some((bus_name, path)) = locate(service, sender) else {
            return true;
        };
        let key = format!("{bus_name}{path}");
        if let Some(index) = self.index(&key) {
            // Perhaps made anew, without a word of what differs.
            return self.refresh(index).await && self.refresh_menu(index).await;
        }
        let Some(owner) = bus::owner(&self.connection, &bus_name).await else {
            return true; // Gone before it could be looked at.
        };
        let Some(properties) = self.properties(&bus_name, &path).await else {
            eprintln!("gniri: tray: {key}: its properties cannot be read");
            self.look_again(key);
            return true;
        };
        let introspection: String = self
            .call((&bus_name, &path, INTROSPECTABLE), "Introspect", &())
            .await
            .and_then(|reply| reply.body().deserialize())
            .unwrap_or_default();
        let methods = methods(&introspection, ITEM);
        let has = |method: &str| methods.iter().any(|name| name == method);
        let pid = bus::process_id(&self.connection, &owner).await;

        let menu_path = menu_path(&properties);
        let mut item = item_of(&key, properties);
        item.activates = has("Activate");
        item.context_menu = has("ContextMenu");
        item.pid = pid;
        item.app_hints = hints(pid, &item);
        let tracked = Tracked {
            key: key.clone(),
            bus_name,
            path,
            owner,
            menu_path,
            takes_tokens: has("ProvideXdgActivationToken"),
            reported: item.clone(),
            menu: None,
        };
        self.items.push(tracked);
        self.list();
        self.emit(&key, true).await;
        if !self.send(Event::Item(Box::new(item))).await {
            return false;
        }
        let index = self.items.len() - 1;
        if !self.refresh_menu(index).await {
            return false;
        }
        let tracked = &self.items[index];
        if tracked.menu_path.is_some() && tracked.menu.is_none() {
            self.look_again(key);
        }
        true
    }

    /// Has the item registered once more after a while: its application may
    /// have been busy starting.
    fn look_again(&mut self, key: String) {
        self.unread.push(key);
        self.look_at = Some(Instant::now() + LOOK_AGAIN);
    }

    /// Reads an item's menu again and tells the shell if it changed. One
    /// that cannot be read stays as it is: its application may be busy.
    async fn refresh_menu(&mut self, index: usize) -> bool {
        let tracked = &self.items[index];
        let menu = match &tracked.menu_path {
            Some(path) => match self.layout(&tracked.bus_name, path).await {
                Some(menu) => Some(menu),
                None => return true,
            },
            None => None,
        };
        if tracked.menu == menu {
            return true;
        }
        let key = tracked.key.clone();
        self.items[index].menu = menu.clone();
        self.send(Event::Menu { key, menu }).await
    }

    async fn refresh(&mut self, index: usize) -> bool {
        let tracked = &self.items[index];
        let Some(properties) = self.properties(&tracked.bus_name, &tracked.path).await else {
            return true;
        };
        let menu_path = menu_path(&properties);
        let old = &tracked.reported;
        let mut item = item_of(&tracked.key, properties);
        // What is not among the properties stays as it was learned.
        item.activates = old.activates;
        item.context_menu = old.context_menu;
        item.pid = old.pid;
        item.app_hints = hints(old.pid, &item);
        let menu_moved = tracked.menu_path != menu_path;
        let changed = item != tracked.reported;
        let tracked = &mut self.items[index];
        tracked.menu_path = menu_path;
        if changed {
            tracked.reported = item.clone();
            if !self.send(Event::Item(Box::new(item))).await {
                return false;
            }
        }
        !menu_moved || self.refresh_menu(index).await
    }

    async fn remove(&mut self, index: usize) -> bool {
        let tracked = self.items.remove(index);
        self.list();
        self.emit(&tracked.key, false).await;
        self.send(Event::Gone(tracked.key)).await
    }

    /// Follows the items another watcher lists, as a host of its.
    async fn adopt(&mut self) -> bool {
        let _ = self
            .call(
                (WATCHER, WATCHER_PATH, WATCHER),
                "RegisterStatusNotifierHost",
                &(self.host.as_str()),
            )
            .await;
        let listed = self
            .call(
                (WATCHER, WATCHER_PATH, PROPERTIES),
                "Get",
                &(WATCHER, "RegisteredStatusNotifierItems"),
            )
            .await
            .and_then(|reply| reply.body().deserialize::<OwnedVariant>())
            .ok()
            .and_then(|value| texts(&value))
            .unwrap_or_default();
        for service in listed {
            if !self.register(&service, None).await {
                return false;
            }
        }
        true
    }

    /// Takes the watcher's name if nobody has it.
    async fn take_name(&mut self) {
        let reply = self
            .connection
            .request_name_with_flags(WATCHER, RequestNameFlags::DO_NOT_QUEUE)
            .await;
        self.watching = matches!(reply, Ok(RequestNameReply::PrimaryOwner));
    }

    async fn provide_token(&self, tracked: &Tracked, token: Option<&str>) {
        if let Some(token) = token
            && tracked.takes_tokens
        {
            self.tell(tracked, ITEM, "ProvideXdgActivationToken", &(token))
                .await;
        }
    }

    async fn command(&mut self, command: Command) -> bool {
        let key = match &command {
            Command::Activate { key, .. }
            | Command::SecondaryActivate { key, .. }
            | Command::ContextMenu { key, .. }
            | Command::Scroll { key, .. }
            | Command::MenuOpened { key, .. }
            | Command::MenuClosed { key, .. }
            | Command::Click { key, .. } => key.clone(),
        };
        let Some(index) = self.index(&key) else {
            return true;
        };
        let tracked = &self.items[index];
        match command {
            Command::Activate {
                at: Point { x, y },
                token,
                ..
            } => {
                self.provide_token(tracked, token.as_deref()).await;
                let answer = self
                    .call(
                        (&tracked.bus_name, &tracked.path, ITEM),
                        "Activate",
                        &(x, y),
                    )
                    .await;
                if let Err(zbus::Error::FDO(error)) = answer
                    && matches!(*error, zbus::fdo::Error::UnknownMethod(_))
                {
                    self.items[index].reported.activates = false;
                    return self.send(Event::CannotActivate(key)).await;
                }
            }
            Command::SecondaryActivate {
                at: Point { x, y },
                token,
                ..
            } => {
                self.provide_token(tracked, token.as_deref()).await;
                self.tell(tracked, ITEM, "SecondaryActivate", &(x, y)).await;
            }
            Command::ContextMenu {
                at: Point { x, y }, ..
            } => {
                self.tell(tracked, ITEM, "ContextMenu", &(x, y)).await;
            }
            Command::Scroll {
                delta, horizontal, ..
            } => {
                let orientation = if horizontal { "horizontal" } else { "vertical" };
                self.tell(tracked, ITEM, "Scroll", &(delta, orientation))
                    .await;
            }
            Command::MenuOpened { id, .. } => {
                let Some(path) = tracked.menu_path.clone() else {
                    return true;
                };
                // Some fill their menus in only now (Qt's `aboutToShow`).
                let update: bool = self
                    .call((&tracked.bus_name, &path, MENU), "AboutToShow", &(id))
                    .await
                    .and_then(|reply| reply.body().deserialize())
                    .unwrap_or(false);
                let data = Variant::from(0i32);
                self.tell(tracked, MENU, "Event", &(id, "opened", data, 0u32))
                    .await;
                if update {
                    return self.refresh_menu(index).await;
                }
            }
            Command::MenuClosed { id, .. } => {
                if tracked.menu_path.is_some() {
                    let data = Variant::from(0i32);
                    self.tell(tracked, MENU, "Event", &(id, "closed", data, 0u32))
                        .await;
                }
            }
            Command::Click { id, token, .. } => {
                if tracked.menu_path.is_some() {
                    self.provide_token(tracked, token.as_deref()).await;
                    let data = Variant::from(0i32);
                    self.tell(tracked, MENU, "Event", &(id, "clicked", data, 0u32))
                        .await;
                }
            }
        }
        true
    }

    /// Does one piece of work. False once the shell has gone.
    async fn work(&mut self, work: Work) -> bool {
        match work {
            Work::Register { service, sender } => self.register(&service, sender.as_deref()).await,
            Work::Unregister(service) => {
                let key = locate(&service, None).map(|(name, path)| format!("{name}{path}"));
                match key.and_then(|key| self.index(&key)) {
                    Some(index) => self.remove(index).await,
                    None => true,
                }
            }
            Work::Owner { name, owned } => {
                if name == WATCHER {
                    // Another watcher went, or came in its place.
                    if !self.watching {
                        if !owned {
                            self.take_name().await;
                        }
                        if !self.watching {
                            return self.adopt().await;
                        }
                    }
                    return true;
                }
                if owned {
                    return true;
                }
                while let Some(index) = self
                    .items
                    .iter()
                    .position(|tracked| tracked.bus_name == name || tracked.owner == name)
                {
                    if !self.remove(index).await {
                        return false;
                    }
                }
                true
            }
            Work::Refresh { owner, path } => match self.find(&owner, &path) {
                Some(index) => self.refresh(index).await,
                None => true,
            },
            Work::RefreshMenu { owner, path } => {
                let index = self.items.iter().position(|tracked| {
                    tracked.owner == owner && tracked.menu_path.as_deref() == Some(&path)
                });
                match index {
                    Some(index) => self.refresh_menu(index).await,
                    None => true,
                }
            }
            Work::LookAgain => {
                for key in std::mem::take(&mut self.unread) {
                    if !self.register(&key, None).await {
                        return false;
                    }
                }
                // Once only: the others wait for as long as one that hangs.
                self.unread.clear();
                self.look_at = None;
                true
            }
            Work::Command(command) => self.command(command).await,
        }
    }
}

/// The names an item's application may go by: its process's, then what
/// it calls itself.
fn hints(pid: Option<u32>, item: &Item) -> Vec<String> {
    let mut hints = pid.map(process_hints).unwrap_or_default();
    hints.extend([item.id.clone(), item.title.clone()]);
    let mut seen = Vec::new();
    hints.retain(|hint| {
        let new = !hint.trim().is_empty() && !seen.contains(hint);
        seen.push(hint.clone());
        new
    });
    hints
}

/// Whose signal it is, and where it was sent from.
fn origin(message: &zbus::Message) -> Option<(String, String)> {
    let header = message.header();
    Some((header.sender()?.to_string(), header.path()?.to_string()))
}

/// Serves the watcher, or follows another's, until the shell goes away.
pub async fn run(
    connection: zbus::Connection,
    events: Sender<Event>,
    commands: Receiver<Command>,
) -> zbus::Result<()> {
    let (requests, incoming) = async_channel::unbounded();
    let registered = Arc::new(Mutex::new(Vec::new()));
    connection
        .object_server()
        .at(
            WATCHER_PATH,
            Watcher {
                requests,
                registered: Arc::clone(&registered),
            },
        )
        .await?;
    // A host takes a name of this form; another watcher may look for it.
    let host = format!("org.kde.StatusNotifierHost-{}", std::process::id());
    let _ = connection.request_name(host.as_str()).await;
    let own_name = connection.unique_name().map(ToString::to_string);

    let names = bus::owner_changes(&connection).await?;
    let items = bus::receive(&connection, bus::signals().interface(ITEM)).await?;
    let rule = bus::signals()
        .interface(PROPERTIES)
        .member("PropertiesChanged")
        .arg(0, ITEM);
    let item_properties = bus::receive(&connection, rule).await?;
    let refresh = |message: zbus::Message| {
        let (owner, path) = origin(&message)?;
        Some(Work::Refresh { owner, path })
    };
    let menus = bus::receive(&connection, bus::signals().interface(MENU))
        .await?
        .filter_map(|message| {
            let member = message.header().member()?.to_string();
            if member != "LayoutUpdated" && member != "ItemsPropertiesUpdated" {
                return None;
            }
            let (owner, path) = origin(&message)?;
            Some(Work::RefreshMenu { owner, path })
        });
    // Another watcher's, while gniri follows it; gniri's own are not news.
    let watcher = bus::receive(&connection, bus::signals().interface(WATCHER))
        .await?
        .filter_map(move |message| {
            let sender = message.header().sender()?.to_string();
            if own_name.as_deref() == Some(sender.as_str()) {
                return None;
            }
            let member = message.header().member()?.to_string();
            let service: String = message.body().deserialize().ok()?;
            match member.as_str() {
                "StatusNotifierItemRegistered" => Some(Work::Register {
                    service,
                    sender: None,
                }),
                "StatusNotifierItemUnregistered" => Some(Work::Unregister(service)),
                _ => None,
            }
        });

    let streams: Vec<Wakes<Work>> = vec![
        Box::pin(incoming.map(|request| match request {
            Request::Item { service, sender } => Work::Register { service, sender },
        })),
        Box::pin(commands.map(Work::Command)),
        Box::pin(names.map(|(name, owner)| Work::Owner {
            name,
            owned: owner.is_some(),
        })),
        Box::pin(items.filter_map(refresh)),
        Box::pin(item_properties.filter_map(refresh)),
        Box::pin(menus),
        Box::pin(watcher),
    ];
    let mut worker = Worker {
        connection: connection.clone(),
        events,
        items: Vec::new(),
        registered,
        watching: false,
        host,
        unread: Vec::new(),
        look_at: None,
    };
    bus::queued(streams, async |queue| {
        worker.take_name().await;
        if !worker.watching {
            eprintln!(
                "gniri: tray: another program is the {WATCHER}; gniri shows the items it lists"
            );
            if !worker.adopt().await {
                return;
            }
        }
        loop {
            let look_again = async {
                bus::until(worker.look_at).await;
                Some(vec![Work::LookAgain])
            };
            let batch = or(look_again, bus::batch(&queue, Work::repeats)).await;
            let Some(batch) = batch else {
                return;
            };
            for work in batch {
                if !worker.work(work).await {
                    return; // The shell went away.
                }
            }
        }
    })
    .await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_introspection_lists_an_interfaces_methods() {
        let xml = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN"
          "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
          <node>
            <interface name="org.freedesktop.DBus.Properties">
              <method name="Get"/>
            </interface>
            <interface name="org.kde.StatusNotifierItem">
              <method name="Scroll"><arg type="i"/><arg type="s"/></method>
              <method name="SecondaryActivate"/>
              <property name="Id" type="s" access="read"/>
            </interface>
          </node>"#;
        assert_eq!(methods(xml, ITEM), ["Scroll", "SecondaryActivate"]);
        assert!(methods("not xml", ITEM).is_empty());
    }

    #[test]
    fn a_menu_says_none_in_two_ways() {
        let with = |path: &str| Properties {
            menu: Some(OwnedObjectPath::try_from(path).unwrap()),
            ..Properties::default()
        };
        assert_eq!(menu_path(&with("/MenuBar")).as_deref(), Some("/MenuBar"));
        assert_eq!(menu_path(&with("/")), None);
        assert_eq!(menu_path(&with("/NO_DBUSMENU")), None);
        assert_eq!(menu_path(&Properties::default()), None);
    }

    #[test]
    fn signals_for_the_same_thing_are_handled_once() {
        let refresh = |owner: &str| Work::Refresh {
            owner: owner.to_owned(),
            path: "/StatusNotifierItem".to_owned(),
        };
        assert!(refresh(":1.2").repeats(&refresh(":1.2")));
        assert!(!refresh(":1.2").repeats(&refresh(":1.3")));
        let menu = Work::RefreshMenu {
            owner: ":1.2".to_owned(),
            path: "/StatusNotifierItem".to_owned(),
        };
        assert!(!refresh(":1.2").repeats(&menu));
        let command = Work::Command(Command::MenuClosed {
            key: "a".to_owned(),
            id: 0,
        });
        assert!(!command.repeats(&command));
    }
}
