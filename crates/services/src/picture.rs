// SPDX-License-Identifier: GPL-3.0-or-later

//! The pictures that notifications, media players and search results come
//! with.

use std::path::PathBuf;
use std::sync::Arc;

use serde::Deserialize;
use zbus::Variant;

use crate::values::{boolean, bytes, integer, plain};

/// Raw pixels: 8 bits per sample, RGB or RGBA.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pixels {
    pub width: i32,
    pub height: i32,
    pub rowstride: i32,
    pub has_alpha: bool,
    pub data: Vec<u8>,
}

impl Pixels {
    /// Reads the form GdkPixbuf's pictures have on the bus: width, height,
    /// rowstride, has-alpha, bits per sample, channels and the pixels.
    /// `None` if the sizes and the data do not agree.
    pub fn from_value(value: &Variant<'_>) -> Option<Self> {
        let Variant::Structure(fields) = plain(value) else {
            return None;
        };
        let [width, height, rowstride, has_alpha, bits, channels, data] = fields.fields() else {
            return None;
        };
        let size = |value| i32::try_from(integer(value)?).ok().filter(|size| *size > 0);
        let (width, height, rowstride) = (size(width)?, size(height)?, size(rowstride)?);
        let has_alpha = boolean(has_alpha)?;
        let channels_expected = if has_alpha { 4 } else { 3 };
        if integer(bits)? != 8 || integer(channels)? != channels_expected {
            return None;
        }
        let row = i64::from(width) * channels_expected;
        // The last row may stop at its last pixel, short of the rowstride.
        let needed = i64::from(height - 1) * i64::from(rowstride) + row;
        if i64::from(rowstride) < row {
            return None;
        }
        let data = bytes(data).filter(|data| data.len() as i64 >= needed)?;
        Some(Self {
            width,
            height,
            rowstride,
            has_alpha,
            data,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Image {
    /// An icon of the icon theme.
    Name(String),
    File(PathBuf),
    /// Any other address: on the web, or one GIO can read.
    Uri(String),
    /// Shared, since the state is copied on every change.
    #[serde(skip)]
    Pixels(Arc<Pixels>),
}

impl Image {
    /// The picture that a path, a file URI or an icon name stands for.
    pub fn from_hint(text: &str) -> Option<Self> {
        if text.is_empty() {
            None
        } else if let Some(path) = text.strip_prefix("file://") {
            Some(Self::File(PathBuf::from(percent_decode(path))))
        } else if text.starts_with('/') {
            Some(Self::File(PathBuf::from(text)))
        } else {
            Some(Self::Name(text.to_owned()))
        }
    }

    pub fn from_pixels(value: &Variant<'_>) -> Option<Self> {
        Some(Self::Pixels(Arc::new(Pixels::from_value(value)?)))
    }
}

/// Decodes `%XX` escapes; anything malformed is kept as it is.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let escape = (bytes[index] == b'%')
            .then(|| text.get(index + 1..index + 3))
            .flatten()
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        match escape {
            Some(byte) => {
                decoded.push(byte);
                index += 3;
            }
            None => {
                decoded.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hint_is_a_path_an_address_or_a_name() {
        assert_eq!(Image::from_hint(""), None);
        assert_eq!(
            Image::from_hint("mail-unread-symbolic"),
            Some(Image::Name("mail-unread-symbolic".to_owned()))
        );
        assert_eq!(
            Image::from_hint("/tmp/cover.png"),
            Some(Image::File("/tmp/cover.png".into()))
        );
        assert_eq!(
            Image::from_hint("file:///tmp/a%20cover.png"),
            Some(Image::File("/tmp/a cover.png".into()))
        );
    }

    fn pixels(width: i32, height: i32, rowstride: i32, alpha: bool, size: usize) -> Option<Pixels> {
        let channels = if alpha { 4 } else { 3 };
        let data = vec![0u8; size];
        Pixels::from_value(&Variant::from((
            width, height, rowstride, alpha, 8i32, channels, data,
        )))
    }

    #[test]
    fn pixels_have_to_fill_their_size() {
        assert!(pixels(2, 2, 8, true, 16).is_some());
        assert!(pixels(2, 2, 8, false, 14).is_some(), "a short last row");
        assert_eq!(pixels(2, 2, 8, true, 12), None, "too few bytes");
        assert_eq!(pixels(2, 2, 4, true, 16), None, "rows overlap");
        assert_eq!(Pixels::from_value(&Variant::from("not pixels")), None);
        let deep = Variant::from((2i32, 1i32, 16i32, true, 16i32, 4i32, vec![0u8; 16]));
        assert_eq!(Pixels::from_value(&deep), None, "16 bits per sample");
    }

    #[test]
    fn sizes_that_overflow_are_refused() {
        const MOST: i32 = i32::MAX;
        for (width, height, rowstride) in [
            (0, 2, 8),
            (2, 0, 8),
            (-2, 2, 8),
            (2, -2, 8),
            (2, 2, -8),
            // Four bytes to a pixel: nothing is left of these in 32 bits.
            (1 << 30, 1, 8),
            (1 << 30, 1, MOST),
            (MOST, MOST, MOST),
            (1, MOST, MOST),
        ] {
            assert_eq!(
                pixels(width, height, rowstride, true, 8),
                None,
                "{width} x {height}, {rowstride} to a row"
            );
        }
    }
}
