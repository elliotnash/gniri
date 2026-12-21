// SPDX-License-Identifier: GPL-3.0-or-later

//! What a scene's services do that need more than its state.

use gniri_core::LocalTime;
use gniri_services::desktop_entry::bare_id;
use gniri_services::{Link, events, search};
use gtk::glib;

use super::SystemClock;

/// A scene's events, at the times it gives in the session's time zone.
pub fn events(scene: &events::Fixture) -> events::State {
    let unix = |text: &str| {
        LocalTime::parse(text)
            .map(|time| SystemClock::unix_of(&time))
            .unwrap_or_else(|error| {
                eprintln!("gniri: fixture events: {error}");
                0
            })
    };
    events::State {
        has_calendars: scene.has_calendars,
        events: scene
            .events
            .iter()
            .enumerate()
            .map(|(index, event)| events::CalendarEvent {
                id: format!("scene\n{index}\n"),
                summary: event.summary.clone(),
                start: unix(&event.start),
                end: unix(&event.end),
            })
            .collect(),
        range: None,
    }
}

/// A stand-in for the search providers under a fixture: whatever is
/// searched for, each provider of the scene answers with the results the
/// scene gives it, the first few of them unless all are wanted. Those
/// `options` leave out are left out, as the backend leaves them out.
pub fn search(canned: search::State, options: search::Options) -> Link<search::State> {
    let (link, events, commands) = Link::new();
    glib::spawn_future_local(async move {
        let asked = |options: &search::Options| -> Vec<search::Provider> {
            let left_out = |id: &str| options.disabled.iter().any(|other| bare_id(other) == id);
            canned
                .providers
                .iter()
                .filter(|provider| options.enabled && !left_out(&provider.id))
                .cloned()
                .collect()
        };
        let announce = |providers: &[search::Provider]| {
            search::Event::Providers(
                providers
                    .iter()
                    .map(|provider| search::ProviderInfo {
                        id: provider.id.clone(),
                        name: provider.name.clone(),
                        icon: provider.icon.clone(),
                    })
                    .collect(),
            )
        };
        let mut providers = asked(&options);
        let _ = events.send(announce(&providers)).await;
        let mut terms: Vec<String> = Vec::new();
        let mut expanded: Option<String> = None;
        let answer = |provider: &search::Provider, terms: &[String], all: bool| {
            let limit = if all {
                search::ALL_RESULTS
            } else {
                search::MAX_RESULTS
            };
            search::Event::Results {
                terms: terms.to_vec(),
                provider: provider.id.clone(),
                results: provider.results.iter().take(limit).cloned().collect(),
                total: provider.total.max(provider.results.len()),
            }
        };
        while let Ok(command) = commands.recv().await {
            match command {
                // As the backend does, the providers that are asked now
                // are asked what is being searched for.
                search::Command::Configure(options) => {
                    providers = asked(&options);
                    let _ = events.send(announce(&providers)).await;
                    if !terms.is_empty() {
                        for provider in &providers {
                            let all = expanded.as_ref() == Some(&provider.id);
                            let _ = events.send(answer(provider, &terms, all)).await;
                        }
                    }
                }
                search::Command::Search(new_terms) => {
                    terms = new_terms;
                    if terms.is_empty() {
                        continue;
                    }
                    for provider in &providers {
                        let all = expanded.as_ref() == Some(&provider.id);
                        let _ = events.send(answer(provider, &terms, all)).await;
                    }
                }
                search::Command::Expand(provider) => {
                    expanded = provider;
                    let wanted = providers
                        .iter()
                        .find(|provider| expanded.as_ref() == Some(&provider.id));
                    if let Some(provider) = wanted.filter(|_| !terms.is_empty()) {
                        let _ = events.send(answer(provider, &terms, true)).await;
                    }
                }
                _ => {}
            }
        }
    });
    link
}
