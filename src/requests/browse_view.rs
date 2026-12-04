//! Drawing the Discover tab: the focused poster's wide picture graded into
//! black behind its words, and under them two shelves of posters. Posters
//! are pictures and may be bright; everything else is thin type and rings.

use std::time::Instant;

use gpui::{AnyElement, Div, ObjectFit, Window, div, hsla, img, linear_color_stop, linear_gradient, prelude::*, px, relative, rgb};

use super::{
    Looking, Requests,
    api::{Found, Size, State},
    browse::{ACROSS, SHELVES_SHOWN},
    discover,
    view::{OVERLAY, PANEL_LEFT, RED, SUBTEXT, TEXT, TITLE_TOP, color, standing, state_tone},
};
use crate::home::backdrop::{FADE, Pan, SETTLE};

pub const POSTER_W: f32 = 150.;
pub const POSTER_H: f32 = 225.;
const STEP: f32 = POSTER_W + 20.;
/// From one shelf's name to the next one's.
const PITCH: f32 = 286.;
const SHELVES_TOP: f32 = 388.;
/// Room left of the first poster for its ring.
const EDGE: f32 = 12.;
const ART_W: f32 = 1220.;
const ART_H: f32 = 686.;

impl Requests {
    /// The Discover tab's layers, back to front.
    pub(super) fn discover_view(&mut self, window: &mut Window, k: f32, dx: f32, dy: f32, shown: f32, changed: f32) -> Vec<AnyElement> {
        let u = |x: f32| px(x * k);
        let focused = self.focused().filter(|_| self.in_tab).cloned();
        // The picture changes once focus has rested, as the home screen's does.
        let wanted = focused.as_ref().and_then(|found| self.picture(Size::Backdrop, found.backdrop.as_ref()));
        self.art.want(wanted.as_ref());
        let waiting = self.art.settle(SETTLE, FADE);
        if waiting || self.art.moving() {
            window.request_animation_frame();
        }
        let black = hsla(0., 0., 0., 1.);
        let clear = hsla(0., 0., 0., 0.);
        let art = div()
            .absolute()
            .right(u(-20. - dx * 0.5))
            .top(u(-12. + dy * 0.5))
            .w(u(ART_W))
            .h(u(ART_H))
            .opacity(0.3 + 0.7 * changed)
            .child(self.art.view(k, ART_W, ART_H, Pan::default()))
            .child(div().absolute().size_full().bg(black.opacity(0.36)))
            .child(div().absolute().top_0().left_0().w(u(900.)).h_full().bg(linear_gradient(90., linear_color_stop(black, 0.), linear_color_stop(clear, 1.))))
            .child(div().absolute().bottom_0().left_0().w_full().h(u(420.)).bg(linear_gradient(0., linear_color_stop(black, 0.08), linear_color_stop(clear, 1.))));

        let left = PANEL_LEFT + dx + (1. - shown) * 40.;
        let words = div().absolute().left(u(left)).top(u(TITLE_TOP + dy)).w(u(1000.)).opacity(0.4 + 0.6 * changed).child(match &focused {
            Some(found) => self.hero(found, k),
            None => self.no_hero(k),
        });

        let shelves = div()
            .absolute()
            .left(u(PANEL_LEFT - EDGE + dx))
            .top(u(SHELVES_TOP + dy + (1. - changed) * 24.))
            .w(u(1920. - PANEL_LEFT + EDGE + 40.))
            .h(u(PITCH * SHELVES_SHOWN as f32))
            .overflow_hidden()
            .opacity(0.3 + 0.7 * changed)
            .children(self.shelves_view(k));
        vec![art.into_any_element(), words.into_any_element(), shelves.into_any_element()]
    }

    /// The focused poster's name, facts and what it is about.
    fn hero(&self, found: &Found, k: f32) -> Div {
        let u = |x: f32| px(x * k);
        let mut facts: Vec<String> = Vec::new();
        facts.extend(found.year.clone());
        facts.push(found.kind.word().to_string());
        if let Some(rating) = found.rating {
            facts.push(format!("TMDB {rating:.1}"));
        }
        facts.extend(discover::genre_words(&found.genres, 2).into_iter().map(String::from));
        let mut line = div().flex().items_center().gap(u(16.)).text_size(u(28.)).text_color(rgb(SUBTEXT));
        if let Some(words) = standing(found.state) {
            line = line.child(div().flex_none().text_color(color(state_tone(found.state), 0.95)).child(words));
        }
        for (index, fact) in facts.into_iter().enumerate() {
            if index > 0 || found.state != State::New {
                line = line.child(div().text_color(rgb(OVERLAY)).child("·"));
            }
            line = line.child(div().whitespace_nowrap().child(fact));
        }
        div()
            .flex()
            .flex_col()
            .gap(u(12.))
            .child(div().text_size(u(72.)).line_height(relative(1.1)).text_color(rgb(TEXT)).truncate().child(found.title.clone()))
            .child(line)
            .child(
                div()
                    .mt(u(4.))
                    .max_w(u(780.))
                    .line_clamp(3)
                    .text_ellipsis()
                    .line_height(relative(1.25))
                    .text_size(u(27.))
                    .text_color(color(TEXT, 0.85))
                    .child(found.overview.clone()),
            )
    }

