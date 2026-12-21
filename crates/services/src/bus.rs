// SPDX-License-Identifier: GPL-3.0-or-later

//! D-Bus: one connection and one thread a bus, shared by its backends, each
//! an `async fn run(connection, events, commands)` that must never block.
//! Tests put stand-ins on the buses `DBUS_SYSTEM_BUS_ADDRESS` and
//! `DBUS_SESSION_BUS_ADDRESS` name.

use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use futures_lite::future::or;
use futures_lite::stream::{self, StreamExt};
use futures_lite::{FutureExt, Stream};
use zbus::fdo;
use zruntime::SharedRuntime;

use crate::model::{Link, Model};
use crate::thread;
use crate::values::Properties;

/// An object: its bus name, its path and one of its interfaces.
pub type Object<'a> = (&'a str, &'a str, &'a str);

const BUS: Object<'_> = (
    "org.freedesktop.DBus",
    "/org/freedesktop/DBus",
    "org.freedesktop.DBus",
);
pub const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// How long a program that runs has to answer.
pub const PATIENCE: Duration = Duration::from_secs(2);
/// How long one may take that the bus may first have to start: the time the
/// bus itself allows for that.
pub const STARTING: Duration = Duration::from_secs(25);

type Task = Box<dyn FnOnce(zbus::Connection) -> Pin<Box<dyn Future<Output = ()>>> + Send>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    System,
    Session,
}

pub struct Bus {
    kind: Kind,
    tasks: Vec<Task>,
}

impl Bus {
    pub fn system() -> Self {
        Self {
            kind: Kind::System,
            tasks: Vec::new(),
        }
    }

    pub fn session() -> Self {
        Self {
            kind: Kind::Session,
            tasks: Vec::new(),
        }
    }

    /// Adds a backend. `name` prefixes what it prints when it gives up.
    pub fn add<M, F, Fut>(&mut self, name: &'static str, run: F) -> Link<M>
    where
        M: Model,
        F: FnOnce(zbus::Connection, Sender<M::Event>, Receiver<M::Command>) -> Fut + Send + 'static,
        Fut: Future<Output = zbus::Result<()>> + 'static,
    {
        let (link, events, commands) = Link::new();
        self.tasks.push(Box::new(move |connection| {
            Box::pin(contain(name, async move {
                run(connection, events, commands).await
            }))
        }));
        link
    }

    /// Connects and runs every added backend on a new thread.
    pub fn start(self) {
        if self.tasks.is_empty() {
            return;
        }
        let (name, thread_name) = match self.kind {
            Kind::System => ("system", "system-bus"),
            Kind::Session => ("session", "session-bus"),
        };
        thread::spawn(thread_name, move || {
            futures_lite::future::block_on(async move {
                let connection = match self.kind {
                    Kind::System => zbus::Connection::system().await,
                    Kind::Session => zbus::Connection::session().await,
                };
                let connection = match connection {
                    Ok(connection) => connection,
                    Err(error) => {
                        eprintln!("gniri: cannot reach the {name} bus: {error}");
                        return;
                    }
                };
                let mut all: Pin<Box<dyn Future<Output = ()>>> = Box::pin(async {});
                for task in self.tasks {
                    let next = task(connection.clone());
                    all = Box::pin(async move {
                        futures_lite::future::zip(all, next).await;
                    });
                }
                all.await;
            });
        });
    }
}

/// Runs one backend to its end and says why it ended, if not because the
/// shell went away.
///
/// A panic ends only this backend. Unwinding out of it would take the bus
/// thread down, and every other backend on it with nothing said: the shell
/// would go on showing their last state and sending them commands.
async fn contain(name: &str, backend: impl Future<Output = zbus::Result<()>>) {
    match AssertUnwindSafe(backend).catch_unwind().await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => eprintln!("gniri: {name}: {error}"),
        // The panic hook has printed the message and where it happened.
        Err(_) => eprintln!("gniri: {name}: stopped after it panicked"),
    }
}

/// Waits until `at`, or for ever without one.
pub async fn until(at: Option<Instant>) {
    let Some(at) = at else {
        return std::future::pending().await;
    };
    // The clock is that of the runtime zbus reads the connections with.
    match SharedRuntime::current() {
        Ok(clock) => clock.sleep_until(at).await,
        // Waiting for ever would undo every time limit.
        Err(_) => sleep_on_thread(at).await,
    }
}

/// Waits until `at` on a thread of its own, or not at all if there can be
/// none.
async fn sleep_on_thread(at: Instant) {
    let (rang, ringing) = async_channel::bounded(1);
    thread::spawn("timer", move || {
        std::thread::sleep(at.saturating_duration_since(Instant::now()));
        let _ = rang.send_blocking(());
    });
    let _ = ringing.recv().await;
}

