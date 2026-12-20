// SPDX-License-Identifier: GPL-3.0-or-later

//! The agent on the system bus: registered with BlueZ as the default
//! agent, and serving `org.bluez.Agent1`.
//!
//! BlueZ asks one question at a time and waits for the call to return,
//! except when it only has a PIN to show: that call returns at once, and
//! the PIN stays up until the device is paired, the link drops, or the
//! user gives up.

use async_channel::{Receiver, Sender};
use futures_lite::StreamExt;
use zbus::message::Header;
use zbus::proxy::CacheProperties;
use zbus::{Message, ObjectPath, OwnedObjectPath};

use super::{Answer, Command, Event, Kind, Request, passkey_text};
use crate::bus::{self, PROPERTIES, Wakes};
use crate::values::{Properties, flag, non_empty, read};

const BLUEZ: &str = "org.bluez";
const DEVICE: &str = "org.bluez.Device1";
/// Where the agent's object is. BlueZ is told the path, so any would do.
pub const PATH: &str = "/dev/gniri/BluetoothAgent";
/// What the agent can do for a pairing: show a PIN and take one. BlueZ
/// chooses how to pair by it.
pub const CAPABILITY: &str = "KeyboardDisplay";

#[zbus::proxy(
    interface = "org.bluez.AgentManager1",
    default_service = "org.bluez",
    default_path = "/org/bluez"
)]
trait AgentManager {
    /// Asking must not start BlueZ: see the Bluetooth backend.
    #[zbus(no_autostart)]
    fn register_agent(&self, agent: &ObjectPath<'_>, capability: &str) -> zbus::Result<()>;
    #[zbus(no_autostart)]
    fn request_default_agent(&self, agent: &ObjectPath<'_>) -> zbus::Result<()>;
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum AgentError {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// The user said no.
    Rejected(String),
    /// The question went away before it was answered.
    Canceled(String),
}

type Reply = Sender<Result<Answer, AgentError>>;

enum Call {
    /// BlueZ asks. Without `reply` the call has returned already: a PIN to
    /// show.
    Ask {
        sender: Option<String>,
        /// The device's object path.
        device: String,
        kind: Kind,
        reply: Option<Reply>,
    },
    /// BlueZ withdrew its question.
    Cancel { sender: Option<String> },
    /// BlueZ has let the agent go.
    Release { sender: Option<String> },
}

/// The object BlueZ talks to. It only passes calls on to [`run`].
struct Agent {
    calls: Sender<Call>,
}

fn sender(header: &Header<'_>) -> Option<String> {
    header.sender().map(|sender| sender.to_string())
}

impl Agent {
    /// Passes a question on and waits for the user's answer.
    async fn ask(
        &self,
        header: &Header<'_>,
        device: &OwnedObjectPath,
        kind: Kind,
    ) -> Result<Answer, AgentError> {
        let gone = || AgentError::Canceled("the agent is shutting down".to_owned());
        let (reply, result) = async_channel::bounded(1);
        let call = Call::Ask {
            sender: sender(header),
            device: device.as_str().to_owned(),
            kind,
            reply: Some(reply),
        };
        self.calls.send(call).await.map_err(|_| gone())?;
        result.recv().await.map_err(|_| gone())?
    }

    /// Passes a PIN to show on, without waiting.
    async fn show(&self, header: &Header<'_>, device: &OwnedObjectPath, pin: String) {
        let call = Call::Ask {
            sender: sender(header),
            device: device.as_str().to_owned(),
            kind: Kind::ShowPin(pin),
            reply: None,
        };
        let _ = self.calls.send(call).await;
    }
}

#[zbus::interface(name = "org.bluez.Agent1")]
impl Agent {
    async fn release(&self, #[zbus(header)] header: Header<'_>) {
        let release = Call::Release {
            sender: sender(&header),
        };
        let _ = self.calls.send(release).await;
    }

    async fn request_pin_code(
        &self,
        #[zbus(header)] header: Header<'_>,
        device: OwnedObjectPath,
    ) -> Result<String, AgentError> {
        match self.ask(&header, &device, Kind::EnterPin).await? {
            Answer::Pin(pin) => Ok(pin),
            _ => Err(AgentError::Rejected("no PIN was given".to_owned())),
        }
    }

    async fn display_pin_code(
        &self,
        #[zbus(header)] header: Header<'_>,
        device: OwnedObjectPath,
        pincode: String,
    ) {
        self.show(&header, &device, pincode).await;
    }

    async fn request_passkey(
        &self,
        #[zbus(header)] header: Header<'_>,
        device: OwnedObjectPath,
    ) -> Result<u32, AgentError> {
        match self.ask(&header, &device, Kind::EnterPasskey).await? {
            Answer::Passkey(passkey) => Ok(passkey),
            _ => Err(AgentError::Rejected("no passkey was given".to_owned())),
        }
    }

    /// Called again for every key typed on the device, with how many it
    /// has now: the count is not shown.
    async fn display_passkey(
        &self,
        #[zbus(header)] header: Header<'_>,
        device: OwnedObjectPath,
        passkey: u32,
        _entered: u16,
    ) {
        self.show(&header, &device, passkey_text(passkey)).await;
    }

    async fn request_confirmation(
        &self,
        #[zbus(header)] header: Header<'_>,
        device: OwnedObjectPath,
        passkey: u32,
    ) -> Result<(), AgentError> {
        let kind = Kind::Confirm(passkey_text(passkey));
        self.ask(&header, &device, kind).await.map(drop)
    }

    async fn request_authorization(
        &self,
        #[zbus(header)] header: Header<'_>,
        device: OwnedObjectPath,
    ) -> Result<(), AgentError> {
        self.ask(&header, &device, Kind::Pair).await.map(drop)
    }

    async fn authorize_service(
        &self,
        #[zbus(header)] header: Header<'_>,
        device: OwnedObjectPath,
        _uuid: String,
    ) -> Result<(), AgentError> {
        self.ask(&header, &device, Kind::Connect).await.map(drop)
    }

    async fn cancel(&self, #[zbus(header)] header: Header<'_>) {
        let cancel = Call::Cancel {
            sender: sender(&header),
        };
        let _ = self.calls.send(cancel).await;
    }
}

enum Wake {
    Call(Call),
    Command(Command),
    /// A property of some device changed.
    Signal(Message),
    /// The `org.bluez` name changed hands; the new owner, if any.
    Owner(Option<String>),
}

/// The question being asked.
struct Active {
    /// The device's object path.
    device: String,
    request: Request,
    reply: Option<Reply>,
}

/// What the agent reads of an `org.bluez.Device1`.
struct DeviceInfo {
    name: String,
    keyboard: bool,
    paired: bool,
}

/// "AA:BB:CC:DD:EE:FF" from ".../dev_AA_BB_CC_DD_EE_FF", for a device
/// BlueZ will not describe.
fn address_from_path(path: &str) -> String {
    path.rsplit('/')
        .next()
        .and_then(|last| last.strip_prefix("dev_"))
        .map_or_else(|| path.to_owned(), |address| address.replace('_', ":"))
}

struct Runner {
    connection: zbus::Connection,
    manager: AgentManagerProxy<'static>,
    events: Sender<Event>,
    /// The connection that is BlueZ: who may ask.
    owner: Option<String>,
    active: Option<Active>,
}

impl Runner {
    async fn tell(&self, event: Event) {
        let _ = self.events.send(event).await;
    }

    /// Tells the BlueZ that now owns the name, if any, about this agent,
    /// and asks to be the one it turns to.
    async fn register(&self) {
        if self.owner.is_none() {
            return;
        }
        let path = ObjectPath::from_static_str_unchecked(PATH);
        let registered = match self.manager.register_agent(&path, CAPABILITY).await {
            Ok(()) => self.manager.request_default_agent(&path).await,
            Err(error) => Err(error),
        };
        if let Err(error) = registered {
            eprintln!("gniri: bluetooth agent: BlueZ will not have it: {error}");
        }
    }

    async fn device(&self, path: &str) -> DeviceInfo {
        let object = (BLUEZ, path, DEVICE);
        let properties = bus::properties(&self.connection, object)
            .await
            .unwrap_or_default();
        let text = |name: &str| non_empty(&properties, name);
        DeviceInfo {
            name: text("Alias")
                .or_else(|| text("Name"))
                .or_else(|| text("Address"))
                .unwrap_or_else(|| address_from_path(path)),
            keyboard: text("Icon").as_deref() == Some("input-keyboard"),
            paired: flag(&properties, "Paired"),
        }
    }

    /// Ends the active question, answering it with `result` if BlueZ still
    /// waits for an answer.
    async fn end(&mut self, result: Result<Answer, AgentError>) {
        if let Some(active) = self.active.take() {
            if let Some(reply) = active.reply {
                let _ = reply.send(result).await;
            }
            self.tell(Event::End).await;
        }
    }

    async fn ask(&mut self, device: String, kind: Kind, reply: Option<Reply>) {
        // The same PIN again: BlueZ repeats it as keys are typed.
        if reply.is_none()
            && self
                .active
                .as_ref()
                .is_some_and(|active| active.device == device && active.request.kind == kind)
        {
            return;
        }
        let info = self.device(&device).await;
        // A device that was paired is let in without asking: it is one
        // the user set up. (gnome-bluetooth's agent lets in paired input
        // devices only, and marks them trusted; whether to trust a device
        // for good is left to the user here.)
        if kind == Kind::Connect && info.paired {
            if let Some(reply) = reply {
                let _ = reply.send(Ok(Answer::Accepted)).await;
            }
            return;
        }
        // BlueZ asks one question at a time: a new one means the last is
        // over.
        self.end(Err(AgentError::Canceled(
            "another question took its place".to_owned(),
        )))
        .await;
        let request = Request {
            device: info.name,
            keyboard: info.keyboard,
            kind,
        };
        self.tell(Event::Begin(request.clone())).await;
        self.active = Some(Active {
            device,
            request,
            reply,
        });
    }

    async fn command(&mut self, command: Command) {
        let Some(active) = &self.active else { return };
        let Some(answer) = active.request.answer(&command) else {
            return;
        };
        let rejected = answer == Answer::Rejected;
        if rejected && active.reply.is_none() {
            // Giving up on a PIN that is being shown: the pairing it is
            // part of is still going on, and is stopped.
            let stopped = self
                .connection
                .call_method(
                    Some(BLUEZ),
                    active.device.as_str(),
                    Some(DEVICE),
                    "CancelPairing",
                    &(),
                )
                .await;
            if let Err(error) = stopped {
                eprintln!("gniri: bluetooth agent: cannot stop the pairing: {error}");
            }
        }
        self.end(if rejected {
            Err(AgentError::Rejected("the user said no".to_owned()))
        } else {
            Ok(answer)
        })
        .await;
    }

    /// A shown PIN goes when its device is paired or the link is gone.
    async fn signal(&mut self, message: &Message) {
        let header = message.header();
        if header.sender().map(|sender| sender.as_str()) != self.owner.as_deref() {
            return;
        }
        let Some(active) = &self.active else { return };
        if active.reply.is_some() || header.path().map(|path| path.as_str()) != Some(&active.device)
        {
            return;
        }
        let body = message.body();
        let Ok((interface, changed, _)) = body.deserialize::<(String, Properties, Vec<String>)>()
        else {
            return;
        };
        if interface != DEVICE {
            return;
        }
        if read(&changed, "Paired") == Some(true) || read(&changed, "Connected") == Some(false) {
            self.end(Ok(Answer::Accepted)).await;
        }
    }

    async fn handle(&mut self, wake: Wake) {
        let from_bluez = |sender: &Option<String>| sender.is_some() && *sender == self.owner;
        match wake {
            Wake::Call(Call::Ask {
                sender,
                device,
                kind,
                reply,
            }) => {
                // What is typed here is a secret between the user and
                // BlueZ: nobody else gets to ask.
                if from_bluez(&sender) {
                    self.ask(device, kind, reply).await;
                } else if let Some(reply) = reply {
                    let denied = AgentError::Rejected("only BlueZ may ask".to_owned());
                    let _ = reply.send(Err(denied)).await;
                }
            }
            Wake::Call(Call::Cancel { sender } | Call::Release { sender }) => {
                if from_bluez(&sender) {
                    self.end(Err(AgentError::Canceled("BlueZ withdrew it".to_owned())))
                        .await;
                }
            }
            Wake::Command(command) => self.command(command).await,
            Wake::Signal(message) => self.signal(&message).await,
            Wake::Owner(owner) => {
                self.end(Err(AgentError::Canceled("BlueZ went away".to_owned())))
                    .await;
                self.owner = owner;
                self.register().await;
            }
        }
    }
}

pub async fn run(
    connection: zbus::Connection,
    events: Sender<Event>,
    commands: Receiver<Command>,
) -> zbus::Result<()> {
    let (calls, incoming) = async_channel::unbounded();
    connection.object_server().at(PATH, Agent { calls }).await?;
    let manager = AgentManagerProxy::builder(&connection)
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let owners = bus::follow_owner(&connection, BLUEZ).await?;
    let rule = bus::signals()
        .sender(BLUEZ)
        .interface(PROPERTIES)
        .member("PropertiesChanged")
        .arg(0, DEVICE);
    let signals = bus::receive(&connection, rule).await?;
    let streams: Vec<Wakes<Wake>> = vec![
        Box::pin(owners.map(Wake::Owner)),
        Box::pin(incoming.map(Wake::Call)),
        Box::pin(commands.map(Wake::Command)),
        Box::pin(signals.map(Wake::Signal)),
    ];
    let mut runner = Runner {
        connection,
        manager,
        events,
        owner: None,
        active: None,
    };
    bus::queued(streams, async |queue| {
        while let Ok(wake) = queue.recv().await {
            // The shell closing its end means it is shutting down.
            if runner.events.is_closed() {
                return;
            }
            runner.handle(wake).await;
        }
    })
    .await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_is_named_by_its_address_at_worst() {
        assert_eq!(
            address_from_path("/org/bluez/hci0/dev_AA_BB_CC_00_00_01"),
            "AA:BB:CC:00:00:01"
        );
        assert_eq!(address_from_path("/somewhere/else"), "/somewhere/else");
    }
}
