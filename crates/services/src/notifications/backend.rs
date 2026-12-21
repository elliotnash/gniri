// SPDX-License-Identifier: GPL-3.0-or-later

//! `org.freedesktop.Notifications`, served on the session bus. The backend
//! runs the events and commands through a copy of the shell's state, which
//! says whether a `replaces_id` still exists and which notifications are gone
//! and to be announced with `NotificationClosed`.

use std::collections::HashMap;

use async_channel::{Receiver, Sender};
use futures_lite::StreamExt;
use gniri_core::LocalTime;
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::message::Header;
use zbus::names::BusName;
use zbus::object_server::SignalEmitter;

use super::hints::{Hints, PICTURES};
use super::markup::{self, MAX_BODY_LENGTH, MAX_TITLE_LENGTH};
use super::{
    Action, ClosedReason, Command, Event, Image, Incoming, Notification, Sound, State, Urgency,
};
use crate::bus::{self, Wakes, merge};
use crate::desktop_entry::DesktopEntry;
use crate::model::Model;
use crate::process_app;
use crate::values::{Properties, flag, integer, non_empty};

pub const NAME: &str = "org.freedesktop.Notifications";
pub const PATH: &str = "/org/freedesktop/Notifications";

/// The arguments of one `Notify` call.
pub struct NotifyCall {
    /// Unique bus name of the caller.
    pub sender: Option<String>,
    pub pid: Option<u32>,
    /// The Flatpak the caller runs in, if any.
    pub sandbox: Option<String>,
    pub app_name: String,
    pub replaces_id: u32,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub actions: Vec<String>,
    pub hints: Hints,
}

enum Request {
    Notify(Box<NotifyCall>, Sender<u32>),
    Close(u32),
}

/// The object applications talk to. It only passes calls on to [`run`].
struct Server {
    requests: Sender<Request>,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Server {
    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: Hints,
        _expire_timeout: i32,
    ) -> zbus::fdo::Result<u32> {
        let sender = header.sender().map(|sender| sender.to_string());
        // Asked here, not in `run`: that loop must never wait for the bus.
        let pid = match &sender {
            Some(sender) => bus::process_id(connection, sender).await,
            None => None,
        };
        let (reply, id) = async_channel::bounded(1);
        let call = NotifyCall {
            sender,
            pid,
            sandbox: pid.and_then(process_app::sandboxed),
            app_name,
            replaces_id,
            app_icon,
            summary,
            body,
            actions,
            hints,
        };
        let gone = || zbus::fdo::Error::Failed("the notification server is shutting down".into());
        self.requests
            .send(Request::Notify(Box::new(call), reply))
            .await
            .map_err(|_| gone())?;
        id.recv().await.map_err(|_| gone())
    }

    async fn close_notification(&self, id: u32) {
        let _ = self.requests.send(Request::Close(id)).await;
    }

    fn get_capabilities(&self) -> Vec<&'static str> {
        vec![
            "actions",
            "body",
            "body-markup",
            "icon-static",
            "persistence",
            "sound",
        ]
    }

    #[zbus(out_args("name", "vendor", "version", "spec_version"))]
    fn get_server_information(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        ("gniri", "gniri", env!("CARGO_PKG_VERSION"), "1.2")
    }

    #[zbus(signal)]
    async fn notification_closed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn activation_token(
        emitter: &SignalEmitter<'_>,
        id: u32,
        activation_token: &str,
    ) -> zbus::Result<()>;
}

/// The `urgency` hint is a byte, but not every client sends one.
fn hint_urgency(hints: &Properties) -> Urgency {
    hints
        .get("urgency")
        .and_then(|value| integer(value)?.try_into().ok())
        .map_or(Urgency::Normal, Urgency::from_hint)
}

fn hint_image(hints: &Hints) -> Option<Image> {
    let values = &hints.values;
    let path = non_empty(values, "image-path").or_else(|| non_empty(values, "image_path"));
    let [data, older, oldest] = PICTURES.map(|name| hints.pictures.get(name));
    let pixels = data.or(older).or_else(|| oldest.filter(|_| path.is_none()));
    pixels
        .map(|pixels| Image::Pixels(pixels.clone()))
        .or_else(|| Image::from_hint(&path?))
}

