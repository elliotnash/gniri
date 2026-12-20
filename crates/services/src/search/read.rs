// SPDX-License-Identifier: GPL-3.0-or-later

//! Makes sense of what providers say of their results.

use zbus::Variant;

use super::{Image, ResultItem};
use crate::values::{Properties, non_empty};

/// The picture a serialised `GIcon` stands for (`g_icon_serialize`): a
/// themed icon's first name, or a file. Emblems and embedded image files
/// are not shown.
fn serialized_icon(value: &Variant<'_>) -> Option<Image> {
    // The dictionary's own variant may or may not have been taken off.
    let value = match value {
        Variant::Variant(inner) => inner,
        other => other,
    };
    let Variant::Structure(icon) = value else {
        return None;
    };
    let [Variant::Str(kind), Variant::Variant(data)] = icon.fields() else {
        return None;
    };
    match (kind.as_str(), &**data) {
        ("themed", Variant::Array(names)) => names.iter().find_map(|name| match name {
            Variant::Str(name) if !name.is_empty() => Some(Image::Name(name.to_string())),
            _ => None,
        }),
        ("file", Variant::Str(address)) => Image::from_hint(address.as_str()),
        _ => None,
    }
}

/// The picture a `gicon` string stands for (`g_icon_new_for_string`): a
/// path, a `file:` address, an icon name, or GIO's own way of writing a
/// themed icon with several names, of which the first counts.
fn icon_from_string(text: &str) -> Option<Image> {
    match text.strip_prefix(". GThemedIcon ") {
        Some(names) => names
            .split_whitespace()
            .next()
            .map(|name| Image::Name(name.to_owned())),
        None => Image::from_hint(text),
    }
}

/// `RemoteSearchProvider.createIcon`: the first of `icon`, `gicon` and
/// `icon-data` that is there decides.
fn meta_icon(meta: &Properties) -> Option<Image> {
    if let Some(icon) = meta.get("icon") {
        return serialized_icon(icon);
    }
    if let Some(text) = non_empty(meta, "gicon") {
        return icon_from_string(&text);
    }
    meta.get("icon-data")
        .and_then(|data| Image::from_pixels(data))
}

