// SPDX-License-Identifier: GPL-3.0-or-later

//! Asks the applications that have windows what they export on the
//! session bus, and runs what the shell asks of them.
//!
//! Two halves run side by side, as for the media players: one only drains
//! the bus's signals and the shell's commands into a queue, the other
//! works the queue off and waits for the applications' answers
//! (docs/DECISIONS.md, M2).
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
use crate::bus::{Wakes, merge, within};

const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";
/// What a `GApplication` exports its actions as.
const ACTIONS: &str = "org.gtk.Actions";
/// The desktop entry specification's interface for starting applications.
const APPLICATION: &str = "org.freedesktop.Application";
const SOFTWARE: &str = "org.gnome.Software";
const SOFTWARE_PATH: &str = "/org/gnome/Software";

/// How long a running application has to answer.
pub const PATIENCE: Duration = Duration::from_secs(2);
/// How long one may take that the bus may first have to start: the time
/// the bus itself allows for that.
const STARTING: Duration = Duration::from_secs(25);

/// `DescribeAll`: every action with whether it can be used now, the type
/// of its parameter and its state.
type Described = HashMap<String, (bool, Signature, Vec<OwnedVariant>)>;

enum Work {
    /// A bus name has another owner, or none.
    Owner(String),
    /// The connection with this unique name changed its actions.
    Changed(String),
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
    /// The connection that owns the application's id on the bus, and what
    /// it exports there, if it is a `GApplication` that does.
    async fn describe(&self, app: &str) -> Option<(String, Remote)> {
        let path = object_path(app)?;
        let owner: String = self
            .connection
            .call_method(Some(BUS), BUS_PATH, Some(BUS), "GetNameOwner", &(app))
            .await
            .ok()?
            .body()
            .deserialize()
            .ok()?;
        let call = self.connection.call_method(
            Some(owner.as_str()),
            path.as_str(),
            Some(ACTIONS),
            "DescribeAll",
            &(),
        );
        let described: Described = within(PATIENCE, call)
            .await?
            .ok()?
            .body()
            .deserialize()
            .ok()?;
        Some((
            owner,
            Remote {
                actions: runnable(described),
            },
        ))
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
        let found = self.describe(app).await;
        self.owners.retain(|_, other| other != app);
        match found {
            Some((owner, remote)) => {
                self.owners.insert(owner, app.to_owned());
                self.report(app, Some(remote)).await
            }
            None => self.report(app, None).await,
        }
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
        let call =
            self.connection
                .call_method(Some(bus_name), path, Some(interface), method, &body);
        match within(limit, call).await {
            Some(Ok(_)) => {}
            Some(Err(error)) => {
                eprintln!("gniri: app actions: {bus_name}: {method} {action}: {error}");
            }
            None => eprintln!(
                "gniri: app actions: {bus_name}: {method} {action}: no answer in {limit:?}"
            ),
        }
    }

    /// Does one piece of work. False once the shell has gone.
    async fn work(&mut self, work: Work) -> bool {
        match work {
            Work::Owner(name) => !self.tracked.contains(&name) || self.look(&name).await,
            Work::Changed(owner) => match self.owners.get(&owner).cloned() {
                Some(app) => self.look(&app).await,
                None => true,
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
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(BUS)
        .interface(BUS)
        .member("NameOwnerChanged")
        .build()?;
    let names = zbus::MessageStream::for_match_rule(rule, &connection, None)
        .await?
        .filter_map(|message| {
            let message = message.ok()?;
            let (name, _old, _new): (String, String, String) = message.body().deserialize().ok()?;
            // A connection's own name comes and goes with every program.
            (!name.starts_with(':')).then_some(Work::Owner(name))
        });
    // Any application adding or removing an action.
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(ACTIONS)
        .member("Changed")
        .build()?;
    let changes = zbus::MessageStream::for_match_rule(rule, &connection, None)
        .await?
        .filter_map(|message| {
            let message = message.ok()?;
            let sender = message.header().sender()?.to_string();
            Some(Work::Changed(sender))
        });

    let (queue, queued) = async_channel::unbounded();
    let mut wakes = merge(vec![
        Box::pin(names) as Wakes<Work>,
        Box::pin(changes),
        Box::pin(commands.map(Work::Command)),
    ]);
    let pump = async {
        while let Some(work) = wakes.next().await {
            if queue.try_send(work).is_err() {
                break;
            }
        }
    };
    let mut worker = Worker {
        connection: connection.clone(),
        events,
        tracked: BTreeSet::new(),
        owners: HashMap::new(),
        reported: BTreeMap::new(),
    };
    let work = async {
        while let Ok(work) = queued.recv().await {
            if !worker.work(work).await {
                break; // The shell went away.
            }
        }
    };
    futures_lite::future::or(pump, work).await;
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
