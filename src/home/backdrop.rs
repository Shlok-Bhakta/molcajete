//! The picture behind the home screen. It changes the way a streaming app's
//! billboard does: only once focus has rested on a tile for a moment, by
//! fading the old picture out under the new one, and to black when the new
//! tile has none. A picture that arrives late fades in the same way.

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use gpui::{AnyElement, ObjectFit, div, img, prelude::*, px};

use crate::motion::{self, Tween};

/// The picture behind the shelves, in 1080p pixels, and how far it reaches
/// past the screen on the right and at the top: it drifts with everything
/// else, and left a thin black line along the edge it drifted away from.
pub(crate) const SIZE: (f32, f32) = (1408., 1092.);
pub(crate) const SPILL: (f32, f32) = (8., 6.);

/// How long focus must rest on a tile before its picture comes up, so moving
/// along a shelf (or holding the stick) does not flash every picture past.
pub(crate) const SETTLE: Duration = Duration::from_millis(250);

/// How long one picture takes to fade into the next.
pub(crate) const FADE: Duration = motion::CROSSFADE;

/// The home screen's picture is never shown brighter than this.
const BRIGHTNESS: f32 = 0.85;

/// A mostly white picture (Mini Metro's, say) is a large bright field on an
/// OLED: such pictures are dimmed until their mean light (linear, 0 to 1)
/// comes down to about this. Typical film and game art is well under it.
const MEAN_LIGHT: f32 = 0.2;

/// How strongly to show `picture`: `BRIGHTNESS`, or less for a bright one.
/// Measured once per picture, off the interface thread; until then (or if
/// it cannot be read) the plain limit.
pub(crate) fn brightness(picture: &PathBuf) -> f32 {
    use std::{
        collections::HashMap,
        sync::{Mutex, OnceLock},
    };
    static MEASURED: OnceLock<Mutex<HashMap<PathBuf, Option<f32>>>> = OnceLock::new();
    let measured = MEASURED.get_or_init(Default::default);
    let Ok(mut known) = measured.lock() else { return BRIGHTNESS };
    match known.get(picture) {
        Some(Some(value)) => *value,
        Some(None) => BRIGHTNESS,
        None => {
            // Noted as being measured, so it is measured once.
            known.insert(picture.clone(), None);
            let picture = picture.clone();
            std::thread::spawn(move || {
                let value = mean_light(&picture).map(brightness_for);
                if let Ok(mut known) = measured.lock() {
                    known.insert(picture, Some(value.unwrap_or(BRIGHTNESS)));
                }
            });
            BRIGHTNESS
        }
    }
}

/// How strongly to show a picture whose mean light is `light`.
fn brightness_for(light: f32) -> f32 {
    // Showing at opacity o over black scales the encoded values by o, so
    // the light by about o^2.2.
    if light > MEAN_LIGHT { BRIGHTNESS.min((MEAN_LIGHT / light).powf(1. / 2.2)) } else { BRIGHTNESS }
}

