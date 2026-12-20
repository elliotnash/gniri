// SPDX-License-Identifier: GPL-3.0-or-later

//! Media players: what is playing, and the buttons to control it. Port of
//! gnome-shell's `js/ui/mpris.js`.

pub mod backend;

use std::time::{Duration, Instant};

use serde::{Deserialize, Deserializer};

use crate::model::Model;
pub use crate::notifications::Image;

/// The bus names media players take start with this.
pub const PREFIX: &str = "org.mpris.MediaPlayer2.";

/// The icon a card shows without a cover.
pub const NO_COVER: &str = "audio-x-generic-symbolic";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Playing,
    Paused,
    #[default]
    Stopped,
}

impl Status {
    /// The `PlaybackStatus` property's text.
    pub fn from_property(text: &str) -> Self {
        match text {
            "Playing" => Self::Playing,
            "Paused" => Self::Paused,
            _ => Self::Stopped,
        }
    }
}

fn seconds<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Duration>, D::Error> {
    let seconds = f64::deserialize(deserializer)?;
    Duration::try_from_secs_f64(seconds)
        .map(Some)
        .map_err(serde::de::Error::custom)
}

/// How far into a track a player is. While it plays this goes on by itself:
/// players only say where they are when asked, or when they jump.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(from = "f64")]
pub struct Position {
    was: Duration,
    /// When it was there, for one that goes on.
    since: Option<Instant>,
    rate: f64,
}

impl Default for Position {
    fn default() -> Self {
        Self::resting(Duration::ZERO)
    }
}

impl From<f64> for Position {
    fn from(seconds: f64) -> Self {
        Self::resting(Duration::try_from_secs_f64(seconds).unwrap_or_default())
    }
}

impl Position {
    pub fn resting(at: Duration) -> Self {
        Self {
            was: at,
            since: None,
            rate: 1.0,
        }
    }

    pub fn running(at: Duration, since: Instant, rate: f64) -> Self {
        Self {
            was: at,
            since: Some(since),
            rate: if rate.is_finite() { rate.max(0.0) } else { 1.0 },
        }
    }

    pub fn at(&self, now: Instant) -> Duration {
        let gone = self
            .since
            .map_or(Duration::ZERO, |since| now.saturating_duration_since(since));
        Duration::try_from_secs_f64(gone.as_secs_f64() * self.rate)
            .map_or(self.was, |gone| self.was.saturating_add(gone))
    }

    /// How long until it is `at`, unless it is not on its way there.
    pub fn until(&self, at: Duration, now: Instant) -> Option<Duration> {
        self.since?;
        let left = at.checked_sub(self.at(now))?;
        Duration::try_from_secs_f64(left.as_secs_f64() / self.rate).ok()
    }

    pub fn runs(&self) -> bool {
        self.since.is_some()
    }

    fn rest(&mut self, now: Instant) {
        self.was = self.at(now);
        self.since = None;
    }

