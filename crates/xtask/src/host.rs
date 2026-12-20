// SPDX-License-Identifier: GPL-3.0-or-later

//! A headless mutter for the nested sessions to run in (`--headless`), with
//! one virtual monitor that nobody sees and that never locks or blanks.
//!
//! The monitor has the size and scale of the reference screen: at another
//! scale the nested output would be smaller and the comparisons would not
//! hold.

use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};

use crate::processes::Group;
use crate::runtime::RuntimeDir;
use crate::session;

const MONITOR: (u32, u32) = (2240, 1400);
const SCALE: &str = "1.25";

const START_TIMEOUT: Duration = Duration::from_secs(10);

static DISPLAY: OnceLock<PathBuf> = OnceLock::new();

/// The Wayland socket of the headless host, if one runs.
pub fn display() -> Option<&'static Path> {
    DISPLAY.get().map(PathBuf::as_path)
}

pub struct Host {
    mutter: Group,
    _bus: Group,
    bus_address: String,
    socket: PathBuf,
    /// Last, as it has to outlive the host's processes.
    _runtime: RuntimeDir,
}

impl Host {
    pub fn start(refresh: u32) -> Result<Self> {
        let runtime = RuntimeDir::create()?;
        let name = "gniri-host";
        let socket = runtime.path().join(name);
        // The user's monitors.xml is not the host's.
        let config = runtime.path().join("config");
        fs::create_dir(&config)?;

        // mutter owns names that the user's session may already have.
        let mut bus = Command::new("dbus-daemon");
        runtime.apply(&mut bus);
        bus.args(["--session", "--nofork", "--print-address"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut bus = Group::spawn(&mut bus).context("starting dbus-daemon")?;
        let output = bus.leader().stdout.take().expect("stdout is piped");
        let mut bus_address = String::new();
        BufReader::new(output).read_line(&mut bus_address)?;
        let bus_address = bus_address.trim().to_owned();
        if bus_address.is_empty() {
            bail!("dbus-daemon gave the headless host no bus address");
        }

        let log_path = runtime.path().join("mutter.log");
        let log = File::create(&log_path)?;
        let mut mutter = Command::new("mutter");
        runtime.apply(&mut mutter);
        mutter
            .args(["--headless", "--wayland", "--no-x11"])
            .arg("--virtual-monitor")
            .arg(format!("{}x{}@{refresh}", MONITOR.0, MONITOR.1))
            .arg("--wayland-display")
            .arg(name)
            .env("DBUS_SESSION_BUS_ADDRESS", &bus_address)
            .env("GSETTINGS_BACKEND", "memory")
            .env("XDG_CONFIG_HOME", &config)
            // No gvfs daemon on that bus.
            .env("GIO_USE_VFS", "local")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        let mut host = Self {
            mutter: Group::spawn(&mut mutter).context("starting mutter (is it installed?)")?,
            _bus: bus,
            bus_address,
            socket,
            _runtime: runtime,
        };

        let started = Instant::now();
        while !(host.socket.exists() && host.display_config("GetCurrentState", &[]).is_ok()) {
            if let Some(status) = host.mutter.ended()? {
                bail!(
                    "the headless mutter exited ({status}):\n{}",
                    session::tail(&log_path)
                );
            }
            if started.elapsed() > START_TIMEOUT {
                bail!(
                    "the headless mutter was not ready within {START_TIMEOUT:?}:\n{}",
                    session::tail(&log_path)
                );
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        host.set_scale()
            .context("giving the headless host's monitor scale 1.25")?;

        DISPLAY
            .set(host.socket.clone())
            .map_err(|_| anyhow!("a headless host already runs"))?;
        Ok(host)
    }

    /// mutter takes no scale on its command line.
    fn set_scale(&mut self) -> Result<()> {
        // `(uint32 serial, [((connector, vendor, product, serial),
        // [(mode id, width, height, ...)], ...)], ...)`: one monitor, with
        // one mode.
        let state = self.display_config("GetCurrentState", &[])?;
        let serial = between(&state, "(uint32 ", ",")
            .ok_or_else(|| anyhow!("no serial in mutter's monitor state: {state}"))?;
        let (connector, rest) = quoted_after(&state, "(('")
            .ok_or_else(|| anyhow!("no monitor in mutter's monitor state: {state}"))?;
        let (mode, _) = quoted_after(rest, "[('")
            .ok_or_else(|| anyhow!("no mode in mutter's monitor state: {state}"))?;
        let logical_monitors = format!(
            "[(0, 0, {SCALE}, uint32 0, true, [('{connector}', '{mode}', @a{{sv}} {{}})])]"
        );
        self.display_config(
            "ApplyMonitorsConfig",
            &[
                serial,
                // Temporary: nothing is written to monitors.xml.
                "1",
                &logical_monitors,
                // Logical layout, which fractional scales need.
                "{'layout-mode': <uint32 1>}",
            ],
        )?;
        Ok(())
    }

    fn display_config(&self, method: &str, arguments: &[&str]) -> Result<String> {
        let output = Command::new("gdbus")
            .args(["call", "--address", &self.bus_address])
            .args(["--dest", "org.gnome.Mutter.DisplayConfig"])
            .args(["--object-path", "/org/gnome/Mutter/DisplayConfig"])
            .arg("--method")
            .arg(format!("org.gnome.Mutter.DisplayConfig.{method}"))
            .args(arguments)
            .output()
            .context("running gdbus")?;
        if !output.status.success() {
            bail!(
                "{method} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // So that mutter can end in order.
        let _ = Command::new("kill")
            .args(["-TERM", &self.mutter.id().to_string()])
            .status();
        let started = Instant::now();
        while matches!(self.mutter.ended(), Ok(None)) && started.elapsed() < Duration::from_secs(2)
        {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let from = text.find(start)? + start.len();
    let to = from + text[from..].find(end)?;
    Some(&text[from..to])
}

/// The single-quoted string that `start`, with its opening quote, begins, and
/// the text after it.
fn quoted_after<'a>(text: &'a str, start: &str) -> Option<(&'a str, &'a str)> {
    let from = text.find(start)? + start.len();
    let to = from + text[from..].find('\'')?;
    Some((&text[from..to], &text[to + 1..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `gdbus` printed for mutter 51, shortened.
    const STATE: &str = "(uint32 2, [(('Meta-0', 'MetaVendor', 'MetaVirtualMonitor', \
        '0x00'), [('2240x1400@60.000', 2240, 1400, 60.0, 1.0, [1.0, 1.25, 1.75, 2.0], \
        {'is-current': <true>, 'is-preferred': <true>})], {'is-builtin': <false>, \
        'display-name': <'MetaVendor'>})], [(0, 0, 1.0, uint32 0, true, [('Meta-0', \
        'MetaVendor', 'MetaVirtualMonitor', '0x00')], @a{sv} {})], \
        {'layout-mode': <uint32 1>, 'supports-changing-layout-mode': <true>})";

    #[test]
    fn reads_the_serial_the_connector_and_the_mode() {
        assert_eq!(between(STATE, "(uint32 ", ","), Some("2"));
        let (connector, rest) = quoted_after(STATE, "(('").unwrap();
        assert_eq!(connector, "Meta-0");
        assert_eq!(quoted_after(rest, "[('").unwrap().0, "2240x1400@60.000");
    }
}
