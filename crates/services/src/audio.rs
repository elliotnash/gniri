// SPDX-License-Identifier: GPL-3.0-or-later

//! Sound: the default output and input, and the devices to choose from.
//!
//! The commands are the server's own: setting the volume leaves the mute
//! switch alone. What a slider or its icon does on top of that is in
//! [`State::slide_output`] and the like, which return the commands to send.

pub mod backend;
mod mixer;

use serde::Deserialize;

use crate::model::Model;

pub const VOLUME_STEP: f64 = 0.06;

/// PulseAudio's `PA_VOLUME_UI_MAX` (+11 dB, about 153%). The backend never
/// sets more.
pub const MAX_AMPLIFIED_VOLUME: f64 = 99957.0 / 65536.0;

/// What unmuting a silent device sets it to.
pub const UNMUTE_DEFAULT_VOLUME: f64 = 0.25;

/// The server counts volume in 65536ths (`PA_VOLUME_NORM`); less than one of
/// them is silence.
const VOLUME_UNIT: f64 = 1.0 / 65536.0;

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct State {
    pub output: Option<Output>,
    /// Every output device, for the menu beside the slider.
    pub outputs: Vec<Device>,
    pub input: Option<Input>,
    pub inputs: Vec<Device>,
    /// Some application records from an input.
    pub recording: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Output {
    /// 1.0 is 100%; more is over-amplified.
    pub volume: f64,
    #[serde(default)]
    pub muted: bool,
    /// The sound comes out of headphones or a headset.
    #[serde(default)]
    pub headphones: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub volume: f64,
    #[serde(default)]
    pub muted: bool,
}

/// An output or input device in a device menu.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Device {
    /// What [`Command::SelectOutput`] takes. The backend makes it up (one
    /// sink is a device for each of its ports); the server does not know it.
    pub name: String,
    /// What the menu shows, such as "Speakers – Built-in Audio".
    pub description: String,
    /// It is the default device.
    #[serde(default)]
    pub active: bool,
}

/// What the backend reports.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Everything, as it is now.
    State(State),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Sets the loudest channel to this and keeps the balance; at most
    /// [`MAX_AMPLIFIED_VOLUME`]. The mute switch stays as it is.
    SetOutputVolume(f64),
    SetOutputMuted(bool),
    /// Make the device with this name the default output.
    SelectOutput(String),
    SetInputVolume(f64),
    SetInputMuted(bool),
    SelectInput(String),
}

/// The first icon is for silence, the next three share out the volume in
/// thirds, and a fifth, where there is one, is for volumes above 100%.
fn level_icon(icons: &[&'static str], volume: f64, muted: bool) -> &'static str {
    if muted || volume <= 0.0 {
        return icons[0];
    }
    let step = (3.0 * volume).ceil() as usize;
    icons[step.clamp(1, icons.len() - 1)]
}

/// A muted stream shows an empty slider, whatever its volume.
fn slider_value(volume: f64, muted: bool) -> f64 {
    if muted { 0.0 } else { volume }
}

/// The bottom of the slider mutes and anywhere else unmutes.
fn slide(
    value: f64,
    muted: bool,
    set_volume: fn(f64) -> Command,
    set_muted: fn(bool) -> Command,
) -> Vec<Command> {
    let silent = value < VOLUME_UNIT;
    let mut commands = vec![set_volume(if silent { 0.0 } else { value })];
    if muted != silent {
        commands.push(set_muted(silent));
    }
    commands
}

/// The mute switch, except that unmuting a silent stream also makes it
/// audible.
fn click_icon(
    volume: f64,
    muted: bool,
    set_volume: fn(f64) -> Command,
    set_muted: fn(bool) -> Command,
) -> Vec<Command> {
    let mut commands = Vec::new();
    if muted && volume < VOLUME_UNIT {
        commands.push(set_volume(UNMUTE_DEFAULT_VOLUME));
    }
    commands.push(set_muted(!muted));
    commands
}

impl Output {
    /// The panel and OSD icon.
    pub fn icon_name(&self) -> &'static str {
        const ICONS: [&str; 5] = [
            "audio-volume-muted-symbolic",
            "audio-volume-low-symbolic",
            "audio-volume-medium-symbolic",
            "audio-volume-high-symbolic",
            "audio-volume-overamplified-symbolic",
        ];
        level_icon(&ICONS, self.volume, self.muted)
    }

    /// The icon on the slider's mute button: with headphones, the headphones
    /// at any volume, muted or not.
    pub fn slider_icon_name(&self) -> &'static str {
        if self.headphones {
            "audio-headphones-symbolic"
        } else {
            self.icon_name()
        }
    }

    /// Where the slider's handle is.
    pub fn slider_value(&self) -> f64 {
        slider_value(self.volume, self.muted)
    }
}