    fn run(&mut self, now: Instant) {
        self.was = self.at(now);
        self.since = Some(now);
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Player {
    /// What tells players apart, such as "org.mpris.MediaPlayer2.vlc".
    pub bus_name: String,
    /// The application's name, or what the player calls itself.
    pub name: String,
    /// The application's icon.
    pub icon: Option<Image>,
    /// The desktop entry (without ".desktop") of the application, if it is
    /// installed. Clicking the card starts it.
    pub app: Option<String>,
    pub status: Status,
    pub title: String,
    pub artists: Vec<String>,
    pub album: Option<String>,
    /// The cover: a local file, or any other address GIO reads.
    pub cover: Option<Image>,
    /// Unset for what has no end, such as a radio station.
    #[serde(deserialize_with = "seconds")]
    pub length: Option<Duration>,
    pub position: Position,
    /// Only a player that can play is shown.
    pub can_play: bool,
    pub can_go_next: bool,
    pub can_go_previous: bool,
    /// The player can bring its own window up.
    pub can_raise: bool,
    /// It is a web browser, and what it plays as likely a video as music.
    pub browser: bool,
}

impl Player {
    /// The card's second line (`MediaMessage._update`).
    pub fn artists_text(&self) -> String {
        self.artists.join(", ")
    }

    /// The icon of the middle button.
    pub fn play_pause_icon(&self) -> &'static str {
        if self.status == Status::Playing {
            "media-playback-pause-symbolic"
        } else {
            "media-playback-start-symbolic"
        }
    }

    /// The picture on the card: the cover, or a note.
    pub fn picture(&self) -> Image {
        self.cover
            .clone()
            .unwrap_or_else(|| Image::Name(NO_COVER.to_owned()))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct State {
    /// Every player on the bus, in the order they appeared.
    pub players: Vec<Player>,
    /// The player [`State::current`] last was.
    #[serde(skip)]
    last: Option<String>,
}

impl State {
    /// The players that get a card (`MprisSource.players`).
    pub fn shown(&self) -> impl Iterator<Item = &Player> {
        self.players.iter().filter(|player| player.can_play)
    }

    /// The player the bar shows: the one it showed before for as long as
    /// that plays, then another that does, or else the first again, paused.
    /// One that has not played yet is not shown.
    pub fn current(&self) -> Option<&Player> {
        let last = self
            .shown()
            .find(|player| Some(&player.bus_name) == self.last.as_ref());
        last.filter(|player| player.status == Status::Playing)
            .or_else(|| self.shown().find(|player| player.status == Status::Playing))
            .or(last.filter(|player| player.status == Status::Paused))
    }

    fn player(&mut self, bus_name: &str) -> Option<&mut Player> {
        self.players
            .iter_mut()
            .find(|player| player.bus_name == bus_name)
    }

    fn keep_current(&mut self) {
        self.last = self.current().map(|player| player.bus_name.clone());
    }
}

/// What the backend reports.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A player appeared or something about it changed.
    Player(Box<Player>),
    /// The player with this bus name is somewhere else than was thought.
    Moved(String, Position),
    /// The player with this bus name is gone.
    Gone(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    PlayPause(String),
    Next(String),
    Previous(String),
    /// Ask the player to show its window, for a player whose application is
    /// not installed as a desktop entry.
    Raise(String),
}

impl Model for State {
    type Event = Event;
    type Command = Command;

    fn apply(&mut self, event: Event) {
        match event {
            Event::Player(player) => match self.player(&player.bus_name) {
                Some(existing) => *existing = *player,
                None => self.players.push(*player),
            },
            Event::Moved(bus_name, position) => {
                if let Some(player) = self.player(&bus_name) {
                    player.position = position;
                }
            }
            Event::Gone(bus_name) => self.players.retain(|player| player.bus_name != bus_name),
        }
        self.keep_current();
    }

    /// Only the play button shows a change before the player confirms it.
    fn predict(&mut self, command: &Command) {
        self.keep_current();
        if let Command::PlayPause(bus_name) = command
            && let Some(player) = self.player(bus_name)
        {
            let now = Instant::now();
            player.status = match player.status {
                Status::Playing => {
                    player.position.rest(now);
                    Status::Paused
                }
                Status::Paused | Status::Stopped => {
                    player.position.run(now);
                    Status::Playing
                }
            };
        }
        self.keep_current();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn player(bus_name: &str, can_play: bool) -> Player {
        Player {
            bus_name: bus_name.to_owned(),
            can_play,
            ..Player::default()
        }
    }

    #[test]
    fn players_come_change_and_go() {
        let mut state = State::default();
        state.apply(Event::Player(Box::new(player("a", true))));
        state.apply(Event::Player(Box::new(player("b", false))));
        assert_eq!(state.shown().count(), 1, "one cannot play");

        state.apply(Event::Player(Box::new(Player {
            title: "Song".to_owned(),
            ..player("b", true)
        })));
        let names: Vec<&str> = state.shown().map(|p| p.bus_name.as_str()).collect();
        assert_eq!(names, ["a", "b"], "a change keeps the order");
        assert_eq!(state.players[1].title, "Song");

        state.apply(Event::Gone("a".to_owned()));
        assert_eq!(state.players.len(), 1);
    }

    #[test]
    fn the_play_button_answers_at_once() {
        let mut state = State {
            players: vec![player("a", true)],
            ..State::default()
        };
        assert_eq!(
            state.players[0].play_pause_icon(),
            "media-playback-start-symbolic"
        );
        state.predict(&Command::PlayPause("a".to_owned()));
        assert_eq!(state.players[0].status, Status::Playing);
        assert_eq!(
            state.players[0].play_pause_icon(),
            "media-playback-pause-symbolic"
        );
        state.predict(&Command::PlayPause("a".to_owned()));
        assert_eq!(state.players[0].status, Status::Paused);
        state.predict(&Command::Next("a".to_owned()));
        assert_eq!(state.players[0].status, Status::Paused);
    }

    fn report(state: &mut State, bus_name: &str, status: Status) {
        state.apply(Event::Player(Box::new(Player {
            status,
            ..player(bus_name, true)
        })));
    }

    fn current(state: &State) -> Option<&str> {
        state.current().map(|player| player.bus_name.as_str())
    }

    #[test]
    fn the_bar_shows_what_plays() {
        use Status::{Paused, Playing, Stopped};
        let mut state = State::default();
        report(&mut state, "a", Paused);
        assert_eq!(current(&state), None, "it has not played yet");
        report(&mut state, "b", Playing);
        assert_eq!(current(&state), Some("b"));
        report(&mut state, "a", Playing);
        assert_eq!(current(&state), Some("b"), "it goes on playing");
        report(&mut state, "b", Paused);
        assert_eq!(current(&state), Some("a"));
        report(&mut state, "a", Paused);
        assert_eq!(current(&state), Some("a"), "paused, it stays");
        report(&mut state, "a", Stopped);
        assert_eq!(current(&state), None);

        report(&mut state, "b", Playing);
        state.apply(Event::Gone("b".to_owned()));
        assert_eq!(current(&state), None);
    }

    #[test]
    fn pausing_a_scenes_player_keeps_it_in_the_bar() {
        let mut state = State {
            players: vec![Player {
                status: Status::Playing,
                ..player("a", true)
            }],
            ..State::default()
        };
        state.predict(&Command::PlayPause("a".to_owned()));
        assert_eq!(current(&state), Some("a"));
    }

    #[test]
    fn a_position_goes_on_while_it_runs() {
        let start = Instant::now();
        let later = start + Duration::from_secs(4);
        let seconds = Duration::from_secs;
        assert_eq!(Position::resting(seconds(10)).at(later), seconds(10));

        let mut position = Position::running(seconds(10), start, 1.5);
        assert_eq!(position.at(start), seconds(10));
        assert_eq!(position.at(later), seconds(16));
        assert_eq!(position.until(seconds(22), later), Some(seconds(4)));
        assert_eq!(position.until(seconds(12), later), None, "it is past that");
        position.rest(later);
        assert_eq!(position.at(later + seconds(60)), seconds(16));
        assert_eq!(position.until(seconds(22), later), None);
        position.run(later + seconds(60));
        assert_eq!(position.at(later + seconds(62)), seconds(19));

        let odd = Position::running(seconds(10), start, f64::NAN);
        assert_eq!(odd.at(later), seconds(14));
    }

    #[test]
    fn card_texts() {
        let player = Player {
            artists: vec!["One".to_owned(), "Two".to_owned()],
            ..Player::default()
        };
        assert_eq!(player.artists_text(), "One, Two");
        assert_eq!(
            player.picture(),
            Image::Name("audio-x-generic-symbolic".to_owned())
        );
        assert_eq!(Status::from_property("Playing"), Status::Playing);
        assert_eq!(Status::from_property("nonsense"), Status::Stopped);
    }

    #[test]
    fn a_scene_describes_a_player() {
        let state: State = toml::from_str(
            r#"
            [[players]]
            bus_name = "org.mpris.MediaPlayer2.example"
            name = "Music"
            status = "playing"
            title = "A Song"
            artists = ["An Artist"]
            length = 200
            position = 61.5
            can_play = true
            can_go_next = true
            "#,
        )
        .unwrap();
        assert_eq!(state.shown().count(), 1);
        assert_eq!(state.players[0].status, Status::Playing);
        assert_eq!(state.players[0].length, Some(Duration::from_secs(200)));
        assert_eq!(
            state.players[0].position.at(Instant::now()),
            Duration::from_millis(61_500)
        );
    }
}
