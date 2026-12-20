// SPDX-License-Identifier: GPL-3.0-or-later

//! BlueZ lists its adapters and devices through the object manager at `/`.
//! [`Objects`] is a copy of the part that matters, kept up to date from
//! BlueZ's signals; the state is a pure function of that copy and of the
//! requests that are under way ([`Busy`]).

use std::collections::{BTreeMap, HashMap};

use zbus::{OwnedObjectPath, OwnedVariant};

use super::{Adapter, Device, State, Status, kind};
use crate::object_manager::Interfaces;
use crate::values::{Properties, read};

pub const ADAPTER: &str = "org.bluez.Adapter1";
pub const DEVICE: &str = "org.bluez.Device1";
const BATTERY: &str = "org.bluez.Battery1";

/// Overwrites `field` if `properties` has `name`: a change signal carries
/// only what changed.
fn update<T: TryFrom<OwnedVariant>>(field: &mut T, properties: &Properties, name: &str) {
    if let Some(value) = read(properties, name) {
        *field = value;
    }
}

/// What is kept of an `org.bluez.Adapter1`.
#[derive(Clone, Debug, Default, PartialEq)]
struct AdapterRecord {
    powered: bool,
    /// Empty before BlueZ 5.65, which has no `PowerState`.
    power_state: String,
}

impl AdapterRecord {
    fn update(&mut self, properties: &Properties) {
        update(&mut self.powered, properties, "Powered");
        update(&mut self.power_state, properties, "PowerState");
    }

    /// Port of `adapter_get_state` in `bluetooth-client.c`. `target` is the
    /// power state a request of ours is still bringing about, which stands
    /// in for the answer until it is there, as `BtClient._predictedState`
    /// does: "on many systems, there's a significant delay until the rfkill
    /// state results in an adapter state change".
    fn adapter(&self, target: Option<bool>) -> Adapter {
        if let Some(powered) = target {
            return Adapter {
                powered,
                changing: true,
            };
        }
        let (powered, changing) = match self.power_state.as_str() {
            "on" => (true, false),
            "off" | "off-blocked" => (false, false),
            "off-enabling" => (true, true),
            "on-disabling" => (false, true),
            _ => (self.powered, false),
        };
        Adapter { powered, changing }
    }
}

/// What is kept of an `org.bluez.Device1`.
#[derive(Clone, Debug, Default, PartialEq)]
struct DeviceRecord {
    /// The object path of the adapter the device belongs to.
    adapter: String,
    address: String,
    /// The name the device gives itself; `alias` is what the user sees.
    name: String,
    alias: String,
    icon: String,
    class: u32,
    appearance: u16,
    uuids: Vec<String>,
    paired: bool,
    trusted: bool,
    connected: bool,
}

impl DeviceRecord {
    fn update(&mut self, properties: &Properties) {
        if let Some(adapter) = read::<OwnedObjectPath>(properties, "Adapter") {
            self.adapter = adapter.as_str().to_owned();
        }
        update(&mut self.address, properties, "Address");
        update(&mut self.name, properties, "Name");
        update(&mut self.alias, properties, "Alias");
        update(&mut self.icon, properties, "Icon");
        update(&mut self.class, properties, "Class");
        update(&mut self.appearance, properties, "Appearance");
        update(&mut self.uuids, properties, "UUIDs");
        update(&mut self.paired, properties, "Paired");
        update(&mut self.trusted, properties, "Trusted");
        update(&mut self.connected, properties, "Connected");
    }
}

/// The adapters and devices BlueZ has, by object path.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Objects {
    adapters: BTreeMap<String, AdapterRecord>,
    devices: BTreeMap<String, DeviceRecord>,
    /// `org.bluez.Battery1` sits on the device's path and can be listed
    /// before the device itself.
    batteries: BTreeMap<String, u8>,
}

impl Objects {
    pub fn add_all(&mut self, path: &str, interfaces: &Interfaces) {
        for (interface, properties) in interfaces {
            self.add(path, interface, properties);
        }
    }

    /// An interface appeared, with all its properties.
    pub fn add(&mut self, path: &str, interface: &str, properties: &Properties) {
        match interface {
            ADAPTER => {
                let mut record = AdapterRecord::default();
                record.update(properties);
                self.adapters.insert(path.to_owned(), record);
            }
            DEVICE => {
                let mut record = DeviceRecord::default();
                record.update(properties);
                self.devices.insert(path.to_owned(), record);
            }
            BATTERY => self.change(path, interface, properties),
            _ => {}
        }
    }

