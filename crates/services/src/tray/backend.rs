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

use async_channel::{Receiver, SendError, Sender};
use futures_lite::StreamExt;
use futures_lite::future::or;
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::object_server::SignalEmitter;
use zbus::{OwnedVariant, Variant};

use super::read::{
    Layout, Properties, hints, item_of, locate, loose_properties, menu_item, menu_path, methods,
    process_names,
};
use super::watcher::Watcher;
use super::{Command, Event, Item, Menu, Point};
use crate::bus::{self, Object, PATIENCE, PROPERTIES, Wakes};
use crate::values::texts;

const INTROSPECTABLE: &str = "org.freedesktop.DBus.Introspectable";
pub const WATCHER: &str = "org.kde.StatusNotifierWatcher";
pub const WATCHER_PATH: &str = "/StatusNotifierWatcher";
pub const ITEM: &str = "org.kde.StatusNotifierItem";
pub const MENU: &str = "com.canonical.dbusmenu";

/// When an item that could not be read is tried once more.
const LOOK_AGAIN: Duration = Duration::from_secs(5);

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
    /// The names its process's application may go by.
    process_names: Vec<String>,
    /// What it was last reported as, its menu aside.
    reported: Item,
    menu: Option<Menu>,
}

pub(super) enum Work {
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

/// Fails once the shell has gone.
type Sent = Result<(), SendError<Event>>;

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

