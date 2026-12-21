// SPDX-License-Identifier: GPL-3.0-or-later

//! The stylesheets, compiled from `scss/` at build time. `scss/upstream/` holds
//! unmodified gnome-shell-sass files; everything else is written for GTK.

pub const DARK_CSS: &str = include_str!(concat!(env!("OUT_DIR"), "/gniri-dark.css"));
pub const LIGHT_CSS: &str = include_str!(concat!(env!("OUT_DIR"), "/gniri-light.css"));

/// Design tokens as `(name, value)`, without the `--gniri-` prefix.
pub const TOKENS: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/tokens.rs"));

pub const LIGHT_TOKENS: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/tokens-light.rs"));

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Variant {
    #[default]
    Dark,
    Light,
}

impl Variant {
    pub fn css(self) -> &'static str {
        match self {
            Self::Dark => DARK_CSS,
            Self::Light => LIGHT_CSS,
        }
    }
}

/// A token of the dark stylesheet.
pub fn token(name: &str) -> Option<&'static str> {
    lookup(TOKENS, name)
}

/// A token of the light stylesheet.
pub fn light_token(name: &str) -> Option<&'static str> {
    lookup(LIGHT_TOKENS, name)
}

fn lookup(tokens: &'static [(&str, &str)], name: &str) -> Option<&'static str> {
    tokens
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, value)| *value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channels(rgba: &str) -> [f64; 4] {
        let numbers: Vec<f64> = rgba
            .trim_start_matches("rgba(")
            .trim_end_matches(')')
            .split(',')
            .map(|part| part.trim().parse().expect("a number"))
            .collect();
        numbers.try_into().expect("four channels")
    }

    /// The values are from GNOME's running shell or its compiled
    /// `gnome-shell-dark.css`, in the rules named. A mismatch means that grass
    /// disagrees with the Sass compiler GNOME used.
    #[test]
    fn base_tokens_match_gnome_shell_51() {
        let expected = [
            ("panel-bg-color", "#000000"),          // #panel background-color
            ("bg-color", "#36363a"),                // .popup-menu-content background
            ("fg-color", "#ffffff"),                // stage color
            ("outer-borders-color", "#424247"),     // .popup-menu-content border
            ("card-bg-color", "#47474c"),           // .message, calendar cards
            ("osd-bg-color", "#2e2e33"),            // .osd-window background
            ("system-base-color", "#222226"),       // #overviewGroup background
            ("system-fg-color", "#fafafb"),         // overview text, running dot
            ("system-overlay-bg-color", "#38383b"), // .dash-background
            ("warning-color", "#cd9309"),           // .end-session-dialog battery warning
            ("vfade-offset", "68px"),               // StScrollView.vfade, .message-view
        ];
        for (name, value) in expected {
            assert_eq!(token(name), Some(value), "token {name}");
        }
    }

    /// The values are from GNOME's compiled `gnome-shell-light.css`.
    #[test]
    fn light_base_tokens_match_gnome_shell_51() {
        let expected = [
            ("bg-color", "#fafafb"),            // .popup-menu-content background
            ("fg-color", "#222226"),            // .message color
            ("outer-borders-color", "#e6e6eb"), // .popup-menu-content border
            ("card-bg-color", "#ffffff"),       // .message background
            ("osd-bg-color", "#2e2e33"),        // .osd-window background
            ("system-base-color", "#222226"),   // #overviewGroup background
            ("system-fg-color", "#fafafb"),
        ];
        for (name, value) in expected {
            assert_eq!(light_token(name), Some(value), "token {name}");
        }
        assert_eq!(light_token("accent-color"), Some("var(--accent-bg-color)"));
    }

    #[test]
    fn the_light_tint_is_folded_too() {
        assert_eq!(
            light_token("bms-panel-tint"),
            Some("rgba(255, 255, 255, 0.58)")
        );
        let folded = light_token("bms-surface-color").expect("bms-surface-color token");
        let [r, g, b, a] = channels(folded);
        assert!((a - (1.0 - 0.42 * 0.6)).abs() < 1e-9, "{folded}");
        for channel in [r, g, b] {
            assert!((a * channel - 0.58 * 255.0).abs() < 0.5, "{folded}");
        }
        assert_eq!(
            light_token("bms-popup-fg-color"),
            Some("rgba(0, 0, 0, 0.85)")
        );
        assert_eq!(
            token("bms-popup-fg-color"),
            Some("rgba(255, 255, 255, 0.9)")
        );
    }

    #[test]
    fn accent_tokens_resolve_at_runtime() {
        let accent = token("accent-color").expect("accent-color token");
        assert!(accent.contains("var(--accent-bg-color)"), "got {accent}");
        assert!(accent.starts_with("color-mix("), "got {accent}");
    }

    /// blur-my-shell tints rgba(30,30,33,0.5) over a backdrop dimmed to 0.6.
    /// Folded for an undimmed backdrop that is alpha 0.7 and colour 30*0.5/0.7.
    #[test]
    fn blur_my_shell_tint_is_folded_for_an_undimmed_backdrop() {
        let folded = token("bms-surface-color").expect("bms-surface-color token");
        let [r, g, b, a] = channels(folded);
        for (channel, extension) in [(r, 30.0), (g, 30.0), (b, 33.0)] {
            // Over black the two formulas must agree: a' * T' == a * T.
            assert!((a * channel - 0.5 * extension).abs() < 0.5, "{folded}");
        }
        assert!((a - 0.7).abs() < 1e-9, "{folded}");
    }

    #[test]
    fn the_stylesheets_have_no_tokens() {
        for css in [DARK_CSS, LIGHT_CSS] {
            assert!(!css.contains("--gniri-"));
            assert!(css.contains(".gniri-panel {"));
        }
    }

    #[test]
    fn no_st_functions_survive_compilation() {
        for function in [
            "st-mix(",
            "st-lighten(",
            "st-darken(",
            "st-transparentize(",
            "-st-accent",
        ] {
            for css in [DARK_CSS, LIGHT_CSS] {
                assert!(
                    !css.contains(function),
                    "{function} left in the compiled CSS"
                );
            }
        }
    }
}
