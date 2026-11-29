//! The row of tiles along the bottom of the home screen. Moving along it
//! slides the whole row, so focus stays in the second place (the first at
//! the start of a shelf) and the tile before it peeks in on the left. Near
//! the end, where there is nothing more to slide in, focus moves right
//! instead and the last tile stops at the right margin.

use std::time::Duration;

use gpui::{AnyElement, ObjectFit, div, hsla, img, linear_color_stop, linear_gradient, prelude::*, px, rgb};

use super::{GREEN, Home, LAVENDER, MOVE_TIME, OVERLAY, TEXT};
use crate::{detail::Glide, library::Item};

/// How long the row takes to slide one place.
pub(super) const SLIDE_TIME: Duration = Duration::from_millis(280);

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

/// Where the row is slid to and which tiles are grown, between frames.
pub(super) struct Ribbon {
    /// The shelf and tile it last showed. A new shelf starts in place.
    shelf: Option<usize>,
    focused: usize,
    /// How far the row is slid left, in 1080p units.
    scroll: Glide,
    /// Tiles with some focus, 0 to 1: the focused one growing, the ones
    /// that had focus shrinking back.
    grow: Vec<(usize, Glide)>,
}

impl Ribbon {
    pub(super) fn new() -> Ribbon {
        Ribbon { shelf: None, focused: 0, scroll: Glide::new(0., SLIDE_TIME), grow: Vec::new() }
    }

    /// Brings the row in step with the focus. Called on every frame.
    pub(super) fn follow(&mut self, shelf: usize, focused: usize, count: usize) {
        let target = scroll_for(focused, count);
        if self.shelf != Some(shelf) {
            // A new shelf rises into place already slid to its focus; only
            // the focused tile grows, in time with the rise.
            let first = self.shelf.is_none();
            let mut grow = Glide::new(if first { 1. } else { 0. }, MOVE_TIME);
            grow.set(1.);
            self.shelf = Some(shelf);
            self.focused = focused;
            self.scroll = Glide::new(target, SLIDE_TIME);
            self.grow = vec![(focused, grow)];
            return;
        }
        if self.focused != focused {
            for (_, grow) in self.grow.iter_mut().filter(|(index, _)| *index != focused) {
                grow.set(0.);
            }
            match self.grow.iter_mut().find(|(index, _)| *index == focused) {
                Some((_, grow)) => grow.set(1.),
                None => {
                    let mut grow = Glide::new(0., SLIDE_TIME);
                    grow.set(1.);
                    self.grow.push((focused, grow));
                }
            }
            self.focused = focused;
        }
        self.scroll.set(target);
        self.grow.retain(|(index, grow)| *index == focused || grow.moving() || grow.now() > 0.);
    }

    pub(super) fn moving(&self) -> bool {
        self.scroll.moving() || self.grow.iter().any(|(_, grow)| grow.moving())
    }

    /// How focused tile `index` is, 0 to 1.
    fn focus(&self, index: usize) -> f32 {
        self.grow.iter().filter(|(at, _)| *at == index).map(|(_, grow)| grow.now()).sum::<f32>().min(1.)
    }

    /// The left edge of tile `index` before sliding: every tile before it,
    /// plus whatever they have grown.
    fn x(&self, index: usize) -> f32 {
        index as f32 * SLOT + self.grow.iter().filter(|(at, _)| *at < index).map(|(_, grow)| GROW * grow.now()).sum::<f32>()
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
        let u = |x: f32| px(x * k);
        let items = &self.shelves[self.shelf].items;
        let offset = self.ribbon.scroll.now();
        let tiles = items.iter().enumerate().filter_map(|(index, item)| {
            let left = self.ribbon.x(index) - offset;
            // Only what is on screen, give or take a tile.
            (left > -SLOT - GROW && left < ROW_W + SLOT).then(|| self.tile_view(item, index, left, k))
        });
        div().relative().w(u(ROW_W)).h(u(ROW_H)).children(tiles).into_any_element()
    }

    fn tile_view(&self, item: &Item, index: usize, left: f32, k: f32) -> AnyElement {
        let u = |x: f32| px(x * k);
        let focus = self.ribbon.focus(index);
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
                .px(u(30.))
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
                        .text_size(u(match (item.title.chars().count() > 9, on) {
                            (false, true) => 44.,
                            (false, false) => 38.,
                            (true, true) => 36.,
                            (true, false) => 30.,
                        }))
                        .text_color(rgb(TEXT))
                        .child(item.title.clone()),
                )
                .into_any_element(),
            // The picture is cropped to the tile, never spilling past the ring.
            (None, Some(tile)) => div()
                .size_full()
                .overflow_hidden()
                .rounded(u(14.))
                // Children are clipped to a rectangle, so the picture
                // rounds its own corners.
                .child(img(tile.clone()).size_full().rounded(u(14.)).object_fit(ObjectFit::Fill))
                .into_any_element(),
            (None, None) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded(u(14.))
                .border_2()
                .border_color(rgb(OVERLAY))
                .text_size(u(40.))
                .text_color(rgb(TEXT))
                .child(item.title.clone())
                .into_any_element(),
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
            .children(running.then(|| {
                div()
                    .absolute()
                    .top(u(14.))
                    .right(u(14.))
                    .size(u(18.))
                    .rounded_full()
                    .bg(green.opacity(edge))
                    .border_2()
                    .border_color(black)
            }))
            .into_any_element()
    }
}
