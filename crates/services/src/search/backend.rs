// SPDX-License-Identifier: GPL-3.0-or-later

//! Asks the installed search providers over the session bus. Port of
//! gnome-shell's `js/ui/remoteSearch.js`.
//!
//! Most providers are started by the bus when first asked, and some take
//! their time.
//!
//! So nothing here waits for one provider before it looks at the next, or
//! at the shell's commands: every question is a task of its own, and the
//! loop sleeps on the commands and all the tasks at once. A new search
//! drops the tasks of the one before it, whose answers nobody wants any
//! more (docs/DECISIONS.md, M2: the loop never sits in one reply).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::task::Poll;
use std::time::Duration;

use async_channel::{Receiver, Sender};
use futures_lite::future::or;

use super::providers::{ProviderSpec, load_providers, provider_dirs};
use super::read::results;
use super::{ALL_RESULTS, Command, Event, MAX_RESULTS, Options, ResultItem, first_results};
use crate::bus;
use crate::desktop_entry::{self, DesktopEntry};
use crate::values::Properties;

const INTERFACE: &str = "org.gnome.Shell.SearchProvider2";
/// How long a provider has to answer a search. GNOME Shell waits as long as
/// GDBus does, 25 seconds; a search nobody has waited ten seconds for is
/// hard to imagine.
pub const PROVIDER_TIMEOUT: Duration = Duration::from_secs(10);

/// Tasks that run side by side, in whatever order they finish.
struct Tasks<T> {
    running: Vec<Pin<Box<dyn Future<Output = T>>>>,
}

impl<T> Tasks<T> {
    fn new() -> Self {
        Self {
            running: Vec::new(),
        }
    }

    fn add(&mut self, task: impl Future<Output = T> + 'static) {
        self.running.push(Box::pin(task));
    }

    /// Drops every task where it stands.
    fn clear(&mut self) {
        self.running.clear();
    }

    /// What the next task to finish made. Waits for ever while there is
    /// none.
    async fn next(&mut self) -> T {
        std::future::poll_fn(|context| {
            for index in 0..self.running.len() {
                if let Poll::Ready(output) = self.running[index].as_mut().poll(context) {
                    drop(self.running.swap_remove(index));
                    return Poll::Ready(output);
                }
            }
            Poll::Pending
        })
        .await
    }
}

/// What a provider said to one search.
#[derive(Clone)]
struct Answer {
    provider: String,
    /// The ids of everything it found.
    found: Vec<String>,
    /// What the first few of those are.
    results: Vec<ResultItem>,
    /// `results` has as many as are wanted of a provider that is expanded.
    all: bool,
}

/// A bus error that only says the provider is not there to be asked.
fn absent(error: &zbus::Error) -> bool {
    use zbus::fdo::Error::{NameHasNoOwner, ServiceUnknown};
    matches!(error, zbus::Error::FDO(error)
        if matches!(**error, ServiceUnknown(_) | NameHasNoOwner(_)))
}

/// Whether `provider` may be called now: always, unless it does not want
/// to be started and is not running.
async fn callable(connection: &zbus::Connection, provider: &ProviderSpec) -> bool {
    provider.auto_start || bus::owner(connection, &provider.bus_name).await.is_some()
}

/// Calls one of `provider`'s methods with a list of strings.
async fn call_with_list(
    connection: &zbus::Connection,
    provider: &ProviderSpec,
    method: &'static str,
    argument: Vec<String>,
) -> zbus::Result<zbus::Message> {
    connection
        .call_method(
            Some(provider.bus_name.as_str()),
            provider.object_path.as_str(),
            Some(INTERFACE),
            method,
            &(argument),
        )
        .await
}

/// What the first `limit` of `found` are.
async fn describe(
    connection: &zbus::Connection,
    provider: &ProviderSpec,
    found: &[String],
    limit: usize,
) -> zbus::Result<Vec<ResultItem>> {
    let shown = first_results(found, limit, |id| id);
    if shown.is_empty() {
        return Ok(Vec::new());
    }
    let metas: Vec<Properties> =
        call_with_list(connection, provider, "GetResultMetas", shown.clone())
            .await?
            .body()
            .deserialize()?;
    results(&shown, &metas).map_err(zbus::Error::Failure)
}

/// Asks one provider: what it found, and what the first `limit` of those
/// are.
async fn ask(
    connection: &zbus::Connection,
    provider: &ProviderSpec,
    terms: &[String],
    limit: usize,
) -> zbus::Result<(Vec<ResultItem>, Vec<String>)> {
    if !callable(connection, provider).await {
        return Ok((Vec::new(), Vec::new()));
    }
    let found: Vec<String> =
        call_with_list(connection, provider, "GetInitialResultSet", terms.to_vec())
            .await?
            .body()
            .deserialize()?;
    let results = describe(connection, provider, &found, limit).await?;
    Ok((results, found))
}

