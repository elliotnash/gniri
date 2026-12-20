// SPDX-License-Identifier: GPL-3.0-or-later

//! NetworkManager's objects as the backend last saw them. Nothing here or in
//! [`view`] talks to the bus, so all of it is tested without one. Object
//! paths are plain strings; `/` is how NetworkManager says "none".

use std::collections::{BTreeSet, HashMap};

use zbus::{OwnedVariant, Variant};

use super::security::{Flags, MODE_ADHOC};
use crate::object_manager::Interfaces;
use crate::values::{Properties, boolean, bytes, integer, text, texts};

mod view;

pub use view::Request;

pub const MANAGER: &str = "org.freedesktop.NetworkManager";
pub const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
pub const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
pub const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
pub const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
pub const PROFILE: &str = "org.freedesktop.NetworkManager.Settings.Connection";

// `NMDeviceType`.
const ETHERNET: u32 = 1;
const WIFI: u32 = 2;

// `NMDeviceState`.
const UNAVAILABLE: u32 = 20;
const DISCONNECTED: u32 = 30;
const FAILED: u32 = 120;

// `NMActiveConnectionState`.
const ACTIVATING: u32 = 1;
const ACTIVATED: u32 = 2;
const DEACTIVATING: u32 = 3;

/// The connection types the VPN toggle lists (`NM_SETTING_VPN_SETTING_NAME`
/// and `NM_SETTING_WIREGUARD_SETTING_NAME`).
const VPN_KINDS: [&str; 2] = ["vpn", "wireguard"];

/// `NM_CONNECTIVITY_FULL`.
const FULL: u32 = 4;

/// `NM_STATE_CONNECTED_GLOBAL`.
const CONNECTED_GLOBAL: u32 = 70;

// `NM80211Mode`.
const MODE_UNKNOWN: u32 = 0;
const MODE_INFRA: u32 = 2;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct System {
    /// NetworkManager is on the bus.
    pub running: bool,
    pub manager: Manager,
    pub devices: HashMap<String, Device>,
    pub access_points: HashMap<String, AccessPoint>,
    pub active: HashMap<String, Active>,
    /// Every saved connection.
    pub saved: BTreeSet<String>,
    /// The settings of the saved connections [`System::wanted_profiles`]
    /// asks for.
    pub profiles: HashMap<String, Profile>,
    /// The adapter the shell asked to scan and its `LastScan` at the time:
    /// the scan is over once that moves.
    pub scan: Option<(String, i64)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Manager {
    pub networking_enabled: bool,
    pub wireless_enabled: bool,
    pub wireless_hardware_enabled: bool,
    pub devices: Vec<String>,
    pub primary_connection: String,
    pub activating_connection: String,
    pub connectivity: u32,
    pub state: u32,
}

/// A device, with what its `Device.Wireless` interface adds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Device {
    pub kind: u32,
    pub state: u32,
    pub active_connection: String,
    pub available_connections: Vec<String>,
    pub access_points: Vec<String>,
    pub active_access_point: String,
    pub capabilities: u32,
    pub last_scan: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccessPoint {
    pub ssid: Vec<u8>,
    pub hw_address: String,
    pub strength: u8,
    pub flags: u32,
    pub wpa_flags: u32,
    pub rsn_flags: u32,
    pub mode: u32,
}

/// An active connection.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Active {
    pub state: u32,
    /// The saved connection it was made from.
    pub profile: String,
    pub devices: Vec<String>,
}

/// The parts of a saved connection's settings that matter here.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    pub id: String,
    pub uuid: String,
    /// `connection.type`.
    pub kind: String,
    /// It is a port of another connection: it has a `connection.controller`
    /// (`connection.master`, as it was called).
    pub controlled: bool,
    /// When it was last used, in seconds; 0 for never.
    pub timestamp: u64,
    pub ssid: Vec<u8>,
    /// `802-11-wireless.mode`; empty when the profile leaves it out.
    pub mode: String,
    /// The one access point the profile is tied to, if it is.
    pub bssid: Vec<u8>,
    /// `ipv4.method` is `shared`, which is what makes a Wi-Fi connection a
    /// hotspot.
    pub shared: bool,
}

/// `None` for the path that means "none".
fn object(path: &str) -> Option<&str> {
    (!path.is_empty() && path != "/").then_some(path)
}

fn unsigned(value: &Variant<'_>) -> Option<u32> {
    integer(value)?.try_into().ok()
}

