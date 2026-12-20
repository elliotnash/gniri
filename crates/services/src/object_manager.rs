// SPDX-License-Identifier: GPL-3.0-or-later

//! The objects a service exports through `org.freedesktop.DBus.ObjectManager`:
//! all of them at once, and then what its signals change.

use std::collections::HashMap;

use zbus::{Message, OwnedObjectPath};

use crate::bus::PROPERTIES;
use crate::values::Properties;

const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";

/// An object's interfaces, with the properties of each.
pub type Interfaces = HashMap<String, Properties>;

pub enum Change {
    Added {
        path: String,
        interfaces: Interfaces,
    },
    Removed {
        path: String,
        interfaces: Vec<String>,
    },
    /// Only the properties that changed.
    Properties {
        path: String,
        interface: String,
        properties: Properties,
    },
}

/// Everything the connection `owner` exports at and under `path`. A
/// connection's own name, unlike a service's, has the bus start nobody.
pub async fn objects(
    connection: &zbus::Connection,
    owner: &str,
    path: &str,
) -> zbus::Result<HashMap<OwnedObjectPath, Interfaces>> {
    connection
        .call_method(
            Some(owner),
            path,
            Some(OBJECT_MANAGER),
            "GetManagedObjects",
            &(),
        )
        .await?
        .body()
        .deserialize()
}

/// What `signal` says about the objects, if anything.
pub fn change(signal: &Message) -> Option<Change> {
    let header = signal.header();
    let body = signal.body();
    match (header.interface()?.as_str(), header.member()?.as_str()) {
        (OBJECT_MANAGER, "InterfacesAdded") => {
            let (path, interfaces): (OwnedObjectPath, Interfaces) = body.deserialize().ok()?;
            let path = path.as_str().to_owned();
            Some(Change::Added { path, interfaces })
        }
        (OBJECT_MANAGER, "InterfacesRemoved") => {
            let (path, interfaces): (OwnedObjectPath, Vec<String>) = body.deserialize().ok()?;
            let path = path.as_str().to_owned();
            Some(Change::Removed { path, interfaces })
        }
        (PROPERTIES, "PropertiesChanged") => {
            let (interface, properties, _invalidated): (String, Properties, Vec<String>) =
                body.deserialize().ok()?;
            Some(Change::Properties {
                path: header.path()?.as_str().to_owned(),
                interface,
                properties,
            })
        }
        _ => None,
    }
}
