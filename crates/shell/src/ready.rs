// SPDX-License-Identifier: GPL-3.0-or-later

//! Knows when the shell has drawn itself, for the test harness.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use async_channel::Receiver;
use gniri_core::files;
use gtk::glib;
use gtk::prelude::*;

use crate::ipc;

/// Writes the file `$GNIRI_READY_FILE` names, if any, once each of `windows`
/// has painted.
pub fn announce(windows: Vec<gtk::ApplicationWindow>) {
    let Some(path) = std::env::var_os("GNIRI_READY_FILE") else {
        return;
    };
    let paints: Vec<_> = windows.iter().filter_map(next_paint).collect();
    glib::spawn_future_local(async move {
        for paint in paints {
            let _ = paint.recv().await;
        }
        write(Path::new(&path));
    });
}

/// What the harness needs to talk to the nested compositor.
fn write(path: &Path) {
    let var = |name: &str| std::env::var(name).unwrap_or_default();
    let contents = format!(
        "pid={}\nniri_socket={}\nwayland_display={}\ngniri_socket={}\n",
        std::process::id(),
        var("NIRI_SOCKET"),
        var("WAYLAND_DISPLAY"),
        ipc::socket_path(ipc::Role::Shell)
            .map(|path| path.display().to_string())
            .unwrap_or_default(),
    );
    if let Err(error) = files::replace(path, contents) {
        eprintln!("gniri: cannot write ready file {}: {error}", path.display());
    }
}

/// Waits until what was asked for before now is on screen.
pub async fn sync(app: adw::Application) -> ipc::Reply {
    // Twice, for a surface that was only mapped during the first wait.
    for _ in 0..2 {
        // State changes reach the widgets from idle callbacks.
        glib::timeout_future_with_priority(glib::Priority::LOW, Duration::ZERO).await;
        let windows = app.windows();
        let mapped = windows.iter().filter(|window| window.is_mapped());
        let paints: Vec<_> = mapped
            .filter_map(|window| {
                let paint = next_paint(window);
                window.queue_draw();
                paint
            })
            .collect();
        for paint in paints {
            // A surface the compositor does not show gets no frames.
            let _ = glib::future_with_timeout(Duration::from_millis(500), paint.recv()).await;
        }
    }
    Ok(serde_json::Value::Null)
}

/// Hears from `window` once it has painted next. `None` if it is not
/// realized.
fn next_paint(window: &impl IsA<gtk::Widget>) -> Option<Receiver<()>> {
    let clock = window.as_ref().frame_clock()?;
    let (painted, paint) = async_channel::bounded(1);
    let handler = Rc::new(Cell::new(None));
    let id = clock.connect_after_paint({
        let handler = Rc::clone(&handler);
        move |clock| {
            if let Some(id) = handler.take() {
                clock.disconnect(id);
                let _ = painted.try_send(());
            }
        }
    });
    handler.set(Some(id));
    Some(paint)
}
