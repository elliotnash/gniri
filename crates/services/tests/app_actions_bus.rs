// SPDX-License-Identifier: GPL-3.0-or-later

//! The application actions backend against python-dbusmock objects that
//! stand in for running applications and for GNOME Software.

mod common;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use common::{Follower, MockBus, TIMEOUT};
use gniri_services::Link;
use gniri_services::app_actions::backend;
use gniri_services::app_actions::{self, Command, NEW_WINDOW, Parameter, QUIT, Remote};
use gniri_services::bus::PATIENCE;

const ACTIONS: &str = "org.gtk.Actions";
const APPLICATION: &str = "org.freedesktop.Application";
const MOCK: &str = "org.freedesktop.DBus.Mock";

const EDITOR: &str = "org.example.Editor";
const EDITOR_PATH: &str = "/org/example/Editor";

/// `DescribeAll` of an application with these actions; one whose name
/// starts with "open" takes a string.
fn describe_all(actions: &[&str]) -> String {
    let entries: Vec<String> = actions
        .iter()
        .map(|action| {
            let parameter = if action.starts_with("open") { "s" } else { "" };
            format!(
                "'{action}': dbus.Struct((True, dbus.Signature('{parameter}'), \
                 dbus.Array([], signature='v')), signature='bgav')"
            )
        })
        .collect();
    format!(
        "ret = dbus.Dictionary({{{}}}, signature='s(bgav)')",
        entries.join(", ")
    )
}

fn add_method(bus: &MockBus, name: &str, path: &str, method: (&str, &str, &str, &str), code: &str) {
    let (interface, method, input, output) = method;
    bus.call(
        name,
        path,
        MOCK,
        "AddMethod",
        &(interface, method, input, output, code),
    );
}

/// Puts an application with these actions on the bus under `id`.
fn add_application(bus: &mut MockBus, id: &str, path: &str, describe: &str) {
    bus.object(id, path, ACTIONS);
    add_method(
        bus,
        id,
        path,
        (ACTIONS, "DescribeAll", "", "a{s(bgav)}"),
        describe,
    );
    add_method(bus, id, path, (ACTIONS, "Activate", "sava{sv}", ""), "");
    add_method(
        bus,
        id,
        path,
        (APPLICATION, "ActivateAction", "sava{sv}", ""),
        "",
    );
}