/// What `provider` answered in time. If nothing, says why, unless the
/// provider is only not there.
async fn in_time<T>(
    provider: &ProviderSpec,
    timeout: Duration,
    answer: impl Future<Output = zbus::Result<T>>,
) -> Option<T> {
    let id = &provider.info.id;
    match bus::within(timeout, answer).await {
        Some(Ok(answer)) => return Some(answer),
        Some(Err(error)) if absent(&error) => {}
        Some(Err(error)) => eprintln!("gniri: search: {id}: {error}"),
        None => eprintln!("gniri: search: {id} did not answer in {timeout:?}"),
    }
    None
}

/// A provider's answer to a search; a failure is an answer of nothing.
async fn answer(
    connection: zbus::Connection,
    provider: ProviderSpec,
    terms: Vec<String>,
    all: bool,
    timeout: Duration,
) -> Answer {
    let limit = if all { ALL_RESULTS } else { MAX_RESULTS };
    let asked = ask(&connection, &provider, &terms, limit);
    let (results, found) = in_time(&provider, timeout, asked).await.unwrap_or_default();
    Answer {
        provider: provider.info.id,
        found,
        results,
        all,
    }
}

/// `answer` with as many results as are wanted of a provider that is
/// expanded. A failure keeps those it has.
async fn in_full(
    connection: zbus::Connection,
    provider: ProviderSpec,
    mut answer: Answer,
    timeout: Duration,
) -> Answer {
    answer.all = true;
    if answer.results.len() < first_results(&answer.found, ALL_RESULTS, |id| id).len() {
        let described = describe(&connection, &provider, &answer.found, ALL_RESULTS);
        if let Some(results) = in_time(&provider, timeout, described).await {
            answer.results = results;
        }
    }
    answer
}

/// Calls a method nobody waits for the reply of: opening a result.
async fn tell<B>(
    connection: zbus::Connection,
    provider: ProviderSpec,
    method: &'static str,
    body: B,
) where
    B: serde::Serialize + zbus::DynamicType,
{
    let called = async {
        if !callable(&connection, &provider).await {
            return Ok(());
        }
        connection
            .call_method(
                Some(provider.bus_name.as_str()),
                provider.object_path.as_str(),
                Some(INTERFACE),
                method,
                &body,
            )
            .await
            .map(drop)
    };
    let result: zbus::Result<()> = called.await;
    if let Err(error) = result {
        eprintln!("gniri: search: {}: {method}: {error}", provider.info.id);
    }
}

enum Wake {
    Command(Command),
    /// The shell went away.
    Closed,
    Answer(Answer),
    /// A call nobody waited for is through.
    Told,
}

fn find<'a>(providers: &'a [ProviderSpec], id: &str) -> Option<&'a ProviderSpec> {
    providers.iter().find(|provider| provider.info.id == id)
}

