// SPDX-License-Identifier: GPL-3.0-or-later

//! What gniri's own Wayland clients share. Their connections are their own
//! and never GTK's (docs/DECISIONS.md).

use std::fs::File;
use std::sync::atomic::{AtomicU64, Ordering};

use gniri_core::files;
use wayland_client::{Connection, EventQueue};

use crate::thread;

/// A connection to the compositor, or nothing, having said why.
pub fn connect(who: &str) -> Option<Connection> {
    Connection::connect_to_env()
        .inspect_err(|error| eprintln!("gniri: {who}: no Wayland connection: {error}"))
        .ok()
}

/// Hands `client` the compositor's events on a thread called `name`, until
/// the compositor goes away. False if there can be no thread.
pub fn dispatch<C: Send + 'static>(name: &str, mut queue: EventQueue<C>, mut client: C) -> bool {
    thread::spawn(
        name,
        move || {
            while queue.blocking_dispatch(&mut client).is_ok() {}
        },
    )
}

/// A file without a name, to share with the compositor.
pub fn unnamed_file() -> std::io::Result<File> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let path = files::runtime_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join(format!(
            "gniri-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
    let file = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)?;
    std::fs::remove_file(&path)?;
    Ok(file)
}
