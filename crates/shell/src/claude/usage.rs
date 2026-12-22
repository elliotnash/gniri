// SPDX-License-Identifier: GPL-3.0-or-later

//! How full the plan's limits are, as the menu and the indicator show them.

use gniri_config::{Claude, UsagePercent};
use gniri_services::claude::Limit;

pub const FIVE_HOUR: &str = "five_hour";
pub const WEEKLY: &str = "seven_day";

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

/// A limit on the ring round the indicator's icon.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Arc {
    /// How much of it is used, 0 to 1.
    pub part: f64,
    pub level: Level,
}

/// The 5-hour limit in full colour, the weekly one paler. Where a plan has
/// one of the two, or neither but another limit, its only or fullest limit is
/// in full colour.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Ring {
    pub full: Option<Arc>,
    pub pale: Option<Arc>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Shade {
    Full,
    Pale,
}

/// A stretch of the ring, clockwise from the top, in turns.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub from: f64,
    pub to: f64,
    pub level: Level,
    pub shade: Shade,
}

impl Ring {
    pub fn of(limits: &[Limit], now: i64, config: &Claude) -> Self {
        let arc = |limit: &Limit| {
            let percent = limit.percent_at(now);
            Arc {
                part: percent / 100.0,
                level: Level::of(percent, config),
            }
        };
        let find = |kind: &str| limits.iter().find(|limit| limit.kind == kind);
        let (full, pale) = match (find(FIVE_HOUR), find(WEEKLY)) {
            (Some(five_hour), weekly) => (Some(five_hour), weekly),
            (None, Some(weekly)) => (Some(weekly), None),
            (None, None) => (fullest(limits, now), None),
        };
        Self {
            full: full.map(arc),
            pale: pale.map(arc),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.full.is_none() && self.pale.is_none()
    }

    /// What to draw: the shorter limit from the top, then the rest of the
    /// longer one after a break of `gap` turns.
    pub fn spans(&self, gap: f64) -> Vec<Span> {
        let span = |arc: Arc, shade, from: f64| Span {
            from,
            to: arc.part,
            level: arc.level,
            shade,
        };
        let full = self.full.map(|arc| (arc, Shade::Full));
        let pale = self.pale.map(|arc| (arc, Shade::Pale));
        let mut arcs: Vec<(Arc, Shade)> = full.into_iter().chain(pale).collect();
        arcs.sort_by(|(one, _), (other, _)| one.part.total_cmp(&other.part));
        let mut spans = Vec::new();
        let mut from = 0.0;
        for (arc, shade) in arcs {
            if arc.part > from {
                spans.push(span(arc, shade, from));
                from = arc.part + gap;
            }
        }
        spans
    }
}

/// The percentage `which` asks to show beside the indicator's icon.
pub fn percent(limits: &[Limit], now: i64, which: UsagePercent) -> Option<f64> {
    let of = |kind: &str| limits.iter().find(|limit| limit.kind == kind);
    let limit = match which {
        UsagePercent::None => None,
        UsagePercent::FiveHour => of(FIVE_HOUR),
        UsagePercent::Weekly => of(WEEKLY),
        UsagePercent::Higher => fullest(limits, now),
    };
    limit.map(|limit| limit.percent_at(now))
}

/// The limit closest to its end.
fn fullest(limits: &[Limit], now: i64) -> Option<&Limit> {
    limits
        .iter()
        .max_by(|one, other| one.percent_at(now).total_cmp(&other.percent_at(now)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1000;

    fn limit(kind: &str, percent: f64) -> Limit {
        Limit {
            kind: kind.to_owned(),
            percent,
            resets: Some(NOW + 60),
        }
    }

    fn arc(part: f64, level: Level) -> Option<Arc> {
        Some(Arc { part, level })
    }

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

    #[test]
    fn the_five_hour_limit_is_in_full_colour_and_the_weekly_one_pale() {
        let config = Claude::default();
        let both = [limit(WEEKLY, 84.0), limit(FIVE_HOUR, 23.0)];
        assert_eq!(
            Ring::of(&both, NOW, &config),
            Ring {
                full: arc(0.23, Level::Normal),
                pale: arc(0.84, Level::Warning),
            }
        );
        let weekly = [limit(WEEKLY, 96.0)];
        assert_eq!(
            Ring::of(&weekly, NOW, &config),
            Ring {
                full: arc(0.96, Level::Critical),
                pale: None,
            }
        );
        let others = [limit("spend_limit", 10.0), limit("other", 50.0)];
        assert_eq!(
            Ring::of(&others, NOW, &config).full,
            arc(0.5, Level::Normal)
        );
        assert!(Ring::of(&[], NOW, &config).is_empty());
    }

    #[test]
    fn the_percentage_is_of_the_limit_chosen() {
        let both = [limit(FIVE_HOUR, 23.0), limit(WEEKLY, 84.0)];
        let of = |which| percent(&both, NOW, which);
        assert_eq!(of(UsagePercent::FiveHour), Some(23.0));
        assert_eq!(of(UsagePercent::Weekly), Some(84.0));
        assert_eq!(of(UsagePercent::Higher), Some(84.0));
        assert_eq!(of(UsagePercent::None), None);
        let weekly = [limit(WEEKLY, 40.0)];
        assert_eq!(percent(&weekly, NOW, UsagePercent::FiveHour), None);
    }

    #[test]
    fn a_limit_that_has_reset_is_empty() {
        let weekly = Limit {
            resets: Some(NOW + 3600),
            ..limit(WEEKLY, 40.0)
        };
        let both = [limit(FIVE_HOUR, 97.0), weekly];
        let ring = Ring::of(&both, NOW + 60, &Claude::default());
        assert_eq!(ring.full, arc(0.0, Level::Normal));
        assert_eq!(ring.pale, arc(0.4, Level::Normal));
    }

    #[test]
    fn the_shorter_limit_comes_first_and_the_longer_after_a_break() {
        let span = |from, to, shade| Span {
            from,
            to,
            level: Level::Normal,
            shade,
        };
        let ring = |full, pale| Ring {
            full: arc(full, Level::Normal),
            pale: arc(pale, Level::Normal),
        };
        assert_eq!(
            ring(0.2, 0.6).spans(0.05),
            [span(0.0, 0.2, Shade::Full), span(0.25, 0.6, Shade::Pale)]
        );
        assert_eq!(
            ring(0.6, 0.2).spans(0.05),
            [span(0.0, 0.2, Shade::Pale), span(0.25, 0.6, Shade::Full)]
        );
        assert_eq!(ring(0.0, 0.3).spans(0.05), [span(0.0, 0.3, Shade::Pale)]);
        assert_eq!(ring(0.3, 0.32).spans(0.05), [span(0.0, 0.3, Shade::Full)]);
        assert!(ring(0.0, 0.0).spans(0.05).is_empty());
    }
}
