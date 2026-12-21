// SPDX-License-Identifier: GPL-3.0-or-later

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use gniri_services::picture::{Image, Pixels};
use gniri_services::web;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

/// The icon of an application or a result without one of its own.
pub const UNKNOWN_APP: &str = "application-x-executable";

/// What was read from each file, and when that was written.
type Files = HashMap<PathBuf, (SystemTime, glib::WeakRef<gdk::Texture>)>;

thread_local! {
    static FILES: RefCell<Files> = RefCell::default();
}

/// The picture in the file at `path`, which all that show it share.
pub fn read_file(path: &Path) -> Option<gdk::Texture> {
    let written = std::fs::metadata(path).and_then(|file| file.modified());
    let written = written.ok()?;
    FILES.with_borrow_mut(|files| {
        let kept = files.get(path).filter(|(then, _)| *then == written);
        if let Some(texture) = kept.and_then(|(_, texture)| texture.upgrade()) {
            return Some(texture);
        }
        let texture = gdk::Texture::from_filename(path).ok()?;
        files.retain(|_, (_, texture)| texture.upgrade().is_some());
        files.insert(path.to_owned(), (written, texture.downgrade()));
        Some(texture)
    })
}

fn texture(pixels: &Pixels) -> gdk::Texture {
    let format = if pixels.has_alpha {
        gdk::MemoryFormat::R8g8b8a8
    } else {
        gdk::MemoryFormat::R8g8b8
    };
    gdk::MemoryTexture::new(
        pixels.width,
        pixels.height,
        format,
        &glib::Bytes::from(&pixels.data[..]),
        pixels.rowstride as usize,
    )
    .upcast()
}

/// Pictures read from addresses.
#[derive(Default)]
struct Addresses {
    /// Each picture lives as long as an image shows it.
    loaded: HashMap<String, glib::WeakRef<gdk::Texture>>,
    loading: HashSet<String>,
    waiting: Vec<Waiting>,
    failed: HashMap<String, Failed>,
}

/// How long an address that could not be read is left alone: twice as long
/// each time, from the first to the second of these.
const REST: (Duration, Duration) = (Duration::from_secs(10), Duration::from_secs(600));

#[derive(Clone, Copy, Debug)]
struct Failed {
    at: Instant,
    rest: Duration,
}

impl Failed {
    fn again(before: Option<Self>, at: Instant) -> Self {
        let rest = before.map_or(REST.0, |before| (before.rest * 2).min(REST.1));
        Self { at, rest }
    }

    fn rests(&self, now: Instant) -> bool {
        now < self.at + self.rest
    }

    /// Whether it failed so long ago that it says nothing any more.
    fn is_over(&self, now: Instant) -> bool {
        now > self.at + self.rest + REST.1
    }
}

type Done = Box<dyn FnOnce(Option<&gdk::Texture>)>;

struct Waiting {
    /// An image waits for one picture at a time.
    image: Option<glib::WeakRef<gtk::Image>>,
    uri: String,
    done: Done,
}

thread_local! {
    static ADDRESSES: RefCell<Addresses> = RefCell::default();
}

/// Shows the picture at `uri` in `image` once it is read. Until then `image`
/// keeps what it shows.
fn show_uri(image: &gtk::Image, uri: &str, fallback: &str) {
    let (weak, fallback) = (image.downgrade(), fallback.to_owned());
    let done = move |texture: Option<&gdk::Texture>| {
        let Some(image) = weak.upgrade() else {
            return;
        };
        match texture {
            Some(texture) => image.set_paintable(Some(texture)),
            None => image.set_icon_name(Some(&fallback)),
        }
    };
    read_uri(uri, Some(image), Box::new(done));
}

fn texture_at(uri: &str) -> Result<gdk::Texture, String> {
    let texture = if web::is_web(uri) {
        gdk::Texture::from_bytes(&glib::Bytes::from_owned(web::read(uri)?))
    } else {
        gdk::Texture::from_file(&gio::File::for_uri(uri))
    };
    texture.map_err(|error| error.to_string())
}

fn read_uri(uri: &str, image: Option<&gtk::Image>, done: Done) {
    let loaded = ADDRESSES.with_borrow(|addresses| addresses.loaded.get(uri)?.upgrade());
    if let Some(texture) = loaded {
        done(Some(&texture));
        return;
    }
    let rests = ADDRESSES.with_borrow(|addresses| {
        let failed = addresses.failed.get(uri);
        failed.is_some_and(|failed| failed.rests(Instant::now()))
    });
    if rests {
        done(None);
        return;
    }
    let start = ADDRESSES.with_borrow_mut(|addresses| {
        addresses.waiting.push(Waiting {
            image: image.map(|image| image.downgrade()),
            uri: uri.to_owned(),
            done,
        });
        addresses.loading.insert(uri.to_owned())
    });
    if !start {
        return;
    }
    let uri = uri.to_owned();
    glib::spawn_future_local(async move {
        let address = uri.clone();
        let texture = match gio::spawn_blocking(move || texture_at(&address)).await {
            Ok(Ok(texture)) => Some(texture),
            Ok(Err(error)) => {
                eprintln!("gniri: cannot read {uri}: {error}");
                None
            }
            Err(_) => None,
        };
        let waiting = ADDRESSES.with_borrow_mut(|addresses| {
            addresses.loading.remove(&uri);
            addresses
                .loaded
                .retain(|_, texture| texture.upgrade().is_some());
            let now = Instant::now();
            let before = addresses.failed.remove(&uri);
            addresses.failed.retain(|_, failed| !failed.is_over(now));
            if let Some(texture) = &texture {
                addresses.loaded.insert(uri.clone(), texture.downgrade());
            } else {
                let failed = Failed::again(before, now);
                addresses.failed.insert(uri.clone(), failed);
            }
            let (waiting, others): (Vec<_>, Vec<_>) = std::mem::take(&mut addresses.waiting)
                .into_iter()
                .partition(|waiting| waiting.uri == uri);
            addresses.waiting = others;
            waiting
        });
        for waiting in waiting {
            (waiting.done)(texture.as_ref());
        }
    });
}

