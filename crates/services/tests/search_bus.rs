// SPDX-License-Identifier: GPL-3.0-or-later

//! The search backend against python-dbusmock objects that stand in for
//! search providers, with their key files and desktop entries in a
//! directory of the test's own.

mod common;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use common::{Follower, MockBus, TIMEOUT};
use gniri_services::desktop_entry::DesktopEntry;
use gniri_services::search::backend::{self, PROVIDER_TIMEOUT};
use gniri_services::search::providers::{ProviderSpec, load_providers};
use gniri_services::search::{self, Command, Event, Image, Options};
use gniri_services::{Link, Model};

const INTERFACE: &str = "org.gnome.Shell.SearchProvider2";
const MOCK: &str = "org.freedesktop.DBus.Mock";

/// Seven results named after the first term; a first term of "slow" takes
/// its time, as a provider that is only just starting does.
const INITIAL_RESULTS: &str = "\
import time
if args[0][0] == 'slow':
    time.sleep(1.5)
ret = ['%s-%d' % (args[0][0], number) for number in range(7)]
";

/// What a well-behaved provider says of each result, the icon as GIO
/// serialises a themed one: `('themed', <['name', ...]>)`. The names carry
/// their variant themselves, since dbus-python works a structure's type
/// out from what is in it.
const RESULT_METAS: &str = "\
ret = [{
    'id': name,
    'name': 'Result ' + name,
    'description': 'About ' + name,
    'clipboardText': 'Copied ' + name,
    'icon': dbus.Struct((
        'themed',
        dbus.Array(['folder-symbolic', 'folder'], signature='s', variant_level=1),
    )),
} for name in args[0]]
";

/// A directory of the test's own with the providers' key files and their
/// applications' desktop entries.
struct Installed {
    root: PathBuf,
}