/// Announces the providers `load` finds for `options` and answers the
/// shell's commands with them, until the shell's ends of the channels
/// close. A provider that has not answered a search after `timeout` has
/// found nothing.
pub async fn serve(
    connection: zbus::Connection,
    events: Sender<Event>,
    commands: Receiver<Command>,
    load: impl Fn(&Options) -> Vec<ProviderSpec>,
    options: Options,
    timeout: Duration,
) -> zbus::Result<()> {
    let announce = |providers: &[ProviderSpec]| {
        let infos = providers
            .iter()
            .map(|provider| provider.info.clone())
            .collect();
        events.send(Event::Providers(infos))
    };
    let mut providers = load(&options);
    if announce(&providers).await.is_err() {
        return Ok(());
    }

    // The search that is running: its terms and the tasks asking each
    // provider.
    let mut terms: Vec<String> = Vec::new();
    let mut asking: Tasks<Answer> = Tasks::new();
    let mut telling: Tasks<()> = Tasks::new();
    // What each provider has answered to it.
    let mut answers: HashMap<String, Answer> = HashMap::new();
    // The provider all of whose results are wanted.
    let mut expanded: Option<String> = None;

    loop {
        let wake = or(
            async { commands.recv().await.map_or(Wake::Closed, Wake::Command) },
            or(async { Wake::Answer(asking.next().await) }, async {
                telling.next().await;
                Wake::Told
            }),
        )
        .await;

        // The terms to search for afresh, if this wake asks for that.
        let search = match wake {
            Wake::Closed => return Ok(()),
            Wake::Told => None,
            Wake::Command(Command::Configure(options)) => {
                // The providers that are left are asked again for what is
                // being searched for; until they answer, the state keeps
                // what they found before.
                let now = load(&options);
                if now == providers {
                    continue;
                }
                providers = now;
                if announce(&providers).await.is_err() {
                    return Ok(());
                }
                Some(std::mem::take(&mut terms))
            }
            Wake::Command(Command::Search(new_terms)) => Some(new_terms),
            Wake::Command(Command::Expand(provider)) => {
                expanded = provider;
                let known = expanded.as_ref().and_then(|id| answers.get(id));
                if let Some(answer) = known
                    && let Some(provider) = find(&providers, &answer.provider)
                {
                    asking.add(in_full(
                        connection.clone(),
                        provider.clone(),
                        answer.clone(),
                        timeout,
                    ));
                }
                None
            }
            Wake::Command(Command::Activate {
                provider,
                result,
                terms,
            }) => {
                if let Some(provider) = find(&providers, &provider) {
                    telling.add(tell(
                        connection.clone(),
                        provider.clone(),
                        "ActivateResult",
                        (result, terms, 0u32),
                    ));
                }
                None
            }
            Wake::Command(Command::LaunchSearch { provider, terms }) => {
                if let Some(provider) = find(&providers, &provider) {
                    telling.add(tell(
                        connection.clone(),
                        provider.clone(),
                        "LaunchSearch",
                        (terms, 0u32),
                    ));
                }
                None
            }
            Wake::Answer(answer) => {
                let wanted = expanded.as_ref() == Some(&answer.provider);
                // It was expanded while its answer was on the way.
                if wanted
                    && !answer.all
                    && let Some(provider) = find(&providers, &answer.provider)
                {
                    asking.add(in_full(
                        connection.clone(),
                        provider.clone(),
                        answer.clone(),
                        timeout,
                    ));
                }
                let limit = if wanted { ALL_RESULTS } else { MAX_RESULTS };
                let event = Event::Results {
                    terms: terms.clone(),
                    provider: answer.provider.clone(),
                    results: first_results(&answer.results, limit, |result| &result.id),
                    total: answer.found.len(),
                };
                answers.insert(answer.provider.clone(), answer);
                if events.send(event).await.is_err() {
                    return Ok(());
                }
                None
            }
        };

        let Some(new_terms) = search else {
            continue;
        };
        // Whatever the last search still waits for is of no use.
        asking.clear();
        answers.clear();
        terms = new_terms;
        if terms.is_empty() {
            continue;
        }
        let started = Event::Started {
            terms: terms.clone(),
        };
        if events.send(started).await.is_err() {
            return Ok(());
        }
        for provider in &providers {
            let all = expanded.as_ref() == Some(&provider.info.id);
            asking.add(answer(
                connection.clone(),
                provider.clone(),
                terms.clone(),
                all,
                timeout,
            ));
        }
    }
}

/// Runs until the shell's ends of the channels close.
pub async fn run(
    connection: zbus::Connection,
    events: Sender<Event>,
    commands: Receiver<Command>,
    options: Options,
) -> zbus::Result<()> {
    let load = |options: &Options| {
        load_providers(
            &provider_dirs(),
            DesktopEntry::find,
            &desktop_entry::current_desktops(),
            options,
        )
    };
    serve(
        connection,
        events,
        commands,
        load,
        options,
        PROVIDER_TIMEOUT,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_provider_that_is_not_there_is_no_fault() {
        use zbus::fdo::Error;
        let text = || "org.example.Absent".to_owned();
        assert!(absent(&Error::ServiceUnknown(text()).into()));
        assert!(absent(&Error::NameHasNoOwner(text()).into()));
        assert!(!absent(&Error::UnknownMethod(text()).into()));
    }

    #[test]
    fn tasks_finish_in_their_own_order_and_can_be_dropped() {
        futures_lite::future::block_on(async {
            let (first, wait_first) = async_channel::bounded::<()>(1);
            let (second, wait_second) = async_channel::bounded::<()>(1);
            let mut tasks: Tasks<u8> = Tasks::new();
            tasks.add(async move {
                let _ = wait_first.recv().await;
                1
            });
            tasks.add(async move {
                let _ = wait_second.recv().await;
                2
            });
            second.send(()).await.unwrap();
            assert_eq!(tasks.next().await, 2);
            first.send(()).await.unwrap();
            assert_eq!(tasks.next().await, 1);

            // With none left, or all dropped, `next` waits for ever.
            tasks.add(std::future::pending());
            tasks.clear();
            let waited = or(async { Some(tasks.next().await) }, async { None }).await;
            assert_eq!(waited, None);
        });
    }
}
