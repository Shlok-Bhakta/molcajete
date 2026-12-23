//! The row of tiles along the bottom of the home screen. Moving along it
//! slides the whole row, so focus stays in the second place (the first at
//! the start of a shelf) and the tile before it peeks in on the left. Near
//! the end, where there is nothing more to slide in, focus moves right
//! instead and the last tile stops at the right margin.

use std::time::{Duration, Instant};

use gpui::{AnyElement, ObjectFit, div, hsla, img, linear_color_stop, linear_gradient, prelude::*, px, rgb};

use super::{GREEN, Home, LAVENDER, MOVE_TIME, OVERLAY, TEXT};
use crate::{
    library::Item,
    motion::{self, Curve, Tween},
    spot::{self, Spot},
    text::Tails,
};

/// How far a shelf's row moves as it comes in or goes, in 1080p units.
const RISE: f32 = 44.;

/// How long the row takes to slide one place.
pub(super) const SLIDE_TIME: Duration = motion::SLIDE;

/// Width of a tile without focus, how much wider focus makes it, and the gap.
const TILE_W: f32 = 300.;
const GROW: f32 = 68.;
const GAP: f32 = 26.;
const SLOT: f32 = TILE_W + GAP;
/// The width the row lines up in; tiles past it run on to the screen's edge.
const ROW_W: f32 = 1728.;
/// How strongly a tile without focus is darkened.
const DIM: f32 = 0.5;

/// A tile's height for its width. The inside of a tile (less 6 padding and
/// 4 border on each side) is exactly 16:9, the shape every tile picture is
/// cut to.
fn tile_h(w: f32) -> f32 {
    (w - 20.) * 9. / 16. + 20.
}

/// The row's height: the height of a tile with focus.
pub(super) const ROW_H: f32 = (TILE_W + GROW - 20.) * 9. / 16. + 20.;

/// One shelf's row: how far it is slid and which tiles are grown.
#[derive(Clone)]
pub(super) struct Row {
    /// How far the row is slid left, in 1080p units.
    scroll: Tween,
    /// Tiles with some focus, 0 to 1: the focused one growing, the ones
    /// that had focus shrinking back.
    grow: Vec<(usize, Tween)>,
    /// The room a tile taken away left, closing up: before which tile, and
    /// how much is left of it.
    gap: Option<(usize, Tween)>,
}

impl Row {
    /// How focused tile `index` is at `now`, 0 to 1.
    fn focus(&self, index: usize, now: Instant) -> f32 {
        self.grow.iter().filter(|(at, _)| *at == index).map(|(_, grow)| grow.value_at(now)).sum::<f32>().min(1.)
    }

    /// The left edge of tile `index` before sliding: every tile before it,
    /// plus whatever they have grown.
    fn x(&self, index: usize, now: Instant) -> f32 {
        index as f32 * SLOT
            + self.grow.iter().filter(|(at, _)| *at < index).map(|(_, grow)| GROW * grow.value_at(now)).sum::<f32>()
            + self.gap.iter().filter(|(at, _)| *at <= index).map(|(_, gap)| gap.value_at(now)).sum::<f32>()
    }
}

/// A shelf sliding away after a shelf change.
struct Leaving {
    shelf: usize,
    row: Row,
    /// The tile it had focused, for when it is gone back to.
    focused: usize,
    /// How much of it still shows, and which way it goes: up (1) or down
    /// (-1). It goes from where it was (`top`, with `from` showing) to a
    /// row's height that way, so it never jumps.
    shown: Tween,
    side: f32,
    top: f32,
    from: f32,
}

impl Leaving {
    fn place(&self, now: Instant) -> Place {
        let shown = self.shown.value_at(now);
        let gone = -RISE * self.side;
        let left = if self.from > 0. { shown / self.from } else { 0. };
        Place { top: gone + (self.top - gone) * left, opacity: shown }
    }
}

