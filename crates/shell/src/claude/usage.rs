// SPDX-License-Identifier: GPL-3.0-or-later

//! How full the plan's limits are, as the menu and the indicator show them.

use gniri_config::Claude;

/// How near a limit is to its end.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Level {
    #[default]
    Normal,
    Warning,
    Critical,
}

impl Level {
    /// The level of `percent` used, as rounded for showing.
    pub fn of(percent: f64, config: &Claude) -> Self {
        let shown = percent.round();
        if shown >= f64::from(config.usage_critical) {
            Self::Critical
        } else if shown >= f64::from(config.usage_warning) {
            Self::Warning
        } else {
            Self::Normal
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_turns_from_the_percentages_set() {
        let config = Claude::default();
        let levels =
            [0.0, 79.4, 79.5, 94.0, 95.0, 100.0].map(|percent| Level::of(percent, &config));
        use Level::*;
        assert_eq!(
            levels,
            [Normal, Normal, Warning, Warning, Critical, Critical]
        );

        let config = Claude {
            usage_warning: 90,
            usage_critical: 90,
            ..Claude::default()
        };
        assert_eq!(Level::of(89.0, &config), Normal);
        assert_eq!(Level::of(90.0, &config), Critical);
    }
}