    /// Some properties of an interface changed.
    pub fn change(&mut self, path: &str, interface: &str, properties: &Properties) {
        match interface {
            ADAPTER => {
                if let Some(record) = self.adapters.get_mut(path) {
                    record.update(properties);
                }
            }
            DEVICE => {
                if let Some(record) = self.devices.get_mut(path) {
                    record.update(properties);
                }
            }
            BATTERY => {
                if let Some(percentage) = read(properties, "Percentage") {
                    self.batteries.insert(path.to_owned(), percentage);
                }
            }
            _ => {}
        }
    }

    /// An interface went away.
    pub fn remove(&mut self, path: &str, interface: &str) {
        match interface {
            ADAPTER => {
                self.adapters.remove(path);
                // BlueZ removes them itself, one signal each; a BlueZ that
                // crashed may not get to it.
                self.devices.retain(|_, device| device.adapter != path);
            }
            DEVICE => {
                self.devices.remove(path);
                self.batteries.remove(path);
            }
            BATTERY => drop(self.batteries.remove(path)),
            _ => {}
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// The adapter everything is about: the first by object path.
    ///
    /// gnome-bluetooth takes the *last* instead (`should_be_default_adapter`
    /// in `bluetooth-client.c`), so that a dongle plugged in later wins
    /// over the built-in adapter. With one adapter the two agree.
    fn default_adapter(&self) -> Option<(&str, &AdapterRecord)> {
        self.adapters
            .first_key_value()
            .map(|(path, record)| (path.as_str(), record))
    }

    /// The devices of the default adapter that `BtClient.getDevices` yields:
    /// "paired or trusted".
    fn listed(&self) -> impl Iterator<Item = (&str, &DeviceRecord)> {
        let adapter = self.default_adapter().map(|(path, _)| path);
        self.devices
            .iter()
            .filter(move |(_, device)| Some(device.adapter.as_str()) == adapter)
            .filter(|(_, device)| device.paired || device.trusted)
            .map(|(path, device)| (path.as_str(), device))
    }

    /// The object path of the listed device with this address.
    pub fn device_path(&self, address: &str) -> Option<&str> {
        self.listed()
            .find(|(_, device)| device.address.eq_ignore_ascii_case(address))
            .map(|(path, _)| path)
    }

    pub fn default_adapter_path(&self) -> Option<&str> {
        self.default_adapter().map(|(path, _)| path)
    }

    /// The name the user knows the device at `path` by.
    pub fn alias(&self, path: &str) -> Option<&str> {
        self.devices.get(path).map(|device| device.alias.as_str())
    }

    /// What the shell shows for these objects while `busy` is under way.
    pub fn state(&self, busy: &Busy) -> State {
        let Some((_, record)) = self.default_adapter() else {
            return State::default();
        };
        let adapter = record.adapter(busy.power);
        // `BtClient.getDevices`: "Ignore any lingering device references
        // when turned off".
        let mut devices: Vec<Device> = if adapter.powered {
            self.listed()
                .map(|(path, device)| Device {
                    address: device.address.clone(),
                    name: device.alias.clone(),
                    icon: kind::icon(&device.name, &device.icon, device.class, device.appearance),
                    // A request under way shows until BlueZ has answered
                    // it, whatever `Connected` says in between: the link
                    // comes up before the profiles do.
                    status: match busy.devices.get(path) {
                        Some(request) => request.status,
                        None if device.connected => Status::Connected,
                        None => Status::Disconnected,
                    },
                    battery: self.batteries.get(path).copied(),
                    connectable: kind::connectable(&device.uuids),
                })
                .collect()
        } else {
            Vec::new()
        };
        devices.sort_by(Device::menu_order);
        State {
            adapter: Some(adapter),
            devices,
        }
    }
}

/// The requests that are under way, which the state shows until BlueZ has
/// answered them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Busy {
    /// The power state the adapter is being brought to.
    pub power: Option<bool>,
    /// By object path of the device.
    pub devices: HashMap<String, Request>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Request {
    /// Tells a request from the one that replaced it on the same device.
    pub id: u64,
    /// [`Status::Connecting`] or [`Status::Disconnecting`].
    pub status: Status,
}

#[cfg(test)]
mod tests {
    use zbus::Variant;

    use super::*;

    const HCI0: &str = "/org/bluez/hci0";
    const HCI1: &str = "/org/bluez/hci1";
    const BUDS: &str = "/org/bluez/hci0/dev_AA_BB_CC_00_00_01";
    const MOUSE: &str = "/org/bluez/hci0/dev_AA_BB_CC_00_00_02";

    // Service class UUIDs.
    const AUDIO_SINK: &str = "0000110b-0000-1000-8000-00805f9b34fb";
    const HID: &str = "00001124-0000-1000-8000-00805f9b34fb";
    const OBEX_PUSH: &str = "00001105-0000-1000-8000-00805f9b34fb";
    const PNP: &str = "00001200-0000-1000-8000-00805f9b34fb";

    fn properties<const N: usize>(entries: [(&str, Variant<'_>); N]) -> Properties {
        entries
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value.try_to_owned().unwrap()))
            .collect()
    }

    fn uuids(uuids: &[&str]) -> Variant<'static> {
        Variant::from(
            uuids
                .iter()
                .map(|uuid| (*uuid).to_owned())
                .collect::<Vec<_>>(),
        )
    }

    fn adapter(powered: bool) -> Properties {
        properties([("Powered", powered.into())])
    }

    /// A paired pair of headphones on `adapter`.
    fn device(adapter: &str, address: &str, alias: &str) -> Properties {
        properties([
            (
                "Adapter",
                zbus::ObjectPath::try_from(adapter.to_owned())
                    .unwrap()
                    .into(),
            ),
            ("Address", address.to_owned().into()),
            ("Name", alias.to_owned().into()),
            ("Alias", alias.to_owned().into()),
            ("Icon", "audio-card".into()),
            ("Class", 0x0024_0418u32.into()),
            ("UUIDs", uuids(&[AUDIO_SINK])),
            ("Paired", true.into()),
            ("Trusted", false.into()),
            ("Connected", false.into()),
        ])
    }

    /// An adapter that is on, with headphones and a mouse.
    fn objects() -> Objects {
        let mut objects = Objects::default();
        objects.add(HCI0, ADAPTER, &adapter(true));
        objects.add(BUDS, DEVICE, &device(HCI0, "AA:BB:CC:00:00:01", "Buds"));
        objects.add(MOUSE, DEVICE, &device(HCI0, "AA:BB:CC:00:00:02", "Mouse"));
        objects.change(
            MOUSE,
            DEVICE,
            &properties([
                ("Icon", "input-mouse".into()),
                ("Class", 0x0000_2580u32.into()),
                ("UUIDs", uuids(&[HID, PNP])),
            ]),
        );
        objects
    }

    fn state(objects: &Objects) -> State {
        objects.state(&Busy::default())
    }

    fn names(state: &State) -> Vec<&str> {
        state
            .devices
            .iter()
            .map(|device| device.name.as_str())
            .collect()
    }

    fn request(status: Status) -> Request {
        Request { id: 0, status }
    }

    #[test]
    fn no_adapter_is_the_default_state() {
        let mut objects = Objects::default();
        assert_eq!(state(&objects), State::default());
        // A device BlueZ lists before its adapter.
        objects.add(BUDS, DEVICE, &device(HCI0, "AA:BB:CC:00:00:01", "Buds"));
        assert_eq!(state(&objects), State::default());
    }

    #[test]
    fn devices_are_read_from_their_properties() {
        let state = state(&objects());
        assert_eq!(
            state.adapter,
            Some(Adapter {
                powered: true,
                changing: false
            })
        );
        assert_eq!(
            state.devices,
            [
                Device {
                    address: "AA:BB:CC:00:00:01".to_owned(),
                    name: "Buds".to_owned(),
                    icon: "audio-headphones".to_owned(),
                    status: Status::Disconnected,
                    battery: None,
                    connectable: true,
                },
                Device {
                    address: "AA:BB:CC:00:00:02".to_owned(),
                    name: "Mouse".to_owned(),
                    icon: "input-mouse".to_owned(),
                    status: Status::Disconnected,
                    battery: None,
                    connectable: true,
                },
            ]
        );
    }

    #[test]
    fn only_paired_or_trusted_devices_are_listed() {
        let mut objects = objects();
        let unknown = "/org/bluez/hci0/dev_AA_BB_CC_00_00_03";
        objects.add(
            unknown,
            DEVICE,
            &device(HCI0, "AA:BB:CC:00:00:03", "Nearby"),
        );
        objects.change(unknown, DEVICE, &properties([("Paired", false.into())]));
        assert_eq!(names(&state(&objects)), ["Buds", "Mouse"]);

        // Trusted is enough.
        objects.change(unknown, DEVICE, &properties([("Trusted", true.into())]));
        assert_eq!(names(&state(&objects)), ["Buds", "Mouse", "Nearby"]);

        // Forgetting a device.
        objects.change(BUDS, DEVICE, &properties([("Paired", false.into())]));
        assert_eq!(names(&state(&objects)), ["Mouse", "Nearby"]);
    }

    #[test]
    fn connected_devices_come_first() {
        let mut objects = objects();
        objects.change(MOUSE, DEVICE, &properties([("Connected", true.into())]));
        let state = state(&objects);
        assert_eq!(names(&state), ["Mouse", "Buds"]);
        assert_eq!(state.devices[0].status, Status::Connected);
        assert_eq!(state.subtitle().as_deref(), Some("Mouse"));
        assert!(state.shows_indicator());
    }

    #[test]
    fn a_renamed_device_shows_its_alias() {
        let mut objects = objects();
        objects.change(BUDS, DEVICE, &properties([("Alias", "Zed".into())]));
        assert_eq!(names(&state(&objects)), ["Mouse", "Zed"]);
    }

    #[test]
    fn devices_are_not_listed_while_the_adapter_is_off() {
        let mut objects = objects();
        objects.change(BUDS, DEVICE, &properties([("Connected", true.into())]));
        objects.change(HCI0, ADAPTER, &adapter(false));
        let off = state(&objects);
        assert_eq!(
            off.adapter,
            Some(Adapter {
                powered: false,
                changing: false
            })
        );
        assert!(off.devices.is_empty());
        assert_eq!(off.icon_name(), "bluetooth-disabled-symbolic");
        assert_eq!(
            off.placeholder(),
            Some("Turn on Bluetooth to connect to devices".to_owned())
        );

        objects.change(HCI0, ADAPTER, &adapter(true));
        assert_eq!(names(&state(&objects)), ["Buds", "Mouse"]);
    }

    #[test]
    fn the_power_state_tells_a_change_under_way() {
        let read = |power_state: &str, powered: bool| {
            let mut objects = Objects::default();
            objects.add(
                HCI0,
                ADAPTER,
                &properties([
                    ("Powered", powered.into()),
                    ("PowerState", power_state.to_owned().into()),
                ]),
            );
            let adapter = state(&objects).adapter.unwrap();
            (adapter.powered, adapter.changing)
        };
        assert_eq!(read("on", true), (true, false));
        assert_eq!(read("off", false), (false, false));
        assert_eq!(read("off-blocked", false), (false, false));
        // `Powered` lags behind in both of these.
        assert_eq!(read("off-enabling", false), (true, true));
        assert_eq!(read("on-disabling", true), (false, true));
        // A value from the future: `Powered` decides.
        assert_eq!(read("on-fire", true), (true, false));
    }

    #[test]
    fn a_power_request_shows_until_it_is_answered() {
        let objects = objects();
        let busy = Busy {
            power: Some(false),
            ..Busy::default()
        };
        let turning_off = objects.state(&busy);
        assert_eq!(
            turning_off.adapter,
            Some(Adapter {
                powered: false,
                changing: true
            })
        );
        assert_eq!(turning_off.icon_name(), "bluetooth-acquiring-symbolic");
        assert!(turning_off.devices.is_empty());

        // Without an adapter there is nothing to show it on.
        assert_eq!(Objects::default().state(&busy), State::default());
    }

    #[test]
    fn a_request_shows_on_its_device_whatever_the_link_says() {
        let mut objects = objects();
        let mut busy = Busy::default();
        busy.devices
            .insert(BUDS.to_owned(), request(Status::Connecting));
        assert_eq!(objects.state(&busy).devices[0].status, Status::Connecting);
        // The link is up; the profiles are not yet.
        objects.change(BUDS, DEVICE, &properties([("Connected", true.into())]));
        let connecting = objects.state(&busy);
        assert_eq!(connecting.devices[0].name, "Buds");
        assert_eq!(connecting.devices[0].status, Status::Connecting);
        assert!(!connecting.shows_indicator());

        busy.devices.clear();
        assert_eq!(objects.state(&busy).devices[0].status, Status::Connected);
        busy.devices
            .insert(BUDS.to_owned(), request(Status::Disconnecting));
        let disconnecting = objects.state(&busy);
        assert_eq!(disconnecting.devices[0].status, Status::Disconnecting);
        assert!(disconnecting.shows_indicator());
    }

    #[test]
    fn the_default_adapter_is_the_first_and_only_its_devices_count() {
        let mut objects = objects();
        objects.add(HCI1, ADAPTER, &adapter(false));
        let other = "/org/bluez/hci1/dev_AA_BB_CC_00_00_09";
        objects.add(other, DEVICE, &device(HCI1, "AA:BB:CC:00:00:09", "Other"));
        assert!(state(&objects).powered());
        assert_eq!(names(&state(&objects)), ["Buds", "Mouse"]);
        assert_eq!(objects.device_path("AA:BB:CC:00:00:09"), None);

        // The first adapter is unplugged: the second takes over.
        objects.remove(HCI0, ADAPTER);
        assert!(!state(&objects).powered());
        objects.change(HCI1, ADAPTER, &adapter(true));
        assert_eq!(names(&state(&objects)), ["Other"]);
        assert_eq!(objects.device_path("aa:bb:cc:00:00:09"), Some(other));
    }

    #[test]
    fn an_adapter_takes_its_devices_with_it() {
        let mut objects = objects();
        objects.remove(HCI0, ADAPTER);
        assert_eq!(state(&objects), State::default());
        // Back again, as after a suspend: BlueZ lists the devices anew.
        objects.add(HCI0, ADAPTER, &adapter(true));
        assert!(state(&objects).devices.is_empty());
    }

    #[test]
    fn devices_come_and_go() {
        let mut objects = objects();
        objects.remove(BUDS, DEVICE);
        assert_eq!(names(&state(&objects)), ["Mouse"]);
        // Changes to what is not there are dropped.
        objects.change(BUDS, DEVICE, &properties([("Connected", true.into())]));
        objects.change(HCI1, ADAPTER, &adapter(true));
        objects.add(BUDS, "org.bluez.MediaControl1", &Properties::new());
        assert_eq!(names(&state(&objects)), ["Mouse"]);

        objects.clear();
        assert_eq!(objects, Objects::default());
    }

    #[test]
    fn the_battery_is_an_interface_of_its_own() {
        let mut objects = Objects::default();
        // Listed before the device and the adapter.
        objects.add(BUDS, BATTERY, &properties([("Percentage", 80u8.into())]));
        objects.add(BUDS, DEVICE, &device(HCI0, "AA:BB:CC:00:00:01", "Buds"));
        objects.add(HCI0, ADAPTER, &adapter(true));
        assert_eq!(state(&objects).devices[0].battery, Some(80));

        objects.change(BUDS, BATTERY, &properties([("Percentage", 75u8.into())]));
        assert_eq!(state(&objects).devices[0].battery, Some(75));

        // The device stops reporting it (it disconnected).
        objects.remove(BUDS, BATTERY);
        assert_eq!(state(&objects).devices[0].battery, None);

        // The battery goes with the device.
        objects.add(BUDS, BATTERY, &properties([("Percentage", 60u8.into())]));
        objects.remove(BUDS, DEVICE);
        objects.add(BUDS, DEVICE, &device(HCI0, "AA:BB:CC:00:00:01", "Buds"));
        assert_eq!(state(&objects).devices[0].battery, None);
    }

    #[test]
    fn commands_find_listed_devices_by_address() {
        let mut objects = objects();
        assert_eq!(objects.device_path("AA:BB:CC:00:00:02"), Some(MOUSE));
        assert_eq!(objects.device_path("AA:BB:CC:00:00:07"), None);
        objects.change(MOUSE, DEVICE, &properties([("Paired", false.into())]));
        assert_eq!(objects.device_path("AA:BB:CC:00:00:02"), None);
    }

    #[test]
    fn a_device_is_known_by_its_appearance_before_its_class() {
        let mut objects = objects();
        let earbuds = properties([("Appearance", 0x0941u16.into())]);
        objects.change(BUDS, DEVICE, &earbuds);
        assert_eq!(state(&objects).devices[0].icon, "audio-headset");
    }

    #[test]
    fn a_device_with_nothing_to_connect_to_is_not_in_the_menu() {
        let mut objects = objects();
        objects.change(BUDS, DEVICE, &properties([("UUIDs", uuids(&[OBEX_PUSH]))]));
        let state = state(&objects);
        assert!(!state.devices[0].connectable);
        let menu: Vec<&str> = state
            .menu_devices()
            .map(|device| device.name.as_str())
            .collect();
        assert_eq!(menu, ["Mouse"]);
    }
}
