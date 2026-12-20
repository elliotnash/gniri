// SPDX-License-Identifier: GPL-3.0-or-later

//! The hints of a `Notify` call, read from the bus.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use serde::de::{Deserialize, Deserializer, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use zbus::{Signature, Type};

use crate::picture::Pixels;
use crate::values::Properties;

/// The hints that hold a picture, by the names of each version of the
/// specification, newest first.
pub const PICTURES: [&str; 3] = ["image-data", "image_data", "icon_data"];

/// Pictures are read apart from the other hints: in a variant, each of
/// their bytes would take 64.
#[derive(Default)]
pub struct Hints {
    pub values: Properties,
    pub pictures: HashMap<String, Arc<Pixels>>,
}

impl Type for Hints {
    const SIGNATURE: &'static Signature = Properties::SIGNATURE;
}

impl<'de> Deserialize<'de> for Hints {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(HintsVisitor)
    }
}

struct HintsVisitor;

impl<'de> Visitor<'de> for HintsVisitor {
    type Value = Hints;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("hints")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Hints, A::Error> {
        let mut hints = Hints::default();
        while let Some(name) = map.next_key::<String>()? {
            if PICTURES.contains(&name.as_str()) {
                if let Picture(Some(pixels)) = map.next_value()? {
                    hints.pictures.insert(name, Arc::new(pixels));
                }
            } else {
                let value = map.next_value()?;
                hints.values.insert(name, value);
            }
        }
        Ok(hints)
    }
}

/// A variant, with the picture it holds if it is one.
struct Picture(Option<Pixels>);

impl<'de> Deserialize<'de> for Picture {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(PictureVisitor)
    }
}

struct PictureVisitor;

impl<'de> Visitor<'de> for PictureVisitor {
    type Value = Picture;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a variant")
    }

    /// A variant comes as its signature, then its value.
    fn visit_seq<A: SeqAccess<'de>>(self, mut variant: A) -> Result<Picture, A::Error> {
        let missing = || A::Error::custom("a variant without its value");
        let signature: Signature = variant.next_element()?.ok_or_else(missing)?;
        let pixels = if signature == Signature::Variant {
            variant.next_element::<Picture>()?.ok_or_else(missing)?.0
        } else if is_picture(&signature) {
            let (width, height, rowstride, has_alpha, bits, channels, Bytes(data)) =
                variant.next_element::<Fields>()?.ok_or_else(missing)?;
            Pixels::new((
                width.0,
                height.0,
                rowstride.0,
                has_alpha,
                bits.0,
                channels.0,
                data,
            ))
        } else {
            variant.next_element::<IgnoredAny>()?;
            None
        };
        Ok(Picture(pixels))
    }
}

type Fields = (Integer, Integer, Integer, bool, Integer, Integer, Bytes);

/// Whether a value of this type is a picture as GdkPixbuf sends it,
/// `(iiibiiay)`, with integers of any width.
fn is_picture(signature: &Signature) -> bool {
    let integer = |code: &u8| b"ynqiuxt".contains(code);
    match signature.to_string().as_bytes() {
        [
            b'(',
            width,
            height,
            rowstride,
            b'b',
            bits,
            channels,
            b'a',
            b'y',
            b')',
        ] => [width, height, rowstride, bits, channels]
            .into_iter()
            .all(integer),
        _ => false,
    }
}

/// An integer of any width. One beyond an `i64` is too large for anything
/// it may stand for.
struct Integer(i64);

impl<'de> Deserialize<'de> for Integer {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(IntegerVisitor)
    }
}

struct IntegerVisitor;

impl Visitor<'_> for IntegerVisitor {
    type Value = Integer;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an integer")
    }

    fn visit_i64<E>(self, value: i64) -> Result<Integer, E> {
        Ok(Integer(value))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Integer, E> {
        Ok(Integer(value.try_into().unwrap_or(i64::MAX)))
    }
}

/// An array of bytes, read in one piece.
struct Bytes(Vec<u8>);

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_bytes(BytesVisitor)
    }
}

struct BytesVisitor;

impl Visitor<'_> for BytesVisitor {
    type Value = Bytes;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("bytes")
    }

    fn visit_bytes<E>(self, bytes: &[u8]) -> Result<Bytes, E> {
        Ok(Bytes(bytes.to_vec()))
    }
}

#[cfg(test)]
mod tests {
    use zbus::Variant;

    use super::*;

    fn sent(hints: Vec<(&str, Variant<'_>)>) -> Hints {
        let hints: HashMap<&str, Variant<'_>> = hints.into_iter().collect();
        let message = zbus::Message::method_call("/test", "Notify")
            .build(&hints)
            .unwrap();
        message.body().deserialize().unwrap()
    }

    #[test]
    fn pictures_are_read_apart_from_the_rest() {
        let picture = (2i32, 1i32, 8i32, true, 8i32, 4i32, vec![7u8; 8]);
        let wide = (2u64, 1u32, 8u16, false, 8u8, 3i64, vec![7u8; 6]);
        let hints = sent(vec![
            ("image-data", Variant::from(picture)),
            (
                "image_data",
                Variant::Variant(Box::new(Variant::from(wide))),
            ),
            ("icon_data", Variant::from("not a picture")),
            ("urgency", Variant::U8(2)),
        ]);
        let pixels = &hints.pictures["image-data"];
        assert_eq!((pixels.width, pixels.height, pixels.rowstride), (2, 1, 8));
        assert!(pixels.has_alpha);
        assert_eq!(pixels.data, [7; 8]);
        assert!(!hints.pictures["image_data"].has_alpha);
        assert!(!hints.pictures.contains_key("icon_data"));
        assert_eq!(hints.values.len(), 1, "{:?}", hints.values.keys());
        assert!(hints.values.contains_key("urgency"));
    }

    #[test]
    fn a_picture_that_does_not_add_up_is_left_out() {
        let short = (2i32, 1i32, 8i32, true, 8i32, 4i32, vec![7u8; 7]);
        let deep = (2i32, 1i32, 16i32, true, 16i32, 4i32, vec![7u8; 16]);
        let hints = sent(vec![
            ("image-data", Variant::from(short)),
            ("image_data", Variant::from(deep)),
        ]);
        assert!(hints.pictures.is_empty() && hints.values.is_empty());
    }
}