impl Installed {
    fn new(test: &str) -> Self {
        let root = std::env::temp_dir().join(format!("gniri-search-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("providers")).unwrap();
        std::fs::create_dir_all(root.join("applications")).unwrap();
        Self { root }
    }

    /// Installs an application called `name` with the desktop entry `id`
    /// and its provider's key file, to which `extra` is added.
    fn provider(&self, id: &str, name: &str, extra: &str) {
        std::fs::write(
            self.root.join(format!("applications/{id}.desktop")),
            format!("[Desktop Entry]\nType=Application\nName={name}\nIcon={id}\nExec=true\n"),
        )
        .unwrap();
        std::fs::write(
            self.root.join(format!("providers/{id}.ini")),
            format!(
                "[Shell Search Provider]\nDesktopId={id}.desktop\nBusName={}\n\
                 ObjectPath={}\nVersion=2\n{extra}",
                bus_name(id),
                object_path(id),
            ),
        )
        .unwrap();
    }

    /// What the backend finds installed.
    fn load(&self, options: &Options) -> Vec<ProviderSpec> {
        let applications = [self.root.join("applications")];
        load_providers(
            &[self.root.join("providers")],
            |id| DesktopEntry::find_in(id, &applications),
            &["niri".to_owned()],
            options,
        )
    }
}

impl Drop for Installed {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn bus_name(id: &str) -> String {
    format!("{id}.SearchProvider")
}

fn object_path(id: &str) -> String {
    format!("/{}/SearchProvider", id.replace('.', "/"))
}

/// Puts a provider for the application `id` on the bus.
fn add_provider(bus: &mut MockBus, id: &str, initial_results: &str) {
    let (name, path) = (bus_name(id), object_path(id));
    bus.object(&name, &path, INTERFACE);
    let methods = [
        ("GetInitialResultSet", "as", "as", initial_results),
        ("GetResultMetas", "as", "aa{sv}", RESULT_METAS),
        ("ActivateResult", "sasu", "", ""),
        ("LaunchSearch", "asu", "", ""),
    ];
    for (method, input, output, code) in methods {
        bus.call(
            &name,
            &path,
            MOCK,
            "AddMethod",
            &(INTERFACE, method, input, output, code),
        );
    }
}

/// Gives a provider another way to answer one of its methods.
fn change_method(bus: &MockBus, id: &str, (method, input, output): (&str, &str, &str), code: &str) {
    bus.call(
        &bus_name(id),
        &object_path(id),
        MOCK,
        "AddMethod",
        &(INTERFACE, method, input, output, code),
    );
}

/// Runs the backend with `providers` on the test's bus.
fn serve(
    bus: &MockBus,
    providers: Vec<ProviderSpec>,
    timeout: Duration,
) -> Follower<search::State> {
    let link: Link<search::State> = bus.run(move |connection, events, commands| {
        backend::serve(
            connection,
            events,
            commands,
            move |_: &Options| providers.clone(),
            Options::default(),
            timeout,
        )
    });
    Follower::new(link)
}

fn terms(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}

/// Searches as the shell does: the state hears of the command first.
fn search_for(follower: &mut Follower<search::State>, text: &str) {
    let command = Command::Search(terms(text));
    follower.state.predict(&command);
    follower.send(command);
}

fn provider<'a>(state: &'a search::State, id: &str) -> &'a search::Provider {
    state
        .providers
        .iter()
        .find(|provider| provider.id == id)
        .unwrap_or_else(|| panic!("no provider {id} in {state:#?}"))
}

/// The arguments of every call of `method` the mock for `id` has had.
fn calls(bus: &MockBus, id: &str, method: &str) -> Vec<Vec<zbus::OwnedVariant>> {
    let calls: Vec<(u64, Vec<zbus::OwnedVariant>)> = bus
        .call(
            &bus_name(id),
            &object_path(id),
            MOCK,
            "GetMethodCalls",
            &(method),
        )
        .body()
        .deserialize()
        .expect("the calls so far");
    calls.into_iter().map(|(_, arguments)| arguments).collect()
}

/// Waits until the mock for `id` has been called `method`, and returns the
/// first call's arguments.
fn wait_for_call(bus: &MockBus, id: &str, method: &str) -> Vec<zbus::OwnedVariant> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(arguments) = calls(bus, id, method).into_iter().next() {
            return arguments;
        }
        assert!(Instant::now() < deadline, "{method} was never called");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn strings(value: &zbus::OwnedVariant) -> Vec<String> {
    value
        .try_clone()
        .unwrap()
        .try_into()
        .expect("a list of strings")
}

#[test]
fn providers_are_announced_in_gnomes_order() {
    // Nothing is asked: the bus alone will do.
    let Some(bus) = MockBus::start_empty() else {
        return;
    };
    let installed = Installed::new("order");
    installed.provider("org.example.Zebra", "Zebra", "");
    installed.provider("org.gnome.Nautilus", "Files", "");
    installed.provider("org.example.Notes", "Alpha Notes", "");
    installed.provider("org.example.Off", "Off", "");
    installed.provider("org.example.Later", "Later", "DefaultDisabled=true\n");
    let options = Options {
        enabled: true,
        disabled: vec!["org.example.Off".to_owned()],
    };

    let mut search = serve(&bus, installed.load(&options), PROVIDER_TIMEOUT);
    search.wait("the providers", |state| !state.providers.is_empty());
    let announced: Vec<(&str, &str, Option<&str>)> = search
        .state
        .providers
        .iter()
        .map(|provider| {
            (
                provider.id.as_str(),
                provider.name.as_str(),
                provider.icon.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        announced,
        [
            ("org.gnome.Nautilus", "Files", Some("org.gnome.Nautilus")),
            (
                "org.example.Notes",
                "Alpha Notes",
                Some("org.example.Notes")
            ),
            ("org.example.Zebra", "Zebra", Some("org.example.Zebra")),
        ]
    );
    assert!(!search.state.searching());
}

#[test]
fn a_search_is_answered_with_the_first_results_and_their_number() {
    let Some(mut bus) = MockBus::start() else {
        return;
    };
    const FILES: &str = "org.example.Files";
    let installed = Installed::new("answer");
    installed.provider(FILES, "Files", "");
    add_provider(&mut bus, FILES, INITIAL_RESULTS);

    let mut search = serve(&bus, installed.load(&Options::default()), PROVIDER_TIMEOUT);
    search.wait("the provider", |state| state.providers.len() == 1);
    search_for(&mut search, "calc ulator");
    search.wait("the search to start", search::State::searching);
    assert_eq!(search.state.shown().count(), 0);

    search.wait("the answer", |state| !state.searching());
    let files = provider(&search.state, FILES);
    assert_eq!(files.total, 7);
    assert_eq!(files.more(), 2);
    let names: Vec<&str> = files
        .results
        .iter()
        .map(|result| result.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "Result calc-0",
            "Result calc-1",
            "Result calc-2",
            "Result calc-3",
            "Result calc-4",
        ]
    );
    let first = &files.results[0];
    assert_eq!(first.id, "calc-0");
    assert_eq!(first.description.as_deref(), Some("About calc-0"));
    assert_eq!(first.clipboard_text.as_deref(), Some("Copied calc-0"));
    assert_eq!(first.icon, Some(Image::Name("folder-symbolic".to_owned())));

    // The provider was handed every term, and asked about five results.
    let asked = wait_for_call(&bus, FILES, "GetInitialResultSet");
    assert_eq!(strings(&asked[0]), ["calc", "ulator"]);
    let described = wait_for_call(&bus, FILES, "GetResultMetas");
    assert_eq!(strings(&described[0]).len(), 5);

    // Ending the search asks nobody anything.
    search_for(&mut search, "");
    assert_eq!(search.state.shown().count(), 0);
    std::thread::sleep(Duration::from_millis(200));
    assert!(search.link.events.is_empty());
    assert_eq!(calls(&bus, FILES, "GetInitialResultSet").len(), 1);
}

#[test]
fn a_new_search_replaces_one_that_is_still_being_answered() {
    let Some(mut bus) = MockBus::start() else {
        return;
    };
    const FILES: &str = "org.example.Files";
    let installed = Installed::new("replace");
    installed.provider(FILES, "Files", "");
    add_provider(&mut bus, FILES, INITIAL_RESULTS);

    let mut search = serve(&bus, installed.load(&Options::default()), PROVIDER_TIMEOUT);
    search.wait("the provider", |state| state.providers.len() == 1);
    search_for(&mut search, "slow");
    search.wait("the first search to start", search::State::searching);

    // The provider now sits on the first question for a second and a
    // half. The backend must hear the second one all the same.
    let asked = Instant::now();
    search_for(&mut search, "quick");
    let next = search
        .link
        .events
        .recv_blocking()
        .expect("the backend is running");
    match &next {
        Event::Started { terms } => assert_eq!(terms, &["quick"]),
        other => panic!("expected the new search to start, got {other:?}"),
    }
    assert!(
        asked.elapsed() < Duration::from_secs(1),
        "the backend waited for the first answer: {:?}",
        asked.elapsed()
    );
    search.state.apply(next);

    // Only answers to the new search follow.
    let deadline = Instant::now() + TIMEOUT;
    while search.state.searching() {
        assert!(Instant::now() < deadline, "the second search never ended");
        let event = search
            .link
            .events
            .recv_blocking()
            .expect("the backend is running");
        match &event {
            Event::Results { terms, .. } => assert_eq!(terms, &["quick"]),
            other => panic!("unexpected {other:?}"),
        }
        search.state.apply(event);
    }
    let files = provider(&search.state, FILES);
    assert_eq!(files.results[0].id, "quick-0");
    assert_eq!(search.state.terms, ["quick"]);
}

#[test]
fn opening_a_result_and_the_provider_reach_the_application() {
    let Some(mut bus) = MockBus::start() else {
        return;
    };
    const FILES: &str = "org.example.Files";
    let installed = Installed::new("open");
    installed.provider(FILES, "Files", "");
    add_provider(&mut bus, FILES, INITIAL_RESULTS);

    let search = serve(&bus, installed.load(&Options::default()), PROVIDER_TIMEOUT);
    search.send(Command::Activate {
        provider: FILES.to_owned(),
        result: "calc-3".to_owned(),
        terms: terms("calc ulator"),
    });
    search.send(Command::LaunchSearch {
        provider: FILES.to_owned(),
        terms: terms("calc"),
    });
    // A provider nobody knows is asked nothing, and breaks nothing.
    search.send(Command::LaunchSearch {
        provider: "org.example.Unknown".to_owned(),
        terms: terms("calc"),
    });

    let activated = wait_for_call(&bus, FILES, "ActivateResult");
    let result: String = activated[0].try_clone().unwrap().try_into().unwrap();
    assert_eq!(result, "calc-3");
    assert_eq!(strings(&activated[1]), ["calc", "ulator"]);
    let timestamp: u32 = activated[2].try_clone().unwrap().try_into().unwrap();
    assert_eq!(timestamp, 0);

    let launched = wait_for_call(&bus, FILES, "LaunchSearch");
    assert_eq!(strings(&launched[0]), ["calc"]);
    assert_eq!(calls(&bus, FILES, "LaunchSearch").len(), 1);
}

#[test]
fn a_provider_that_is_not_there_has_found_nothing() {
    let Some(mut bus) = MockBus::start() else {
        return;
    };
    const FILES: &str = "org.example.Files";
    const ABSENT: &str = "org.example.Absent";
    const ASLEEP: &str = "org.example.Asleep";
    let installed = Installed::new("absent");
    installed.provider(FILES, "Files", "");
    // Nobody owns its bus name, and the bus cannot start it.
    installed.provider(ABSENT, "Absent", "");
    // It does not want to be started, and does not run.
    installed.provider(ASLEEP, "Asleep", "AutoStart=false\n");
    add_provider(&mut bus, FILES, INITIAL_RESULTS);

    let providers = installed.load(&Options::default());
    assert!(
        providers
            .iter()
            .all(|provider| provider.auto_start == (provider.info.id != ASLEEP))
    );
    let mut search = serve(&bus, providers, PROVIDER_TIMEOUT);
    search.wait("the providers", |state| state.providers.len() == 3);
    let asked = Instant::now();
    search_for(&mut search, "calc");
    search.wait("the search to start", search::State::searching);
    search.wait("every answer", |state| !state.searching());
    assert!(
        asked.elapsed() < PROVIDER_TIMEOUT / 2,
        "the answers took a timeout to come: {:?}",
        asked.elapsed()
    );
    let shown: Vec<&str> = search
        .state
        .shown()
        .map(|provider| provider.id.as_str())
        .collect();
    assert_eq!(shown, [FILES]);
    assert_eq!(provider(&search.state, ABSENT).total, 0);

    // A provider that does not want to be started is not told to open
    // anything either; one that runs is.
    search.send(Command::LaunchSearch {
        provider: ASLEEP.to_owned(),
        terms: terms("calc"),
    });
    search.send(Command::LaunchSearch {
        provider: FILES.to_owned(),
        terms: terms("calc"),
    });
    wait_for_call(&bus, FILES, "LaunchSearch");
}

#[test]
fn a_provider_that_never_answers_is_given_up_on() {
    let Some(mut bus) = MockBus::start() else {
        return;
    };
    const FILES: &str = "org.example.Files";
    let installed = Installed::new("timeout");
    installed.provider(FILES, "Files", "");
    add_provider(&mut bus, FILES, INITIAL_RESULTS);

    let providers = installed.load(&Options::default());
    let mut search = serve(&bus, providers, Duration::from_millis(300));
    search.wait("the provider", |state| state.providers.len() == 1);
    let asked = Instant::now();
    search_for(&mut search, "slow");
    search.wait("the search to start", search::State::searching);
    search.wait("the backend to give up", |state| !state.searching());
    assert!(
        asked.elapsed() < Duration::from_millis(1200),
        "gave up only when the answer came: {:?}",
        asked.elapsed()
    );
    assert_eq!(search.state.shown().count(), 0);

    // The answer that comes after all is not passed on, and once the
    // provider is done with it the next search is answered as usual.
    std::thread::sleep(Duration::from_millis(1700).saturating_sub(asked.elapsed()));
    assert!(search.link.events.is_empty());
    search_for(&mut search, "quick");
    search.wait("the next search to start", search::State::searching);
    search.wait("its answer", |state| !state.searching());
    assert_eq!(provider(&search.state, FILES).results[0].id, "quick-0");
}

#[test]
fn the_choice_of_providers_can_change_while_running() {
    let Some(mut bus) = MockBus::start() else {
        return;
    };
    const FILES: &str = "org.example.Files";
    const NOTES: &str = "org.example.Notes";
    let installed = Installed::new("configure");
    installed.provider(FILES, "Files", "");
    installed.provider(NOTES, "Notes", "");
    add_provider(&mut bus, FILES, INITIAL_RESULTS);
    add_provider(&mut bus, NOTES, INITIAL_RESULTS);

    let ids = |state: &search::State| -> Vec<String> {
        state
            .providers
            .iter()
            .map(|provider| provider.id.clone())
            .collect()
    };
    let root = installed.root.clone();
    let link: Link<search::State> = bus.run(move |connection, events, commands| {
        let load = move |options: &Options| {
            let applications = [root.join("applications")];
            load_providers(
                &[root.join("providers")],
                |id| DesktopEntry::find_in(id, &applications),
                &["niri".to_owned()],
                options,
            )
        };
        backend::serve(
            connection,
            events,
            commands,
            load,
            Options::default(),
            PROVIDER_TIMEOUT,
        )
    });
    let mut search = Follower::new(link);
    search.wait("both providers", |state| ids(state) == [FILES, NOTES]);

    // One is left out; the other still answers.
    search.send(Command::Configure(Options {
        enabled: true,
        disabled: vec![NOTES.to_owned()],
    }));
    search.wait("one provider", |state| ids(state) == [FILES]);
    let command = Command::Search(terms("report"));
    search.state.predict(&command);
    search.send(command);
    search.wait("its answer", |state| {
        state
            .providers
            .first()
            .is_some_and(|provider| !provider.searching && !provider.results.is_empty())
    });

    // None is asked any more, then all are again.
    search.send(Command::Configure(Options {
        enabled: false,
        disabled: Vec::new(),
    }));
    search.wait("no provider", |state| state.providers.is_empty());
    search.send(Command::Configure(Options::default()));
    search.wait("both providers again", |state| ids(state) == [FILES, NOTES]);

    // One that is installed now.
    const TASKS: &str = "org.example.Tasks";
    installed.provider(TASKS, "Tasks", "");
    search.send(Command::Configure(Options::default()));
    search.wait("the new provider", |state| {
        ids(state) == [FILES, NOTES, TASKS]
    });
}

/// The names of what `id` shows.
fn shown(state: &search::State, id: &str) -> Vec<String> {
    provider(state, id)
        .results
        .iter()
        .map(|result| result.id.clone())
        .collect()
}

#[test]
fn an_expanded_provider_shows_everything_it_found() {
    let Some(mut bus) = MockBus::start() else {
        return;
    };
    const FILES: &str = "org.example.Files";
    const NOTES: &str = "org.example.Notes";
    let installed = Installed::new("expand");
    installed.provider(FILES, "Files", "");
    installed.provider(NOTES, "Notes", "");
    add_provider(&mut bus, FILES, INITIAL_RESULTS);
    add_provider(&mut bus, NOTES, INITIAL_RESULTS);

    let mut search = serve(&bus, installed.load(&Options::default()), PROVIDER_TIMEOUT);
    search.wait("the providers", |state| state.providers.len() == 2);
    search_for(&mut search, "calc");
    search.wait("the answers", |state| {
        !state.searching() && state.shown().count() == 2
    });
    assert_eq!(shown(&search.state, FILES).len(), 5);

    // The rest of what Files found is asked about, and nothing is searched
    // for again.
    let command = Command::Expand(Some(FILES.to_owned()));
    search.state.predict(&command);
    search.send(command);
    search.wait("all of Files", |state| shown(state, FILES).len() == 7);
    assert_eq!(provider(&search.state, FILES).more(), 0);
    assert_eq!(shown(&search.state, NOTES).len(), 5);
    assert_eq!(calls(&bus, FILES, "GetInitialResultSet").len(), 1);

    // The next search has all of Files at once.
    search_for(&mut search, "report");
    search.wait("the next answers", |state| {
        !state.searching()
            && shown(state, FILES)
                .first()
                .is_some_and(|id| id == "report-0")
    });
    assert_eq!(shown(&search.state, FILES).len(), 7);
    assert_eq!(shown(&search.state, NOTES).len(), 5);

    // Back to the first few.
    let command = Command::Expand(None);
    search.state.predict(&command);
    search.send(command);
    assert_eq!(shown(&search.state, FILES).len(), 5);

    // And all of them once more.
    let command = Command::Expand(Some(FILES.to_owned()));
    search.state.predict(&command);
    search.send(command);
    search.wait("all of Files again", |state| shown(state, FILES).len() == 7);

    // What was asked for and is no longer wanted when it comes.
    search_for(&mut search, "slow");
    let command = Command::Expand(None);
    search.state.predict(&command);
    search.send(command);
    search.wait("the last search to start", search::State::searching);
    search.wait("the last answers", |state| !state.searching());
    assert_eq!(shown(&search.state, FILES).len(), 5);
}

#[test]
fn one_provider_that_is_late_does_not_cut_another_short() {
    let Some(mut bus) = MockBus::start() else {
        return;
    };
    const FILES: &str = "org.example.Files";
    const NOTES: &str = "org.example.Notes";
    const PATIENCE: Duration = Duration::from_secs(3);
    let installed = Installed::new("late");
    installed.provider(FILES, "Files", "");
    installed.provider(NOTES, "Notes", "");
    add_provider(&mut bus, FILES, INITIAL_RESULTS);
    add_provider(&mut bus, NOTES, "import time\ntime.sleep(8)\nret = []");

    let mut search = serve(&bus, installed.load(&Options::default()), PATIENCE);
    search.wait("the providers", |state| state.providers.len() == 2);
    let asked = Instant::now();
    search_for(&mut search, "calc");
    search.wait("the answer of Files", |state| {
        shown(state, FILES).len() == 5
    });

    // Describing the rest of what Files found takes longer than Notes has.
    let slow = format!("import time\ntime.sleep(1.5)\n{RESULT_METAS}");
    change_method(&bus, FILES, ("GetResultMetas", "as", "aa{sv}"), &slow);
    std::thread::sleep(Duration::from_secs(2).saturating_sub(asked.elapsed()));
    let command = Command::Expand(Some(FILES.to_owned()));
    search.state.predict(&command);
    search.send(command);
    search.wait("Notes to be given up on", |state| !state.searching());
    search.wait("all of Files", |state| shown(state, FILES).len() == 7);
}

#[test]
fn a_provider_left_out_mid_search_takes_only_its_own_results_away() {
    let Some(mut bus) = MockBus::start() else {
        return;
    };
    const FILES: &str = "org.example.Files";
    const NOTES: &str = "org.example.Notes";
    let installed = Installed::new("hide");
    installed.provider(FILES, "Files", "");
    installed.provider(NOTES, "Notes", "");
    add_provider(&mut bus, FILES, INITIAL_RESULTS);
    add_provider(&mut bus, NOTES, INITIAL_RESULTS);

    let root = installed.root.clone();
    let link: Link<search::State> = bus.run(move |connection, events, commands| {
        let load = move |options: &Options| {
            let applications = [root.join("applications")];
            load_providers(
                &[root.join("providers")],
                |id| DesktopEntry::find_in(id, &applications),
                &["niri".to_owned()],
                options,
            )
        };
        backend::serve(
            connection,
            events,
            commands,
            load,
            Options::default(),
            PROVIDER_TIMEOUT,
        )
    });
    let mut search = Follower::new(link);
    search.wait("both providers", |state| state.providers.len() == 2);
    search_for(&mut search, "report");
    search.wait("both answers", |state| {
        !state.searching() && state.shown().count() == 2
    });

    search.send(Command::Configure(Options {
        enabled: true,
        disabled: vec![NOTES.to_owned()],
    }));
    search.wait("Files alone, asked again", |state| {
        state.providers.len() == 1
            && !state.searching()
            && calls(&bus, FILES, "GetInitialResultSet").len() == 2
    });
    assert_eq!(search.state.terms, terms("report"), "the search goes on");
    assert_eq!(shown(&search.state, FILES).len(), 5);

    // The same choice again: nobody is asked anything.
    search.send(Command::Configure(Options {
        enabled: true,
        disabled: vec![NOTES.to_owned()],
    }));
    search.send(Command::LaunchSearch {
        provider: FILES.to_owned(),
        terms: terms("report"),
    });
    wait_for_call(&bus, FILES, "LaunchSearch");
    assert_eq!(calls(&bus, FILES, "GetInitialResultSet").len(), 2);
}