impl Input {
    pub fn icon_name(&self) -> &'static str {
        const ICONS: [&str; 4] = [
            "microphone-sensitivity-muted-symbolic",
            "microphone-sensitivity-low-symbolic",
            "microphone-sensitivity-medium-symbolic",
            "microphone-sensitivity-high-symbolic",
        ];
        level_icon(&ICONS, self.volume, self.muted)
    }

    /// Where the slider's handle is.
    pub fn slider_value(&self) -> f64 {
        slider_value(self.volume, self.muted)
    }
}

impl State {
    /// What Volume Up sends: one step up, to 100% at most. A volume above
    /// that, which another mixer can set, stays. Muted, it unmutes, and
    /// steps up only from silence. `None` without an output.
    pub fn raise_output(&self) -> Option<Vec<Command>> {
        let output = self.output.as_ref()?;
        let mut commands = Vec::new();
        let silent = output.volume < VOLUME_UNIT;
        if output.volume < 1.0 && (!output.muted || silent) {
            let volume = (output.volume + VOLUME_STEP).min(1.0);
            commands.push(Command::SetOutputVolume(volume));
        }
        if output.muted {
            commands.push(Command::SetOutputMuted(false));
        }
        Some(commands)
    }

    /// What Volume Down sends: one step down, muting at 0. Muted, it only
    /// unmutes, and leaves silence muted. `None` without an output.
    pub fn lower_output(&self) -> Option<Vec<Command>> {
        let output = self.output.as_ref()?;
        let volume = output.volume - VOLUME_STEP;
        Some(if output.muted {
            if output.volume < VOLUME_UNIT {
                Vec::new()
            } else {
                vec![Command::SetOutputMuted(false)]
            }
        } else if volume < VOLUME_UNIT {
            vec![Command::SetOutputVolume(0.0), Command::SetOutputMuted(true)]
        } else {
            vec![Command::SetOutputVolume(volume)]
        })
    }

    /// What the mute key sends.
    pub fn toggle_output_mute(&self) -> Option<Vec<Command>> {
        let output = self.output.as_ref()?;
        Some(vec![Command::SetOutputMuted(!output.muted)])
    }

    /// The commands for the output slider moving to `value`: its bottom
    /// mutes, anywhere else unmutes. Nothing without an output.
    pub fn slide_output(&self, value: f64) -> Vec<Command> {
        self.output.as_ref().map_or_else(Vec::new, |output| {
            slide(
                value,
                output.muted,
                Command::SetOutputVolume,
                Command::SetOutputMuted,
            )
        })
    }

    /// As [`State::slide_output`], for the input slider.
    pub fn slide_input(&self, value: f64) -> Vec<Command> {
        self.input.as_ref().map_or_else(Vec::new, |input| {
            slide(
                value,
                input.muted,
                Command::SetInputVolume,
                Command::SetInputMuted,
            )
        })
    }

