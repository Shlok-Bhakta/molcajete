//! A Steam game's own title logo, or a show's or movie's from Jellyfin, shown
//! over its picture in place of its name, the way Steam's own library does.
//!
//! Each logo is made ready once, off the interface thread: the empty border
//! Steam's logos often have is cut away (so the logo lines up with the line
//! under it), and a soft black shadow is drawn in behind it so it reads over
//! bright art. The result is kept in `~/.cache/molcajete/logos`. A logo too
//! dark to read on black is left out, and the name is written instead, as on
//! the Jellyfin details page.

use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        mpsc::{self, Sender},
    },
};

use futures::channel::mpsc::UnboundedSender;
use gpui::{AnyElement, ObjectFit, div, img, prelude::*, px};

use super::{Event, Home};
use crate::{jellyfin, library};

/// The largest a logo is drawn, in the screen's 1920 by 1080 units. A wide
/// logo stops at the width, a tall one at the height.
const MAX_W: f32 = 620.;
const MAX_H: f32 = 170.;
/// Room between the logo and the line under it.
const GAP: f32 = 14.;

/// How soft the shadow is and how far it reaches past the logo, in the same
/// units, and how dark it is at its darkest.
const SHADOW_BLUR: f32 = 7.;
const SHADOW_REACH: f32 = 3. * SHADOW_BLUR;
const SHADOW_ALPHA: f32 = 0.75;

/// Pixels this faint or fainter count as the empty border.
const EMPTY: u8 = 12;

/// A logo ready to draw: the picture, with its shadow around it, and the
/// size the logo itself is drawn at.
#[derive(Clone, PartialEq, Debug)]
pub(super) struct Logo {
    path: PathBuf,
    w: f32,
    h: f32,
}

impl Logo {
    /// The logo, standing on the bottom of a box as tall as the tallest
    /// logo, so moving between games never moves anything around it. The
    /// shadow spills past the logo.
    pub(super) fn view(&self, k: f32) -> AnyElement {
        let u = |x: f32| px(x * k);
        let logo = div()
            .relative()
            .w(u(self.w))
            .h(u(self.h))
            .child(
                img(self.path.clone())
                    .absolute()
                    .left(u(-SHADOW_REACH))
                    .top(u(-SHADOW_REACH))
                    .w(u(self.w + 2. * SHADOW_REACH))
                    .h(u(self.h + 2. * SHADOW_REACH))
                    .object_fit(ObjectFit::Fill),
            );
        div().h(u(MAX_H + GAP)).pb(u(GAP)).flex().flex_col().justify_end().child(logo).into_any_element()
    }
}

/// What is known about each logo, by its game's or show's id: where it came
/// from and its version (so a new one is noticed), and the logo, or none.
type Known = HashMap<String, ((PathBuf, String), Option<Logo>)>;
static KNOWN: Mutex<Option<Known>> = Mutex::new(None);

/// The logo of game, show or movie `id`, if it has been made ready. Never
/// touches the disk, so it is fine to call while drawing.
pub(super) fn shown(id: &str) -> Option<Logo> {
    KNOWN.lock().ok()?.as_ref()?.get(id)?.1.clone()
}

/// The logo to show for `item`, if it has one ready.
pub(super) fn of(item: &library::Item) -> Option<Logo> {
    let show = || item.media.as_ref()?.logo.as_ref().map(|(owner, _)| owner);
    shown(item.game.as_ref().map(|game| &game.id).or_else(show)?)
}

/// Makes game `id`'s logo ready from `source`, or notes it has none it can
/// use. True when that changed. Call it off the interface thread.
pub(super) fn prepare(id: &str, source: Option<PathBuf>) -> bool {
    prepare_version(id, source.and_then(|path| Some((path.clone(), age(&path)?.to_string()))))
}

/// `prepare`, from a picture and what tells it from an earlier one.
fn prepare_version(id: &str, source: Option<(PathBuf, String)>) -> bool {
    let known = || KNOWN.lock().ok().and_then(|known| known.as_ref()?.get(id).cloned());
    let before = known();
    let Some(source) = source else {
        // Gone, every copy of it.
        let removed = KNOWN.lock().ok().and_then(|mut known| known.as_mut()?.remove(id));
        return removed.is_some_and(|(_, old)| old.is_some());
    };
    if before.as_ref().is_some_and(|(seen, _)| *seen == source) {
        return false;
    }
    let logo = make(id, &source.0, &source.1);
    let changed = before.is_none_or(|(_, old)| old != logo);
    if let Ok(mut known) = KNOWN.lock() {
        known.get_or_insert_with(HashMap::new).insert(id.to_string(), (source, logo));
    }
    changed
}

/// The logos of shows and movies wanted now, first ones first, and the
/// sign-in to download them with.
pub(super) type Wanted = (Vec<(String, String)>, Option<String>);

/// Starts the thread that makes the logos of shows and movies ready, as focus
/// comes near them. Only the newest list matters: focus has moved on from an
/// older one. `Event::Logo` says when there is a new one to show.
pub(super) fn follow(events: UnboundedSender<Event>) -> Sender<Wanted> {
    let (want, wanted) = mpsc::channel::<Wanted>();
    let started = std::thread::Builder::new().name("logos".into()).spawn(move || {
        while let Ok(mut now) = wanted.recv() {
            while let Ok(newer) = wanted.try_recv() {
                now = newer;
            }
            let mut left: VecDeque<(String, String)> = now.0.into();
            while let Some(logo) = left.pop_front() {
                if let Some(path) = jellyfin::fetch_logo(&logo, now.1.as_deref())
                    && prepare_version(&logo.0, Some((path, logo.1)))
                    && events.unbounded_send(Event::Logo).is_err()
                {
                    return;
                }
                while let Ok(newer) = wanted.try_recv() {
                    (left, now.1) = (newer.0.into(), newer.1);
                }
            }
        }
    });
    if let Err(error) = started {
        eprintln!("molcajete: no logos of shows and movies: {error}");
    }
    want
}

