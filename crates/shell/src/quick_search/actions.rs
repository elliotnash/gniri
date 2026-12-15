// SPDX-License-Identifier: GPL-3.0-or-later

//! What the system can be asked to do from a search: power off, restart,
//! lock the screen and so on. Port of `js/misc/systemActions.js`, as far
//! as its search goes (`getMatchingActions`).
//!
//! The names and the keywords are GNOME Shell's, in its translations.

use gniri_core::{tr, tr_in};
use gniri_services::apps;

/// One of the things the system can be asked to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    PowerOff,
    Restart,
    LockScreen,
    LogOut,
    Suspend,
    Screenshot,
}

impl Action {
    /// Every action, in the order GNOME lists them.
    pub const ALL: [Self; 6] = [
        Self::PowerOff,
        Self::Restart,
        Self::LockScreen,
        Self::LogOut,
        Self::Suspend,
        Self::Screenshot,
    ];

    /// The name a search shows.
    pub fn name(self) -> String {
        tr_in(
            "search-result",
            match self {
                Self::PowerOff => "Power Off",
                Self::Restart => "Restart",
                Self::LockScreen => "Lock Screen",
                Self::LogOut => "Log Out",
                Self::Suspend => "Suspend",
                Self::Screenshot => "Take a Screenshot",
            },
        )
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::PowerOff => "system-shutdown-symbolic",
            Self::Restart => "system-reboot-symbolic",
            Self::LockScreen => "system-lock-screen-symbolic",
            Self::LogOut => "system-log-out-symbolic",
            Self::Suspend => "media-playback-pause-symbolic",
            Self::Screenshot => "screenshooter-symbolic",
        }
    }

    /// The words it is found by (`tokenizeKeywords`): a translated list
    /// separated by semicolons, each part folded into its words.
    fn keywords(self) -> Vec<String> {
        let list = tr(match self {
            Self::PowerOff => "power off;poweroff;shutdown;halt;stop",
            Self::Restart => "reboot;restart;",
            Self::LockScreen => "lock screen",
            Self::LogOut => "logout;log out;sign off",
            Self::Suspend => "suspend;sleep",
            Self::Screenshot => "screenshot;screencast;snip;capture;record",
        });
        list.split(';').flat_map(apps::terms).collect()
    }
}

/// The actions every one of `terms` starts a keyword of, among those
/// `available` lets through (`SystemActions.getMatchingActions`).
pub fn matching(terms: &[String], available: impl Fn(Action) -> bool) -> Vec<Action> {
    let terms: Vec<String> = terms.iter().flat_map(|term| apps::terms(term)).collect();
    if terms.is_empty() {
        return Vec::new();
    }
    Action::ALL
        .into_iter()
        .filter(|action| available(*action))
        .filter(|action| {
            let keywords = action.keywords();
            terms.iter().all(|term| {
                keywords
                    .iter()
                    .any(|keyword| keyword.starts_with(term.as_str()))
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terms(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn every_term_must_start_a_keyword() {
        let all = |_| true;
        assert_eq!(matching(&terms("shut"), all), [Action::PowerOff]);
        assert_eq!(matching(&terms("Power OFF"), all), [Action::PowerOff]);
        assert_eq!(matching(&terms("lock"), all), [Action::LockScreen]);
        assert_eq!(matching(&terms("lock screen"), all), [Action::LockScreen]);
        assert_eq!(
            matching(&terms("re"), all),
            [Action::Restart, Action::Screenshot]
        );
        assert_eq!(matching(&terms("s"), all).len(), 5, "all but restart");
        // "off" starts a word of two actions; "power" of one.
        assert_eq!(
            matching(&terms("off"), all),
            [Action::PowerOff, Action::LogOut]
        );
        assert!(
            matching(&terms("ower"), all).is_empty(),
            "not inside a word"
        );
        assert!(matching(&terms(""), all).is_empty());
        assert!(matching(&terms("lock firefox"), all).is_empty());
    }

    #[test]
    fn what_is_not_available_is_not_found() {
        let no_suspend = |action| action != Action::Suspend;
        assert!(matching(&terms("sleep"), no_suspend).is_empty());
        assert_eq!(matching(&terms("sleep"), |_| true), [Action::Suspend]);
    }
}