/// Stores a decoded value; says whether that changed anything.
fn put<T: PartialEq>(slot: &mut T, value: Option<T>) -> bool {
    match value {
        Some(value) if *slot != value => {
            *slot = value;
            true
        }
        _ => false,
    }
}

impl Manager {
    fn set(&mut self, name: &str, value: &Variant<'_>) -> bool {
        match name {
            "NetworkingEnabled" => put(&mut self.networking_enabled, boolean(value)),
            "WirelessEnabled" => put(&mut self.wireless_enabled, boolean(value)),
            "WirelessHardwareEnabled" => put(&mut self.wireless_hardware_enabled, boolean(value)),
            "Devices" => put(&mut self.devices, texts(value)),
            "PrimaryConnection" => put(&mut self.primary_connection, text(value)),
            "ActivatingConnection" => put(&mut self.activating_connection, text(value)),
            "Connectivity" => put(&mut self.connectivity, unsigned(value)),
            "State" => put(&mut self.state, unsigned(value)),
            _ => false,
        }
    }
}

impl Device {
    fn set(&mut self, name: &str, value: &Variant<'_>) -> bool {
        match name {
            "DeviceType" => put(&mut self.kind, unsigned(value)),
            "State" => put(&mut self.state, unsigned(value)),
            "ActiveConnection" => put(&mut self.active_connection, text(value)),
            "AvailableConnections" => put(&mut self.available_connections, texts(value)),
            _ => false,
        }
    }

    fn set_wireless(&mut self, name: &str, value: &Variant<'_>) -> bool {
        match name {
            "AccessPoints" => put(&mut self.access_points, texts(value)),
            "ActiveAccessPoint" => put(&mut self.active_access_point, text(value)),
            "WirelessCapabilities" => put(&mut self.capabilities, unsigned(value)),
            "LastScan" => put(&mut self.last_scan, integer(value)),
            _ => false,
        }
    }

    /// GNOME gives the device a menu item, and its type a toggle. Port of
    /// `NMDeviceToggle._shouldShowDevice`; a Wi-Fi adapter also stays while
    /// its radio is off (`NMWirelessToggle._shouldShowDevice`), where a
    /// wired one without a cable goes.
    fn is_shown(&self) -> bool {
        match self.state {
            DISCONNECTED..=FAILED => true,
            UNAVAILABLE => self.kind == WIFI,
            _ => false,
        }
    }
}

impl AccessPoint {
    fn set(&mut self, name: &str, value: &Variant<'_>) -> bool {
        match name {
            "Ssid" => put(&mut self.ssid, bytes(value)),
            "HwAddress" => put(&mut self.hw_address, text(value)),
            "Strength" => put(
                &mut self.strength,
                integer(value).and_then(|strength| strength.try_into().ok()),
            ),
            "Flags" => put(&mut self.flags, unsigned(value)),
            "WpaFlags" => put(&mut self.wpa_flags, unsigned(value)),
            "RsnFlags" => put(&mut self.rsn_flags, unsigned(value)),
            "Mode" => put(&mut self.mode, unsigned(value)),
            _ => false,
        }
    }

    /// The name, unless the access point hides it: NetworkManager then
    /// reports no SSID, or one of zero bytes.
    fn name(&self) -> Option<String> {
        if self.ssid.iter().all(|byte| *byte == 0) {
            return None;
        }
        Some(String::from_utf8_lossy(&self.ssid).into_owned())
    }

    fn security_flags(&self) -> Flags {
        Flags {
            flags: self.flags,
            wpa: self.wpa_flags,
            rsn: self.rsn_flags,
            mode: self.mode,
        }
    }

    /// `AA:BB:CC:DD:EE:FF` as bytes.
    fn bssid(&self) -> Option<Vec<u8>> {
        self.hw_address
            .split(':')
            .map(|byte| u8::from_str_radix(byte, 16).ok())
            .collect()
    }
}

impl Active {
    fn set(&mut self, name: &str, value: &Variant<'_>) -> bool {
        match name {
            "State" => put(&mut self.state, unsigned(value)),
            "Connection" => put(&mut self.profile, text(value)),
            "Devices" => put(&mut self.devices, texts(value)),
            _ => false,
        }
    }
}