    /// Nothing focused: the tab's name, and what is going on.
    fn no_hero(&self, k: f32) -> Div {
        let u = |x: f32| px(x * k);
        let failed = self.shelves.iter().find_map(|shelf| shelf.failed.clone());
        let reading = self.shelves.iter().any(|shelf| shelf.loading);
        let any = self.shelves.iter().any(|shelf| !shelf.items.is_empty());
        let (words, tone) = match (any, failed, reading) {
            (true, _, _) => ("What is trending, popular and coming soon. A on a poster opens its page.".to_string(), OVERLAY),
            (false, Some(error), _) => (error, RED),
            (false, None, true) => ("Reading the shelves…".to_string(), OVERLAY),
            (false, None, false) if matches!(self.looking, Looking::Idle) && self.jellyseerr().key.is_empty() => {
                ("Jellyseerr needs its API key first: add it under Servers.".to_string(), OVERLAY)
            }
            (false, None, false) => ("Nothing to show yet".to_string(), OVERLAY),
        };
        div()
            .flex()
            .flex_col()
            .gap(u(28.))
            .child(div().text_size(u(80.)).line_height(relative(1.)).text_color(rgb(TEXT)).child("Discover"))
            .child(div().max_w(u(780.)).text_size(u(32.)).text_color(rgb(tone)).child(words))
    }

    fn shelves_view(&self, k: f32) -> Vec<AnyElement> {
        let u = |x: f32| px(x * k);
        let scroll = self.shelves_scroll.now();
        let now = Instant::now();
        let mut rows = Vec::new();
        for (place, index) in self.shelves_shown().into_iter().enumerate() {
            let y = (place as f32 - scroll) * PITCH;
            if y <= -PITCH || y >= PITCH * SHELVES_SHOWN as f32 {
                continue;
            }
            let shelf = &self.shelves[index];
            let lit = self.in_tab && index == self.shelf;
            let across = shelf.scroll.value_at(now);
            let start = (across.floor().max(0.) as usize).saturating_sub(1);
            let posters = shelf.items.iter().enumerate().skip(start).take(ACROSS + 3).map(|(at, found)| {
                // A poster sliding out on the left fades instead of being cut.
                let edge = ((at as f32 - across) * 2. + 1.).clamp(0., 1.);
                let picture = self.picture(Size::Poster, found.poster.as_ref());
                poster(found, picture, POSTER_W, POSTER_H, lit && at == shelf.at, k).opacity(edge * if lit { 1. } else { 0.55 })
            });
            let row: AnyElement = if shelf.items.is_empty() {
                let words = if shelf.loading || shelf.pages == 0 { "Reading…" } else { "" };
                div().absolute().top(u(60.)).left(u(EDGE)).text_size(u(28.)).text_color(rgb(OVERLAY)).child(words).into_any_element()
            } else {
                div().absolute().top(u(44.)).left(u(EDGE + (start as f32 - across) * STEP)).flex().gap(u(STEP - POSTER_W)).children(posters).into_any_element()
            };
            let place_words = (lit && shelf.items.len() > 1).then(|| format!("{} of {}{}", shelf.at + 1, shelf.items.len(), if shelf.pages < shelf.total { "+" } else { "" }));
            rows.push(
                div()
                    .absolute()
                    .left_0()
                    .top(u(y))
                    .w_full()
                    .h(u(PITCH))
                    // A shelf sliding out under the words fades away.
                    .opacity((1. + y / PITCH * 1.5).clamp(0., 1.))
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left(u(EDGE))
                            .h(u(40.))
                            .flex()
                            .items_center()
                            .gap(u(18.))
                            .child(div().text_size(u(28.)).text_color(if lit { rgb(TEXT).into() } else { color(TEXT, 0.5) }).child(discover::SHELVES[index].name))
                            .children(place_words.map(|words| div().text_size(u(22.)).text_color(rgb(OVERLAY)).child(words))),
                    )
                    .child(row)
                    .into_any_element(),
            );
        }
        rows
    }
}

/// A poster with a thin ring when focused, and a word in its corner when
/// it has been asked for or is in the library. One without a picture shows
/// its name in thin type on black.
pub fn poster(found: &Found, picture: Option<std::path::PathBuf>, w: f32, h: f32, focused: bool, k: f32) -> Div {
    let u = |x: f32| px(x * k);
    let face: AnyElement = match picture {
        Some(path) => img(path).size_full().object_fit(ObjectFit::Cover).into_any_element(),
        None => div()
            .size_full()
            .p(u(12.))
            .flex()
            .items_end()
            .text_size(u(22.))
            .line_height(relative(1.1))
            .text_color(color(TEXT, 0.5))
            .child(found.title.clone())
            .into_any_element(),
    };
    let badge = standing(found.state).map(|words| {
        div()
            .absolute()
            .top(u(8.))
            .left(u(8.))
            .px(u(9.))
            .h(u(26.))
            .flex()
            .items_center()
            .rounded(u(13.))
            .bg(hsla(0., 0., 0., 0.78))
            .border_1()
            .border_color(color(state_tone(found.state), 0.75))
            .text_size(u(16.))
            .text_color(color(state_tone(found.state), 0.95))
            .child(words)
    });
    div()
        .relative()
        .flex_none()
        .w(u(w))
        .h(u(h))
        .rounded(u(14.))
        .overflow_hidden()
        .border_2()
        .border_color(if focused { color(TEXT, 0.95) } else { color(TEXT, 0.1) })
        .child(face)
        .children(badge)
}
