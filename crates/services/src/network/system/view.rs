// SPDX-License-Identifier: GPL-3.0-or-later

//! What the copy of NetworkManager's objects comes to: the state the shell
//! shows, and the request a command turns into.

use std::collections::BTreeSet;

use super::*;
use crate::collate::collate;
use crate::network::security::Security;
use crate::network::{Command, Connection, Network, State, Status, Vpn, Wifi, Wired, arrange};

/// What a command asks of NetworkManager.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    SetWirelessEnabled(bool),
    Activate {
        profile: String,
        /// `/` leaves the choice to NetworkManager, as for a VPN.
        device: String,
    },
    /// Join a network that has no profile yet. NetworkManager makes one,
    /// and asks its secret agent for the password if the network has one.
    Join {
        device: String,
        access_point: String,
    },
    /// Bring a wired adapter up that has no profile yet.
    AutoConnect {
        device: String,
    },
    Deactivate {
        active: String,
    },
    Disconnect {
        device: String,
    },
    Scan {
        device: String,
    },
}

/// What a device's connection looks like: the facts the icons in
/// `NMWirelessDeviceItem` and `NMWiredDeviceItem` are chosen by.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Link {
    status: Status,
    hotspot: bool,
    limited: bool,
    /// Of the access point in use.
    strength: Option<u8>,
}

/// One row of the Wi-Fi menu: the access points GNOME's `WirelessNetwork`
/// groups together, which share name, mode and security.
struct Group<'a> {
    ssid: &'a [u8],
    name: String,
    mode: u32,
    security: Security,
    /// Paths, in the adapter's order.
    access_points: Vec<&'a str>,
    strength: u8,
    /// The strongest access point.
    best: &'a str,
    /// The available profiles that are for it (`checkConnections`).
    profiles: Vec<&'a str>,
    active: bool,
}

impl System {
    /// The saved connections whose settings [`System::state`] and
    /// [`System::plan`] read: all of them, since only the settings say
    /// which are VPNs, and those the two adapters could use or are using.
    pub fn wanted_profiles(&self) -> BTreeSet<String> {
        let mut wanted = self.saved.clone();
        for (_, device) in [self.toggle_device(WIFI), self.toggle_device(ETHERNET)]
            .into_iter()
            .flatten()
        {
            wanted.extend(device.available_connections.iter().cloned());
            wanted.extend(self.active_of(device).map(|active| active.profile.clone()));
        }
        wanted.retain(|path| object(path).is_some());
        wanted
    }

    pub fn state(&self) -> State {
        if !self.running {
            return State::default();
        }
        let wifi = self.toggle_device(WIFI);
        let wired = self.toggle_device(ETHERNET);
        State {
            primary: self.primary(wifi, wired),
            wifi: wifi.map(|(path, device)| self.wifi(path, device)),
            wired: wired.map(|(_, device)| {
                let link = self.link(device);
                Wired {
                    status: link.status,
                    limited: link.limited,
                }
            }),
            vpns: self.vpns(),
        }
    }

    /// What `command` asks of NetworkManager: `Ok(None)` when there is
    /// nothing to do, `Err` with the reason when it cannot be done.
    pub fn plan(&self, command: &Command) -> Result<Option<Request>, String> {
        let wifi = || {
            self.toggle_device(WIFI)
                .ok_or_else(|| "there is no Wi-Fi adapter".to_owned())
        };
        let wired = || {
            self.toggle_device(ETHERNET)
                .ok_or_else(|| "there is no wired adapter".to_owned())
        };
        match command {
            Command::SetWifiEnabled(enabled) => Ok(Some(Request::SetWirelessEnabled(*enabled))),
            // Port of `WirelessNetwork.activate`.
            Command::ConnectWifi(ssid) => {
                let (path, device) = wifi()?;
                let rows = self.rows(device);
                let Some((_, group)) = rows.iter().find(|(network, _)| network.ssid == *ssid)
                else {
                    return Err(format!("{ssid:?} is not in range"));
                };
                let device = path.to_owned();
                if let Some(profile) = group.profiles.first() {
                    Ok(Some(Request::Activate {
                        profile: (*profile).to_owned(),
                        device,
                    }))
                } else if !group.security.can_autoconnect() {
                    // GNOME opens Settings for these.
                    Err(format!(
                        "{ssid:?} needs enterprise credentials, which gniri cannot set up"
                    ))
                } else {
                    Ok(Some(Request::Join {
                        device,
                        access_point: group.best.to_owned(),
                    }))
                }
            }
            // The menu has no such item in GNOME; a hotspot is stopped the
            // way `NMWirelessDeviceItem.activate` does, so that the adapter
            // goes back to the networks it knows. Anything else is dropped
            // like a wired connection, which also keeps NetworkManager from
            // joining again on its own.
            Command::DisconnectWifi => {
                let (path, device) = wifi()?;
                Ok(object(&device.active_connection).map(|active| {
                    if self.link(device).hotspot {
                        Request::Deactivate {
                            active: active.to_owned(),
                        }
                    } else {
                        Request::Disconnect {
                            device: path.to_owned(),
                        }
                    }
                }))
            }
            // Port of `NMWirelessToggle._scanDevices`.
            Command::ScanWifi => {
                let (path, device) = wifi()?;
                // NetworkManager refuses while the adapter is unavailable, as
                // it is behind a hardware switch.
                let can_scan = self.manager.wireless_enabled && device.state >= DISCONNECTED;
                Ok(can_scan.then(|| Request::Scan {
                    device: path.to_owned(),
                }))
            }
            // Port of `NMDeviceItem.activate`.
            Command::SetWiredConnected(connected) => {
                let (path, device) = wired()?;
                let device_path = path.to_owned();
                let is_active = object(&device.active_connection).is_some();
                Ok(match (connected, is_active) {
                    (true, true) | (false, false) => None,
                    (false, true) => Some(Request::Disconnect {
                        device: device_path,
                    }),
                    (true, false) => Some(match self.activatable(device) {
                        Some(profile) => Request::Activate {
                            profile: profile.to_owned(),
                            device: device_path,
                        },
                        None => Request::AutoConnect {
                            device: device_path,
                        },
                    }),
                })
            }
            Command::ConnectVpn(uuid) => {
                let profile = self.vpn_profile(uuid)?;
                Ok(
                    (self.vpn_status(profile) == Status::Idle).then(|| Request::Activate {
                        profile: profile.to_owned(),
                        device: "/".to_owned(),
                    }),
                )
            }
            // Port of `NMVpnToggle.deactivateConnection`.
            Command::DisconnectVpn(uuid) => {
                let profile = self.vpn_profile(uuid)?;
                Ok(self
                    .active
                    .iter()
                    .find(|(_, active)| active.profile == profile && active.state <= ACTIVATED)
                    .map(|(active, _)| Request::Deactivate {
                        active: active.clone(),
                    }))
            }
        }
    }