/// Where the row is slid to and which tiles are grown, between frames.
pub(super) struct Ribbon {
    /// The shelf and tile it last showed. A new shelf starts in place.
    shelf: Option<usize>,
    focused: usize,
    row: Row,
    /// How far the shelf in front has come into place, 0 to 1, and where
    /// it started: how far in (`rise_from`) and how far off its place
    /// (`rise_top`). It closes that gap as it comes in.
    rise: Tween,
    rise_from: f32,
    rise_top: f32,
    /// Shelves left that are still sliding away, oldest first.
    leaving: Vec<Leaving>,
}

/// How a shelf's row is drawn during a shelf change.
pub(super) struct Place {
    pub top: f32,
    pub opacity: f32,
}

impl Ribbon {
    pub(super) fn new() -> Ribbon {
        Ribbon {
            shelf: None,
            focused: 0,
            row: Row { scroll: Tween::new(0., SLIDE_TIME), grow: Vec::new(), gap: None },
            rise: Tween::new(1., MOVE_TIME),
            rise_from: 1.,
            rise_top: 0.,
            leaving: Vec::new(),
        }
    }

    /// The first `front` tiles of `shelf` were replaced by `front + by`
    /// others (running games, at the front of the first shelf): the tiles
    /// after them keep their place on screen and slide over to make room
    /// or close the gap, instead of jumping a place.
    pub(super) fn shift(&mut self, shelf: usize, front: usize, by: isize, now: Instant) {
        if by == 0 || self.shelf != Some(shelf) {
            return;
        }
        let moved = |index: usize| if index < front { None } else { index.checked_add_signed(by) };
        self.row.gap = None;
        // Growth on the replaced tiles goes with them; the tiles after them
        // are kept in place for it too.
        let removed: f32 =
            self.row.grow.iter().filter(|(index, _)| *index < front).map(|(_, grow)| GROW * grow.value_at(now)).sum();
        self.row.grow = std::mem::take(&mut self.row.grow)
            .into_iter()
            .filter_map(|(index, grow)| Some((moved(index)?, grow)))
            .collect();
        // Focus on a replaced tile leaves nothing focused, so whichever tile
        // focus lands on grows in.
        self.focused = moved(self.focused).unwrap_or(usize::MAX);
        let scroll = self.row.scroll.value_at(now);
        self.row.scroll.jump(scroll + by as f32 * SLOT - removed);
    }

    /// The tile at `at` of `shelf` was taken away: the ones after it close
    /// up, and the ones before it stay where they are.
    pub(super) fn remove(&mut self, shelf: usize, at: usize, now: Instant) {
        if self.shelf != Some(shelf) {
            return;
        }
        let mut gap = Tween::new(self.row.x(at + 1, now) - self.row.x(at, now), SLIDE_TIME);
        gap.set_at(0., now);
        self.row.gap = Some((at, gap));
        self.row.grow.retain(|(index, _)| *index != at);
        for (index, _) in self.row.grow.iter_mut().filter(|(index, _)| *index > at) {
            *index -= 1;
        }
        self.focused = match self.focused {
            focused if focused == at => usize::MAX,
            focused if focused > at && focused != usize::MAX => focused - 1,
            focused => focused,
        };
    }

