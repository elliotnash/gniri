// SPDX-License-Identifier: GPL-3.0-or-later

//! The colour a cover lends the ring around it: its strongest hue, made
//! light or dark enough to be seen on the bar. Worked out in Oklab.

use std::f64::consts::TAU;

use gtk::gdk;
use gtk::prelude::*;

const HUES: usize = 24;
/// About as many pixels as are looked at along each side.
const SAMPLES: usize = 64;
/// A pixel with less chroma counts as grey.
const GREY: f64 = 0.04;
/// How much of a cover has to have a colour for it to lend one.
const COLOURED: f64 = 0.02;

/// A hue, in radians.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Accent(f64);

impl Accent {
    /// None for a cover in shades of grey.
    pub fn of(texture: &gdk::Texture) -> Option<Self> {
        let mut downloader = gdk::TextureDownloader::new(texture);
        downloader.set_format(gdk::MemoryFormat::R8g8b8);
        let (bytes, stride) = downloader.download_bytes();
        let (width, height) = (texture.width() as usize, texture.height() as usize);
        let step = |length: usize| (length / SAMPLES).max(1);
        Self::among(
            (0..height)
                .step_by(step(height))
                .flat_map(|y| (0..width).step_by(step(width)).map(move |x| (x, y)))
                .filter_map(|(x, y)| {
                    let at = y * stride + x * 3;
                    bytes.get(at..at + 3)?.try_into().ok()
                }),
        )
    }

    fn among(pixels: impl Iterator<Item = [u8; 3]>) -> Option<Self> {
        let mut hues = [(0.0, 0.0); HUES];
        let (mut count, mut coloured) = (0, 0);
        for pixel in pixels {
            count += 1;
            let (a, b) = oklab(pixel);
            let chroma = a.hypot(b);
            if chroma < GREY {
                continue;
            }
            coloured += 1;
            let hue = b.atan2(a).rem_euclid(TAU);
            let bin = (hue / TAU * HUES as f64) as usize % HUES;
            // Strong colours count for more than there is of them.
            hues[bin].0 += a * chroma;
            hues[bin].1 += b * chroma;
        }
        if f64::from(coloured) < f64::from(count) * COLOURED || coloured == 0 {
            return None;
        }
        (0..HUES)
            .map(|bin| {
                [bin + HUES - 1, bin, bin + 1]
                    .into_iter()
                    .map(|near| hues[near % HUES])
                    .fold((0.0, 0.0), |sum, hue| (sum.0 + hue.0, sum.1 + hue.1))
            })
            .max_by(|one, other| one.0.hypot(one.1).total_cmp(&other.0.hypot(other.1)))
            .map(|(a, b)| Self(b.atan2(a)))
    }

    pub fn on_dark(self) -> gdk::RGBA {
        colour(0.85, 0.12, self.0)
    }

    pub fn on_light(self) -> gdk::RGBA {
        colour(0.45, 0.16, self.0)
    }
}

/// Oklab's a and b, which say what colour there is in a pixel.
fn oklab(pixel: [u8; 3]) -> (f64, f64) {
    let [r, g, b] = pixel.map(|channel| {
        let channel = f64::from(channel) / 255.0;
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    });
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    (
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    )
}

/// An Oklch colour, with as much of `chroma` as a screen can show.
fn colour(lightness: f64, chroma: f64, hue: f64) -> gdk::RGBA {
    let linear = |chroma: f64| {
        let (a, b) = (chroma * hue.cos(), chroma * hue.sin());
        let l = (lightness + 0.3963377774 * a + 0.2158037573 * b).powi(3);
        let m = (lightness - 0.1055613458 * a - 0.0638541728 * b).powi(3);
        let s = (lightness - 0.0894841775 * a - 1.2914855480 * b).powi(3);
        [
            4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
            -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
            -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
        ]
    };
    let shows = |channels: &[f64; 3]| channels.iter().all(|one| (-0.001..=1.001).contains(one));
    let channels = (0..=20)
        .map(|less| linear(chroma * (1.0 - f64::from(less) / 20.0)))
        .find(shows)
        .unwrap_or([lightness.powi(3); 3]);
    let [r, g, b] = channels.map(|channel| {
        let channel = channel.clamp(0.0, 1.0);
        let encoded = if channel <= 0.0031308 {
            channel * 12.92
        } else {
            1.055 * channel.powf(1.0 / 2.4) - 0.055
        };
        encoded as f32
    });
    gdk::RGBA::new(r, g, b, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cover(parts: &[([u8; 3], usize)]) -> Option<Accent> {
        Accent::among(
            parts
                .iter()
                .flat_map(|(pixel, count)| std::iter::repeat_n(*pixel, *count)),
        )
    }

    fn luminance(colour: gdk::RGBA) -> f32 {
        0.2126 * colour.red().powf(2.2)
            + 0.7152 * colour.green().powf(2.2)
            + 0.0722 * colour.blue().powf(2.2)
    }

    #[test]
    fn a_small_strong_colour_beats_a_large_dull_one() {
        let accent = cover(&[
            ([40, 40, 48], 800),
            ([240, 30, 30], 150),
            ([90, 110, 90], 50),
        ]);
        let colour = accent.expect("a colour").on_dark();
        assert!(colour.red() > colour.green() && colour.red() > colour.blue());
    }

    #[test]
    fn a_grey_cover_lends_nothing() {
        assert_eq!(cover(&[([0; 3], 50), ([200; 3], 50)]), None);
        assert_eq!(cover(&[([128; 3], 999), ([255, 0, 0], 1)]), None);
        assert_eq!(cover(&[]), None);
    }

    #[test]
    fn it_can_be_seen_on_either_bar() {
        for pixel in [
            [255, 0, 0],
            [255, 220, 0],
            [0, 200, 60],
            [0, 40, 255],
            [200, 0, 200],
        ] {
            let accent = cover(&[(pixel, 10)]).expect("a colour");
            assert!(luminance(accent.on_dark()) > 0.45, "{pixel:?}");
            assert!(luminance(accent.on_light()) < 0.2, "{pixel:?}");
        }
    }
}