    /// The device GNOME's toggle for `kind` stands for. Port of
    /// `NMToggle._getPrimaryItem` and `NMWirelessToggle`'s: a hotspot, else
    /// the first device with a connection, else the first. (GNOME orders
    /// devices by name; this follows NetworkManager's order.)
    fn toggle_device(&self, kind: u32) -> Option<(&str, &Device)> {
        if !self.manager.networking_enabled {
            return None;
        }
        let shown = || {
            self.manager.devices.iter().filter_map(|path| {
                let device = self.devices.get(path)?;
                (device.kind == kind && device.is_shown()).then_some((path.as_str(), device))
            })
        };
        shown()
            .find(|(_, device)| self.link(device).hotspot)
            .or_else(|| {
                // `NMMenuItem.is_active`.
                shown().find(|(_, device)| {
                    self.active_of(device)
                        .is_some_and(|active| active.state <= ACTIVATED)
                })
            })
            .or_else(|| shown().next())
    }

    fn active_of(&self, device: &Device) -> Option<&Active> {
        self.active.get(object(&device.active_connection)?)
    }

    fn link(&self, device: &Device) -> Link {
        let Some(active) = self.active_of(device) else {
            return Link::default();
        };
        let status = match active.state {
            ACTIVATING => Status::Connecting,
            ACTIVATED => Status::Connected,
            // The Wi-Fi icon spins on the way down too; the wired one does
            // not.
            DEACTIVATING if device.kind == WIFI => Status::Connecting,
            _ => Status::Idle,
        };
        // Port of `_canReachInternet`: only the primary connection can be
        // told to be cut off.
        let is_primary =
            object(&self.manager.primary_connection) == object(&device.active_connection);
        Link {
            status,
            // Port of `NMWirelessDeviceItem.is_hotspot`.
            hotspot: device.kind == WIFI
                && self
                    .profiles
                    .get(&active.profile)
                    .is_some_and(|profile| profile.shared),
            limited: status == Status::Connected && is_primary && self.manager.connectivity != FULL,
            strength: object(&device.active_access_point)
                .and_then(|path| self.access_points.get(path))
                .map(|access_point| access_point.strength),
        }
    }

    fn wifi(&self, path: &str, device: &Device) -> Wifi {
        let link = self.link(device);
        let enabled = self.manager.wireless_enabled;
        Wifi {
            enabled,
            hardware_enabled: self.manager.wireless_hardware_enabled,
            networks: self
                .rows(device)
                .into_iter()
                .map(|(network, _)| network)
                .collect(),
            scanning: enabled
                && self
                    .scan
                    .as_ref()
                    .is_some_and(|(scanned, at)| scanned == path && *at == device.last_scan),
            hotspot: link.hotspot,
            limited: link.limited,
            active_strength: link.strength,
        }
    }

    /// Port of `Indicator._syncMainConnection` and `_updateIcon`.
    fn primary(
        &self,
        wifi: Option<(&str, &Device)>,
        wired: Option<(&str, &Device)>,
    ) -> Option<Connection> {
        let main = object(&self.manager.primary_connection)
            .or(object(&self.manager.activating_connection))
            .and_then(|path| self.active.get(path));
        let device = main
            .and_then(|main| main.devices.first())
            .and_then(|path| self.devices.get(path));
        // The icon is that of the type's toggle, which with several devices
        // of a type need not stand for this one.
        match device {
            Some(device) if device.kind == WIFI => {
                let link = self.link(wifi.map_or(device, |(_, toggle)| toggle));
                Some(Connection::Wifi {
                    strength: link.strength.unwrap_or(0),
                    status: link.status,
                    limited: link.limited,
                    hotspot: link.hotspot,
                })
            }
            Some(device) if device.kind == ETHERNET => {
                let link = self.link(wired.map_or(device, |(_, toggle)| toggle));
                Some(Connection::Wired {
                    status: link.status,
                    limited: link.limited,
                })
            }
            // No toggle to take the icon from: GNOME shows one only once
            // NetworkManager calls itself connected. (It has toggles for
            // modems and Bluetooth tethers as well; those are not ported,
            // so their connections end up here.)
            _ => (self.manager.state == CONNECTED_GLOBAL).then_some(Connection::Other {
                limited: self.manager.connectivity != FULL,
            }),
        }
    }

