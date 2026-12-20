// SPDX-License-Identifier: GPL-3.0-or-later

//! Asks the applications that have windows what they export on the
//! session bus, and runs what the shell asks of them.
//!
//! An application that does not answer is given up on after a while
//! ([`PATIENCE`]): one that hangs must not keep the others' menus from
//! working.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration;

use async_channel::{Receiver, Sender};
use futures_lite::StreamExt;
use zbus::{OwnedVariant, Signature, Variant};

use super::{Command, Event, Parameter, Remote, object_path};
use crate::bus::{self, PATIENCE, STARTING, Wakes};

/// What a `GApplication` exports its actions as.
const ACTIONS: &str = "org.gtk.Actions";
/// The desktop entry specification's interface for starting applications.
const APPLICATION: &str = "org.freedesktop.Application";
const SOFTWARE: &str = "org.gnome.Software";
const SOFTWARE_PATH: &str = "/org/gnome/Software";

/// `DescribeAll`: every action with whether it can be used now, the type
/// of its parameter and its state.
type Described = HashMap<String, (bool, Signature, Vec<OwnedVariant>)>;

enum Work {
    /// A bus name has another owner, or none.
    Owner(String),
    /// The actions a connection exports at `path` changed.
    Changed {
        owner: String,
        path: String,
    },
    Command(Command),
}

/// The actions of `described` that the shell can run: those without a
/// parameter (`g_action_group_get_action_parameter_type() == NULL` in
/// `shell-app.c`), in name order.
fn runnable(described: Described) -> Vec<String> {
    let mut actions: Vec<String> = described
        .into_iter()
        .filter(|(_, (_, parameter, _))| matches!(parameter, Signature::Unit))
        .map(|(name, _)| name)
        .collect();
    actions.sort_unstable();
    actions
}

struct Worker {
    connection: zbus::Connection,
    events: Sender<Event>,
    /// The application ids that have windows.
    tracked: BTreeSet<String>,
    /// The application id each known unique bus name owns.
    owners: HashMap<String, String>,
    /// What the shell was last told of each application.
    reported: BTreeMap<String, Remote>,
}

impl Worker {
    /// What the application `app` exports through the connection `owner`, if
    /// it is a `GApplication`.
    async fn describe(&self, app: &str, owner: &str) -> Option<Remote> {
        let path = object_path(app)?;
        let object = (owner, path.as_str(), ACTIONS);
        let described = bus::call(&self.connection, object, "DescribeAll", &(), PATIENCE);
        let described: Described = described.await.ok()?.body().deserialize().ok()?;
        Some(Remote {
            actions: runnable(described),
        })
    }

    /// Tells the shell what `app` exports, if that is news. False once
    /// the shell has gone.
    async fn report(&mut self, app: &str, remote: Option<Remote>) -> bool {
        if self.reported.get(app) == remote.as_ref() {
            return true;
        }
        match &remote {
            Some(remote) => self.reported.insert(app.to_owned(), remote.clone()),
            None => self.reported.remove(app),
        };
        let event = Event::Remote {
            app: app.to_owned(),
            remote,
        };
        self.events.send(event).await.is_ok()
    }

    async fn look(&mut self, app: &str) -> bool {
        self.owners.retain(|_, other| other != app);
        let mut remote = None;
        if let Some(owner) = bus::owner(&self.connection, app).await {
            remote = self.describe(app, &owner).await;
            self.owners.insert(owner, app.to_owned());
        }
        self.report(app, remote).await
    }

    /// Calls `method` of `interface` with an action's name, its parameter
    /// and an activation token, and says so if that fails.
    async fn activate(
        &self,
        (bus_name, path, interface, method): (&str, &str, &str, &str),
        action: &str,
        parameter: Vec<Variant<'_>>,
        token: Option<&str>,
        limit: Duration,
    ) {
        let mut platform_data: HashMap<&str, Variant<'_>> = HashMap::new();
        if let Some(token) = token {
            platform_data.insert("activation-token", Variant::from(token));
        }
        let body = (action, parameter, platform_data);
        let object = (bus_name, path, interface);
        if let Err(error) = bus::call(&self.connection, object, method, &body, limit).await {
            eprintln!("gniri: app actions: {bus_name}: {method} {action}: {error}");
        }
    }

