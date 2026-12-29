// SPDX-License-Identifier: GPL-3.0-or-later

//! The lock screen's password check unlocks the keyring: the real PAM with
//! `data/pam/gniri`, `pam_oo7` and oo7's daemon, for a made-up user in a
//! sandbox. Nothing of the real user's accounts or keyring is touched.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use futures_lite::future::block_on;
use gniri_services::auth::{Authenticator, Outcome, Pam};
use zbus::{Connection, ObjectPath, OwnedObjectPath, OwnedVariant, Proxy, Variant};

const DAEMON: &str = "/usr/libexec/oo7-daemon";
const MODULE: &str = "/usr/lib64/security/pam_oo7.so";
const INSIDE: &str = "GNIRI_KEYRING_SANDBOX";
const USER: &str = "tester";
const PASSWORD: &str = "open sesame";
const SHADOW: &str = "tester:$6$gniritest$TopkqprSQrIJGC67bGIQ.EEI9yYTM0RMNFy9iPUsxewZTUUreQHsgamqhQHtx6gLZieWUoAcj/DNBiogSIgiS/:20000::::::\n";
const SOCKET: &str = "/run/user/1000/oo7-pam.sock";
const SERVICE: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";

#[test]
fn the_right_password_unlocks_the_keyring() {
    if std::env::var_os(INSIDE).is_some() {
        return block_on(inside());
    }
    let tools = ["bwrap", "dbus-run-session"];
    let installed = |tool| Command::new(tool).arg("--version").output().is_ok();
    if !tools.into_iter().all(installed) || ![DAEMON, MODULE].iter().all(|p| Path::new(p).exists())
    {
        eprintln!("skipped: bwrap, dbus-run-session, oo7-daemon or pam_oo7 is not installed");
        return;
    }

    let directory = std::env::temp_dir().join(format!("gniri-keyring-{}", std::process::id()));
    let services = directory.join("pam.d");
    fs::create_dir_all(&services).unwrap();
    let write = |name: &str, text: &str| {
        let path = directory.join(name);
        fs::write(&path, text).unwrap();
        path
    };
    let passwd = write("passwd", "tester:x:1000:1000::/tmp:/bin/sh\n");
    let shadow = write("shadow", SHADOW);
    let service = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/pam/gniri");
    fs::copy(service, services.join("gniri")).unwrap();
    write(
        "pam.d/password-auth",
        "auth required pam_unix.so\naccount required pam_unix.so\n",
    );

    let status = Command::new("bwrap")
        .args([
            "--unshare-all",
            "--die-with-parent",
            "--uid",
            "1000",
            "--gid",
            "1000",
        ])
        .args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"])
        .args([
            "--tmpfs",
            "/run",
            "--dir",
            "/run/user/1000",
            "--tmpfs",
            "/tmp",
        ])
        .arg("--ro-bind")
        .arg(passwd)
        .arg("/etc/passwd")
        .arg("--ro-bind")
        .arg(shadow)
        .arg("/etc/shadow")
        .arg("--ro-bind")
        .arg(services)
        .arg("/etc/pam.d")
        .args([
            "--clearenv",
            "--setenv",
            "PATH",
            "/usr/bin",
            "--setenv",
            "HOME",
            "/tmp",
        ])
        .args([
            "--setenv",
            "XDG_RUNTIME_DIR",
            "/run/user/1000",
            "--setenv",
            INSIDE,
            "1",
        ])
        .args(["dbus-run-session", "--"])
        .arg(std::env::current_exe().unwrap())
        .args([
            "--nocapture",
            "--exact",
            "the_right_password_unlocks_the_keyring",
        ])
        .status()
        .unwrap();
    let _ = fs::remove_dir_all(directory);
    assert!(status.success());
}

async fn inside() {
    let mut daemon = Command::new(DAEMON).stdout(Stdio::null()).spawn().unwrap();
    let bus = Connection::session().await.unwrap();
    wait_for_daemon(&bus).await;
    let keyring = keyring(&bus).await;
    let secrets = proxy(&bus, SERVICE_PATH, "org.freedesktop.Secret.Service").await;
    let _: (Vec<OwnedObjectPath>, OwnedObjectPath) =
        secrets.call("Lock", &(vec![&keyring],)).await.unwrap();
    assert!(locked(&bus, &keyring).await);

    let pam = Pam::password(USER);
    assert_eq!(pam.check("open says me", &|_| {}), Outcome::Denied);
    assert!(locked(&bus, &keyring).await, "a wrong password unlocked it");
    assert_eq!(pam.check(PASSWORD, &|_| {}), Outcome::Granted);
    assert!(
        !locked(&bus, &keyring).await,
        "the password did not unlock it"
    );

    daemon.kill().unwrap();
    daemon.wait().unwrap();
    assert_eq!(
        pam.check(PASSWORD, &|_| {}),
        Outcome::Granted,
        "without a keyring"
    );
}

async fn proxy<'a>(bus: &Connection, path: &'a str, interface: &'a str) -> Proxy<'a> {
    Proxy::new(bus, SERVICE, path, interface).await.unwrap()
}

/// Asked for too soon, the bus would start gnome-keyring instead.
async fn wait_for_daemon(bus: &Connection) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let driver = Proxy::new(bus, "org.freedesktop.DBus", "/", "org.freedesktop.DBus")
        .await
        .unwrap();
    while !(Path::new(SOCKET).exists() && driver.call("NameHasOwner", &(SERVICE,)).await.unwrap()) {
        assert!(Instant::now() < deadline, "oo7's daemon did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A new keyring with the user's password.
async fn keyring(bus: &Connection) -> OwnedObjectPath {
    let secrets = proxy(bus, SERVICE_PATH, "org.freedesktop.Secret.Service").await;
    let (_, session): (OwnedVariant, OwnedObjectPath) = secrets
        .call("OpenSession", &("plain", Variant::from("")))
        .await
        .unwrap();
    let internal = "org.gnome.keyring.InternalUnsupportedGuiltRiddenInterface";
    let label = HashMap::from([(
        "org.freedesktop.Secret.Collection.Label",
        Variant::from("test"),
    )]);
    let secret = (
        &session,
        Vec::<u8>::new(),
        PASSWORD.as_bytes(),
        "text/plain",
    );
    proxy(bus, SERVICE_PATH, internal)
        .await
        .call("CreateWithMasterPassword", &(label, secret))
        .await
        .unwrap()
}

async fn locked(bus: &Connection, keyring: &ObjectPath<'_>) -> bool {
    let value: OwnedVariant = proxy(bus, keyring.as_str(), "org.freedesktop.DBus.Properties")
        .await
        .call("Get", &("org.freedesktop.Secret.Collection", "Locked"))
        .await
        .unwrap();
    value.try_into().unwrap()
}