/// The results `metas` describe, one for each of `ids` in order
/// (`SearchResultsBase._ensureResultActors`). As in GNOME Shell an answer
/// with the wrong number of entries, or with an entry that has no name or
/// no id, is no answer at all.
pub fn results(ids: &[String], metas: &[Properties]) -> Result<Vec<ResultItem>, String> {
    if metas.len() != ids.len() {
        return Err(format!(
            "expected {} result metas but got {}",
            ids.len(),
            metas.len()
        ));
    }
    ids.iter()
        .zip(metas)
        .map(|(id, meta)| {
            let name = non_empty(meta, "name");
            match (name, non_empty(meta, "id")) {
                (Some(name), Some(_)) => Ok(ResultItem {
                    id: id.clone(),
                    name,
                    description: non_empty(meta, "description"),
                    icon: meta_icon(meta),
                    clipboard_text: non_empty(meta, "clipboardText"),
                }),
                _ => Err("a result meta without a name or an id".to_owned()),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use zbus::{Array, OwnedVariant, Structure};

    use super::*;

    fn themed(names: &[&str]) -> Variant<'static> {
        let names: Vec<String> = names.iter().map(|&name| name.to_owned()).collect();
        Variant::from(Structure::from((
            "themed".to_owned(),
            Variant::from(Array::from(names)),
        )))
    }

    fn owned(value: Variant<'static>) -> OwnedVariant {
        value.try_into().unwrap()
    }

    fn meta(entries: Vec<(&str, Variant<'static>)>) -> Properties {
        entries
            .into_iter()
            .map(|(key, value)| (key.to_owned(), owned(value)))
            .collect()
    }

    #[test]
    fn decodes_serialised_icons() {
        let name = |name: &str| Some(Image::Name(name.to_owned()));
        assert_eq!(
            serialized_icon(&themed(&["folder-symbolic", "folder"])),
            name("folder-symbolic")
        );
        // Still wrapped in the dictionary's variant.
        assert_eq!(
            serialized_icon(&Variant::Variant(Box::new(themed(&["folder"])))),
            name("folder")
        );
        assert_eq!(serialized_icon(&themed(&[])), None);
        let file = Variant::from(Structure::from((
            "file".to_owned(),
            Variant::from("file:///tmp/a%20picture.png".to_owned()),
        )));
        assert_eq!(
            serialized_icon(&file),
            Some(Image::File("/tmp/a picture.png".into()))
        );
        let bytes = Variant::from(Structure::from((
            "bytes".to_owned(),
            Variant::from(Array::from(vec![1u8, 2, 3])),
        )));
        assert_eq!(serialized_icon(&bytes), None);
        assert_eq!(serialized_icon(&Variant::from("folder".to_owned())), None);
    }

    #[test]
    fn decodes_icons_written_as_text() {
        let name = |name: &str| Some(Image::Name(name.to_owned()));
        assert_eq!(
            icon_from_string("org.gnome.Software"),
            name("org.gnome.Software")
        );
        assert_eq!(
            icon_from_string(". GThemedIcon text-x-generic text-x-generic-symbolic"),
            name("text-x-generic")
        );
        assert_eq!(icon_from_string(". GThemedIcon "), None);
        assert_eq!(
            icon_from_string("/usr/share/icons/a.png"),
            Some(Image::File("/usr/share/icons/a.png".into()))
        );
        assert_eq!(
            icon_from_string("file:///tmp/b.png"),
            Some(Image::File("/tmp/b.png".into()))
        );
        assert_eq!(icon_from_string(""), None);
    }

    fn icon_data(width: i32, bits: i32, data: Vec<u8>) -> Variant<'static> {
        Variant::from(Structure::from((
            width,
            1i32,
            width * 4,
            true,
            bits,
            4i32,
            data,
        )))
    }

    #[test]
    fn the_first_kind_of_icon_a_result_has_decides() {
        let pixels = meta(vec![("icon-data", icon_data(2, 8, vec![0; 8]))]);
        let Some(Image::Pixels(decoded)) = meta_icon(&pixels) else {
            panic!("no pixels from {pixels:?}");
        };
        assert_eq!(
            (decoded.width, decoded.height, decoded.rowstride),
            (2, 1, 8)
        );
        assert!(decoded.has_alpha);

        assert_eq!(
            meta_icon(&meta(vec![("icon-data", icon_data(2, 16, vec![0; 8]))])),
            None,
            "16 bits per sample"
        );
        assert_eq!(
            meta_icon(&meta(vec![("icon-data", icon_data(2, 8, vec![0; 7]))])),
            None,
            "too few bytes"
        );

        let all = meta(vec![
            ("icon", themed(&["first"])),
            ("gicon", Variant::from("second".to_owned())),
            ("icon-data", icon_data(2, 8, vec![0; 8])),
        ]);
        assert_eq!(meta_icon(&all), Some(Image::Name("first".to_owned())));
        let two = meta(vec![
            ("gicon", Variant::from("second".to_owned())),
            ("icon-data", icon_data(2, 8, vec![0; 8])),
        ]);
        assert_eq!(meta_icon(&two), Some(Image::Name("second".to_owned())));
        assert_eq!(meta_icon(&Properties::new()), None);
    }

    #[test]
    fn results_follow_the_ids_and_a_faulty_answer_gives_none() {
        let text = |text: &str| Variant::from(text.to_owned());
        let ids = ["a".to_owned(), "b".to_owned()];
        let metas = [
            meta(vec![
                ("id", text("a")),
                ("name", text("First")),
                ("description", text("Of two")),
                ("gicon", text("folder")),
            ]),
            meta(vec![
                ("id", text("b")),
                ("name", text("Second")),
                ("description", text("")),
                ("clipboardText", text("2")),
            ]),
        ];
        assert_eq!(
            results(&ids, &metas).unwrap(),
            [
                ResultItem {
                    id: "a".to_owned(),
                    name: "First".to_owned(),
                    description: Some("Of two".to_owned()),
                    icon: Some(Image::Name("folder".to_owned())),
                    clipboard_text: None,
                },
                ResultItem {
                    id: "b".to_owned(),
                    name: "Second".to_owned(),
                    description: None,
                    icon: None,
                    clipboard_text: Some("2".to_owned()),
                },
            ]
        );

        assert!(results(&ids, &metas[..1]).is_err(), "one meta short");
        let nameless = [metas[0].clone(), meta(vec![("id", text("b"))])];
        assert!(results(&ids, &nameless).is_err());
        let without_id = [metas[0].clone(), meta(vec![("name", text("Second"))])];
        assert!(results(&ids, &without_id).is_err());
        assert_eq!(results(&[], &[]).unwrap(), []);
    }
}