/// Reads `picture` without holding the shell up, and hands it to `done`:
/// nothing for an icon's name or what cannot be read.
pub fn read(picture: &Image, done: impl FnOnce(Option<gdk::Texture>) + 'static) {
    match picture {
        Image::Name(_) => done(None),
        Image::Pixels(pixels) => done(Some(texture(pixels))),
        Image::Uri(uri) => read_uri(uri, None, Box::new(|texture| done(texture.cloned()))),
        // Not kept by its name: some players write every cover to one file.
        Image::File(path) => {
            let path = path.clone();
            glib::spawn_future_local(async move {
                let read = gio::spawn_blocking(move || gdk::Texture::from_filename(path)).await;
                done(read.ok().and_then(Result::ok));
            });
        }
    }
}

/// Shows `picture` in `image`, or the icon called `fallback` if there is none or
/// it cannot be loaded. Returns whether what is shown is a symbolic icon. A
/// picture at an address is shown once it is read.
pub fn show(image: &gtk::Image, picture: Option<&Image>, fallback: &str) -> bool {
    ADDRESSES.with_borrow_mut(|addresses| {
        addresses.waiting.retain(|waiting| match &waiting.image {
            Some(other) => other.upgrade().is_some_and(|other| other != *image),
            None => true,
        });
    });
    let texture = match picture {
        Some(Image::Name(name)) if has_icon(image, name) => {
            image.set_icon_name(Some(name));
            return is_symbolic(name);
        }
        Some(Image::Uri(uri)) => {
            show_uri(image, uri, fallback);
            return image.icon_name().is_some_and(|name| is_symbolic(&name));
        }
        Some(Image::File(path)) => read_file(path),
        Some(Image::Pixels(pixels)) => Some(texture(pixels)),
        Some(Image::Name(_)) | None => None,
    };
    if let Some(texture) = texture {
        image.set_paintable(Some(&texture));
        return false;
    }
    image.set_icon_name(Some(fallback));
    is_symbolic(fallback)
}

fn has_icon(image: &gtk::Image, name: &str) -> bool {
    gtk::IconTheme::for_display(&image.display()).has_icon(name)
}

fn is_symbolic(name: &str) -> bool {
    name.ends_with("-symbolic")
}

/// Shows an application's icon in `image`: a name from the icon theme or the
/// path of a picture, as a desktop entry's `Icon` key is.
pub fn show_app(image: &gtk::Image, icon: Option<&str>) {
    show(image, icon.and_then(Image::from_hint).as_ref(), UNKNOWN_APP);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_forgotten_once_nothing_shows_it() {
        let directory = std::env::temp_dir().join(format!("gniri-pictures-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let pixel = gdk::MemoryTexture::new(
            1,
            1,
            gdk::MemoryFormat::R8g8b8a8,
            &glib::Bytes::from_static(&[0, 0, 0, 255]),
            4,
        );
        let [first, second] = ["first.png", "second.png"].map(|name| directory.join(name));
        for path in [&first, &second] {
            pixel.save_to_png(path).unwrap();
        }

        let shown = read_file(&first).unwrap();
        assert_eq!(read_file(&first), Some(shown.clone()), "shared while shown");
        drop(shown);
        let _shown = read_file(&second).unwrap();
        let kept: Vec<PathBuf> = FILES.with_borrow(|files| files.keys().cloned().collect());
        assert_eq!(kept, [second]);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn an_address_that_fails_is_left_alone_for_longer_each_time() {
        let start = Instant::now();
        let first = Failed::again(None, start);
        assert!(first.rests(start + Duration::from_secs(9)));
        assert!(!first.rests(start + Duration::from_secs(10)));
        let mut last = first;
        let rests: Vec<u64> = (0..8)
            .map(|_| {
                last = Failed::again(Some(last), last.at + last.rest);
                last.rest.as_secs()
            })
            .collect();
        assert_eq!(rests, [20, 40, 80, 160, 320, 600, 600, 600]);
        assert!(!last.is_over(last.at + last.rest));
        assert!(last.is_over(last.at + last.rest + Duration::from_secs(601)));
    }
}