    /// Brings the row in step with the focus. Called on every frame.
    pub(super) fn follow(&mut self, shelf: usize, focused: usize, count: usize, now: Instant) {
        let target = scroll_for(focused, count);
        if self.shelf != Some(shelf) {
            let first = self.shelf.is_none();
            self.leaving.retain(|left| left.shown.moving_at(now));
            // Going back to a shelf still sliding away turns it around where
            // it is, as it was.
            let back = self.leaving.iter().position(|left| left.shelf == shelf).map(|index| self.leaving.remove(index));
            let side = if self.shelf.is_some_and(|left| shelf < left) { -1. } else { 1. };
            let (from, from_top) = match &back {
                Some(left) => {
                    let place = left.place(now);
                    (place.opacity, place.top)
                }
                None => (0., RISE * side),
            };
            let reclaimed = back.is_some();
            let (row, was_focused) = match back {
                Some(left) => (left.row, left.focused),
                None => {
                    // A new shelf rises into place already slid to its focus;
                    // only the focused tile grows, in time with the rise.
                    let mut grow = Tween::new(if first { 1. } else { 0. }, MOVE_TIME);
                    grow.set_at(1., now);
                    (Row { scroll: Tween::new(target, SLIDE_TIME), grow: vec![(focused, grow)], gap: None }, focused)
                }
            };
            // The row in front goes from wherever it had got to.
            let here = self.place(now);
            let old = std::mem::replace(&mut self.row, row);
            if let Some(left) = self.shelf.filter(|_| here.opacity > 0.) {
                let mut shown = Tween::new(here.opacity, MOVE_TIME);
                shown.glide_at(0., now, MOVE_TIME.mul_f32(here.opacity), Curve::EASE_IN);
                self.leaving.push(Leaving {
                    shelf: left,
                    row: old,
                    focused: self.focused,
                    shown,
                    side,
                    top: here.top,
                    from: here.opacity,
                });
            }
            let from = if first { 1. } else { from };
            self.rise_from = from;
            self.rise_top = from_top;
            self.rise = Tween::new(from, MOVE_TIME);
            self.rise.glide_at(1., now, MOVE_TIME.mul_f32(1. - from), Curve::EASE_OUT);
            self.shelf = Some(shelf);
            self.focused = was_focused;
            if !reclaimed {
                return;
            }
            // A row taken back carries on from its own focus and scroll.
        }
        if self.focused != focused {
            for (_, grow) in self.row.grow.iter_mut().filter(|(index, _)| *index != focused) {
                grow.set_at(0., now);
            }
            match self.row.grow.iter_mut().find(|(index, _)| *index == focused) {
                Some((_, grow)) => grow.set_at(1., now),
                None => {
                    let mut grow = Tween::new(0., SLIDE_TIME);
                    grow.set_at(1., now);
                    self.row.grow.push((focused, grow));
                }
            }
            self.focused = focused;
        }
        self.row.scroll.set_at(target, now);
        self.row.gap = self.row.gap.take().filter(|(_, gap)| gap.moving_at(now));
        self.row.grow.retain(|(index, grow)| *index == focused || grow.moving_at(now) || grow.value_at(now) > 0.);
    }

    /// Brings the row in step with the focus at once, with nothing left to
    /// slide or grow: for changes made while the home screen is not seen.
    pub(super) fn settle(&mut self, shelf: usize, focused: usize, count: usize) {
        // Followed as of long enough ago that whatever it starts is over.
        let now = Instant::now();
        self.follow(shelf, focused, count, now.checked_sub(Duration::from_secs(10)).unwrap_or(now));
    }

    pub(super) fn moving(&self, now: Instant) -> bool {
        self.row.scroll.moving_at(now)
            || self.row.grow.iter().any(|(_, grow)| grow.moving_at(now))
            || self.row.gap.iter().any(|(_, gap)| gap.moving_at(now))
            || self.rise.moving_at(now)
            || self.leaving.iter().any(|left| left.shown.moving_at(now))
    }

    /// Where the shelf in front is drawn, coming into place.
    pub(super) fn place(&self, now: Instant) -> Place {
        let rise = self.rise.value_at(now);
        let left = if self.rise_from < 1. { (1. - rise) / (1. - self.rise_from) } else { 0. };
        Place { top: self.rise_top * left, opacity: rise }
    }

    /// The shelves sliding away, with their rows and where they are drawn.
    pub(super) fn leaving(&self, now: Instant) -> Vec<(usize, &Row, Place)> {
        self.leaving
            .iter()
            .filter_map(|left| {
                let place = left.place(now);
                (place.opacity > 0.).then_some((left.shelf, &left.row, place))
            })
            .collect()
    }
}

/// How full a tile's bar is, and its colour.
fn progress(item: &Item) -> Option<(f32, u32)> {
    if let Some(done) = item.media.as_ref().and_then(|media| media.progress) {
        return Some((done, LAVENDER));
    }
    let download = item.game.as_ref()?.download;
    Some((download.bar()?, if download.running() { GREEN } else { OVERLAY }))
}