/// The mean relative luminance of a picture, from a small copy of it.
fn mean_light(path: &PathBuf) -> Option<f32> {
    let picture = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.decode().ok()?;
    let linear = |c: u8| {
        let c = c as f32 / 255.;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    let small = picture.thumbnail(128, 128).to_rgb8();
    let count = small.pixels().len();
    if count == 0 {
        return None;
    }
    let sum: f32 = small.pixels().map(|p| 0.2126 * linear(p.0[0]) + 0.7152 * linear(p.0[1]) + 0.0722 * linear(p.0[2])).sum();
    Some(sum / count as f32)
}

/// One picture and how strongly it shows.
struct Layer {
    picture: PathBuf,
    shown: Tween,
}

/// The pictures on screen, bottom first: the current one on top, the ones
/// it replaces fading out underneath.
pub(crate) struct Backdrop {
    layers: Vec<Layer>,
    /// The picture on top, or none while fading to black.
    current: Option<PathBuf>,
    /// The picture asked for, and since when; it replaces `current` after
    /// `SETTLE` unless something else is asked for first.
    wanted: Option<PathBuf>,
    wanted_since: Instant,
}

/// A slow pan and zoom over the picture: how far it is zoomed in (0.04 is
/// 4%), and where the zoomed picture sits, -1 to 1 on each axis.
#[derive(Clone, Copy, Default)]
pub(crate) struct Pan {
    pub zoom: f32,
    pub x: f32,
    pub y: f32,
}

impl Pan {
    pub(crate) fn scaled(self, by: f32) -> Pan {
        Pan { zoom: self.zoom * by, x: self.x * by, y: self.y * by }
    }
}

impl Backdrop {
    pub(crate) fn new() -> Backdrop {
        Backdrop { layers: Vec::new(), current: None, wanted: None, wanted_since: Instant::now() }
    }

    /// Asks for `picture`. Asking for the same one again keeps its place in
    /// the wait.
    pub(crate) fn want(&mut self, picture: Option<&PathBuf>) {
        if self.wanted.as_ref() != picture {
            // Start measuring it now, so it is known by the time it shows.
            if let Some(picture) = picture {
                brightness(picture);
            }
            self.wanted = picture.cloned();
            self.wanted_since = Instant::now();
        }
    }

    /// Puts the wanted picture up once it has been wanted for `delay`,
    /// fading over `fade`. True while it is still waiting.
    pub(crate) fn settle(&mut self, delay: Duration, fade: Duration) -> bool {
        if self.wanted == self.current {
            return false;
        }
        if self.wanted_since.elapsed() < delay {
            return true;
        }
        self.show(self.wanted.clone(), fade);
        false
    }

    /// Fades to `picture` (or to black) now.
    pub(crate) fn show(&mut self, picture: Option<PathBuf>, fade: Duration) {
        self.wanted = picture.clone();
        if self.current == picture {
            return;
        }
        // Everything on screen fades out from wherever it is.
        for layer in &mut self.layers {
            let now = layer.shown.now();
            layer.shown = Tween::new(now, fade);
            layer.shown.set(0.);
        }
        if let Some(picture) = &picture {
            // Going back to a picture that is still fading out picks it up
            // where it is, instead of starting it again from nothing.
            let from = match self.layers.iter().position(|layer| &layer.picture == picture) {
                Some(index) => self.layers.remove(index).shown.now(),
                None => 0.,
            };
            let mut shown = Tween::new(from, fade);
            shown.set(1.);
            self.layers.push(Layer { picture: picture.clone(), shown });
        }
        // Three pictures at once is plenty; the oldest are nearly gone anyway.
        while self.layers.len() > 3 {
            self.layers.remove(0);
        }
        self.current = picture;
    }

    /// True while a picture is fading in or out.
    pub(crate) fn moving(&mut self) -> bool {
        self.layers.retain(|layer| layer.shown.moving() || layer.shown.now() > 0.);
        self.layers.iter().any(|layer| layer.shown.moving())
    }

    /// The one picture that is up, with nothing changing.
    pub(crate) fn still(&self) -> Option<&PathBuf> {
        let [layer] = self.layers.as_slice() else { return None };
        (self.wanted == self.current && !layer.shown.moving()).then_some(&layer.picture)
    }

    /// The pictures, drawn into a `w` by `h` box. `pan` zooms them a little
    /// inside it.
    pub(crate) fn view(&self, k: f32, w: f32, h: f32, pan: Pan) -> AnyElement {
        let u = |x: f32| px(x * k);
        let (big_w, big_h) = (w * (1. + pan.zoom), h * (1. + pan.zoom));
        let (spare_w, spare_h) = (big_w - w, big_h - h);
        let picture = |path: PathBuf, opacity: f32| {
            img(path)
                .absolute()
                .left(u(-spare_w * (0.5 + 0.5 * pan.x)))
                .top(u(-spare_h * (0.5 + 0.5 * pan.y)))
                .w(u(big_w))
                .h(u(big_h))
                .object_fit(ObjectFit::Cover)
                .opacity(opacity)
        };
        // The picture asked for but not up yet is laid out unseen, so it is
        // read from disk and ready by the time it fades in.
        let waiting = self.wanted.clone().filter(|wanted| self.layers.iter().all(|layer| &layer.picture != wanted));
        div()
            .absolute()
            .top_0()
            .left_0()
            .w(u(w))
            .h(u(h))
            .overflow_hidden()
            .children(waiting.map(|path| picture(path, 0.)))
            .children(self.layers.iter().map(|layer| picture(layer.picture.clone(), layer.shown.now() * brightness(&layer.picture))))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(60);

    fn on_screen(backdrop: &Backdrop) -> Vec<(&str, f32)> {
        backdrop.layers.iter().map(|layer| (layer.picture.to_str().unwrap(), layer.shown.now())).collect()
    }

    #[test]
    fn a_bright_picture_is_dimmed_to_the_light_of_a_typical_one() {
        assert_eq!(brightness_for(0.05), BRIGHTNESS);
        assert_eq!(brightness_for(MEAN_LIGHT), BRIGHTNESS);
        for light in [0.5, 0.8, 1.] {
            let shown = brightness_for(light);
            assert!(shown < BRIGHTNESS);
            assert!((shown.powf(2.2) * light - MEAN_LIGHT).abs() < 0.001, "{light} shows at {shown}");
        }
    }

    #[test]
    fn the_light_of_a_picture_is_read_from_its_pixels() {
        let folder = std::env::temp_dir().join(format!("molcajete-backdrop-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (white, black, broken) = (folder.join("white.png"), folder.join("black.png"), folder.join("broken.png"));
        image::RgbImage::from_pixel(300, 200, image::Rgb([255, 255, 255])).save(&white).unwrap();
        image::RgbImage::from_pixel(300, 200, image::Rgb([0, 0, 0])).save(&black).unwrap();
        std::fs::write(&broken, b"not a picture").unwrap();
        let (white, black, broken, missing) = (mean_light(&white), mean_light(&black), mean_light(&broken), mean_light(&folder.join("none.png")));
        let _ = std::fs::remove_dir_all(&folder);
        assert!((white.unwrap() - 1.).abs() < 0.01, "{white:?}");
        assert!(black.unwrap() < 0.01, "{black:?}");
        assert_eq!((broken, missing), (None, None));
    }

    #[test]
    fn a_picture_comes_up_only_once_focus_has_rested() {
        let mut backdrop = Backdrop::new();
        let a = PathBuf::from("/nowhere/a.jpg");
        backdrop.want(Some(&a));
        assert!(backdrop.settle(LONG, Duration::ZERO), "still waiting");
        assert!(backdrop.layers.is_empty());
        // Asking again keeps its place in the wait.
        let since = backdrop.wanted_since;
        backdrop.want(Some(&a));
        assert_eq!(backdrop.wanted_since, since);
        assert!(!backdrop.settle(Duration::ZERO, Duration::ZERO));
        assert_eq!(on_screen(&backdrop), [("/nowhere/a.jpg", 1.)]);
        assert!(!backdrop.settle(Duration::ZERO, Duration::ZERO), "nothing more to do");
    }

    #[test]
    fn a_picture_is_still_once_it_is_up_and_nothing_else_is_asked_for() {
        let mut backdrop = Backdrop::new();
        assert_eq!(backdrop.still(), None);
        let (a, b) = (PathBuf::from("a"), PathBuf::from("b"));
        backdrop.show(Some(a.clone()), LONG);
        assert_eq!(backdrop.still(), None, "on its way in");
        backdrop.show(None, Duration::ZERO);
        backdrop.layers.clear();
        backdrop.show(Some(a.clone()), Duration::ZERO);
        assert_eq!(backdrop.still(), Some(&a));
        backdrop.want(Some(&b));
        assert_eq!(backdrop.still(), None, "about to change");
    }

    #[test]
    fn going_back_to_a_fading_picture_picks_it_up_where_it_is() {
        let mut backdrop = Backdrop::new();
        let (a, b) = (PathBuf::from("a"), PathBuf::from("b"));
        backdrop.show(Some(a.clone()), Duration::ZERO);
        backdrop.show(Some(b.clone()), LONG);
        backdrop.show(Some(a.clone()), LONG);
        let layers = on_screen(&backdrop);
        assert_eq!(layers.len(), 2);
        assert_eq!(layers[1].0, "a", "the picture asked for is on top");
        assert!(layers[1].1 > 0.99, "a picks up from where it was, not from nothing: {layers:?}");
    }

    #[test]
    fn at_most_three_pictures_are_kept_and_black_fades_them_all_out() {
        let mut backdrop = Backdrop::new();
        for name in ["a", "b", "c", "d"] {
            backdrop.show(Some(PathBuf::from(name)), LONG);
        }
        assert_eq!(on_screen(&backdrop).iter().map(|layer| layer.0).collect::<Vec<_>>(), ["b", "c", "d"]);
        assert!(backdrop.moving());
        backdrop.show(None, Duration::ZERO);
        assert_eq!(backdrop.current, None);
        assert!(!backdrop.moving());
        assert!(backdrop.layers.is_empty(), "faded layers are dropped");
    }
}
