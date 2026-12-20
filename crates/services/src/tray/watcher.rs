// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::{Arc, Mutex};

use async_channel::Sender;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;

use super::backend::Work;

/// The object applications register their items with. It only passes on
/// what they say; the worker keeps what it lists.
pub(super) struct Watcher {
    pub(super) work: Sender<Work>,
    pub(super) registered: Arc<Mutex<Vec<String>>>,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    async fn register_status_notifier_item(
        &self,
        #[zbus(header)] header: Header<'_>,
        service: String,
    ) {
        let sender = header.sender().map(ToString::to_string);
        let _ = self.work.send(Work::Register { service, sender }).await;
    }

    /// gniri is the host; another may show the same items, and is told
    /// of them by the signals.
    async fn register_status_notifier_host(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        _service: String,
    ) {
        let _ = Self::status_notifier_host_registered(&emitter).await;
    }

    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.registered
            .lock()
            .map(|registered| registered.clone())
            .unwrap_or_default()
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }

    #[zbus(signal)]
    pub(super) async fn status_notifier_item_registered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub(super) async fn status_notifier_item_unregistered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_registered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}