/// How far to slide the row so the focused tile is second, without leaving
/// a gap after the last tile.
fn scroll_for(focused: usize, count: usize) -> f32 {
    let whole = count as f32 * SLOT - GAP + GROW;
    (focused as f32 * SLOT - SLOT).clamp(0., (whole - ROW_W).max(0.))
}

impl Home {
    /// The tiles of the shelf in front, slid to where `ribbon` has them.
    pub(super) fn ribbon_view(&self, k: f32) -> AnyElement {
        self.row_view(self.shelf, &self.ribbon.row, k)
    }

    /// The tiles of `shelf`, as `row` has them.
    pub(super) fn row_view(&self, shelf: usize, row: &Row, k: f32) -> AnyElement {
        let u = |x: f32| px(x * k);
        let items = self.shelves.get(shelf).map_or(&[][..], |shelf| &shelf.items[..]);
        let now = Instant::now();
        let offset = row.scroll.value_at(now);
        let tiles = items.iter().enumerate().filter_map(|(index, item)| {
            let left = row.x(index, now) - offset;
            // Only what is on screen, give or take a tile.
            (left > -SLOT - GROW && left < ROW_W + SLOT).then(|| {
                let tile = self.tile_view(item, row.focus(index, now), left, k);
                // Not one of a shelf that is on its way out, nor half gone
                // past the edge.
                let there = shelf == self.shelf && left > -SLOT / 2.;
                tile.when(there, |tile| tile.child(spot::over(Spot::Tile(index), u(16.))))
            })
        });
        div().relative().w(u(ROW_W)).h(u(ROW_H)).children(tiles).into_any_element()
    }

    fn tile_view(&self, item: &Item, focus: f32, left: f32, k: f32) -> gpui::Div {
        let u = |x: f32| px(x * k);
        let on = focus > 0.5;
        let running = self.running(item);
        // A tile sliding out past the left margin fades into the black,
        // gone by the time it is halfway out.
        let edge = ((left + SLOT / 2.) / (SLOT / 2.)).clamp(0., 1.);
        let w = TILE_W + GROW * focus;
        let black = hsla(0., 0., 0., 1.);

        let face = match (&item.brand, &item.tile) {
            (Some(brand), _) => div()
                .size_full()
                .overflow_hidden()
                .flex()
                .items_center()
                .gap(u(22.))
                // Less on the name's side, whose end is seldom reached.
                .pl(u(30.))
                .pr(u(14.))
                .rounded(u(14.))
                .bg(linear_gradient(120., linear_color_stop(rgb(brand.from), 0.), linear_color_stop(rgb(brand.to), 1.)))
                .children(brand.icon.clone().map(|icon| img(icon).size(u(76. + 16. * focus)).flex_none().object_fit(ObjectFit::Contain)))
                .child(
                    // Long names wrap onto a second line instead of
                    // running off the banner.
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .line_height(gpui::relative(1.05))
                        .text_size(u(banner_size(&item.title, on)))
                        .tails(u(banner_size(&item.title, on)))
                        // One word can only wrap by breaking it: it stays on
                        // its line, cut short if it still does not fit.
                        .when(!item.title.contains(char::is_whitespace), |name| name.whitespace_nowrap().text_ellipsis())
                        .text_color(rgb(TEXT))
                        .child(item.title.clone()),
                )
                .into_any_element(),
            // The picture is cropped to the tile, never spilling past the
            // ring. One that cannot be read (cut short, or not a picture)
            // shows the name instead of an empty tile.
            (None, Some(tile)) => {
                let title = item.title.clone();
                div()
                    .size_full()
                    .overflow_hidden()
                    .rounded(u(14.))
                    // Children are clipped to a rectangle, so the picture
                    // rounds its own corners.
                    .child(
                        img(tile.clone())
                            .size_full()
                            .rounded(u(14.))
                            .object_fit(ObjectFit::Fill)
                            .with_fallback(move || name_face(&title, k)),
                    )
                    .into_any_element()
            }
            // No picture (yet): the name.
            (None, None) => name_face(&item.title, k),
        };
        // Darkened with black laid over it rather than made see-through,
        // which turns bright pictures muddy. A running app stays bright.
        let dim = if running { 0. } else { DIM * (1. - focus) };
        let shade = 1. - (1. - dim) * edge;
        let face = div()
            .relative()
            .size_full()
            .child(face)
            // How far through a show or movie, as on the details page, or
            // how far along a game's download is: green while it moves,
            // grey while paused.
            .children(progress(item).map(|(done, color)| {
                div()
                    .absolute()
                    .bottom(u(10.))
                    .left(u(12.))
                    .right(u(12.))
                    .h(u(6.))
                    .rounded_full()
                    .bg(hsla(0., 0., 0., 0.7))
                    .child(div().h_full().w(gpui::relative(done.max(0.03))).rounded_full().bg(rgb(color)))
            }))
            .children((shade > 0.001).then(|| div().absolute().top_0().left_0().size_full().rounded(u(14.)).bg(black.opacity(shade))));

        // Focus is a ring, never a filled block: a thin bright line is
        // something the drift can sweep off a pixel. Between the ring and
        // the picture is a thin band of black, so the ring reads on bright
        // art. A running app keeps a thin green ring even without focus.
        let lavender: gpui::Hsla = rgb(LAVENDER).into();
        let green: gpui::Hsla = rgb(GREEN).into();
        let ring = if focus > 0.01 {
            lavender.opacity(focus * edge)
        } else if running {
            green.opacity(edge)
        } else {
            black.opacity(0.)
        };
        div()
            .absolute()
            .left(u(left))
            .bottom_0()
            .w(u(w))
            .h(u(tile_h(w)))
            .p(u(6.))
            .rounded(u(20.))
            .border_4()
            .border_color(ring)
            .bg(black.opacity(focus))
            .child(face)
            .children(running.then(|| open_dot(k).opacity(edge)))
    }
}