    async fn send(&self, event: Event) -> Sent {
        self.events.send(event).await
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

    async fn register(&mut self, service: &str, sender: Option<&str>) -> Sent {
        let Some((bus_name, path)) = locate(service, sender) else {
            return Ok(());
        };
        let key = format!("{bus_name}{path}");
        if let Some(index) = self.index(&key) {
            // Perhaps made anew, without a word of what differs.
            self.refresh(index).await?;
            return self.refresh_menu(index).await;
        }
        let Some(owner) = bus::owner(&self.connection, &bus_name).await else {
            return Ok(()); // Gone before it could be looked at.
        };
        let Some(properties) = self.properties(&bus_name, &path).await else {
            eprintln!("gniri: tray: {key}: its properties cannot be read");
            self.look_again(key);
            return Ok(());
        };
        let introspection: String = self
            .call((&bus_name, &path, INTROSPECTABLE), "Introspect", &())
            .await
            .and_then(|reply| reply.body().deserialize())
            .unwrap_or_default();
        let methods = methods(&introspection, ITEM);
        let has = |method: &str| methods.iter().any(|name| name == method);
        let pid = bus::process_id(&self.connection, &owner).await;
        let process_names = pid.map(process_names).unwrap_or_default();

        let menu_path = menu_path(&properties);
        let mut item = item_of(&key, properties);
        item.activates = has("Activate");
        item.context_menu = has("ContextMenu");
        item.pid = pid;
        item.app_hints = hints(&process_names, &item);
        self.items.push(Tracked {
            key: key.clone(),
            bus_name,
            path,
            owner,
            menu_path,
            takes_tokens: has("ProvideXdgActivationToken"),
            process_names,
            reported: item.clone(),
            menu: None,
        });
        self.list();
        self.emit(&key, true).await;
        self.send(Event::Item(Box::new(item))).await?;

        let index = self.items.len() - 1;
        self.refresh_menu(index).await?;
        let tracked = &self.items[index];
        if tracked.menu_path.is_some() && tracked.menu.is_none() {
            self.look_again(key);
        }
        Ok(())
    }

    /// Has the item registered once more after a while: its application may
    /// have been busy starting.
    fn look_again(&mut self, key: String) {
        if !self.unread.contains(&key) {
            self.unread.push(key);
        }
        self.look_at = Some(Instant::now() + LOOK_AGAIN);
    }

    /// Reads an item's menu again and tells the shell if it changed. One
    /// that cannot be read stays as it is: its application may be busy.
    async fn refresh_menu(&mut self, index: usize) -> Sent {
        let tracked = &self.items[index];
        let menu = match &tracked.menu_path {
            Some(path) => match self.layout(&tracked.bus_name, path).await {
                Some(menu) => Some(menu),
                None => return Ok(()),
            },
            None => None,
        };
        if tracked.menu == menu {
            return Ok(());
        }
        let key = tracked.key.clone();
        self.items[index].menu = menu.clone();
        self.send(Event::Menu { key, menu }).await
    }

    async fn refresh(&mut self, index: usize) -> Sent {
        let tracked = &self.items[index];
        let Some(properties) = self.properties(&tracked.bus_name, &tracked.path).await else {
            return Ok(());
        };
        let menu_path = menu_path(&properties);
        let old = &tracked.reported;
        let mut item = item_of(&tracked.key, properties);
        // What is not among the properties stays as it was learned.
        item.activates = old.activates;
        item.context_menu = old.context_menu;
        item.pid = old.pid;
        item.app_hints = hints(&tracked.process_names, &item);
        let menu_moved = tracked.menu_path != menu_path;
        let changed = item != tracked.reported;
        let tracked = &mut self.items[index];
        tracked.menu_path = menu_path;
        if changed {
            tracked.reported = item.clone();
            self.send(Event::Item(Box::new(item))).await?;
        }
        if menu_moved {
            self.refresh_menu(index).await?;
        }
        Ok(())
    }

    async fn remove(&mut self, index: usize) -> Sent {
        let tracked = self.items.remove(index);
        self.list();
        self.emit(&tracked.key, false).await;
        self.send(Event::Gone(tracked.key)).await
    }

    /// Follows the items another watcher lists, as a host of its.
    async fn adopt(&mut self) -> Sent {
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
            self.register(&service, None).await?;
        }
        Ok(())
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

    async fn command(&mut self, command: Command) -> Sent {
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
            return Ok(());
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
                    return Ok(());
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
        Ok(())
    }

    async fn work(&mut self, work: Work) -> Sent {
        match work {
            Work::Register { service, sender } => self.register(&service, sender.as_deref()).await,
            Work::Unregister(service) => {
                let key = locate(&service, None).map(|(name, path)| format!("{name}{path}"));
                match key.and_then(|key| self.index(&key)) {
                    Some(index) => self.remove(index).await,
                    None => Ok(()),
                }
            }
            // Another watcher went, or came in its place.
            Work::Owner { name, owned } if name == WATCHER => {
                if self.watching {
                    return Ok(());
                }
                if !owned {
                    self.take_name().await;
                }
                if self.watching {
                    Ok(())
                } else {
                    self.adopt().await
                }
            }
            Work::Owner { owned: true, .. } => Ok(()),
            Work::Owner { name, owned: false } => {
                while let Some(index) = self
                    .items
                    .iter()
                    .position(|tracked| tracked.bus_name == name || tracked.owner == name)
                {
                    self.remove(index).await?;
                }
                Ok(())
            }
            Work::Refresh { owner, path } => {
                let index = self
                    .items
                    .iter()
                    .position(|tracked| tracked.owner == owner && tracked.path == path);
                match index {
                    Some(index) => self.refresh(index).await,
                    None => Ok(()),
                }
            }
            Work::RefreshMenu { owner, path } => {
                let index = self.items.iter().position(|tracked| {
                    tracked.owner == owner && tracked.menu_path.as_deref() == Some(&path)
                });
                match index {
                    Some(index) => self.refresh_menu(index).await,
                    None => Ok(()),
                }
            }
            Work::LookAgain => {
                for key in std::mem::take(&mut self.unread) {
                    self.register(&key, None).await?;
                }
                // Once only: the others wait for as long as one that hangs.
                self.unread.clear();
                self.look_at = None;
                Ok(())
            }
            Work::Command(command) => self.command(command).await,
        }
    }

    async fn follow(&mut self, queue: Receiver<Work>) -> Sent {
        self.take_name().await;
        if !self.watching {
            eprintln!(
                "gniri: tray: another program is the {WATCHER}; gniri shows the items it lists"
            );
            self.adopt().await?;
        }
        loop {
            let look_again = async {
                bus::until(self.look_at).await;
                Some(vec![Work::LookAgain])
            };
            let batch = or(look_again, bus::batch(&queue, Work::repeats)).await;
            let Some(batch) = batch else {
                return Ok(());
            };
            for work in batch {
                self.work(work).await?;
            }
        }
    }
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
    let (registrations, registering) = async_channel::unbounded();
    let registered = Arc::new(Mutex::new(Vec::new()));
    connection
        .object_server()
        .at(
            WATCHER_PATH,
            Watcher {
                work: registrations,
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
        Box::pin(registering),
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
        let _ = worker.follow(queue).await;
    })
    .await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