impl Home {
    /// Asks for the logos of what has focus and of what is next to it, so
    /// they are ready as focus gets there.
    pub(super) fn want_logos(&self) {
        let near = |shelf: usize, from: usize, to: usize| {
            let items = self.shelves.get(shelf).map(|shelf| shelf.items.as_slice()).unwrap_or(&[]);
            items.iter().take(to).skip(from)
        };
        let at = self.item[self.shelf];
        let here = near(self.shelf, at, at + 4).chain(near(self.shelf, at.saturating_sub(2), at));
        let beside = [self.shelf + 1, self.shelf.wrapping_sub(1)].into_iter().filter_map(|shelf| Some((shelf, *self.item.get(shelf)?)));
        let mut logos: Vec<(String, String)> = Vec::new();
        for item in here.chain(beside.flat_map(|(shelf, at)| near(shelf, at, at + 1))) {
            if let Some(logo) = item.media.as_ref().and_then(|media| media.logo.clone()).filter(|logo| !logos.contains(logo)) {
                logos.push(logo);
            }
        }
        if !logos.is_empty() {
            let _ = self.logos.send((logos, self.jellyfin.as_ref().map(|session| session.token.clone())));
        }
    }
}

fn age(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok().map(|age| age.as_secs())
}

/// Reads the logo at `source`, and makes (or finds, from an earlier
/// run) the shadowed copy.
fn make(id: &str, source: &Path, version: &str) -> Option<Logo> {
    let picture = image::ImageReader::open(source).ok()?.with_guessed_format().ok()?.decode().ok()?;
    if !jellyfin::is_light_logo(&picture) {
        return None;
    }
    let picture = picture.to_rgba8();
    let (left, top, width, height) = filled(&picture)?;
    let (w, h) = fit(width, height);
    // Source pixels per screen unit, to draw the shadow at the same size
    // on every logo.
    let scale = width as f32 / w;
    let reach = (SHADOW_REACH * scale).round() as u32;

    let dir = PathBuf::from(std::env::var_os("HOME")?).join(".cache/molcajete/logos");
    // The number after "logo" changes with the look, so old ones are not reused.
    // Jellyfin's tags are letters and digits; nothing else goes in a name.
    let version: String = version.chars().filter(char::is_ascii_alphanumeric).take(64).collect();
    let path = dir.join(format!("logo1-{id}-{version}.png"));
    if !path.exists() {
        use image::{GrayImage, Luma, Rgba, RgbaImage, imageops};
        let logo = imageops::crop_imm(&picture, left, top, width, height).to_image();
        let (out_w, out_h) = (width + 2 * reach, height + 2 * reach);
        let mut alpha = GrayImage::new(out_w, out_h);
        for (x, y, pixel) in logo.enumerate_pixels() {
            alpha.put_pixel(x + reach, y + reach, Luma([pixel.0[3]]));
        }
        let alpha = imageops::fast_blur(&alpha, SHADOW_BLUR * scale);
        let mut out = RgbaImage::from_fn(out_w, out_h, |x, y| {
            let shade = alpha.get_pixel(x, y).0[0] as f32 * SHADOW_ALPHA;
            Rgba([0, 0, 0, shade.round() as u8])
        });
        imageops::overlay(&mut out, &logo, reach as i64, reach as i64);
        std::fs::create_dir_all(&dir).ok()?;
        library::write_cache(&path, |temp| out.save_with_format(temp, image::ImageFormat::Png).map_err(std::io::Error::other)).ok()?;
    }
    Some(Logo { path, w, h })
}

/// The part of `picture` that is not empty border: left, top, width, height.
fn filled(picture: &image::RgbaImage) -> Option<(u32, u32, u32, u32)> {
    let (mut left, mut top, mut right, mut bottom) = (u32::MAX, u32::MAX, 0, 0);
    for (x, y, pixel) in picture.enumerate_pixels() {
        if pixel.0[3] > EMPTY {
            left = left.min(x);
            top = top.min(y);
            right = right.max(x);
            bottom = bottom.max(y);
        }
    }
    (left <= right && top <= bottom).then(|| (left, top, right - left + 1, bottom - top + 1))
}

/// The size a `width` by `height` logo is drawn at, in screen units.
fn fit(width: u32, height: u32) -> (f32, f32) {
    let aspect = width as f32 / height as f32;
    let w = MAX_W.min(MAX_H * aspect);
    (w, w / aspect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_shape_inside_the_box() {
        // Undertale's: very wide, so it stops at the width.
        assert_eq!(fit(640, 80), (620., 77.5));
        // Hades': near square, so it stops at the height.
        let (w, h) = fit(400, 340);
        assert_eq!(h, MAX_H);
        assert!((w / h - 400. / 340.).abs() < 1e-4);
    }

    #[test]
    fn cuts_away_the_empty_border() {
        let mut picture = image::RgbaImage::new(64, 36);
        picture.put_pixel(10, 5, image::Rgba([255, 255, 255, 255]));
        picture.put_pixel(40, 20, image::Rgba([255, 255, 255, 200]));
        // Faint enough to count as empty.
        picture.put_pixel(60, 30, image::Rgba([255, 255, 255, EMPTY]));
        assert_eq!(filled(&picture), Some((10, 5, 31, 16)));
        assert_eq!(filled(&image::RgbaImage::new(8, 8)), None);
    }
}