/// The mark in the corner of the tile of something open.
pub(super) fn open_dot(k: f32) -> gpui::Div {
    let u = |x: f32| px(x * k);
    div().absolute().top(u(14.)).right(u(14.)).size(u(18.)).rounded_full().bg(rgb(GREEN)).border_2().border_color(gpui::black())
}

/// How big a banner's name is beside its icon (`on`: with focus). A long one
/// is smaller, to wrap onto more lines; and no word is wider than the room
/// there, as one that is would be broken in the middle.
fn banner_size(title: &str, on: bool) -> f32 {
    let (short, long, room) = if on { (44., 36., 168.) } else { (38., 30., 136.) };
    // One word cannot wrap, and is as big as fits.
    let wraps = title.trim().contains(char::is_whitespace) && super::view::text_width(title) >= 10;
    let size: f32 = if wraps { long } else { short };
    let longest = title.split_whitespace().map(word_width).fold(0.3, f32::max);
    size.min(room / longest).max(22.)
}

/// How wide a word is in the interface's font, of its size: about, by the
/// kinds of its letters ("Downloads" is 3.6, "Communication" 5.6).
fn word_width(word: &str) -> f32 {
    word.chars()
        .map(|c| match c {
            'm' | 'M' | 'W' | 'Q' | 'X' | '%' => 0.66,
            'i' | 'j' | 'l' | 'I' | '.' | ',' | ':' | ';' | '\'' | '!' | '|' => 0.26,
            't' | 'f' | 'r' | 'a' | 'c' | 'd' | 's' | 'e' | 'o' | 'u' | 'v' | '-' | '1' => 0.4,
            'a'..='z' | '0'..='9' => 0.46,
            'A'..='Z' => 0.52,
            c => 0.5 * super::view::text_width(c.encode_utf8(&mut [0; 4])) as f32,
        })
        .sum()
}