    /// Does one piece of work. False once the shell has gone.
    async fn work(&mut self, work: Work) -> bool {
        match work {
            Work::Owner(name) => !self.tracked.contains(&name) || self.look(&name).await,
            Work::Changed { owner, path } => match self.owners.get(&owner).cloned() {
                // Its windows have actions of their own, at other paths.
                Some(app) if object_path(&app) == Some(path) => self.look(&app).await,
                _ => true,
            },
            Work::Command(Command::Track(apps)) => {
                let wanted: BTreeSet<String> = apps.into_iter().collect();
                let gone: Vec<String> = self.tracked.difference(&wanted).cloned().collect();
                let new: Vec<String> = wanted.difference(&self.tracked).cloned().collect();
                self.tracked = wanted;
                for app in gone {
                    self.owners.retain(|_, other| *other != app);
                    if !self.report(&app, None).await {
                        return false;
                    }
                }
                for app in new {
                    if !self.look(&app).await {
                        return false;
                    }
                }
                true
            }
            Work::Command(Command::Activate {
                app,
                action,
                parameter,
                token,
            }) => {
                if let Some(path) = object_path(&app) {
                    let parameter = match parameter {
                        Some(Parameter::U64(value)) => vec![Variant::from(value)],
                        None => Vec::new(),
                    };
                    self.activate(
                        (&app, &path, ACTIONS, "Activate"),
                        &action,
                        parameter,
                        token.as_deref(),
                        PATIENCE,
                    )
                    .await;
                }
                true
            }
            Work::Command(Command::ActivateDesktopAction { app, action }) => {
                if let Some(path) = object_path(&app) {
                    self.activate(
                        (&app, &path, APPLICATION, "ActivateAction"),
                        &action,
                        Vec::new(),
                        None,
                        STARTING,
                    )
                    .await;
                }
                true
            }
            Work::Command(Command::ShowDetails { app }) => {
                // appMenu.js: the desktop file's name, and no search.
                let details = zbus::Structure::from((format!("{app}.desktop"), ""));
                self.activate(
                    (SOFTWARE, SOFTWARE_PATH, ACTIONS, "Activate"),
                    "details",
                    vec![Variant::from(details)],
                    None,
                    STARTING,
                )
                .await;
                true
            }
        }
    }
}

pub async fn run(
    connection: zbus::Connection,
    events: Sender<Event>,
    commands: Receiver<Command>,
) -> zbus::Result<()> {
    // An application coming to the bus after its window, or leaving it.
    // (A connection's own name comes and goes with every program.)
    let names = bus::owner_changes(&connection)
        .await?
        .filter(|(name, _)| !name.starts_with(':'));
    // Any application adding or removing an action.
    let rule = bus::signals().interface(ACTIONS).member("Changed");
    let changes = bus::receive(&connection, rule)
        .await?
        .filter_map(|message| {
            let header = message.header();
            Some(Work::Changed {
                owner: header.sender()?.to_string(),
                path: header.path()?.to_string(),
            })
        });
    let streams: Vec<Wakes<Work>> = vec![
        Box::pin(names.map(|(name, _)| Work::Owner(name))),
        Box::pin(changes),
        Box::pin(commands.map(Work::Command)),
    ];
    let mut worker = Worker {
        connection,
        events,
        tracked: BTreeSet::new(),
        owners: HashMap::new(),
        reported: BTreeMap::new(),
    };
    bus::queued(streams, async |queue| {
        while let Ok(work) = queue.recv().await {
            if !worker.work(work).await {
                break; // The shell went away.
            }
        }
    })
    .await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_actions_without_a_parameter_can_be_run() {
        let described: Described = HashMap::from([
            ("quit".to_owned(), (true, Signature::Unit, Vec::new())),
            ("open-path".to_owned(), (true, Signature::Str, Vec::new())),
            // One that cannot be used right now is still the application's.
            (
                "new-window".to_owned(),
                (false, Signature::Unit, Vec::new()),
            ),
        ]);
        assert_eq!(runnable(described), ["new-window", "quit"]);
    }
}
