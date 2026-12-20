// SPDX-License-Identifier: GPL-3.0-or-later

//! Makes sense of what items and their applications say of themselves.

use std::collections::HashMap;
use std::sync::Arc;

use serde::Deserialize;
use zbus::{OwnedObjectPath, OwnedVariant, Variant, as_variant};

use super::{Icon, Item, MenuItem, Pixmap, Status, Toggle, Tooltip};
use crate::process_app;
use crate::values::{boolean, bytes, integer, plain, text};

/// A picture in the protocol's form.
type RawPixmap = (i32, i32, Vec<u8>);
/// GetLayout's answer: a revision, and the root entry with its
/// properties and its children (each an entry of the same form).
pub(super) type Layout = (u32, (i32, HashMap<String, OwnedVariant>, Vec<OwnedVariant>));

/// An item's properties, as far as gniri reads them, decoded straight
/// from the reply (a pixmap would otherwise be a variant for each byte).
/// One that sends a property of another type than the specification's is
/// read through [`loose_properties`] instead.
#[derive(Debug, Default, Deserialize, zbus::Type)]
#[zbus(signature = "a{sv}")]
#[serde(default, rename_all = "PascalCase")]
pub(super) struct Properties {
    #[serde(with = "as_variant::optional")]
    id: Option<String>,
    #[serde(with = "as_variant::optional")]
    title: Option<String>,
    #[serde(with = "as_variant::optional")]
    status: Option<String>,
    #[serde(with = "as_variant::optional")]
    icon_theme_path: Option<String>,
    #[serde(with = "as_variant::optional")]
    icon_name: Option<String>,
    #[serde(with = "as_variant::optional")]
    icon_pixmap: Option<Vec<RawPixmap>>,
    #[serde(with = "as_variant::optional")]
    attention_icon_name: Option<String>,
    #[serde(with = "as_variant::optional")]
    attention_icon_pixmap: Option<Vec<RawPixmap>>,
    #[serde(with = "as_variant::optional")]
    tool_tip: Option<(String, Vec<RawPixmap>, String, String)>,
    #[serde(with = "as_variant::optional")]
    item_is_menu: Option<bool>,
    #[serde(with = "as_variant::optional")]
    menu: Option<OwnedObjectPath>,
    #[serde(rename = "XAyatanaLabel", with = "as_variant::optional")]
    label: Option<String>,
}