/// What a `Notify` call asks for, as an event for the shell. `id` is the
/// notification's (new or replaced); `find_app` looks a desktop entry up.
pub fn incoming(
    call: &NotifyCall,
    id: u32,
    time: LocalTime,
    find_app: impl Fn(&str) -> Option<DesktopEntry>,
) -> Incoming {
    let hints = &call.hints.values;
    // The sandbox first: it cannot pass for another application.
    let app = call
        .sandbox
        .as_deref()
        .and_then(&find_app)
        .or_else(|| non_empty(hints, "desktop-entry").and_then(|id| find_app(&id)))
        .or_else(|| find_app(&call.app_name));

    // Pairs of key and label; "default" is the notification itself.
    let mut actions = Vec::new();
    let mut default_action = false;
    for [key, label] in call.actions.as_chunks::<2>().0 {
        if key == "default" {
            default_action = true;
        } else {
            actions.push(Action {
                key: key.clone(),
                label: label.clone(),
            });
        }
    }

    let (source_key, source_title, source_icon, source_app) = match app {
        Some(app) => (
            format!("app:{}", app.id),
            app.name,
            app.icon.as_deref().and_then(Image::from_hint),
            Some(app.id),
        ),
        None => {
            // One source per process and name.
            let process = match (call.pid, &call.sender) {
                (Some(pid), _) => format!("pid:{pid}"),
                (None, Some(sender)) => format!("sender:{sender}"),
                (None, None) => format!("notification:{id}"),
            };
            (
                format!("{process}:{}", call.app_name),
                call.app_name.clone(),
                Image::from_hint(&call.app_icon),
                None,
            )
        }
    };

    Incoming {
        notification: Notification {
            id,
            title: call.summary.chars().take(MAX_TITLE_LENGTH).collect(),
            body: markup::shorten(&call.body, MAX_BODY_LENGTH),
            image: hint_image(&call.hints),
            urgency: hint_urgency(hints),
            actions,
            default_action,
            resident: flag(hints, "resident"),
            transient: flag(hints, "transient"),
            acknowledged: false,
            system: non_empty(hints, "x-gnome-privacy-scope").as_deref() == Some("system"),
            // A sound of the theme wins over a file.
            sound: non_empty(hints, "sound-name")
                .map(Sound::Name)
                .or_else(|| non_empty(hints, "sound-file").map(|path| Sound::File(path.into()))),
            time,
        },
        source_key,
        source_title,
        source_icon,
        source_app,
    }
}

enum Wake {
    Request(Request),
    Command(Command),
    /// A unique name left the bus.
    Vanished(String),
}

/// What the loop in [`run`] knows beyond the state.
struct Daemon {
    connection: zbus::Connection,
    events: Sender<Event>,
    /// The shell's state, as far as the backend can tell.
    state: State,
    next_id: u32,
    /// Who to tell about each notification.
    senders: HashMap<u32, String>,
    /// The connection that first notified for each application's source.
    /// When it leaves the bus the application has quit.
    app_senders: HashMap<String, String>,
}

impl Daemon {
    fn emitter(&self, id: u32) -> Option<SignalEmitter<'static>> {
        let sender = self.senders.get(&id)?;
        let destination = BusName::try_from(sender.clone()).ok()?;
        let emitter = SignalEmitter::new(&self.connection, PATH).ok()?;
        Some(emitter.set_destination(destination).into_owned())
    }

    /// Runs `change` on the state and tells the senders of the
    /// notifications it removed.
    async fn change(&mut self, reason: ClosedReason, change: impl FnOnce(&mut State)) {
        let before = self.state.ids();
        change(&mut self.state);
        let after = self.state.ids();
        for id in before {
            if after.contains(&id) {
                continue;
            }
            if let Some(emitter) = self.emitter(id) {
                // A sender that has left the bus cannot be told.
                let _ = emitter.notification_closed(id, reason as u32).await;
            }
            self.senders.remove(&id);
        }
        self.app_senders
            .retain(|key, _| self.state.sources.iter().any(|source| source.key == *key));
    }

    async fn notify(&mut self, call: NotifyCall, now: &impl Fn() -> LocalTime) -> u32 {
        let replaces = call.replaces_id != 0 && self.state.find(call.replaces_id).is_some();
        let id = if replaces {
            call.replaces_id
        } else {
            let id = self.next_id;
            // Zero means "no notification".
            self.next_id = self.next_id.checked_add(1).unwrap_or(1);
            id
        };
        let incoming = incoming(&call, id, now(), DesktopEntry::find);
        if let Some(sender) = call.sender {
            if incoming.source_app.is_some() {
                self.app_senders
                    .entry(incoming.source_key.clone())
                    .or_insert_with(|| sender.clone());
            }
            self.senders.insert(id, sender);
        }
        let event = Event::Notify(Box::new(incoming));
        // Making room for it may have dropped the source's oldest.
        self.change(ClosedReason::Expired, |state| state.apply(event.clone()))
            .await;
        let _ = self.events.send(event).await;
        id
    }

    async fn command(&mut self, command: Command) {
        match &command {
            Command::Activate { id, token } => {
                let default_action = self
                    .state
                    .find(*id)
                    .is_some_and(|(_, notification)| notification.default_action);
                if default_action {
                    self.invoke(*id, "default", token.as_deref()).await;
                }
            }
            Command::InvokeAction { id, key, token } if self.state.find(*id).is_some() => {
                self.invoke(*id, key, token.as_deref()).await;
            }
            _ => {}
        }
        self.change(command.closed_reason(), |state| state.predict(&command))
            .await;
    }

    async fn invoke(&self, id: u32, key: &str, token: Option<&str>) {
        let Some(emitter) = self.emitter(id) else {
            return;
        };
        if let Some(token) = token {
            let _ = emitter.activation_token(id, token).await;
        }
        let _ = emitter.action_invoked(id, key).await;
    }
}

