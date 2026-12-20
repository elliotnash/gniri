// SPDX-License-Identifier: GPL-3.0-or-later

//! What kind of device BlueZ describes, by gnome-bluetooth's rules
//! (`bluetooth-device.c`, `bluetooth-utils.c`): the icon it gets and whether
//! it has anything to connect to.

/// Port of `update_connectable` in `bluetooth-device.c`: the device has a
/// profile that connecting to makes use of.
pub fn connectable(uuids: &[String]) -> bool {
    uuids.iter().any(|uuid| is_connectable(uuid))
}

/// Port of `bluetooth_uuid_to_string` in `bluetooth-utils.c`, for the
/// profiles in `connectable_uuids` only.
fn is_connectable(uuid: &str) -> bool {
    const MIDI: &str = "03B80E5A-EDE8-4B33-A751-6CE34EC4C700";
    // The library reads these as vendor numbers, none of which connects.
    const CUSTOM_SUFFIX: &str = "-0000-1000-8000-0002ee000002";

    if uuid.eq_ignore_ascii_case(MIDI) {
        return true;
    }
    if uuid.ends_with(CUSTOM_SUFFIX) {
        return false;
    }
    // As the library does, only the first group is looked at.
    let short = uuid.split('-').next().unwrap_or_default();
    u32::from_str_radix(short, 16).is_ok_and(|profile| CONNECTABLE.contains(&profile))
}

/// `connectable_uuids` in `bluetooth-device.c`, by number.
const CONNECTABLE: [u32; 10] = [
    0x1108, // HSP
    0x110A, // AudioSource
    0x110B, // AudioSink
    0x110C, // A/V_RemoteControlTarget
    0x110E, // A/V_RemoteControl
    0x1112, // Headset_-_AG
    0x111E, // Handsfree
    0x111F, // HandsfreeAudioGateway
    0x1124, // HumanInterfaceDeviceService
    0x1812, // Human Interface Device (Bluetooth LE)
];

/// `BluetoothType`, as far as the icon depends on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Headset,
    Headphones,
    OtherAudio,
    Display,
    Scanner,
    Mouse,
    /// Any type without an icon of its own.
    Other,
}

/// Port of `bluetooth_appearance_to_type` in `bluetooth-utils.c`.
fn appearance_kind(appearance: u16) -> Option<Kind> {
    match (appearance & 0xffc0) >> 6 {
        // Phone, computer.
        0x01 | 0x02 => Some(Kind::Other),
        0x05 => Some(Kind::Display),
        0x0a => Some(Kind::OtherAudio),
        0x0b => Some(Kind::Scanner),
        // HID.
        0x0f => match appearance & 0x3f {
            0x02 => Some(Kind::Mouse),
            0x08 => Some(Kind::Scanner),
            // Keyboard, joypads, tablet.
            0x01 | 0x03 | 0x04 | 0x05 => Some(Kind::Other),
            _ => None,
        },
        // Speakers.
        0x21 => Some(Kind::Other),
        // Audio.
        0x25 => match appearance & 0x3f {
            0x01 | 0x02 | 0x04 => Some(Kind::Headset),
            0x03 => Some(Kind::Headphones),
            _ => Some(Kind::OtherAudio),
        },
        _ => None,
    }
}

/// Port of `bluetooth_class_to_type` in `bluetooth-utils.c`.
fn class_kind(class: u32) -> Option<Kind> {
    match (class & 0x1f00) >> 8 {
        // Computer, network.
        0x01 | 0x03 => Some(Kind::Other),
        // Phones and modems.
        0x02 => match (class & 0xfc) >> 2 {
            0x01..=0x05 => Some(Kind::Other),
            _ => None,
        },
        0x04 => match (class & 0xfc) >> 2 {
            0x01 | 0x02 => Some(Kind::Headset),
            0x06 => Some(Kind::Headphones),
            // Speakers; VCR, video camera, camcorder.
            0x05 | 0x0b | 0x0c | 0x0d => Some(Kind::Other),
            _ => Some(Kind::OtherAudio),
        },
        0x05 => match (class & 0xc0) >> 6 {
            // Joypads and remote controls.
            0x00 => match (class & 0x1e) >> 2 {
                0x01..=0x03 => Some(Kind::Other),
                _ => None,
            },
            // Keyboard.
            0x01 => Some(Kind::Other),
            0x02 => match (class & 0x1e) >> 2 {
                // Tablet.
                0x05 => Some(Kind::Other),
                _ => Some(Kind::Mouse),
            },
            _ => None,
        },
        0x06 => {
            if class & 0x80 != 0 {
                Some(Kind::Other) // Printer.
            } else if class & 0x40 != 0 {
                Some(Kind::Scanner)
            } else if class & 0x20 != 0 {
                Some(Kind::Other) // Camera.
            } else if class & 0x10 != 0 {
                Some(Kind::Display)
            } else {
                None
            }
        }
        // Wearable, toy.
        0x07 | 0x08 => Some(Kind::Other),
        _ => None,
    }
}