impl Profile {
    /// Reads the reply of `Settings.Connection.GetSettings`.
    pub fn from_settings(settings: &HashMap<String, HashMap<String, OwnedVariant>>) -> Self {
        let get = |group: &str, key: &str| settings.get(group)?.get(key).map(|value| &**value);
        let set = |group: &str, key: &str| {
            get(group, key)
                .and_then(text)
                .is_some_and(|text| !text.is_empty())
        };
        Self {
            id: get("connection", "id").and_then(text).unwrap_or_default(),
            uuid: get("connection", "uuid").and_then(text).unwrap_or_default(),
            kind: get("connection", "type").and_then(text).unwrap_or_default(),
            controlled: set("connection", "controller") || set("connection", "master"),
            timestamp: get("connection", "timestamp")
                .and_then(integer)
                .and_then(|timestamp| timestamp.try_into().ok())
                .unwrap_or_default(),
            ssid: get("802-11-wireless", "ssid")
                .and_then(bytes)
                .unwrap_or_default(),
            mode: get("802-11-wireless", "mode")
                .and_then(text)
                .unwrap_or_default(),
            bssid: get("802-11-wireless", "bssid")
                .and_then(bytes)
                .unwrap_or_default(),
            shared: get("ipv4", "method").and_then(text).as_deref() == Some("shared"),
        }
    }

    /// The VPN toggle lists it. Port of `NMVpnToggle._shouldHandleConnection`.
    fn is_vpn(&self) -> bool {
        VPN_KINDS.contains(&self.kind.as_str()) && !self.controlled
    }

    /// The profile is for this access point. Port of libnm's
    /// `nm_access_point_connection_valid` up to the mode. Its band, channel
    /// and security checks are left to NetworkManager, which has already
    /// applied them to the profiles it calls available for the adapter.
    fn fits(&self, access_point: &AccessPoint) -> bool {
        if self.kind != "802-11-wireless" || self.ssid.is_empty() {
            return false;
        }
        if self.ssid != access_point.ssid {
            return false;
        }
        let Some(bssid) = access_point.bssid() else {
            return false;
        };
        if !self.bssid.is_empty() && self.bssid != bssid {
            return false;
        }
        match (self.mode.as_str(), access_point.mode) {
            (_, MODE_UNKNOWN) => false,
            ("infrastructure", mode) => mode == MODE_INFRA,
            ("adhoc", mode) => mode == MODE_ADHOC,
            // A hotspot profile is the adapter's own; it never matches.
            ("ap", _) => false,
            _ => true,
        }
    }
}

impl System {
    /// Stores interfaces an object has; says whether the shell could see a
    /// difference.
    pub fn add(&mut self, path: &str, interfaces: &Interfaces) -> bool {
        let mut changed = false;
        for (interface, properties) in interfaces {
            changed |= self.update(path, interface, properties);
        }
        changed
    }

    /// Stores properties; says whether the shell could see a difference.
    pub fn update(&mut self, path: &str, interface: &str, properties: &Properties) -> bool {
        let mut changed = false;
        for (name, value) in properties {
            changed |= self.set(path, interface, name, value);
        }
        changed
    }

    fn set(&mut self, path: &str, interface: &str, name: &str, value: &Variant<'_>) -> bool {
        let path = path.to_owned();
        match interface {
            MANAGER => self.manager.set(name, value),
            DEVICE => self.devices.entry(path).or_default().set(name, value),
            WIRELESS => self
                .devices
                .entry(path)
                .or_default()
                .set_wireless(name, value),
            ACCESS_POINT => self.access_points.entry(path).or_default().set(name, value),
            ACTIVE => {
                let active = self.active.entry(path).or_default();
                let changed = active.set(name, value);
                if changed && matches!(name, "State" | "Connection") && active.state == ACTIVATED {
                    let profile = active.profile.clone();
                    self.forget_settings(&profile);
                }
                changed
            }
            PROFILE => self.saved.insert(path),
            _ => false,
        }
    }

    /// Forgets an object that lost `interface`; says whether it was known.
    pub fn remove(&mut self, path: &str, interface: &str) -> bool {
        match interface {
            DEVICE => self.devices.remove(path).is_some(),
            ACCESS_POINT => self.access_points.remove(path).is_some(),
            ACTIVE => match self.active.remove(path) {
                Some(active) => {
                    self.forget_settings(&active.profile);
                    true
                }
                None => false,
            },
            PROFILE => {
                let known = self.profiles.remove(path).is_some();
                self.saved.remove(path) || known
            }
            _ => false,
        }
    }

    /// Drops what was read of a saved connection's settings, so that the
    /// next report reads them again; says whether there was anything.
    ///
    /// Besides when they change, this is done as a connection comes up and
    /// goes: NetworkManager moves its timestamp then without saying so
    /// (`GetSettings` has the new one, but `Updated` is not sent).
    pub fn forget_settings(&mut self, path: &str) -> bool {
        self.profiles.remove(path).is_some()
    }
}