/// Serves notifications until the shell goes away. `now` stamps each one
/// with the time it arrived.
pub async fn run(
    connection: zbus::Connection,
    events: Sender<Event>,
    commands: Receiver<Command>,
    now: impl Fn() -> LocalTime,
) -> zbus::Result<()> {
    let (requests, incoming_requests) = async_channel::unbounded();
    connection
        .object_server()
        .at(PATH, Server { requests })
        .await?;
    // Never take the name from a running notification daemon, and do not
    // wait in line for it either.
    let reply = connection
        .request_name_with_flags(NAME, RequestNameFlags::DO_NOT_QUEUE)
        .await;
    if !matches!(reply, Ok(RequestNameReply::PrimaryOwner)) {
        let _ = connection.object_server().remove::<Server, _>(PATH).await;
        return Err(zbus::Error::Failure(format!(
            "another program owns {NAME}; notifications will not be shown by gniri"
        )));
    }

    let vanished = bus::owner_changes(&connection, bus::signals())
        .await?
        .filter(|(name, owner)| name.starts_with(':') && owner.is_none());
    let mut wakes = merge(vec![
        Box::pin(incoming_requests.map(Wake::Request)) as Wakes<Wake>,
        Box::pin(commands.map(Wake::Command)),
        Box::pin(vanished.map(|(name, _)| Wake::Vanished(name))),
    ]);

    let mut daemon = Daemon {
        connection: connection.clone(),
        events,
        state: State::default(),
        next_id: 1,
        senders: HashMap::new(),
        app_senders: HashMap::new(),
    };
    while let Some(wake) = wakes.next().await {
        match wake {
            Wake::Request(Request::Notify(call, reply)) => {
                let id = daemon.notify(*call, &now).await;
                let _ = reply.send(id).await;
            }
            Wake::Request(Request::Close(id)) => {
                if daemon.state.find(id).is_some() {
                    let event = Event::Closed(id);
                    daemon
                        .change(ClosedReason::ClosedByApp, |state| {
                            state.apply(event.clone());
                        })
                        .await;
                    let _ = daemon.events.send(event).await;
                }
            }
            Wake::Command(command) => daemon.command(command).await,
            Wake::Vanished(name) => {
                let keys: Vec<String> = daemon
                    .app_senders
                    .iter()
                    .filter(|(_, sender)| **sender == name)
                    .map(|(key, _)| key.clone())
                    .collect();
                for key in keys {
                    let event = Event::SourceGone(key);
                    daemon
                        .change(ClosedReason::ClosedByApp, |state| {
                            state.apply(event.clone());
                        })
                        .await;
                    let _ = daemon.events.send(event).await;
                }
            }
        }
        if daemon.events.is_closed() {
            break; // The shell went away.
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use zbus::Variant as Value;

    use super::*;
    use crate::picture::Pixels;

    fn call(app_name: &str, actions: &[&str], hints: Vec<(&str, Value<'static>)>) -> NotifyCall {
        NotifyCall {
            sender: Some(":1.42".to_owned()),
            pid: Some(4242),
            sandbox: None,
            app_name: app_name.to_owned(),
            replaces_id: 0,
            app_icon: "dialog-information".to_owned(),
            summary: "Summary".to_owned(),
            body: "Body".to_owned(),
            actions: actions.iter().map(|text| (*text).to_owned()).collect(),
            hints: Hints {
                values: hints
                    .into_iter()
                    .map(|(name, value)| (name.to_owned(), value.try_into().unwrap()))
                    .collect(),
                ..Hints::default()
            },
        }
    }

    fn time() -> LocalTime {
        LocalTime::parse("2026-11-14T08:28:00").unwrap()
    }

    fn no_apps(_: &str) -> Option<DesktopEntry> {
        None
    }

    #[test]
    fn a_plain_call_is_a_source_of_its_own_process() {
        let incoming = incoming(&call("notify-send", &[], vec![]), 7, time(), no_apps);
        assert_eq!(incoming.source_key, "pid:4242:notify-send");
        assert_eq!(incoming.source_title, "notify-send");
        assert_eq!(
            incoming.source_icon,
            Some(Image::Name("dialog-information".to_owned()))
        );
        assert_eq!(incoming.source_app, None);
        let notification = incoming.notification;
        assert_eq!(notification.id, 7);
        assert_eq!(notification.title, "Summary");
        assert_eq!(notification.urgency, Urgency::Normal);
        assert_eq!(notification.image, None, "the app icon is the source's");
        assert!(!notification.default_action && notification.actions.is_empty());
        assert_eq!(notification.time, time());
    }

    #[test]
    fn a_long_title_and_body_are_cut_as_they_arrive() {
        let mut long = call("notify-send", &[], vec![]);
        long.summary = "t".repeat(400);
        long.body = format!("<b>{}</b>", "b".repeat(1000));
        let notification = incoming(&long, 1, time(), no_apps).notification;
        assert_eq!(notification.title, "t".repeat(MAX_TITLE_LENGTH));
        let kept = MAX_BODY_LENGTH - "<b></b>".len();
        assert_eq!(notification.body, format!("<b>{}</b>", "b".repeat(kept)));
    }

    #[test]
    fn hints_and_actions() {
        let incoming = incoming(
            &call(
                "Chat",
                &["default", "Open", "reply", "Reply", "dangling"],
                vec![
                    ("urgency", Value::U8(2)),
                    ("resident", Value::Bool(true)),
                    ("transient", Value::Bool(true)),
                    ("image-path", Value::from("file:///tmp/face.png")),
                    ("sound-file", Value::from("/tmp/ding.oga")),
                ],
            ),
            1,
            time(),
            no_apps,
        );
        let notification = incoming.notification;
        assert_eq!(notification.urgency, Urgency::Critical);
        assert!(notification.resident && notification.transient);
        assert!(notification.default_action);
        assert_eq!(
            notification.actions,
            [Action {
                key: "reply".to_owned(),
                label: "Reply".to_owned()
            }]
        );
        assert_eq!(
            notification.image,
            Some(Image::File("/tmp/face.png".into()))
        );
        assert_eq!(
            notification.sound,
            Some(Sound::File("/tmp/ding.oga".into()))
        );

        // An urgency sent as a plain integer still counts.
        let lazy = super::incoming(
            &call("Chat", &[], vec![("urgency", Value::I32(0))]),
            2,
            time(),
            no_apps,
        );
        assert_eq!(lazy.notification.urgency, Urgency::Low);
    }

    #[test]
    fn a_picture_wins_over_a_path_but_the_oldest_name_does_not() {
        let pixels = Pixels::new((1, 1, 3, false, 8, 3, vec![0; 3])).map(Arc::new);
        let image = |picture: &str| {
            let mut call = call("", &[], vec![("image-path", Value::from("/tmp/face.png"))]);
            call.hints
                .pictures
                .insert(picture.to_owned(), pixels.clone().unwrap());
            incoming(&call, 1, time(), no_apps).notification.image
        };
        assert_eq!(image("image_data"), pixels.clone().map(Image::Pixels));
        assert_eq!(
            image("icon_data"),
            Some(Image::File("/tmp/face.png".into()))
        );
    }

    #[test]
    fn an_installed_application_names_the_source() {
        let find = |id: &str| {
            (id == "org.example.Chat").then(|| DesktopEntry {
                id: id.to_owned(),
                name: "Chat".to_owned(),
                icon: Some("org.example.Chat".to_owned()),
                ..DesktopEntry::default()
            })
        };
        let by_hint = incoming(
            &call(
                "chat-helper",
                &[],
                vec![("desktop-entry", Value::from("org.example.Chat"))],
            ),
            1,
            time(),
            find,
        );
        assert_eq!(by_hint.source_key, "app:org.example.Chat");
        assert_eq!(by_hint.source_title, "Chat");
        assert_eq!(
            by_hint.source_icon,
            Some(Image::Name("org.example.Chat".to_owned()))
        );
        assert_eq!(by_hint.source_app.as_deref(), Some("org.example.Chat"));

        let by_name = incoming(&call("org.example.Chat", &[], vec![]), 2, time(), find);
        assert_eq!(by_name.source_key, "app:org.example.Chat");

        let by_sandbox = incoming(
            &NotifyCall {
                sandbox: Some("org.example.Chat".to_owned()),
                ..call("chat", &[], vec![])
            },
            3,
            time(),
            find,
        );
        assert_eq!(by_sandbox.source_key, "app:org.example.Chat");
    }

    #[test]
    fn an_urgency_is_any_kind_of_number() {
        let urgency = |value: Value<'static>| {
            hint_urgency(&call("", &[], vec![("urgency", value)]).hints.values)
        };
        assert_eq!(urgency(Value::U8(2)), Urgency::Critical);
        assert_eq!(urgency(Value::I32(0)), Urgency::Low);
        assert_eq!(urgency(Value::I32(258)), Urgency::Normal, "no such level");
        assert_eq!(urgency(Value::from("2")), Urgency::Normal);
    }
}