/// Gives an application other actions, which it announces.
fn change_actions(bus: &MockBus, id: &str, path: &str, actions: &[&str]) {
    add_method(
        bus,
        id,
        path,
        (ACTIONS, "DescribeAll", "", "a{s(bgav)}"),
        &describe_all(actions),
    );
    let nothing: Vec<zbus::Variant<'_>> = vec![
        zbus::Variant::from(Vec::<String>::new()),
        zbus::Variant::from(HashMap::<String, bool>::new()),
        zbus::Variant::from(HashMap::<String, zbus::Variant<'_>>::new()),
        zbus::Variant::from(HashMap::<
            String,
            (bool, zbus::Signature, Vec<zbus::Variant<'_>>),
        >::new()),
    ];
    bus.call(
        id,
        path,
        MOCK,
        "EmitSignal",
        &(ACTIONS, "Changed", "asa{sb}a{sv}a{s(bgav)}", nothing),
    );
}

fn serve(bus: &MockBus) -> Follower<app_actions::State> {
    let link: Link<app_actions::State> = bus.run(backend::run);
    Follower::new(link)
}

fn track(follower: &Follower<app_actions::State>, apps: &[&str]) {
    follower.send(Command::Track(
        apps.iter().map(|&app| app.to_owned()).collect(),
    ));
}

/// Waits until the mock at `path` of `name` has been called `method`, and
/// returns the first call's arguments.
fn wait_for_call(bus: &MockBus, name: &str, path: &str, method: &str) -> Vec<zbus::OwnedVariant> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let calls: Vec<(u64, Vec<zbus::OwnedVariant>)> = bus
            .call(name, path, MOCK, "GetMethodCalls", &(method))
            .body()
            .deserialize()
            .expect("the calls so far");
        if let Some((_, arguments)) = calls.into_iter().next() {
            return arguments;
        }
        assert!(
            Instant::now() < deadline,
            "{name} was never called {method}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn text(value: &zbus::OwnedVariant) -> String {
    let text: &str = value.downcast_ref().expect("a string");
    text.to_owned()
}

fn actions(state: &app_actions::State, app: &str) -> Option<Vec<String>> {
    state.remote.get(app).map(|remote| remote.actions.clone())
}

#[test]
fn an_application_on_the_bus_is_asked_for_its_actions() {
    let Some(mut bus) = MockBus::start() else {
        return;
    };
    add_application(
        &mut bus,
        EDITOR,
        EDITOR_PATH,
        &describe_all(&["quit", "open-file", "new-window"]),
    );
    let mut follower = serve(&bus);
    // One that is on the bus, one that is not, and one whose windows have
    // an application id that is no bus name at all.
    track(&follower, &[EDITOR, "org.example.Absent", "firefox"]);
    follower.wait("the editor's actions", |state| {
        state.remote.contains_key(EDITOR)
    });
    // Without the one that wants a parameter, in name order.
    assert_eq!(
        follower.state.remote[EDITOR],
        Remote {
            actions: vec![NEW_WINDOW.to_owned(), QUIT.to_owned()],
        }
    );
    assert_eq!(follower.state.remote.len(), 1);

    // Its last window closed: nothing is kept of it.
    track(&follower, &["firefox"]);
    follower.wait("the editor to be forgotten", |state| {
        state.remote.is_empty()
    });
}

#[test]
fn an_application_that_changes_its_actions_or_leaves_is_followed() {
    let Some(mut bus) = MockBus::start() else {
        return;
    };
    add_application(&mut bus, EDITOR, EDITOR_PATH, &describe_all(&["quit"]));
    let mut follower = serve(&bus);
    track(&follower, &[EDITOR]);
    follower.wait("the editor's first actions", |state| {
        actions(state, EDITOR) == Some(vec![QUIT.to_owned()])
    });

    // It adds an action, and says so.
    change_actions(&bus, EDITOR, EDITOR_PATH, &["quit", "new-window"]);
    follower.wait("the editor's new action", |state| {
        actions(state, EDITOR) == Some(vec![NEW_WINDOW.to_owned(), QUIT.to_owned()])
    });

    // It leaves the bus while its window is still closing.
    bus.stop_templates();
    follower.wait("the editor to have left", |state| state.remote.is_empty());
}

#[test]
fn what_the_menu_asks_reaches_the_application() {
    let Some(mut bus) = MockBus::start() else {
        return;
    };
    add_application(&mut bus, EDITOR, EDITOR_PATH, &describe_all(&["quit"]));
    bus.object("org.gnome.Software", "/org/gnome/Software", ACTIONS);
    add_method(
        &bus,
        "org.gnome.Software",
        "/org/gnome/Software",
        (ACTIONS, "Activate", "sava{sv}", ""),
        "",
    );
    let follower = serve(&bus);

    follower.send(Command::Activate {
        app: EDITOR.to_owned(),
        action: "present-surface".to_owned(),
        parameter: Some(Parameter::U64(7)),
        token: Some("a-token".to_owned()),
    });
    let arguments = wait_for_call(&bus, EDITOR, EDITOR_PATH, "Activate");
    assert_eq!(text(&arguments[0]), "present-surface");
    let parameter = arguments[1].to_string();
    assert!(parameter.contains("uint64 7"), "{parameter}");
    let platform_data = arguments[2].to_string();
    assert!(
        platform_data.contains("\"activation-token\": <\"a-token\">"),
        "{platform_data}"
    );

    follower.send(Command::ActivateDesktopAction {
        app: EDITOR.to_owned(),
        action: "new-document".to_owned(),
    });
    let arguments = wait_for_call(&bus, EDITOR, EDITOR_PATH, "ActivateAction");
    assert_eq!(text(&arguments[0]), "new-document");

    follower.send(Command::ShowDetails {
        app: EDITOR.to_owned(),
    });
    let arguments = wait_for_call(
        &bus,
        "org.gnome.Software",
        "/org/gnome/Software",
        "Activate",
    );
    assert_eq!(text(&arguments[0]), "details");
    // The desktop file's name, and no search.
    let parameter = arguments[1].to_string();
    assert!(
        parameter.contains("org.example.Editor.desktop"),
        "{parameter}"
    );
}

#[test]
fn an_application_that_does_not_answer_is_given_up_on() {
    let Some(mut bus) = MockBus::start() else {
        return;
    };
    let slow = format!(
        "import time\ntime.sleep({})\n{}",
        PATIENCE.as_secs() + 2,
        describe_all(&["quit"])
    );
    const STUCK: &str = "org.example.Stuck";
    const STUCK_PATH: &str = "/org/example/Stuck";
    add_application(&mut bus, STUCK, STUCK_PATH, &slow);
    add_application(&mut bus, EDITOR, EDITOR_PATH, &describe_all(&["quit"]));
    let mut follower = serve(&bus);
    let asked = Instant::now();
    track(&follower, &[STUCK]);
    track(&follower, &[STUCK, EDITOR]);
    follower.wait("the editor, after the one that is stuck", |state| {
        state.remote.contains_key(EDITOR)
    });
    assert!(asked.elapsed() >= PATIENCE, "it was waited for");
    assert!(asked.elapsed() < PATIENCE + Duration::from_secs(2));
    assert!(!follower.state.remote.contains_key(STUCK));

    // Until it has something to say.
    change_actions(&bus, STUCK, STUCK_PATH, &["quit"]);
    follower.wait("the one that was stuck", |state| {
        actions(state, STUCK) == Some(vec![QUIT.to_owned()])
    });
}