/// A tile with no picture to show: its name, kept inside the tile however
/// long.
fn name_face(title: &str, k: f32) -> AnyElement {
    let u = |x: f32| px(x * k);
    let size = u(if super::view::text_width(title) > 16 { 30. } else { 40. });
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .px(u(20.))
        .overflow_hidden()
        .rounded(u(14.))
        .border_2()
        .border_color(rgb(OVERLAY))
        .child(
            div()
                .min_w_0()
                .text_center()
                .line_clamp(2)
                .text_ellipsis()
                .line_height(gpui::relative(1.05))
                .text_size(size)
                .tails(size)
                .text_color(rgb(TEXT))
                .child(title.to_string()),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    #[test]
    fn no_word_of_a_banner_name_is_broken() {
        for on in [false, true] {
            let size = |title| super::banner_size(title, on);
            // Short names are as big as they come, long ones smaller.
            assert_eq!(size("Steam"), size("All apps"));
            assert!(size("Connect Jellyfin") < size("Steam"));
            // One word cannot wrap, so the longer it is the smaller.
            assert!(size("Downloads") > size("Steam") - 2.);
            assert!(size("Aeronautics") < size("Downloads"));
            assert!(size("Communication") < size("Aeronautics"));
            // Two words of nine wrap between them instead.
            assert_eq!(size("Big Words"), size("Steam"));
            // The longest word sets it, wherever it is.
            assert_eq!(size("Better Create Communication"), size("Communication"));
            // Never too small to read; past that it is cut short.
            assert_eq!(size("Donaudampfschifffahrt"), 22.);
        }
    }

    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_new_shelf_comes_in_as_the_old_one_goes() {
        let start = Instant::now();
        let mut ribbon = Ribbon::new();
        ribbon.follow(0, 0, 10, start);
        assert_eq!(ribbon.place(start).opacity, 1., "the first shelf is simply there");
        assert!(ribbon.leaving(start).is_empty());
        ribbon.follow(1, 0, 10, start);
        let place = ribbon.place(start);
        assert!(place.opacity == 0. && place.top == RISE, "comes up from below");
        let leaving = ribbon.leaving(start);
        let (left, _, going) = leaving.first().expect("the old row stays to slide away");
        assert_eq!(*left, 0);
        assert!(going.opacity == 1. && going.top == 0.);
        assert!(ribbon.moving(start + ms(50)));
        let done = start + MOVE_TIME;
        assert_eq!(ribbon.place(done).opacity, 1.);
        assert!(ribbon.leaving(done).is_empty());
        assert!(!ribbon.moving(done + SLIDE_TIME));
    }

    #[test]
    fn going_back_mid_change_turns_both_rows_around() {
        let start = Instant::now();
        let mut ribbon = Ribbon::new();
        ribbon.follow(0, 0, 10, start);
        ribbon.follow(1, 0, 10, start);
        let then = start + ms(60);
        let coming = ribbon.place(then).opacity;
        let going = ribbon.leaving(then)[0].2.opacity;
        assert!(coming > 0.1 && coming < 1., "{coming}");
        ribbon.follow(0, 0, 10, then);
        // No jumps: the shelf going back out is as far in as it was, and the
        // one coming back is as far out as it was.
        assert!((ribbon.place(then).opacity - going).abs() < 1e-4);
        let leaving = ribbon.leaving(then);
        assert_eq!(leaving.len(), 1);
        assert_eq!(leaving[0].0, 1);
        assert!((leaving[0].2.opacity - coming).abs() < 1e-4);
    }

    #[test]
    fn quick_shelf_changes_keep_every_row_that_still_shows() {
        let start = Instant::now();
        let mut ribbon = Ribbon::new();
        ribbon.follow(0, 0, 10, start);
        ribbon.follow(1, 0, 10, start);
        ribbon.follow(2, 0, 10, start + ms(40));
        let now = start + ms(40);
        let shelves: Vec<usize> = ribbon.leaving(now).iter().map(|(shelf, _, _)| *shelf).collect();
        assert_eq!(shelves, vec![0, 1], "the first shelf is still sliding away too");
    }

    #[test]
    fn a_row_changing_direction_does_not_jump() {
        let start = Instant::now();
        let mut ribbon = Ribbon::new();
        ribbon.follow(0, 0, 10, start);
        ribbon.follow(1, 0, 10, start);
        // Shelf 1 is partly up from below when shelf 2 is asked for.
        let then = start + ms(50);
        let before = ribbon.place(then);
        assert!(before.top > 0. && before.opacity > 0. && before.opacity < 1.);
        ribbon.follow(2, 0, 10, then);
        let leaving = ribbon.leaving(then);
        let (_, _, after) = leaving.iter().find(|(shelf, _, _)| *shelf == 1).unwrap();
        assert!((after.top - before.top).abs() < 1e-3, "{} vs {}", after.top, before.top);
        assert!((after.opacity - before.opacity).abs() < 1e-4);
        // It ends a row's height above, gone.
        let end = then + MOVE_TIME;
        assert!(ribbon.leaving(end).iter().all(|(shelf, _, _)| *shelf != 1));
        // Going back to it now picks it up where it is, too.
        let mut ribbon = Ribbon::new();
        ribbon.follow(0, 0, 10, start);
        ribbon.follow(1, 0, 10, start);
        ribbon.follow(2, 0, 10, then);
        let mid = then + ms(30);
        let was = ribbon.leaving(mid).into_iter().find(|(shelf, _, _)| *shelf == 1).map(|(_, _, place)| place).unwrap();
        ribbon.follow(1, 0, 10, mid);
        let now = ribbon.place(mid);
        assert!((now.top - was.top).abs() < 1e-3 && (now.opacity - was.opacity).abs() < 1e-4);
    }

    #[test]
    fn taking_out_the_focused_tile_focuses_the_next_one() {
        let start = Instant::now();
        let mut ribbon = Ribbon::new();
        ribbon.follow(0, 1, 5, start);
        // Two running games at the front; the focused second one was closed.
        ribbon.shift(0, 2, -1, start);
        ribbon.follow(0, 0, 4, start);
        let grow = |index| ribbon.row.grow.iter().find(|(at, _)| *at == index).map(|(_, grow)| (grow.value_at(start), grow.target()));
        assert_eq!(grow(0), Some((0., 1.)), "the game left grows in, it does not inherit full focus");
    }

    #[test]
    fn the_tiles_after_one_taken_away_close_up() {
        let start = Instant::now();
        let mut ribbon = Ribbon::new();
        ribbon.follow(0, 2, 10, start);
        let places = |ribbon: &Ribbon, tiles: &[usize], now| tiles.iter().map(|at| ribbon.row.x(*at, now) - ribbon.row.scroll.value_at(now)).collect::<Vec<_>>();
        let before = places(&ribbon, &[0, 1, 3, 4], start);
        ribbon.remove(0, 2, start);
        ribbon.follow(0, 2, 9, start);
        assert_eq!(places(&ribbon, &[0, 1, 2, 3], start), before, "everything is where it was at first");
        assert_eq!(places(&ribbon, &[2], start + ms(5000)), [2. * SLOT - SLOT]);
        ribbon.follow(0, 2, 9, start + ms(5000));
        assert!(ribbon.row.gap.is_none() && !ribbon.moving(start + ms(5000)));
    }

    #[test]
    fn a_tile_put_in_front_slides_the_row_over() {
        let start = Instant::now();
        let mut ribbon = Ribbon::new();
        ribbon.follow(0, 0, 10, start);
        ribbon.shift(0, 0, 1, start);
        // Everything keeps its place on screen at first...
        assert_eq!(ribbon.row.scroll.value_at(start), SLOT);
        assert_eq!(ribbon.focused, 1);
        assert!(ribbon.row.grow.iter().any(|(index, _)| *index == 1));
        // ...then slides right, bringing the new tile in from the left.
        ribbon.follow(0, 1, 11, start);
        assert_eq!(ribbon.row.scroll.target(), 0.);
        assert!(ribbon.moving(start + ms(10)));
    }
}