/// `a(iiay)`, read loosely.
fn loose_pixmaps(value: &Variant<'_>) -> Vec<RawPixmap> {
    let Variant::Array(array) = plain(value) else {
        return Vec::new();
    };
    array
        .inner()
        .iter()
        .filter_map(|pixmap| match plain(pixmap) {
            Variant::Structure(fields) => match fields.fields() {
                [width, height, data] => Some((
                    i32::try_from(integer(width)?).ok()?,
                    i32::try_from(integer(height)?).ok()?,
                    bytes(data)?,
                )),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// The properties of an item that sends some of them in a type of its own
/// choosing: what can be made sense of is kept.
pub(super) fn loose_properties(all: &HashMap<String, OwnedVariant>) -> Properties {
    let get = |name: &str| all.get(name).map(|value| &**value);
    let string = |name: &str| get(name).and_then(text);
    let pixmaps = |name: &str| get(name).map(loose_pixmaps);
    let tool_tip = get("ToolTip").and_then(|value| match plain(value) {
        Variant::Structure(fields) => match fields.fields() {
            [_icon, _pixmaps, title, text_] => {
                Some((String::new(), Vec::new(), text(title)?, text(text_)?))
            }
            _ => None,
        },
        // Some send only a text.
        other => text(other).map(|title| (String::new(), Vec::new(), title, String::new())),
    });
    Properties {
        id: string("Id"),
        title: string("Title"),
        status: string("Status"),
        icon_theme_path: string("IconThemePath"),
        icon_name: string("IconName"),
        icon_pixmap: pixmaps("IconPixmap"),
        attention_icon_name: string("AttentionIconName"),
        attention_icon_pixmap: pixmaps("AttentionIconPixmap"),
        tool_tip,
        item_is_menu: get("ItemIsMenu").and_then(boolean),
        menu: string("Menu").and_then(|path| OwnedObjectPath::try_from(path).ok()),
        label: string("XAyatanaLabel"),
    }
}

fn icon(name: Option<String>, pixmaps: Option<Vec<RawPixmap>>) -> Icon {
    Icon {
        name: name.filter(|name| !name.trim().is_empty()),
        pixmaps: pixmaps
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(width, height, data)| Pixmap::new(width, height, data))
            .map(Arc::new)
            .collect(),
    }
}

/// The menu's object path, unless it says there is none.
pub(super) fn menu_path(properties: &Properties) -> Option<String> {
    let path = properties.menu.as_ref()?.as_str();
    (path != "/" && path != "/NO_DBUSMENU").then(|| path.to_owned())
}

/// The item that `properties` describe, without what is learned
/// elsewhere (its methods, its process).
pub(super) fn item_of(key: &str, properties: Properties) -> Item {
    let non_empty = |text: Option<String>| text.filter(|text| !text.trim().is_empty());
    let tooltip = properties
        .tool_tip
        .map(|(_icon, _pixmaps, title, text)| Tooltip { title, text })
        .filter(|tooltip| !tooltip.is_empty());
    Item {
        key: key.to_owned(),
        id: properties.id.unwrap_or_default(),
        title: properties.title.unwrap_or_default(),
        status: properties
            .status
            .as_deref()
            .map_or(Status::Active, Status::from_property),
        icon: icon(properties.icon_name, properties.icon_pixmap),
        attention_icon: icon(
            properties.attention_icon_name,
            properties.attention_icon_pixmap,
        ),
        icon_theme_path: non_empty(properties.icon_theme_path),
        tooltip,
        label: non_empty(properties.label),
        item_is_menu: properties.item_is_menu.unwrap_or(false),
        ..Item::default()
    }
}

/// One entry of a menu from GetLayout's `(ia{sv}av)`.
pub(super) fn menu_item(value: &Variant<'_>) -> Option<MenuItem> {
    let Variant::Structure(fields) = plain(value) else {
        return None;
    };
    let [id, properties, children] = fields.fields() else {
        return None;
    };
    let mut item = MenuItem {
        id: i32::try_from(integer(id)?).ok()?,
        ..MenuItem::default()
    };
    let mut toggle_type = None;
    let mut toggle_state = 0;
    if let Variant::Dict(properties) = plain(properties) {
        for (name, value) in properties.iter() {
            let Some(name) = text(name) else { continue };
            match name.as_str() {
                "type" => item.separator = text(value).as_deref() == Some("separator"),
                "label" => item.label = text(value).unwrap_or_default(),
                "enabled" => item.enabled = boolean(value).unwrap_or(true),
                "visible" => item.visible = boolean(value).unwrap_or(true),
                "icon-name" => item.icon_name = text(value).filter(|name| !name.is_empty()),
                "icon-data" => {
                    item.icon_data = bytes(value).filter(|data| !data.is_empty()).map(Arc::new);
                }
                "toggle-type" => toggle_type = text(value),
                "toggle-state" => toggle_state = integer(value).unwrap_or(0),
                "children-display" => item.submenu = text(value).as_deref() == Some("submenu"),
                _ => {}
            }
        }
    }
    item.toggle = match toggle_type.as_deref() {
        Some("checkmark") => Toggle::Check(toggle_state == 1),
        Some("radio") => Toggle::Radio(toggle_state == 1),
        _ => Toggle::None,
    };
    if let Variant::Array(children) = plain(children) {
        item.children = children.inner().iter().filter_map(menu_item).collect();
    }
    Some(item)
}

/// The names in an introspection's `interface` called `interface`.
pub(super) fn methods(xml: &str, interface: &str) -> Vec<String> {
    // Introspection data has a DOCTYPE, which the parser refuses unless
    // told otherwise.
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..roxmltree::ParsingOptions::default()
    };
    let Ok(document) = roxmltree::Document::parse_with_options(xml, options) else {
        return Vec::new();
    };
    document
        .descendants()
        .filter(|node| node.has_tag_name("interface") && node.attribute("name") == Some(interface))
        .flat_map(|node| node.children())
        .filter(|node| node.has_tag_name("method"))
        .filter_map(|node| node.attribute("name").map(str::to_owned))
        .collect()
}

/// The names a process's application may go by: its sandbox's, its
/// systemd unit's and its command's.
pub(super) fn process_names(pid: u32) -> Vec<String> {
    let line = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let arguments: Vec<String> = line
        .split(|byte| *byte == 0)
        .filter(|argument| !argument.is_empty())
        .map(|argument| String::from_utf8_lossy(argument).into_owned())
        .collect();
    process_app::sandboxed(pid)
        .into_iter()
        .chain(process_app::of_unit(pid))
        .chain(command_name(&arguments))
        .collect()
}

/// The names an item's application may go by: its process's, then what
/// it calls itself.
pub(super) fn hints(process_names: &[String], item: &Item) -> Vec<String> {
    let mut hints: Vec<String> = Vec::new();
    for name in process_names.iter().chain([&item.id, &item.title]) {
        if !name.trim().is_empty() && !hints.contains(name) {
            hints.push(name.clone());
        }
    }
    hints
}

/// Where an item is that registered as `service` from the connection
/// `sender`: its bus name and object path. `service` is a bus name, with
/// the item at the protocol's path, or (as libappindicator does it) an
/// object path on the sender's own connection. A watcher's list gives
/// both together, the name and then the path.
pub(super) fn locate(service: &str, sender: Option<&str>) -> Option<(String, String)> {
    const DEFAULT_PATH: &str = "/StatusNotifierItem";
    if service.starts_with('/') {
        return Some((sender?.to_owned(), service.to_owned()));
    }
    match service.find('/') {
        Some(slash) if slash > 0 => {
            Some((service[..slash].to_owned(), service[slash..].to_owned()))
        }
        Some(_) => None,
        None if service.is_empty() => None,
        None => Some((service.to_owned(), DEFAULT_PATH.to_owned())),
    }
}

/// The command's name in a process's command line: its program's, or
/// for an interpreter the script's.
fn command_name(arguments: &[String]) -> Option<String> {
    const INTERPRETERS: [&str; 8] = [
        "python", "perl", "ruby", "node", "sh", "bash", "java", "gjs",
    ];
    let base = |argument: &str| {
        argument
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
    };
    let program = base(arguments.first()?)?;
    let interpreted = INTERPRETERS.iter().any(|interpreter| {
        program
            .strip_prefix(interpreter)
            .is_some_and(|version| version.chars().all(|c| c.is_ascii_digit() || c == '.'))
    });
    if interpreted {
        arguments[1..]
            .iter()
            .find(|argument| !argument.starts_with('-'))
            .and_then(|script| base(script))
    } else {
        Some(program)
    }
}

#[cfg(test)]
mod tests {
    use super::super::backend::ITEM;
    use super::*;

    #[test]
    fn a_service_is_a_bus_name_or_a_path_on_the_sender() {
        assert_eq!(
            locate("org.kde.StatusNotifierItem-12-1", Some(":1.4")),
            Some((
                "org.kde.StatusNotifierItem-12-1".to_owned(),
                "/StatusNotifierItem".to_owned()
            ))
        );
        assert_eq!(
            locate("/org/ayatana/NotificationItem/solaar", Some(":1.4")),
            Some((
                ":1.4".to_owned(),
                "/org/ayatana/NotificationItem/solaar".to_owned()
            ))
        );
        // As a watcher lists them.
        assert_eq!(
            locate(":1.4/org/ayatana/NotificationItem/solaar", None),
            Some((
                ":1.4".to_owned(),
                "/org/ayatana/NotificationItem/solaar".to_owned()
            ))
        );
        assert_eq!(locate("/a/path", None), None);
        assert_eq!(locate("", Some(":1.4")), None);
    }

    #[test]
    fn a_command_is_named_by_its_script_under_an_interpreter() {
        let line = |words: &[&str]| {
            words
                .iter()
                .map(|word| (*word).to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            command_name(&line(&[
                "/usr/bin/python3",
                "-s",
                "/usr/bin/solaar",
                "--window=hide"
            ]))
            .as_deref(),
            Some("solaar")
        );
        assert_eq!(
            command_name(&line(&["/opt/Beeper/beeper", "--no-sandbox"])).as_deref(),
            Some("beeper")
        );
        assert_eq!(
            command_name(&line(&["pythonista"])).as_deref(),
            Some("pythonista")
        );
        assert_eq!(command_name(&[]), None);
    }

    #[test]
    fn an_introspection_lists_an_interfaces_methods() {
        let xml = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN"
          "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
          <node>
            <interface name="org.freedesktop.DBus.Properties">
              <method name="Get"/>
            </interface>
            <interface name="org.kde.StatusNotifierItem">
              <method name="Scroll"><arg type="i"/><arg type="s"/></method>
              <method name="SecondaryActivate"/>
              <property name="Id" type="s" access="read"/>
            </interface>
          </node>"#;
        assert_eq!(methods(xml, ITEM), ["Scroll", "SecondaryActivate"]);
        assert!(methods("not xml", ITEM).is_empty());
    }

    #[test]
    fn a_menu_says_none_in_two_ways() {
        let with = |path: &str| Properties {
            menu: Some(OwnedObjectPath::try_from(path).unwrap()),
            ..Properties::default()
        };
        assert_eq!(menu_path(&with("/MenuBar")).as_deref(), Some("/MenuBar"));
        assert_eq!(menu_path(&with("/")), None);
        assert_eq!(menu_path(&with("/NO_DBUSMENU")), None);
        assert_eq!(menu_path(&Properties::default()), None);
    }
}
