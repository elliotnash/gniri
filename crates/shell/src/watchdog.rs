// SPDX-License-Identifier: GPL-3.0-or-later

//! Tells systemd that the shell is alive.
//!
//! The service's `WatchdogSec` has systemd kill the shell and start it
//! again once it has not heard from it for that long. The main loop tells
//! it, which is what stops when the shell freezes. The protocol is
//! sd_notify(3)'s.

use std::ffi::OsStr;
use std::io;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};

use gtk::glib;

/// How many seconds to leave between two messages, if systemd waits for
/// any from the process `pid`.
fn interval(pid: u32, var: impl Fn(&str) -> Option<String>) -> Option<u32> {
    if var("WATCHDOG_PID").is_some_and(|asked| asked != pid.to_string()) {
        return None;
    }
    let patience: u32 = var("WATCHDOG_USEC")?.parse().ok()?;
    Some((patience / 3_000_000).max(1))
}

fn address(socket: &OsStr) -> io::Result<SocketAddr> {
    match socket.as_bytes() {
        [b'@', name @ ..] => SocketAddr::from_abstract_name(name),
        _ => SocketAddr::from_pathname(socket),
    }
}

/// Where systemd listens.
struct Systemd {
    socket: UnixDatagram,
    address: SocketAddr,
}

impl Systemd {
    fn at(socket: &OsStr) -> io::Result<Self> {
        let address = address(socket)?;
        let socket = UnixDatagram::unbound()?;
        socket.set_nonblocking(true)?;
        Ok(Self { socket, address })
    }

    fn tell_alive(&self) {
        if let Err(error) = self.socket.send_to_addr(b"WATCHDOG=1", &self.address) {
            eprintln!("gniri: cannot tell systemd that the shell is alive: {error}");
        }
    }
}

/// Tells systemd now and from the main loop, if it wants to be told.
pub fn start() {
    let Some(interval) = interval(std::process::id(), |name| std::env::var(name).ok()) else {
        return;
    };
    let Some(socket) = std::env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    match Systemd::at(&socket) {
        Ok(systemd) => {
            systemd.tell_alive();
            glib::timeout_add_seconds_local(interval, move || {
                systemd.tell_alive();
                glib::ControlFlow::Continue
            });
        }
        Err(error) => eprintln!("gniri: cannot reach systemd's watchdog: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn interval_for(pid: Option<&str>, patience: Option<&str>) -> Option<u32> {
        interval(42, |name| {
            match name {
                "WATCHDOG_PID" => pid,
                "WATCHDOG_USEC" => patience,
                _ => None,
            }
            .map(str::to_owned)
        })
    }

    #[test]
    fn tells_systemd_three_times_as_often_as_it_must() {
        assert_eq!(interval_for(Some("42"), Some("15000000")), Some(5));
        assert_eq!(interval_for(None, Some("15000000")), Some(5));
        assert_eq!(interval_for(Some("42"), Some("2000000")), Some(1));
    }

    #[test]
    fn is_silent_unless_this_process_is_waited_for() {
        assert_eq!(interval_for(None, None), None);
        assert_eq!(interval_for(Some("42"), None), None);
        // The lock screen inherits the shell's environment.
        assert_eq!(interval_for(Some("41"), Some("15000000")), None);
        assert_eq!(interval_for(Some("42"), Some("soon")), None);
    }

    #[test]
    fn reaches_both_kinds_of_socket() {
        let name = format!("gniri-watchdog-{}", std::process::id());
        let path = std::env::temp_dir().join(&name);
        let abstract_address = SocketAddr::from_abstract_name(&name).unwrap();
        for (listener, socket) in [
            (UnixDatagram::bind(&path).unwrap(), path.clone().into()),
            (
                UnixDatagram::bind_addr(&abstract_address).unwrap(),
                std::ffi::OsString::from(format!("@{name}")),
            ),
        ] {
            Systemd::at(&socket).unwrap().tell_alive();
            let mut message = [0; 32];
            let length = listener.recv(&mut message).unwrap();
            assert_eq!(&message[..length], b"WATCHDOG=1");
        }
        std::fs::remove_file(&path).unwrap();
    }
}