/// Waits for `future`, but no longer than `limit`: `None` once that has
/// passed.
pub async fn within<T>(limit: Duration, future: impl Future<Output = T>) -> Option<T> {
    let late = async {
        until(Some(Instant::now() + limit)).await;
        None
    };
    or(async { Some(future.await) }, late).await
}

/// Waits for `answer`, but no longer than `limit`.
pub async fn limited<T>(
    limit: Duration,
    answer: impl Future<Output = zbus::Result<T>>,
) -> zbus::Result<T> {
    within(limit, answer)
        .await
        .unwrap_or_else(|| Err(fdo::Error::TimedOut(format!("no answer in {limit:?}")).into()))
}

/// Calls a method and waits for the answer, but no longer than `limit`.
pub async fn call<B>(
    connection: &zbus::Connection,
    (name, path, interface): Object<'_>,
    method: &str,
    body: &B,
    limit: Duration,
) -> zbus::Result<zbus::Message>
where
    B: serde::Serialize + zbus::DynamicType,
{
    let answer = connection.call_method(Some(name), path, Some(interface), method, body);
    limited(limit, answer).await
}

/// Whether an error of [`call`] only says that its time was up.
pub fn timed_out(error: &zbus::Error) -> bool {
    matches!(error, zbus::Error::FDO(error) if matches!(**error, fdo::Error::TimedOut(_)))
}

pub async fn properties(
    connection: &zbus::Connection,
    (name, path, interface): Object<'_>,
) -> zbus::Result<Properties> {
    let object = (name, path, PROPERTIES);
    call(connection, object, "GetAll", &(interface), PATIENCE)
        .await?
        .body()
        .deserialize()
}

/// The connection that owns `name`, if any. Asking starts nobody.
pub async fn owner(connection: &zbus::Connection, name: &str) -> Option<String> {
    let reply = call(connection, BUS, "GetNameOwner", &(name), PATIENCE).await;
    reply.ok()?.body().deserialize().ok()
}

/// Has the bus start what owns `name`, unless it runs.
pub async fn start(connection: &zbus::Connection, name: &str) -> zbus::Result<()> {
    let body = (name, 0u32);
    call(connection, BUS, "StartServiceByName", &body, STARTING).await?;
    Ok(())
}

/// The process behind a bus name.
pub async fn process_id(connection: &zbus::Connection, name: &str) -> Option<u32> {
    let method = "GetConnectionUnixProcessID";
    let reply = call(connection, BUS, method, &(name), PATIENCE).await;
    reply.ok()?.body().deserialize().ok()
}

pub async fn names(connection: &zbus::Connection) -> zbus::Result<Vec<String>> {
    call(connection, BUS, "ListNames", &(), PATIENCE)
        .await?
        .body()
        .deserialize()
}

pub fn signals() -> zbus::match_rule::Builder<'static> {
    zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal)
}

/// What comes in that matches `rule`.
pub async fn receive(
    connection: &zbus::Connection,
    rule: zbus::match_rule::Builder<'static>,
) -> zbus::Result<impl Stream<Item = zbus::Message> + use<>> {
    let stream = zbus::MessageStream::for_match_rule(rule.build()?, connection, None).await?;
    Ok(stream.filter_map(Result::ok))
}

/// Each bus name that changes hands, with its new owner, if any. Every
/// connection's own name (`:1.42`) is among them.
pub async fn owner_changes(
    connection: &zbus::Connection,
) -> zbus::Result<impl Stream<Item = (String, Option<String>)> + use<>> {
    changes_of(connection, signals()).await
}

async fn changes_of(
    connection: &zbus::Connection,
    rule: zbus::match_rule::Builder<'static>,
) -> zbus::Result<impl Stream<Item = (String, Option<String>)> + use<>> {
    let rule = rule
        .sender(BUS.0)
        .interface(BUS.2)
        .member("NameOwnerChanged");
    Ok(receive(connection, rule).await?.filter_map(|message| {
        let (name, _old, new): (String, String, String) = message.body().deserialize().ok()?;
        Some((name, Some(new).filter(|new| !new.is_empty())))
    }))
}

/// Who owns `name`, if anyone: now, and whenever that changes.
pub async fn follow_owner(
    connection: &zbus::Connection,
    name: &'static str,
) -> zbus::Result<impl Stream<Item = Option<String>> + use<>> {
    let changes = changes_of(connection, signals().arg(0, name)).await?;
    let now = owner(connection, name).await;
    // The answer may know of a change that is still to be read.
    let mut last = None;
    Ok(stream::once(now)
        .chain(changes.map(|(_, owner)| owner))
        .filter(move |owner| last.replace(owner.clone()).as_ref() != Some(owner)))
}

/// Whether `message` is from the connection `owner`. A match rule may name a
/// service, but zbus hands a connection's signals to every stream whose rule
/// fits all but the sender, so a signal can be somebody else's.
pub fn is_from(message: &zbus::Message, owner: Option<&str>) -> bool {
    let header = message.header();
    let sender = header.sender().map(|sender| sender.as_str());
    sender.is_some() && sender == owner
}