#[cfg(test)]
mod tests {
    use zbus::ObjectPath;

    use super::*;

    pub(super) const WLAN: &str = "/device/wlan";

    pub(super) fn text(text: &str) -> String {
        text.to_owned()
    }

    /// NetworkManager running, with nothing connected.
    pub(super) fn system() -> System {
        System {
            running: true,
            manager: Manager {
                networking_enabled: true,
                wireless_enabled: true,
                wireless_hardware_enabled: true,
                connectivity: FULL,
                state: 20,
                ..Manager::default()
            },
            ..System::default()
        }
    }

    #[test]
    fn properties_are_read_as_network_manager_sends_them() {
        let path = |path: &'static str| Variant::from(ObjectPath::from_static_str_unchecked(path));
        let mut system = System::default();
        assert!(system.set("/", MANAGER, "WirelessEnabled", &Variant::from(true)));
        // The same again is no change.
        assert!(!system.set("/", MANAGER, "WirelessEnabled", &Variant::from(true)));
        assert!(system.set("/", MANAGER, "Connectivity", &Variant::from(4u32)));
        assert!(system.set("/", MANAGER, "PrimaryConnection", &path("/active/1")));
        let devices = Variant::from(vec![ObjectPath::from_static_str_unchecked(WLAN)]);
        assert!(system.set("/", MANAGER, "Devices", &devices));
        // Not something the shell shows, and a value of the wrong type.
        assert!(!system.set("/", MANAGER, "Version", &Variant::from("1.58")));
        assert!(!system.set("/", MANAGER, "State", &Variant::from("seventy")));
        assert!(system.manager.wireless_enabled);
        assert_eq!(system.manager.connectivity, 4);
        assert_eq!(system.manager.primary_connection, "/active/1");
        assert_eq!(system.manager.devices, [WLAN]);

        assert!(system.set(WLAN, DEVICE, "DeviceType", &Variant::from(2u32)));
        assert!(system.set(WLAN, WIRELESS, "LastScan", &Variant::from(123_456i64)));
        let capabilities = Variant::from(0x3fu32);
        assert!(system.set(WLAN, WIRELESS, "WirelessCapabilities", &capabilities));
        // One interface's property under another's name is not taken, nor
        // is an interface that is not followed.
        assert!(!system.set(WLAN, DEVICE, "LastScan", &Variant::from(5i64)));
        let statistics = "org.freedesktop.NetworkManager.Device.Statistics";
        assert!(!system.set(WLAN, statistics, "State", &Variant::from(5u32)));
        let device = &system.devices[WLAN];
        assert_eq!(device.kind, 2);
        assert_eq!(device.last_scan, 123_456);
        assert_eq!(device.capabilities, 0x3f);

        let ssid = Variant::from(b"home".to_vec());
        assert!(system.set("/ap/1", ACCESS_POINT, "Ssid", &ssid));
        assert!(system.set("/ap/1", ACCESS_POINT, "Strength", &Variant::from(61u8)));
        let address = Variant::from("00:1A:2b:03:04:05");
        assert!(system.set("/ap/1", ACCESS_POINT, "HwAddress", &address));
        let access_point = &system.access_points["/ap/1"];
        assert_eq!(access_point.name().as_deref(), Some("home"));
        assert_eq!(access_point.strength, 61);
        assert_eq!(access_point.bssid(), Some(vec![0, 0x1a, 0x2b, 3, 4, 5]));

        assert!(system.set("/active/1", ACTIVE, "State", &Variant::from(2u32)));
        assert!(system.set("/active/1", ACTIVE, "Connection", &path("/profile/home")));
        assert_eq!(system.active["/active/1"].profile, "/profile/home");

        assert!(system.remove("/ap/1", ACCESS_POINT));
        assert!(!system.remove("/ap/1", ACCESS_POINT));
        assert!(system.remove("/active/1", ACTIVE));
        assert!(system.remove(WLAN, DEVICE));
        assert!(!system.remove(WLAN, WIRELESS));
        assert!(system.devices.is_empty() && system.active.is_empty());
    }

