// SPDX-License-Identifier: GPL-3.0-or-later

//! Reading values that came over D-Bus.

use std::collections::HashMap;

use zbus::{OwnedVariant, Variant};

pub type Properties = HashMap<String, OwnedVariant>;

/// The property called `name`, if it is there and of exactly the type `T`.
/// Where senders do not agree on a type, use the functions further down.
pub fn read<T: TryFrom<OwnedVariant>>(properties: &Properties, name: &str) -> Option<T> {
    T::try_from(plain(properties.get(name)?).try_to_owned().ok()?).ok()
}

pub fn flag(properties: &Properties, name: &str) -> bool {
    read(properties, name).unwrap_or(false)
}

/// A string that says something.
pub fn non_empty(properties: &Properties, name: &str) -> Option<String> {
    read(properties, name).filter(|text: &String| !text.is_empty())
}

/// What a variant holds, past any variants it is wrapped in.
pub fn plain<'a, 'v>(value: &'a Variant<'v>) -> &'a Variant<'v> {
    match value {
        Variant::Variant(inner) => plain(inner),
        other => other,
    }
}

pub fn boolean(value: &Variant<'_>) -> Option<bool> {
    match plain(value) {
        Variant::Bool(value) => Some(*value),
        _ => None,
    }
}

/// An integer of any width.
pub fn integer(value: &Variant<'_>) -> Option<i64> {
    match *plain(value) {
        Variant::U8(value) => Some(value.into()),
        Variant::I16(value) => Some(value.into()),
        Variant::U16(value) => Some(value.into()),
        Variant::I32(value) => Some(value.into()),
        Variant::U32(value) => Some(value.into()),
        Variant::I64(value) => Some(value),
        Variant::U64(value) => value.try_into().ok(),
        _ => None,
    }
}

/// A string or an object path.
pub fn text(value: &Variant<'_>) -> Option<String> {
    match plain(value) {
        Variant::Str(value) => Some(value.as_str().to_owned()),
        Variant::ObjectPath(value) => Some(value.as_str().to_owned()),
        _ => None,
    }
}

pub fn texts(value: &Variant<'_>) -> Option<Vec<String>> {
    match plain(value) {
        Variant::Array(values) => values.inner().iter().map(text).collect(),
        _ => None,
    }
}

pub fn bytes(value: &Variant<'_>) -> Option<Vec<u8>> {
    match plain(value) {
        Variant::Array(values) => values
            .inner()
            .iter()
            .map(|value| match value {
                Variant::U8(byte) => Some(*byte),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_property_has_to_be_of_the_type_asked_for() {
        let properties = Properties::from([
            ("Name".to_owned(), Variant::from("x").try_into().unwrap()),
            ("Empty".to_owned(), Variant::from("").try_into().unwrap()),
            ("Level".to_owned(), Variant::U8(3).try_into().unwrap()),
        ]);
        assert_eq!(read(&properties, "Name"), Some("x".to_owned()));
        assert_eq!(read(&properties, "Level"), Some(3u8));
        assert_eq!(read::<u32>(&properties, "Level"), None);
        assert_eq!(read::<String>(&properties, "Missing"), None);
        assert_eq!(non_empty(&properties, "Name"), Some("x".to_owned()));
        assert_eq!(non_empty(&properties, "Empty"), None);
        assert!(!flag(&properties, "Level"));
    }

    #[test]
    fn a_property_is_read_past_the_variants_it_is_wrapped_in() {
        let wrapped = |value: Variant<'static>| Variant::Variant(Box::new(value)).try_into();
        let properties = Properties::from([
            ("Name".to_owned(), wrapped(Variant::from("x")).unwrap()),
            ("Shown".to_owned(), wrapped(Variant::Bool(true)).unwrap()),
        ]);
        assert_eq!(read(&properties, "Name"), Some("x".to_owned()));
        assert!(flag(&properties, "Shown"));
    }

    #[test]
    fn values_are_read_whatever_their_width_and_wrapping() {
        let wrapped = Variant::Variant(Box::new(Variant::U16(7)));
        assert_eq!(integer(&wrapped), Some(7));
        assert_eq!(integer(&Variant::U64(u64::MAX)), None);
        assert_eq!(integer(&Variant::from("7")), None);
        assert_eq!(bytes(&Variant::from(vec![1u8, 2])), Some(vec![1, 2]));
        assert_eq!(bytes(&Variant::from(vec!["a"])), None);
        assert_eq!(
            texts(&Variant::from(vec!["a", "b"])),
            Some(vec!["a".to_owned(), "b".to_owned()])
        );
    }
}