    /// The commands for a click on the output slider's icon: the mute
    /// switch, and a quarter of the volume when unmuting silence.
    pub fn click_output_icon(&self) -> Vec<Command> {
        self.output.as_ref().map_or_else(Vec::new, |output| {
            click_icon(
                output.volume,
                output.muted,
                Command::SetOutputVolume,
                Command::SetOutputMuted,
            )
        })
    }

    /// As [`State::click_output_icon`], for the input slider.
    pub fn click_input_icon(&self) -> Vec<Command> {
        self.input.as_ref().map_or_else(Vec::new, |input| {
            click_icon(
                input.volume,
                input.muted,
                Command::SetInputVolume,
                Command::SetInputMuted,
            )
        })
    }

    /// The input slider and the microphone indicator show only while
    /// something records.
    pub fn shows_input(&self) -> bool {
        self.input.is_some() && self.recording
    }
}

fn select(devices: &mut [Device], name: &str) {
    if devices.iter().any(|device| device.name == name) {
        for device in devices {
            device.active = device.name == name;
        }
    }
}

impl Model for State {
    type Event = Event;
    type Command = Command;

    fn apply(&mut self, event: Event) {
        match event {
            Event::State(state) => *self = state,
        }
    }

    fn predict(&mut self, command: &Command) {
        match command {
            Command::SetOutputVolume(volume) => {
                if let Some(output) = &mut self.output {
                    output.volume = volume.clamp(0.0, MAX_AMPLIFIED_VOLUME);
                }
            }
            Command::SetOutputMuted(muted) => {
                if let Some(output) = &mut self.output {
                    output.muted = *muted;
                }
            }
            Command::SelectOutput(name) => select(&mut self.outputs, name),
            Command::SetInputVolume(volume) => {
                if let Some(input) = &mut self.input {
                    input.volume = volume.clamp(0.0, MAX_AMPLIFIED_VOLUME);
                }
            }
            Command::SetInputMuted(muted) => {
                if let Some(input) = &mut self.input {
                    input.muted = *muted;
                }
            }
            Command::SelectInput(name) => select(&mut self.inputs, name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(volume: f64, muted: bool) -> Output {
        Output {
            volume,
            muted,
            headphones: false,
        }
    }

    #[test]
    fn volume_icons() {
        let icon = |volume, muted| output(volume, muted).icon_name();
        assert_eq!(icon(0.0, false), "audio-volume-muted-symbolic");
        assert_eq!(icon(0.8, true), "audio-volume-muted-symbolic");
        assert_eq!(icon(0.01, false), "audio-volume-low-symbolic");
        assert_eq!(icon(1.0 / 3.0, false), "audio-volume-low-symbolic");
        assert_eq!(icon(0.5, false), "audio-volume-medium-symbolic");
        assert_eq!(icon(1.0, false), "audio-volume-high-symbolic");
        assert_eq!(icon(1.2, false), "audio-volume-overamplified-symbolic");
        assert_eq!(icon(5.0, false), "audio-volume-overamplified-symbolic");
    }

    #[test]
    fn microphone_icons_have_no_amplified_level() {
        let icon = |volume, muted| Input { volume, muted }.icon_name();
        assert_eq!(icon(0.0, false), "microphone-sensitivity-muted-symbolic");
        assert_eq!(icon(0.9, true), "microphone-sensitivity-muted-symbolic");
        assert_eq!(icon(0.2, false), "microphone-sensitivity-low-symbolic");
        assert_eq!(icon(0.6, false), "microphone-sensitivity-medium-symbolic");
        assert_eq!(icon(0.7, false), "microphone-sensitivity-high-symbolic");
        assert_eq!(icon(1.4, false), "microphone-sensitivity-high-symbolic");
    }

    #[test]
    fn headphones_replace_the_slider_icon_but_not_the_panel_icon() {
        let mut output = output(0.5, false);
        output.headphones = true;
        assert_eq!(output.slider_icon_name(), "audio-headphones-symbolic");
        assert_eq!(output.icon_name(), "audio-volume-medium-symbolic");
        output.muted = true;
        assert_eq!(output.slider_icon_name(), "audio-headphones-symbolic");
        assert_eq!(output.icon_name(), "audio-volume-muted-symbolic");
        output.headphones = false;
        assert_eq!(output.slider_icon_name(), "audio-volume-muted-symbolic");
    }

    #[test]
    fn a_muted_slider_is_empty() {
        assert_eq!(output(0.4, false).slider_value(), 0.4);
        assert_eq!(output(0.4, true).slider_value(), 0.0);
        let input = Input {
            volume: 0.7,
            muted: true,
        };
        assert_eq!(input.slider_value(), 0.0);
    }

    #[test]
    fn the_bottom_of_the_slider_mutes_and_the_rest_unmutes() {
        let mut state = State {
            output: Some(output(0.4, false)),
            input: Some(Input {
                volume: 0.5,
                muted: true,
            }),
            ..State::default()
        };
        assert_eq!(state.slide_output(0.6), [Command::SetOutputVolume(0.6)]);
        assert_eq!(
            state.slide_output(0.0),
            [Command::SetOutputVolume(0.0), Command::SetOutputMuted(true)]
        );
        // Less than one of the server's steps is silence too.
        assert_eq!(
            state.slide_output(0.000_01),
            [Command::SetOutputVolume(0.0), Command::SetOutputMuted(true)]
        );
        for command in state.slide_output(0.0) {
            state.predict(&command);
        }
        assert_eq!(state.output, Some(output(0.0, true)));
        assert_eq!(state.slide_output(0.0), [Command::SetOutputVolume(0.0)]);
        assert_eq!(
            state.slide_output(0.2),
            [
                Command::SetOutputVolume(0.2),
                Command::SetOutputMuted(false)
            ]
        );

        assert_eq!(
            state.slide_input(0.8),
            [Command::SetInputVolume(0.8), Command::SetInputMuted(false)]
        );
        assert_eq!(State::default().slide_output(0.5), []);
        assert_eq!(State::default().slide_input(0.5), []);
    }

    #[test]
    fn the_slider_icon_toggles_mute_and_never_unmutes_into_silence() {
        let mut state = State {
            output: Some(output(0.4, false)),
            input: Some(Input {
                volume: 0.0,
                muted: true,
            }),
            ..State::default()
        };
        assert_eq!(state.click_output_icon(), [Command::SetOutputMuted(true)]);
        state.predict(&Command::SetOutputMuted(true));
        assert_eq!(state.click_output_icon(), [Command::SetOutputMuted(false)]);
        state.predict(&Command::SetOutputVolume(0.0));
        assert_eq!(
            state.click_output_icon(),
            [
                Command::SetOutputVolume(UNMUTE_DEFAULT_VOLUME),
                Command::SetOutputMuted(false)
            ]
        );
        assert_eq!(
            state.click_input_icon(),
            [
                Command::SetInputVolume(UNMUTE_DEFAULT_VOLUME),
                Command::SetInputMuted(false)
            ]
        );
        assert_eq!(State::default().click_output_icon(), []);
        assert_eq!(State::default().click_input_icon(), []);
    }

    #[test]
    fn predicted_volumes_stay_within_what_the_backend_sets() {
        let mut state = State {
            output: Some(output(0.4, false)),
            ..State::default()
        };
        state.predict(&Command::SetOutputVolume(9.0));
        assert_eq!(state.output, Some(output(MAX_AMPLIFIED_VOLUME, false)));
        state.predict(&Command::SetOutputVolume(-1.0));
        assert_eq!(state.output, Some(output(0.0, false)));
    }

    #[test]
    fn the_input_shows_only_while_something_records() {
        let mut state = State {
            input: Some(Input {
                volume: 0.5,
                muted: false,
            }),
            ..State::default()
        };
        assert!(!state.shows_input());
        state.recording = true;
        assert!(state.shows_input());
        state.input = None;
        assert!(!state.shows_input());
    }

    #[test]
    fn volume_keys_step_and_stop_at_the_ends() {
        let mut state = State {
            output: Some(output(0.97, false)),
            ..State::default()
        };
        assert_eq!(
            state.raise_output(),
            Some(vec![Command::SetOutputVolume(1.0)])
        );
        state.predict(&Command::SetOutputVolume(1.0));
        assert_eq!(state.raise_output(), Some(vec![]));
        state.predict(&Command::SetOutputVolume(0.5));
        assert_eq!(
            state.lower_output(),
            Some(vec![Command::SetOutputVolume(0.5 - VOLUME_STEP)])
        );
        assert_eq!(
            state.toggle_output_mute(),
            Some(vec![Command::SetOutputMuted(true)])
        );
        assert_eq!(State::default().raise_output(), None);
        assert_eq!(State::default().lower_output(), None);
    }

    #[test]
    fn volume_down_mutes_on_reaching_silence() {
        // Within a step of 0, and less than one of the server's steps above it.
        for volume in [VOLUME_STEP, 0.03, 0.0, VOLUME_STEP + VOLUME_UNIT / 2.0] {
            let state = State {
                output: Some(output(volume, false)),
                ..State::default()
            };
            assert_eq!(
                state.lower_output(),
                Some(vec![
                    Command::SetOutputVolume(0.0),
                    Command::SetOutputMuted(true)
                ]),
                "from {volume}"
            );
        }
    }

    #[test]
    fn a_volume_key_first_unmutes() {
        let mut state = State {
            output: Some(output(0.4, true)),
            ..State::default()
        };
        assert_eq!(
            state.raise_output(),
            Some(vec![Command::SetOutputMuted(false)])
        );
        assert_eq!(
            state.lower_output(),
            Some(vec![Command::SetOutputMuted(false)])
        );
        for command in state.raise_output().unwrap() {
            state.predict(&command);
        }
        assert_eq!(state.output, Some(output(0.4, false)));
        assert_eq!(
            state.raise_output(),
            Some(vec![Command::SetOutputVolume(0.4 + VOLUME_STEP)])
        );

        // Above 100% too.
        state.output = Some(output(1.3, true));
        assert_eq!(
            state.raise_output(),
            Some(vec![Command::SetOutputMuted(false)])
        );
    }

    #[test]
    fn muted_silence_takes_volume_up_to_be_heard() {
        let mut state = State {
            output: Some(output(0.0, true)),
            ..State::default()
        };
        assert_eq!(
            state.raise_output(),
            Some(vec![
                Command::SetOutputVolume(VOLUME_STEP),
                Command::SetOutputMuted(false)
            ])
        );
        assert_eq!(state.lower_output(), Some(vec![]));
        for command in state.raise_output().unwrap() {
            state.predict(&command);
        }
        assert_eq!(state.output, Some(output(VOLUME_STEP, false)));
    }

    #[test]
    fn volume_up_leaves_a_volume_above_100_percent_alone() {
        let state = State {
            output: Some(output(1.3, false)),
            ..State::default()
        };
        assert_eq!(state.raise_output(), Some(vec![]));
        let lower = 1.3 - VOLUME_STEP;
        assert_eq!(
            state.lower_output(),
            Some(vec![Command::SetOutputVolume(lower)])
        );
    }

    #[test]
    fn selecting_a_device_moves_the_active_mark() {
        let device = |name: &str, active| Device {
            name: name.to_owned(),
            description: name.to_uppercase(),
            active,
        };
        let mut state = State {
            outputs: vec![device("speakers", true), device("hdmi", false)],
            ..State::default()
        };
        state.predict(&Command::SelectOutput("hdmi".to_owned()));
        assert_eq!(
            state.outputs,
            [device("speakers", false), device("hdmi", true)]
        );
        // An unknown name changes nothing.
        state.predict(&Command::SelectOutput("gone".to_owned()));
        assert!(state.outputs[1].active);
    }
}