    #[test]
    fn a_profile_is_read_from_its_settings() {
        let group = |entries: Vec<(&str, Variant<'_>)>| -> HashMap<String, OwnedVariant> {
            entries
                .into_iter()
                .map(|(key, value)| (text(key), OwnedVariant::try_from(value).unwrap()))
                .collect()
        };
        let settings = HashMap::from([
            (
                text("connection"),
                group(vec![
                    ("id", Variant::from("Home")),
                    ("uuid", Variant::from("0b5e…")),
                    ("type", Variant::from("802-11-wireless")),
                    ("timestamp", Variant::from(1_700_000_000u64)),
                    ("master", Variant::from("")),
                ]),
            ),
            (
                text("802-11-wireless"),
                group(vec![
                    ("ssid", Variant::from(b"home".to_vec())),
                    ("mode", Variant::from("infrastructure")),
                    ("bssid", Variant::from(vec![0u8, 1, 2, 3, 4, 5])),
                ]),
            ),
            (
                text("ipv4"),
                group(vec![("method", Variant::from("shared"))]),
            ),
        ]);
        assert_eq!(
            Profile::from_settings(&settings),
            Profile {
                id: text("Home"),
                uuid: text("0b5e…"),
                kind: text("802-11-wireless"),
                controlled: false,
                timestamp: 1_700_000_000,
                ssid: b"home".to_vec(),
                mode: text("infrastructure"),
                bssid: vec![0, 1, 2, 3, 4, 5],
                shared: true,
            }
        );
        assert_eq!(Profile::from_settings(&HashMap::new()), Profile::default());

        let port = |key: &str| {
            let settings = HashMap::from([(
                text("connection"),
                group(vec![(key, Variant::from("bond0"))]),
            )]);
            Profile::from_settings(&settings).controlled
        };
        assert!(port("controller"));
        assert!(port("master"));
        assert!(!port("interface-name"));
    }

    fn add_vpn(system: &mut System, path: &str, name: &str, kind: &str) {
        system.saved.insert(text(path));
        system.profiles.insert(
            text(path),
            Profile {
                id: text(name),
                uuid: name.to_lowercase(),
                kind: text(kind),
                ..Profile::default()
            },
        );
    }

    /// Three VPNs and a wired connection, none of them in use.
    pub(super) fn tunnels() -> System {
        let mut system = system();
        add_vpn(&mut system, "/profile/office", "Office", "wireguard");
        add_vpn(&mut system, "/profile/home", "home", "vpn");
        add_vpn(&mut system, "/profile/travel", "Travel", "wireguard");
        add_vpn(&mut system, "/profile/wire", "Wire", "802-3-ethernet");
        system
    }

    #[test]
    fn every_saved_connection_is_followed() {
        let mut system = system();
        let saved = "/org/freedesktop/NetworkManager/Settings/1";
        assert!(system.set(saved, PROFILE, "Unsaved", &Variant::from(false)));
        assert!(!system.set(saved, PROFILE, "Flags", &Variant::from(0u32)));
        assert_eq!(system.wanted_profiles(), BTreeSet::from([text(saved)]));

        // Changed settings are read again; the connection stays wanted.
        system.profiles.insert(text(saved), Profile::default());
        assert!(system.forget_settings(saved));
        assert!(!system.forget_settings(saved));
        assert_eq!(system.wanted_profiles(), BTreeSet::from([text(saved)]));

        system.profiles.insert(text(saved), Profile::default());
        assert!(system.remove(saved, PROFILE));
        assert!(!system.remove(saved, PROFILE));
        assert!(system.profiles.is_empty());
        assert!(system.wanted_profiles().is_empty());
    }

    #[test]
    fn settings_are_read_again_as_a_connection_comes_and_goes() {
        let path = |path: &'static str| Variant::from(ObjectPath::from_static_str_unchecked(path));
        let mut system = tunnels();
        let read = |system: &System| system.profiles.contains_key("/profile/office");

        system.set("/active/1", ACTIVE, "Connection", &path("/profile/office"));
        system.set("/active/1", ACTIVE, "State", &Variant::from(ACTIVATING));
        assert!(read(&system));
        system.set("/active/1", ACTIVE, "State", &Variant::from(ACTIVATED));
        assert!(!read(&system));

        add_vpn(&mut system, "/profile/office", "Office", "wireguard");
        system.set("/active/1", ACTIVE, "State", &Variant::from(ACTIVATED));
        assert!(read(&system));
        system.remove("/active/1", ACTIVE);
        assert!(!read(&system));

        // Up already when it is first seen, its state before its profile.
        add_vpn(&mut system, "/profile/office", "Office", "wireguard");
        system.set("/active/2", ACTIVE, "State", &Variant::from(ACTIVATED));
        assert!(read(&system));
        system.set("/active/2", ACTIVE, "Connection", &path("/profile/office"));
        assert!(!read(&system));
    }
}