/// Runs `work` with a queue of what `streams` yield, until either ends.
///
/// zbus stops reading a connection, for every backend on it, while one of
/// its signal streams is full. So work that waits for answers must not be
/// what empties the streams (docs/DECISIONS.md, M2).
pub async fn queued<T>(streams: Vec<Wakes<T>>, work: impl AsyncFnOnce(Receiver<T>)) {
    let (queue, queued) = async_channel::unbounded();
    let mut wakes = merge(streams);
    let pump = async {
        while let Some(wake) = wakes.next().await {
            if queue.try_send(wake).is_err() {
                break;
            }
        }
    };
    or(pump, work(queued)).await;
}

/// Waits for something in `queue`, and takes what else is there but for what
/// `repeats` something before it. `None` once the queue has closed.
pub async fn batch<T>(queue: &Receiver<T>, repeats: impl Fn(&T, &T) -> bool) -> Option<Vec<T>> {
    let mut batch = vec![queue.recv().await.ok()?];
    while let Ok(next) = queue.try_recv() {
        if !batch.iter().any(|earlier| repeats(earlier, &next)) {
            batch.push(next);
        }
    }
    Some(batch)
}

/// A boxed stream, for [`merge`].
pub type Wakes<T> = Pin<Box<dyn Stream<Item = T>>>;

/// Boxes `stream`, turning each item into `wake`.
pub fn wake<T: Clone + 'static>(stream: impl Stream + 'static, wake: T) -> Wakes<T> {
    Box::pin(stream.map(move |_| wake.clone()))
}

/// One stream that yields whatever any of `streams` yields, until all of
/// them have ended.
pub fn merge<T>(streams: Vec<Wakes<T>>) -> Merge<T> {
    Merge { streams }
}

pub struct Merge<T> {
    streams: Vec<Wakes<T>>,
}

impl<T> Stream for Merge<T> {
    type Item = T;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<T>> {
        let mut index = 0;
        while index < self.streams.len() {
            match self.streams[index].as_mut().poll_next(context) {
                Poll::Ready(Some(item)) => {
                    // Start with the next stream next time, so a busy one
                    // cannot starve the rest.
                    self.streams.rotate_left(index + 1);
                    return Poll::Ready(Some(item));
                }
                Poll::Ready(None) => drop(self.streams.remove(index)),
                Poll::Pending => index += 1,
            }
        }
        if self.streams.is_empty() {
            Poll::Ready(None)
        } else {
            Poll::Pending
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_yields_from_every_stream_and_ends_with_the_last() {
        let merged = merge(vec![
            Box::pin(stream::iter([1, 2])) as Wakes<i32>,
            Box::pin(stream::empty()),
            Box::pin(stream::iter([10, 20, 30])),
        ]);
        let mut items: Vec<i32> = futures_lite::future::block_on(merged.collect());
        items.sort_unstable();
        assert_eq!(items, [1, 2, 10, 20, 30]);
    }

    #[test]
    fn a_wait_ends_when_its_time_is_up() {
        let never = futures_lite::future::pending::<()>();
        let waited = futures_lite::future::block_on(within(Duration::from_millis(20), never));
        assert_eq!(waited, None);
        let at_once = futures_lite::future::block_on(within(Duration::from_secs(60), async { 7 }));
        assert_eq!(at_once, Some(7));
    }

    #[test]
    fn a_wait_without_the_runtime_ends_at_its_time_too() {
        let at = Instant::now() + Duration::from_millis(50);
        futures_lite::future::block_on(sleep_on_thread(at));
        assert!(Instant::now() >= at);
    }

    #[test]
    fn a_batch_leaves_repeats_out() {
        futures_lite::future::block_on(async {
            let (queue, queued) = async_channel::unbounded();
            for number in [1, 2, 1, 3, 2] {
                queue.send(number).await.unwrap();
            }
            assert_eq!(batch(&queued, i32::eq).await, Some(vec![1, 2, 3]));
            drop(queue);
            assert_eq!(batch(&queued, i32::eq).await, None);
        });
    }

    #[test]
    fn a_backend_that_panics_stops_alone() {
        let (sender, receiver) = async_channel::unbounded();
        let received = std::cell::Cell::new(None);
        let panics = contain("panics", async {
            futures_lite::future::yield_now().await;
            panic!("a backend's bug");
        });
        // Still waiting for its command when the other one panics. (A
        // failed assertion in here would be contained too: check outside.)
        let goes_on = contain("goes on", async {
            received.set(receiver.recv().await.ok());
            Ok(())
        });
        let sends = async move {
            for _ in 0..3 {
                futures_lite::future::yield_now().await;
            }
            sender.send("after").await.unwrap();
        };
        futures_lite::future::block_on(futures_lite::future::zip(
            futures_lite::future::zip(panics, goes_on),
            sends,
        ));
        assert_eq!(received.get(), Some("after"));
    }
}