/// Port of `device_resolve_type_and_icon` and `icon_override` in
/// `bluetooth-client.c`: BlueZ's icon, except where the library knows
/// better ("audio-card, you're ugly"). The result is what
/// [`super::Device::icon`] holds, without "-symbolic".
///
/// Left out: the library names phones by maker, from the address
/// ("phone-apple-iphone"); no icon theme GNOME ships has such icons, so the
/// shell falls back to BlueZ's "phone" all the same.
pub fn icon(name: &str, bluez_icon: &str, class: u32, appearance: u16) -> String {
    if matches!(name, "ION iCade Game Controller" | "8Bitdo Zero GamePad") {
        return "input-gaming".to_owned();
    }
    let kind = appearance_kind(appearance).or_else(|| class_kind(class));
    let overridden = match kind {
        Some(Kind::Headset) => Some("audio-headset"),
        Some(Kind::Headphones) => Some("audio-headphones"),
        Some(Kind::OtherAudio) => Some("audio-speakers"),
        Some(Kind::Display) => Some("video-display"),
        Some(Kind::Scanner) => Some("scanner"),
        Some(Kind::Mouse) if name.to_lowercase().contains("tablet") => Some("input-tablet"),
        _ => None,
    };
    match overridden {
        Some(icon) => icon.to_owned(),
        None if bluez_icon.is_empty() => "bluetooth".to_owned(),
        None => bluez_icon.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Service class UUIDs.
    const AUDIO_SINK: &str = "0000110b-0000-1000-8000-00805f9b34fb";
    const HID: &str = "00001124-0000-1000-8000-00805f9b34fb";
    const HOGP: &str = "00001812-0000-1000-8000-00805f9b34fb";
    const OBEX_PUSH: &str = "00001105-0000-1000-8000-00805f9b34fb";
    const PNP: &str = "00001200-0000-1000-8000-00805f9b34fb";
    const BATTERY_SERVICE: &str = "0000180f-0000-1000-8000-00805f9b34fb";

    #[test]
    fn connectable_devices_have_an_audio_input_or_midi_profile() {
        let list = |uuids: &[&str]| {
            uuids
                .iter()
                .map(|uuid| (*uuid).to_owned())
                .collect::<Vec<_>>()
        };
        assert!(connectable(&list(&[PNP, AUDIO_SINK])));
        assert!(connectable(&list(&[HID])));
        assert!(connectable(&list(&[HOGP, BATTERY_SERVICE])));
        assert!(connectable(&list(&[
            "0000111E-0000-1000-8000-00805F9B34FB"
        ])));
        assert!(connectable(&list(&[
            "03b80e5a-ede8-4b33-a751-6ce34ec4c700"
        ])));

        assert!(!connectable(&[]));
        assert!(!connectable(&list(&[OBEX_PUSH, PNP, BATTERY_SERVICE])));
        // A vendor's own number that happens to read as a profile.
        assert!(!connectable(&list(&[
            "0000110b-0000-1000-8000-0002ee000002"
        ])));
        assert!(!connectable(&list(&["not-a-uuid", ""])));
    }

    #[test]
    fn icons_follow_the_type_then_bluez() {
        // Nothing known.
        assert_eq!(icon("", "", 0, 0), "bluetooth");
        // BlueZ's icon where the library has no better one: a phone, a
        // keyboard, loudspeakers.
        assert_eq!(icon("", "phone", 0x005a_020c, 0), "phone");
        assert_eq!(icon("", "input-keyboard", 0x0000_2540, 0), "input-keyboard");
        assert_eq!(icon("", "audio-card", 0x0024_0414, 0), "audio-card");
        // "audio-card, you're ugly".
        assert_eq!(icon("", "audio-card", 0x0024_0404, 0), "audio-headset");
        assert_eq!(icon("", "audio-card", 0x0024_0418, 0), "audio-headphones");
        assert_eq!(icon("", "audio-card", 0x0024_0428, 0), "audio-speakers");
        // The appearance (Bluetooth LE) wins over the class: a mouse.
        assert_eq!(icon("", "input-mouse", 0x0024_0418, 0x03c2), "input-mouse");
        // LE earbuds.
        assert_eq!(icon("", "", 0, 0x0941), "audio-headset");
        // A drawing tablet that says it is a mouse.
        let tablet = icon("Sketch Tablet 2", "input-mouse", 0x0000_2580, 0);
        assert_eq!(tablet, "input-tablet");
        let gamepad = icon("8Bitdo Zero GamePad", "input-keyboard", 0, 0);
        assert_eq!(gamepad, "input-gaming");
        // Imaging: a display, a scanner.
        assert_eq!(icon("", "", 0x0000_0610, 0), "video-display");
        assert_eq!(icon("", "", 0x0000_0640, 0), "scanner");
    }
}