    /// The Wi-Fi menu: its rows in order, each with the access points
    /// behind it. Port of `NMWirelessDeviceItem._addAccessPoint` and
    /// `WirelessNetwork`.
    fn rows<'a>(&'a self, device: &'a Device) -> Vec<(Network, Group<'a>)> {
        let mut groups: Vec<Group<'a>> = Vec::new();
        for path in &device.access_points {
            let Some(access_point) = self.access_points.get(path) else {
                continue;
            };
            let Some(name) = access_point.name() else {
                continue;
            };
            let Some(security) = Security::of(access_point.security_flags(), device.capabilities)
            else {
                continue;
            };
            let found = groups.iter_mut().find(|group| {
                group.ssid == access_point.ssid
                    && group.mode == access_point.mode
                    && group.security == security
            });
            match found {
                Some(group) => {
                    group.access_points.push(path);
                    if access_point.strength > group.strength {
                        group.strength = access_point.strength;
                        group.best = path;
                    }
                }
                None => groups.push(Group {
                    ssid: &access_point.ssid,
                    name,
                    mode: access_point.mode,
                    security,
                    access_points: vec![path],
                    strength: access_point.strength,
                    best: path,
                    profiles: Vec::new(),
                    active: false,
                }),
            }
        }

        let link = self.link(device);
        let active_profile = self.active_of(device).map(|active| active.profile.as_str());
        let mut rows: Vec<(Network, Group<'a>)> = groups
            .into_iter()
            .map(|mut group| {
                group.profiles = device
                    .available_connections
                    .iter()
                    .filter(|path| {
                        self.profiles.get(*path).is_some_and(|profile| {
                            group.access_points.iter().any(|access_point| {
                                self.access_points
                                    .get(*access_point)
                                    .is_some_and(|access_point| profile.fits(access_point))
                            })
                        })
                    })
                    .map(String::as_str)
                    .collect();
                // Port of `WirelessNetwork.is_active`.
                group.active = group
                    .access_points
                    .contains(&device.active_access_point.as_str())
                    || active_profile.is_some_and(|profile| group.profiles.contains(&profile));
                let network = Network {
                    ssid: group.name.clone(),
                    strength: group.strength,
                    secure: group.security.is_secure(),
                    enterprise: !group.security.can_autoconnect(),
                    known: !group.profiles.is_empty(),
                    status: if group.active {
                        link.status
                    } else {
                        Status::Idle
                    },
                };
                (network, group)
            })
            .collect();
        arrange(&mut rows, |(network, _)| network);
        rows
    }

    /// The rows of the VPN menu, in name order.
    fn vpns(&self) -> Vec<Vpn> {
        if !self.manager.networking_enabled {
            return Vec::new();
        }
        let mut vpns: Vec<Vpn> = self
            .profiles
            .iter()
            .filter(|(_, profile)| profile.is_vpn())
            .map(|(path, profile)| Vpn {
                uuid: profile.uuid.clone(),
                name: profile.id.clone(),
                status: self.vpn_status(path),
                last_used: profile.timestamp,
            })
            .collect();
        vpns.sort_by(|one, two| {
            collate(&one.name, &two.name).then_with(|| one.uuid.cmp(&two.uuid))
        });
        vpns
    }

    /// How far the saved connection at `profile` is up. One active
    /// connection of it can be going down while another comes up.
    fn vpn_status(&self, profile: &str) -> Status {
        self.active
            .values()
            .filter(|active| active.profile == profile)
            .map(|active| match active.state {
                ACTIVATING => Status::Connecting,
                ACTIVATED => Status::Connected,
                _ => Status::Idle,
            })
            .max()
            .unwrap_or(Status::Idle)
    }

    /// The path of the VPN with this UUID.
    fn vpn_profile(&self, uuid: &str) -> Result<&str, String> {
        self.profiles
            .iter()
            .find(|(_, profile)| profile.is_vpn() && profile.uuid == uuid)
            .map(|(path, _)| path.as_str())
            .ok_or_else(|| format!("there is no VPN {uuid:?}"))
    }

    /// The profile the wired toggle brings up. Port of
    /// `NMDeviceItem._getActivatableItem`: the one used last, else the
    /// first by name.
    fn activatable<'a>(&self, device: &'a Device) -> Option<&'a str> {
        let profiles = || {
            device.available_connections.iter().filter_map(|path| {
                let profile = self.profiles.get(path)?;
                (!profile.id.is_empty()).then_some((path.as_str(), profile))
            })
        };
        profiles()
            .filter(|(_, profile)| profile.timestamp > 0)
            .max_by_key(|(_, profile)| profile.timestamp)
            .or_else(|| profiles().min_by(|(_, one), (_, two)| collate(&one.id, &two.id)))
            .map(|(path, _)| path)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{WLAN, system, text, tunnels};
    use super::*;

    const ETH: &str = "/device/eth";
    /// What an adapter that can do everything reports.
    const CAPABILITIES: u32 = 0x203f;
    /// `RsnFlags` of a WPA2 network with a password.
    const WPA2: u32 = 0x188;
    const WPA2_ENTERPRISE: u32 = 0x288;

    fn add_device(system: &mut System, path: &str, kind: u32, state: u32) {
        system.manager.devices.push(text(path));
        system.devices.insert(
            text(path),
            Device {
                kind,
                state,
                active_connection: text("/"),
                active_access_point: text("/"),
                capabilities: CAPABILITIES,
                ..Device::default()
            },
        );
    }

    /// An access point on [`WLAN`]; `rsn` 0 makes it open.
    fn add_access_point(system: &mut System, path: &str, ssid: &str, strength: u8, rsn: u32) {
        system.access_points.insert(
            text(path),
            AccessPoint {
                ssid: ssid.as_bytes().to_vec(),
                hw_address: format!("00:00:00:00:00:{:02X}", system.access_points.len()),
                strength,
                flags: u32::from(rsn != 0),
                wpa_flags: 0,
                rsn_flags: rsn,
                mode: MODE_INFRA,
            },
        );
        let device = system.devices.get_mut(WLAN).unwrap();
        device.access_points.push(text(path));
    }

    /// A saved Wi-Fi connection that the adapter can use.
    fn add_profile(system: &mut System, path: &str, ssid: &str) {
        system.profiles.insert(
            text(path),
            Profile {
                id: text(ssid),
                kind: text("802-11-wireless"),
                ssid: ssid.as_bytes().to_vec(),
                ..Profile::default()
            },
        );
        let device = system.devices.get_mut(WLAN).unwrap();
        device.available_connections.push(text(path));
    }

    fn activate(system: &mut System, device: &str, active: &str, profile: &str, state: u32) {
        system.active.insert(
            text(active),
            Active {
                state,
                profile: text(profile),
                devices: vec![text(device)],
            },
        );
        system.devices.get_mut(device).unwrap().active_connection = text(active);
    }

    /// A Wi-Fi adapter in range of a known network with two access points,
    /// an open one, and a locked one.
    fn neighbourhood() -> System {
        let mut system = system();
        add_device(&mut system, WLAN, WIFI, DISCONNECTED);
        add_access_point(&mut system, "/ap/home-far", "home", 45, WPA2);
        add_access_point(&mut system, "/ap/cafe", "cafe", 80, 0);
        add_access_point(&mut system, "/ap/home-near", "home", 62, WPA2);
        add_access_point(&mut system, "/ap/office", "office", 30, WPA2);
        add_profile(&mut system, "/profile/home", "home");
        system
    }

    /// The same, connected to the known network through the farther access
    /// point, which carries the default route.
    fn at_home() -> System {
        let mut system = neighbourhood();
        activate(&mut system, WLAN, "/active/1", "/profile/home", ACTIVATED);
        system.devices.get_mut(WLAN).unwrap().active_access_point = text("/ap/home-far");
        system.manager.primary_connection = text("/active/1");
        system.manager.state = CONNECTED_GLOBAL;
        system
    }

    fn wifi(system: &System) -> Wifi {
        system.state().wifi.expect("a Wi-Fi adapter")
    }

    fn names(wifi: &Wifi) -> Vec<&str> {
        wifi.networks
            .iter()
            .map(|network| network.ssid.as_str())
            .collect()
    }

    #[test]
    fn nothing_without_network_manager_or_adapters() {
        assert_eq!(System::default().state(), State::default());
        assert_eq!(system().state(), State::default());
        // What was known of a NetworkManager that has gone does not count.
        let mut gone = at_home();
        gone.running = false;
        assert_eq!(gone.state(), State::default());
    }

    #[test]
    fn a_toggle_shows_while_its_adapter_can_be_used() {
        let shown = |kind, state| {
            let mut system = system();
            add_device(&mut system, "/device", kind, state);
            let state = system.state();
            state.wifi.is_some() || state.wired.is_some()
        };
        // Unmanaged, then unavailable: the radio is off, or no cable.
        assert!(!shown(WIFI, 10));
        assert!(shown(WIFI, UNAVAILABLE));
        assert!(!shown(ETHERNET, 10));
        assert!(!shown(ETHERNET, UNAVAILABLE));
        for state in [DISCONNECTED, 40, 60, 100, 110, FAILED] {
            assert!(shown(WIFI, state));
            assert!(shown(ETHERNET, state));
        }

        // Networking off, and a device NetworkManager no longer lists.
        let mut system = neighbourhood();
        system.manager.networking_enabled = false;
        assert_eq!(system.state().wifi, None);
        let mut system = neighbourhood();
        system.manager.devices.clear();
        assert_eq!(system.state().wifi, None);
    }

    #[test]
    fn access_points_become_the_rows_of_the_menu() {
        let system = neighbourhood();
        let wifi = wifi(&system);
        assert!(wifi.enabled && wifi.hardware_enabled && !wifi.scanning);
        assert_eq!(names(&wifi), ["home", "cafe", "office"]);
        assert_eq!(
            wifi.networks[0],
            Network {
                ssid: text("home"),
                // Of the nearer of its two access points.
                strength: 62,
                secure: true,
                enterprise: false,
                known: true,
                status: Status::Idle,
            }
        );
        assert_eq!(
            wifi.networks[1],
            Network {
                ssid: text("cafe"),
                strength: 80,
                secure: false,
                enterprise: false,
                known: false,
                status: Status::Idle,
            }
        );
        assert!(wifi.networks[2].secure && !wifi.networks[2].known);
        assert_eq!(wifi.current(), None);
        assert_eq!(wifi.active_strength, None);
    }

    #[test]
    fn access_points_the_menu_leaves_out() {
        let mut system = neighbourhood();
        // Hidden: no name, or one of zero bytes.
        add_access_point(&mut system, "/ap/hidden", "", 90, WPA2);
        add_access_point(&mut system, "/ap/zeros", "\0\0\0", 90, WPA2);
        // SAE over TKIP alone: libnm finds no security type for it.
        add_access_point(&mut system, "/ap/invalid", "invalid", 90, 0x444);
        // Listed by the adapter but never described.
        let device = system.devices.get_mut(WLAN).unwrap();
        device.access_points.push(text("/ap/unknown"));
        assert_eq!(names(&wifi(&system)), ["home", "cafe", "office"]);

        // An adapter that cannot do WPA2 sees only the open network.
        system.devices.get_mut(WLAN).unwrap().capabilities = 0x1f;
        assert_eq!(names(&wifi(&system)), ["cafe"]);
    }

    #[test]
    fn one_name_with_two_kinds_of_security_is_one_row() {
        let mut system = neighbourhood();
        add_access_point(&mut system, "/ap/cafe-locked", "cafe", 85, WPA2);
        let wifi = wifi(&system);
        assert_eq!(names(&wifi), ["home", "cafe", "office"]);
        // The stronger row is the one GNOME lists first.
        let cafe = &wifi.networks[1];
        assert_eq!((cafe.strength, cafe.secure), (85, true));

        // Joining goes by the row that is listed.
        assert_eq!(
            system.plan(&Command::ConnectWifi(text("cafe"))),
            Ok(Some(Request::Join {
                device: text(WLAN),
                access_point: text("/ap/cafe-locked"),
            }))
        );
    }

    #[test]
    fn a_profile_makes_a_network_known_only_if_it_is_for_it() {
        let known = |change: fn(&mut Profile)| {
            let mut system = neighbourhood();
            change(system.profiles.get_mut("/profile/home").unwrap());
            wifi(&system).networks.iter().any(|network| network.known)
        };
        assert!(known(|_| {}));
        assert!(known(|profile| profile.mode = text("infrastructure")));
        // Tied to the nearer access point, then to one that is not there.
        assert!(known(|profile| profile.bssid = vec![0, 0, 0, 0, 0, 2]));
        assert!(!known(|profile| profile.bssid = vec![0, 0, 0, 0, 0, 9]));
        assert!(!known(|profile| profile.ssid = b"elsewhere".to_vec()));
        assert!(!known(|profile| profile.mode = text("adhoc")));
        // A hotspot of the same name.
        assert!(!known(|profile| profile.mode = text("ap")));
        assert!(!known(|profile| profile.kind = text("802-3-ethernet")));

        // Saved, but not for this adapter as far as NetworkManager says.
        let mut system = neighbourhood();
        let device = system.devices.get_mut(WLAN).unwrap();
        device.available_connections.clear();
        assert!(wifi(&system).networks.iter().all(|network| !network.known));
    }

    #[test]
    fn the_network_in_use() {
        let system = at_home();
        let wifi = wifi(&system);
        let current = wifi.current().unwrap();
        assert_eq!(current.ssid, "home");
        assert_eq!(current.status, Status::Connected);
        let active = wifi.networks.iter().filter(|network| network.is_active());
        assert_eq!(active.count(), 1);
        // The row shows the nearer access point, the toggle the one in use.
        assert_eq!(current.strength, 62);
        assert_eq!(wifi.active_strength, Some(45));
        assert_eq!(wifi.icon_name(), "network-wireless-signal-ok-symbolic");
        assert_eq!(wifi.subtitle(), Some("home".to_owned()));
        assert!(!wifi.limited && !wifi.hotspot);
    }

    #[test]
    fn the_network_in_use_is_found_by_access_point_or_by_profile() {
        // By access point alone: its profile is not among those the adapter
        // lists.
        let mut system = neighbourhood();
        activate(&mut system, WLAN, "/active/1", "/profile/cafe", ACTIVATED);
        system.devices.get_mut(WLAN).unwrap().active_access_point = text("/ap/cafe");
        assert_eq!(wifi(&system).subtitle(), Some("cafe".to_owned()));

        // By profile alone: no access point chosen yet.
        let mut system = neighbourhood();
        activate(&mut system, WLAN, "/active/1", "/profile/home", ACTIVATING);
        let wifi = wifi(&system);
        assert_eq!(wifi.subtitle(), Some("home".to_owned()));
        assert_eq!(wifi.current().unwrap().status, Status::Connecting);
        assert_eq!(wifi.active_strength, None);
        assert_eq!(wifi.icon_name(), "network-wireless-acquiring-symbolic");
    }

    #[test]
    fn connections_on_their_way_up_and_down() {
        let status = |kind, state| {
            let mut system = system();
            add_device(&mut system, "/device", kind, 100);
            activate(&mut system, "/device", "/active/1", "/profile", state);
            system.link(&system.devices["/device"]).status
        };
        for kind in [WIFI, ETHERNET] {
            assert_eq!(status(kind, 0), Status::Idle);
            assert_eq!(status(kind, ACTIVATING), Status::Connecting);
            assert_eq!(status(kind, ACTIVATED), Status::Connected);
            assert_eq!(status(kind, 4), Status::Idle);
        }
        assert_eq!(status(WIFI, DEACTIVATING), Status::Connecting);
        assert_eq!(status(ETHERNET, DEACTIVATING), Status::Idle);

        // An active connection NetworkManager has not described yet.
        let mut system = neighbourhood();
        system.devices.get_mut(WLAN).unwrap().active_connection = text("/active/9");
        assert_eq!(wifi(&system).current(), None);
    }

    #[test]
    fn only_the_primary_connection_is_called_cut_off() {
        let mut system = at_home();
        system.manager.connectivity = 3;
        system.manager.state = 60;
        let state = system.state();
        assert!(state.wifi.as_ref().unwrap().limited);
        assert_eq!(
            state.panel_icon_name(),
            Some("network-wireless-no-route-symbolic")
        );
        assert_eq!(
            state.wifi.unwrap().icon_name(),
            "network-wireless-no-route-symbolic"
        );

        // A wire has the route: nothing is known about Wi-Fi's reach.
        add_device(&mut system, ETH, ETHERNET, 100);
        activate(&mut system, ETH, "/active/2", "/profile/wire", ACTIVATED);
        system.manager.primary_connection = text("/active/2");
        let state = system.state();
        assert!(!state.wifi.as_ref().unwrap().limited);
        let cut_off = Wired {
            status: Status::Connected,
            limited: true,
        };
        assert_eq!(state.wired, Some(cut_off));
        assert_eq!(
            state.primary,
            Some(Connection::Wired {
                status: Status::Connected,
                limited: true,
            })
        );

        // Not while it is still connecting.
        system.active.get_mut("/active/2").unwrap().state = ACTIVATING;
        let connecting = Wired {
            status: Status::Connecting,
            limited: false,
        };
        assert_eq!(system.state().wired, Some(connecting));
    }

    #[test]
    fn a_hotspot() {
        let mut system = system();
        add_device(&mut system, WLAN, WIFI, 100);
        // NetworkManager lists the adapter's own network.
        add_access_point(&mut system, "/ap/own", "laptop", 0, WPA2);
        system.access_points.get_mut("/ap/own").unwrap().mode = 3;
        activate(
            &mut system,
            WLAN,
            "/active/1",
            "/profile/hotspot",
            ACTIVATED,
        );
        system.devices.get_mut(WLAN).unwrap().active_access_point = text("/ap/own");
        system.manager.primary_connection = text("/active/1");
        // Before the settings are read it looks like any connection.
        assert_eq!(
            system.wanted_profiles(),
            BTreeSet::from([text("/profile/hotspot")])
        );
        assert!(!wifi(&system).hotspot);

        system.profiles.insert(
            text("/profile/hotspot"),
            Profile {
                kind: text("802-11-wireless"),
                ssid: b"laptop".to_vec(),
                mode: text("ap"),
                shared: true,
                ..Profile::default()
            },
        );
        let state = system.state();
        let wifi = state.wifi.as_ref().unwrap();
        assert!(wifi.hotspot);
        assert_eq!(wifi.icon_name(), "network-wireless-hotspot-symbolic");
        assert_eq!(wifi.subtitle(), Some("Wi-Fi Hotspot".to_owned()));
        assert_eq!(
            state.panel_icon_name(),
            Some("network-wireless-hotspot-symbolic")
        );

        // Stopping it deactivates the connection rather than the adapter.
        let stop = Request::Deactivate {
            active: text("/active/1"),
        };
        assert_eq!(system.plan(&Command::DisconnectWifi), Ok(Some(stop)));
    }

    #[test]
    fn the_panel_follows_the_primary_then_the_activating_connection() {
        let mut system = at_home();
        assert_eq!(
            system.state().primary,
            Some(Connection::Wifi {
                strength: 45,
                status: Status::Connected,
                limited: false,
                hotspot: false,
            })
        );

        // A wire coming up beside it does not take the icon yet.
        add_device(&mut system, ETH, ETHERNET, 70);
        activate(&mut system, ETH, "/active/2", "/profile/wire", ACTIVATING);
        system.manager.activating_connection = text("/active/2");
        assert!(matches!(
            system.state().primary,
            Some(Connection::Wifi { .. })
        ));

        // Without a primary connection it does.
        system.manager.primary_connection = text("/");
        assert_eq!(
            system.state().primary,
            Some(Connection::Wired {
                status: Status::Connecting,
                limited: false,
            })
        );
        assert_eq!(
            system.state().panel_icon_name(),
            Some("network-wired-acquiring-symbolic")
        );

        system.manager.activating_connection = text("/");
        system.manager.state = 20;
        assert_eq!(system.state().primary, None);
    }

    #[test]
    fn a_connection_without_a_toggle_shows_once_network_manager_is_connected() {
        let mut system = system();
        // A WireGuard tunnel.
        add_device(&mut system, "/device/wg", 29, 100);
        activate(
            &mut system,
            "/device/wg",
            "/active/1",
            "/profile/wg",
            ACTIVATED,
        );
        system.manager.primary_connection = text("/active/1");
        system.manager.state = 60;
        assert_eq!(system.state().primary, None);
        system.manager.state = CONNECTED_GLOBAL;
        let other = |limited| Some(Connection::Other { limited });
        assert_eq!(system.state().primary, other(false));
        system.manager.connectivity = 3;
        assert_eq!(system.state().primary, other(true));

        // Connected with nothing NetworkManager calls primary.
        let mut system = self::system();
        system.manager.state = CONNECTED_GLOBAL;
        assert_eq!(
            system.state().panel_icon_name(),
            Some("network-wired-symbolic")
        );
        system.manager.state = 20;
        assert_eq!(system.state().panel_icon_name(), None);
    }

    #[test]
    fn the_toggle_stands_for_the_adapter_that_is_connected() {
        let mut system = neighbourhood();
        add_device(&mut system, "/device/dongle", WIFI, 100);
        assert_eq!(system.toggle_device(WIFI).unwrap().0, WLAN);
        activate(
            &mut system,
            "/device/dongle",
            "/active/1",
            "/profile/x",
            ACTIVATED,
        );
        assert_eq!(system.toggle_device(WIFI).unwrap().0, "/device/dongle");
        // The dongle sees no networks of its own here.
        assert!(wifi(&system).networks.is_empty());
    }

    #[test]
    fn a_scan_lasts_until_the_adapter_reports_one() {
        let mut system = neighbourhood();
        system.devices.get_mut(WLAN).unwrap().last_scan = 1000;
        let scan = Request::Scan { device: text(WLAN) };
        assert_eq!(system.plan(&Command::ScanWifi), Ok(Some(scan)));
        system.scan = Some((text(WLAN), 1000));
        assert!(wifi(&system).scanning);
        system.devices.get_mut(WLAN).unwrap().last_scan = 2000;
        assert!(!wifi(&system).scanning);

        // Nothing is scanned for, or said to be, with the radio off.
        system.scan = Some((text(WLAN), 2000));
        system.manager.wireless_enabled = false;
        assert!(!wifi(&system).scanning);
        assert_eq!(system.plan(&Command::ScanWifi), Ok(None));

        // Nor with a hardware switch holding the radio off.
        let mut system = neighbourhood();
        system.manager.wireless_hardware_enabled = false;
        system.devices.get_mut(WLAN).unwrap().state = UNAVAILABLE;
        assert_eq!(system.plan(&Command::ScanWifi), Ok(None));
    }

    #[test]
    fn joining_a_network() {
        let system = neighbourhood();
        let join = |ssid: &str| system.plan(&Command::ConnectWifi(text(ssid)));
        assert_eq!(
            join("home"),
            Ok(Some(Request::Activate {
                profile: text("/profile/home"),
                device: text(WLAN),
            }))
        );
        assert_eq!(
            join("cafe"),
            Ok(Some(Request::Join {
                device: text(WLAN),
                access_point: text("/ap/cafe"),
            }))
        );
        // A password is asked for by NetworkManager, through the agent.
        assert_eq!(
            join("office"),
            Ok(Some(Request::Join {
                device: text(WLAN),
                access_point: text("/ap/office"),
            }))
        );
        assert!(join("nowhere").unwrap_err().contains("not in range"));

        let mut system = neighbourhood();
        add_access_point(&mut system, "/ap/campus", "campus", 50, WPA2_ENTERPRISE);
        let plan = system.plan(&Command::ConnectWifi(text("campus")));
        assert!(plan.unwrap_err().contains("enterprise"));
        let campus = |system: &System| {
            let wifi = wifi(system);
            let row = wifi.networks.iter().find(|row| row.ssid == "campus");
            row.cloned().unwrap()
        };
        assert!(campus(&system).enterprise && !campus(&system).can_connect());
        // With a profile it is a network like any other.
        add_profile(&mut system, "/profile/campus", "campus");
        assert!(campus(&system).can_connect());
        assert!(matches!(
            system.plan(&Command::ConnectWifi(text("campus"))),
            Ok(Some(Request::Activate { .. }))
        ));

        // An open network is joined through its strongest access point.
        add_access_point(&mut system, "/ap/cafe-near", "cafe", 95, 0);
        assert_eq!(
            system.plan(&Command::ConnectWifi(text("cafe"))),
            Ok(Some(Request::Join {
                device: text(WLAN),
                access_point: text("/ap/cafe-near"),
            }))
        );
    }

    #[test]
    fn leaving_a_network_and_switching_the_radio() {
        let leave = Request::Disconnect { device: text(WLAN) };
        assert_eq!(at_home().plan(&Command::DisconnectWifi), Ok(Some(leave)));
        assert_eq!(neighbourhood().plan(&Command::DisconnectWifi), Ok(None));
        assert_eq!(
            neighbourhood().plan(&Command::SetWifiEnabled(false)),
            Ok(Some(Request::SetWirelessEnabled(false)))
        );
        for command in [
            Command::ConnectWifi(text("home")),
            Command::DisconnectWifi,
            Command::ScanWifi,
            Command::SetWiredConnected(true),
        ] {
            assert!(system().plan(&command).unwrap_err().contains("adapter"));
        }
    }

    #[test]
    fn the_wire_comes_up_with_the_profile_used_last() {
        let mut system = system();
        add_device(&mut system, ETH, ETHERNET, DISCONNECTED);
        let up = Command::SetWiredConnected(true);
        let down = Command::SetWiredConnected(false);
        let auto = Request::AutoConnect { device: text(ETH) };
        assert_eq!(system.plan(&up), Ok(Some(auto)));
        assert_eq!(system.plan(&down), Ok(None));

        let add = |system: &mut System, path: &str, id: &str| {
            system.profiles.insert(
                text(path),
                Profile {
                    id: text(id),
                    kind: text("802-3-ethernet"),
                    ..Profile::default()
                },
            );
            let device = system.devices.get_mut(ETH).unwrap();
            device.available_connections.push(text(path));
        };
        add(&mut system, "/profile/office", "Office");
        add(&mut system, "/profile/dock", "dock");
        let brought_up = |system: &System| match system.plan(&up) {
            Ok(Some(Request::Activate { profile, device })) if device == ETH => profile,
            other => panic!("not an activation: {other:?}"),
        };
        // None was ever used: the first by name.
        assert_eq!(brought_up(&system), "/profile/dock");
        system
            .profiles
            .get_mut("/profile/office")
            .unwrap()
            .timestamp = 1_700_000_000;
        assert_eq!(brought_up(&system), "/profile/office");
        system.profiles.get_mut("/profile/dock").unwrap().timestamp = 1_800_000_000;
        assert_eq!(brought_up(&system), "/profile/dock");
        assert_eq!(
            system.wanted_profiles(),
            BTreeSet::from([text("/profile/dock"), text("/profile/office")])
        );

        activate(&mut system, ETH, "/active/1", "/profile/dock", ACTIVATED);
        assert_eq!(system.plan(&up), Ok(None));
        let unplug = Request::Disconnect { device: text(ETH) };
        assert_eq!(system.plan(&down), Ok(Some(unplug)));
    }

    fn vpn_names(system: &System) -> Vec<String> {
        system
            .state()
            .vpns
            .into_iter()
            .map(|vpn| vpn.name)
            .collect()
    }

    #[test]
    fn the_vpns_are_the_saved_vpn_and_wireguard_connections() {
        let mut system = tunnels();
        assert_eq!(vpn_names(&system), ["home", "Office", "Travel"]);
        let office = &system.state().vpns[1];
        assert_eq!(
            *office,
            Vpn {
                uuid: text("office"),
                name: text("Office"),
                status: Status::Idle,
                last_used: 0,
            }
        );

        // A port of another connection is not listed on its own.
        system
            .profiles
            .get_mut("/profile/travel")
            .unwrap()
            .controlled = true;
        assert_eq!(vpn_names(&system), ["home", "Office"]);

        // Nor is anything while networking is off.
        system.manager.networking_enabled = false;
        assert!(system.state().vpns.is_empty());
    }

    #[test]
    fn a_vpn_is_as_far_up_as_its_active_connection() {
        let mut system = tunnels();
        let status = |system: &System| {
            let vpns = system.state().vpns;
            vpns.into_iter()
                .find(|vpn| vpn.name == "Office")
                .unwrap()
                .status
        };
        let active = |state| Active {
            state,
            profile: text("/profile/office"),
            devices: Vec::new(),
        };
        system.active.insert(text("/active/1"), active(ACTIVATING));
        assert_eq!(status(&system), Status::Connecting);
        system.active.insert(text("/active/1"), active(ACTIVATED));
        assert_eq!(status(&system), Status::Connected);
        system
            .active
            .insert(text("/active/1"), active(DEACTIVATING));
        assert_eq!(status(&system), Status::Idle);
        // Coming up again while the old one goes.
        system.active.insert(text("/active/2"), active(ACTIVATING));
        assert_eq!(status(&system), Status::Connecting);
    }

    #[test]
    fn connecting_and_disconnecting_a_vpn() {
        let mut system = tunnels();
        let connect = Command::ConnectVpn(text("office"));
        let disconnect = Command::DisconnectVpn(text("office"));
        assert_eq!(
            system.plan(&connect),
            Ok(Some(Request::Activate {
                profile: text("/profile/office"),
                device: text("/"),
            }))
        );
        assert_eq!(system.plan(&disconnect), Ok(None));

        system.active.insert(
            text("/active/1"),
            Active {
                state: ACTIVATED,
                profile: text("/profile/office"),
                devices: vec![text("/device/wg0")],
            },
        );
        assert_eq!(system.plan(&connect), Ok(None));
        assert_eq!(
            system.plan(&disconnect),
            Ok(Some(Request::Deactivate {
                active: text("/active/1"),
            }))
        );

        let unknown = system.plan(&Command::ConnectVpn(text("wire")));
        assert!(unknown.unwrap_err().contains("no VPN"));
        let unknown = system.plan(&Command::DisconnectVpn(text("elsewhere")));
        assert!(unknown.unwrap_err().contains("no VPN"));
    }

    #[test]
    fn only_the_profiles_the_adapters_can_use_are_wanted() {
        let mut system = at_home();
        system.profiles.clear();
        assert_eq!(
            system.wanted_profiles(),
            BTreeSet::from([text("/profile/home")])
        );
        // The profile in use is wanted even when the adapter's list has
        // moved on.
        let device = system.devices.get_mut(WLAN).unwrap();
        device.available_connections = vec![text("/profile/a")];
        assert_eq!(
            system.wanted_profiles(),
            BTreeSet::from([text("/profile/a"), text("/profile/home")])
        );
        system.manager.networking_enabled = false;
        assert!(system.wanted_profiles().is_empty());
    }
}
