//! Drawing the home screen: the backdrop, the shelves and their names, the
//! clock corner, and the pages, panels and notices over them.

use std::path::PathBuf;

use super::*;
use crate::{
    detail::View,
    spot::{self, Spot},
    text::Tails,
};

impl Home {
    /// How far a notice steps aside for an open panel (quick settings, a
    /// page's menu, the versions), so that it never covers its words; it
    /// comes and goes with the panel.
    fn beside(&self) -> f32 {
        let quick = self.quick.as_ref().map(|quick| (quick::WIDTH, quick.shown()));
        let menu = self.tile_menu.drawn().map(|(_, shown)| (detail::PANEL_W, shown));
        let page = self.detail.as_ref().and_then(Detail::panel);
        [quick, menu, page].into_iter().flatten().map(|(width, shown)| (width + 24.) * shown).fold(0., f32::max)
    }

    pub(super) fn notice_view(&mut self, window: &mut Window, k: f32, dx: f32, dy: f32) -> Option<gpui::AnyElement> {
        let now = Instant::now();
        let beside = self.beside();
        let small = self.screen.small || self.screen.small_video;
        let hint = self.english_hint();
        let notice = self.notice.as_mut()?;
        if notice.since.elapsed() >= NOTICE_TIME {
            notice.shown.hide_at(now);
        }
        if notice.shown.gone_at(now) {
            self.notice = None;
            return None;
        }
        // 0 while hidden, 1 while fully shown: eases out on the way in, in
        // on the way out.
        let shown = notice.shown.value_at(now);
        if notice.shown.moving_at(now) {
            window.request_animation_frame();
        }
        let u = |x: f32| px(x * k);
        // Always top right, under the clock (the lowest, on the pages that
        // open over the home screen); slides in from the right edge.
        let right = 72. + beside + notice.nudge.0 - dx - (1. - shown) * 140.;
        // Below a small video in the corner, which is over everything
        // (labwc's region "corner"), unless it stepped aside from there.
        let below = if small { 318. * (1. - beside / (72. + quick::WIDTH)).max(0.) } else { 0. };
        let top = 172. + below + notice.nudge.1 + dy;

        let card = div()
            .absolute()
            .w(u(560.))
            .flex()
            .gap(u(18.))
            .items_center()
            .px(u(26.))
            .py(u(18.))
            .rounded(u(22.))
            // True black inside, a thin coloured line around: nothing bright
            // and solid for the panel to remember.
            .bg(gpui::black())
            .border_2()
            .border_color(rgb(notice.color))
            .opacity(shown)
            .child(div().size(u(14.)).flex_none().rounded_full().bg(rgb(notice.color)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .tails(u(24.))
                    .child(div().text_size(u(32.)).text_color(rgb(TEXT)).line_clamp(2).text_ellipsis().child(notice.title.clone()))
                    .children((!notice.detail.is_empty()).then(|| {
                        div().text_size(u(24.)).text_color(rgb(SUBTEXT)).line_height(gpui::relative(1.25)).line_clamp(2).text_ellipsis().tails(u(24.)).child(format!("{}{hint}", notice.detail))
                    })),
            );
        Some(card.top(u(top)).right(u(right)).into_any_element())
    }
}

impl Render for Home {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _frame = crate::timing::frame();
        crate::health::first_frame();
        if let Some(back) = self.back_at.take()
            && std::env::var_os("MOLCAJETE_DEBUG").is_some()
        {
            eprintln!("molcajete: back in front, first frame after {:.0} ms", back.elapsed().as_secs_f64() * 1000.);
        }
        self.pictures.update(cx, |pictures, cx| pictures.trim(window, cx));
        // Everything is laid out for 1920x1080 and scaled to the real screen.
        let view = window.viewport_size();
        self.measured(window);
        self.hide_pointer(window, cx);
        let k = f32::from(view.width) / 1920.0;
        let u = |x: f32| px(x * k);

        // Slow loop that shifts the whole interface, so no bright pixel stays put.
        let phase = self.started.elapsed().as_secs_f32() / DRIFT_PERIOD * std::f32::consts::TAU;
        let (dx, dy) = (phase.sin() * DRIFT_REACH, (phase * 2.0).sin() * DRIFT_REACH * 0.6);
        let notice = if self.notice_over() { None } else { self.notice_view(window, k, dx, dy) };
        // Over a game or an app it is on a layer of its own (over.rs).
        let quick = if self.quick_layered() { None } else { self.quick_view(window, k, dx, dy) };
        let behind = self.picture_behind();
        let detail = self.detail.as_mut().and_then(|page| page.view(window, k, dx, dy, behind));
        if detail.is_none() {
            self.detail = None;
        }

        let menu = self.tile_menu_view(window, k);

        // Settings, over everything else, the Requests page under it and the
        // search page under both each cover the whole screen once fully up;
        // on its way in or out one is drawn on black over what is under it.
        let coming = |page: gpui::AnyElement, shown: f32| div().absolute().top_0().left_0().size_full().occlude().bg(hsla(0., 0., 0., shown)).child(page);
        let settings = match self.settings_view(window, k, dx, dy) {
            Some((page, shown)) if shown >= 1. => return self.root(cx).child(page).children(quick).children(notice),
            other => other.map(|(page, shown)| coming(page, shown)),
        };
        let requests = match self.requests_view(window, k, dx, dy) {
            Some((page, shown)) if shown >= 1. => return self.root(cx).child(page).children(settings).children(quick).children(notice),
            other => other.map(|(page, shown)| coming(page, shown)),
        };
        let search = match self.search_view(window, k, dx, dy) {
            Some((page, shown)) if shown >= 1. => {
                let detail = detail.map(|detail| detail.page);
                return self.root(cx).child(page).children(detail).children(menu).children(requests).children(settings).children(quick).children(notice);
            }
            other => other.map(|(page, shown)| coming(page, shown)),
        };
        let connect = self.connect_view(window, k);

        let moved = ease(self.moved_at, MOVE_TIME);

        // Idle care (idle.rs): a slow pan after a while, then dimming and
        // other pictures. The first frame after input puts it all back.
        let waits = idle::waits();
        let idle_for = self.idle_for();
        let panning = idle_for >= waits.pan;
        let dimmed_for = idle_for.checked_sub(waits.dim);
        if self.was_idle && !panning {
            self.woke_at = Instant::now();
            if self.idle_picture.take().is_some() {
                let hero = self.focused().hero.clone();
                self.backdrop.show(hero, backdrop::FADE);
            }
            self.idle_turn = 0;
        }
        self.was_idle = panning;
        let pan = if panning {
            self.woke_pan = idle::pan(idle_for - waits.pan);
            self.woke_pan
        } else {
            self.woke_pan.scaled(1. - ease(self.woke_at, FADE_TIME))
        };
        if let Some(dimmed_for) = dimmed_for {
            let turn = (dimmed_for.as_secs_f32() / waits.turn.as_secs_f32()) as usize;
            if turn == 0 && self.idle_turn == 0 {
                // Something to turn to: pictures that were not fetched yet.
                self.idle_turn = usize::MAX;
                self.fetch_heroes(12);
            } else if turn > 0 && turn != self.idle_turn {
                self.idle_turn = turn;
                let showing = self.idle_picture.clone().or_else(|| self.focused().hero.clone());
                if let Some(picture) = self.turn_picture(turn, showing.as_ref()) {
                    self.idle_picture = Some(picture);
                }
            }
        }

        // The picture changes once focus has rested on a tile (backdrop.rs).
        let wanted = self.idle_picture.clone().or_else(|| self.focused().hero.clone());
        self.backdrop.want(wanted.as_ref());
        let fade = match self.idle_picture {
            // With the TV off it is just swapped: a long fade is hundreds of
            // frames nobody sees.
            Some(_) if self.unwatched() => Duration::from_millis(1),
            Some(_) => idle::TURN_FADE,
            None => backdrop::FADE,
        };
        let waiting = self.backdrop.settle(backdrop::SETTLE, fade);

        let now = Instant::now();
        self.ribbon.follow(self.shelf, self.item[self.shelf], self.shelves[self.shelf].items.len(), now);
        // A new shelf comes in from the side it was moved to, and the one
        // left goes out the other way (ribbon.rs).
        let place = self.ribbon.place(now);
        let leaving = self.ribbon.leaving(now);
        // The list of shelf names scrolls past `NAMES_SHOWN`, keeping the
        // focused one in the middle.
        let shown = NAMES_SHOWN.min(self.shelves.len());
        let first = self.shelf.saturating_sub(NAMES_SHOWN / 2).min(self.shelves.len() - shown);
        self.names_scroll.set(first as f32 * NAME_ROW);
        match dimmed_for {
            Some(dimmed_for) => self.dim.jump(idle::dimmed(dimmed_for)),
            None => self.dim.set(0.),
        }
        let dim = self.dim.now();
        if moved < 1.
            || self.dim.moving()
            || waiting
            || self.backdrop.moving()
            || self.ribbon.moving(now)
            || self.names_scroll.moving()
            || dimmed_for.is_some_and(idle::dimming)
            || (!panning && self.woke_at.elapsed() < FADE_TIME)
        {
            window.request_animation_frame();
        }

        // Under a page, none of this is seen: what is behind is not drawn. While
        // the page comes and goes the words here fade over its picture,
        // where that is the one here.
        let (still, left, detail) = match detail {
            Some(View { art, behind, page }) if behind <= 0. => {
                return self.root(cx).children(art).child(page).children(menu).children(requests).children(settings).children(quick).children(notice);
            }
            Some(View { art, behind, page }) => (art, behind, Some(page)),
            None => (None, 1., None),
        };

        let focused = self.focused();
        let focused_running = self.running(focused);
        let focused_opening = !focused_running && self.opening_now(focused);
        let black = hsla(0., 0., 0., 1.);
        let clear = hsla(0., 0., 0., 0.);

        let art = div()
            .absolute()
            .top(u(dy * 0.5 - backdrop::SPILL.1))
            .right(u(-dx * 0.5 - backdrop::SPILL.0))
            .w(u(backdrop::SIZE.0))
            .h(u(backdrop::SIZE.1))
            .child(self.backdrop.view(k, backdrop::SIZE.0, backdrop::SIZE.1, pan))
            // Grade the picture into black on the left and along the bottom.
            .child(div().absolute().top_0().left_0().w(u(760.)).h_full().bg(linear_gradient(
                90.,
                linear_color_stop(black, 0.),
                linear_color_stop(clear, 1.),
            )))
            .child(div().absolute().bottom_0().left_0().w_full().h(u(560.)).bg(linear_gradient(
                0.,
                linear_color_stop(black, 0.12),
                linear_color_stop(clear, 1.),
            )));
        // Soft shade behind the clock and behind the title, so they read over
        // bright pictures. Wider when the clock has the network and
        // controllers beside it.
        let corner_w = 560. + 150. * self.status.pads.len() as f32 + if self.sleep.left(Instant::now()).is_some() || self.sleep.after_video() { 300. } else { 0. };
        let readable = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(super::corner::shade(corner_w, k, dx, dy))
            .child(div().absolute().top(u(600. + dy)).left(u(60. + dx)).w(u(1000.)).h(u(170.)).shadow(vec![
                gpui::BoxShadow::new(px(0.), px(0.), black.opacity(0.55)).blur_radius(u(130.)),
            ]));

        // The shelf names grow and shrink into place rather than jumping.
        // Names sliding out at either end of the list fade as they go.
        let scroll = self.names_scroll.now();
        let names_h = shown as f32 * NAME_ROW;
        let shelf_names = div().absolute().left(u(96. + dx)).top(u(NAMES_BOTTOM - names_h + dy)).w(u(900.)).h(u(names_h)).overflow_hidden().children(self.shelves.iter().enumerate().map(|(index, other)| {
            let on = if index == self.shelf {
                place.opacity
            } else {
                leaving.iter().find(|(left, _, _)| *left == index).map_or(0., |(_, _, place)| place.opacity)
            };
            let top = index as f32 * NAME_ROW - scroll;
            let outside = (-top).max(top - (names_h - NAME_ROW)).max(0.);
            div()
                .absolute()
                .left_0()
                .top(u(top))
                .h(u(NAME_ROW))
                .flex()
                .items_center()
                .opacity((1. - outside / NAME_ROW).clamp(0., 1.))
                .text_size(u(34. + 12. * on))
                .text_color(mix(OVERLAY, TEXT, on))
                .child(other.name.clone())
                .when(outside < NAME_ROW / 2., |name| name.child(spot::past(Spot::Section(index), u(18.), u(16.))))
        }));

        // A game, show or movie shows its own logo, when it has one that reads. Long
        // titles wrap onto two smaller lines rather than running across
        // the picture.
        let long_title = text_width(&focused.title) > 22;
        let title = match logo::of(focused) {
            Some(logo) => logo.view(k),
            // Two lines at most, cut short past that: a title of hundreds
            // of letters would otherwise fill the screen over the shelves.
            None => div()
                .max_w(u(1000.))
                .line_height(gpui::relative(1.05))
                .text_size(u(if long_title { 66. } else { 92. }))
                .line_clamp(2)
                .tails(u(if long_title { 66. } else { 92. }))
                .text_ellipsis()
                .text_color(rgb(TEXT))
                .child(focused.title.clone())
                .into_any_element(),
        };
        // The tails of a name's last line stay clear of the words under it.
        let title = div().when(logo::of(focused).is_none(), |title| title.pb(u(10.))).child(title);

        let words = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .opacity(left)
            .child(readable)
            .children(connect)
            // One shelf needs no list of shelves.
            .children((self.shelves.len() > 1).then_some(shelf_names))
            .child(
                div()
                    .absolute()
                    .left(u(96. + dx))
                    .top(u(CLOCK_TOP + dy))
                    .w(u(1728.))
                    .h(u(952.))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .child(self.corner_view(k))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(u(22.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    // The title and its line rise into place.
                                    .relative()
                                    .top(u((1. - moved) * 16.))
                                    .opacity(if self.previous.is_some() { 0.25 + 0.75 * moved } else { 1. })
                                    .child(title)
                                    .child(if focused_opening {
                                        div().text_size(u(32.)).text_color(rgb(LAVENDER)).child("Opening…")
                                    } else if self.asked_to_close(focused) {
                                        icons::line(["Press".into(), Button::X.into(), "again to close it: anything not saved is lost".into()], u(32.), rgb(RED))
                                    } else if focused_running {
                                        let what = match self.waits(focused) {
                                            true if self.video_small() => "In the corner  · ",
                                            true => "Paused  · ",
                                            false => "Running  · ",
                                        };
                                        icons::line(
                                            [what.into(), Button::A.into(), "to go back  · ".into(), Button::X.into(), "to close".into()],
                                            u(32.),
                                            rgb(GREEN),
                                        )
                                    } else {
                                        div()
                                            .max_w(u(1400.))
                                            .text_size(u(32.))
                                            .line_clamp(1)
                                            .text_ellipsis()
                                            .text_color(rgb(SUBTEXT))
                                            .child(focused.line.clone())
                                    }
                                    ),
                            )
                            // A new shelf's tiles slide into place as the
                            // old one's slide away.
                            .child(
                                div()
                                    .relative()
                                    // Under the new row, so it never covers it.
                                    .children(leaving.iter().map(|(shelf, row, place)| {
                                        div()
                                            .absolute()
                                            .left_0()
                                            .top(u(place.top))
                                            .opacity(place.opacity)
                                            .child(self.row_view(*shelf, row, k))
                                    }))
                                    .child(
                                        div()
                                            .relative()
                                            .top(u(place.top))
                                            .opacity(place.opacity)
                                            .child(self.ribbon_view(k)),
                                    ),
                            ),
                    ),
            );

        self.root(cx)
            .child(still.unwrap_or_else(|| art.into_any_element()))
            .child(words)
            // Dimmed for being idle: black over everything but the notices.
            .children((dim > 0.).then(|| div().absolute().top_0().left_0().size_full().bg(black.opacity((1. - idle::DIM_TO) * dim))))
            .children(search)
            // The details page covers the shelves; notices stay on top of all.
            .children(detail)
            .children(menu)
            .children(requests)
            .children(settings)
            .children(quick)
            .children(notice)
            .children(self.rest.black().then(|| div().absolute().top_0().left_0().size_full().bg(black)))
    }
}

impl Home {
    /// The picture behind the shelves, when they are what is seen and it is
    /// at rest: a details page of the same picture keeps it up as it opens.
    fn picture_behind(&self) -> Option<PathBuf> {
        let pages = self.search.is_some() || self.settings.is_some() || self.requests.is_some() || self.connect_code.is_some();
        let panned = self.was_idle || self.woke_at.elapsed() < FADE_TIME;
        if pages || panned { None } else { self.backdrop.still().cloned() }
    }

    /// The outermost element, which has the keyboard focus: arrow keys and
    /// the rest arrive here as actions, and typed text for the search page.
    pub(super) fn root(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let root = div()
            .image_cache(self.pictures.clone())
            .id("home")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Left, _, cx| this.key_nav(Nav::Left, cx)))
            .on_action(cx.listener(|this, _: &Right, _, cx| this.key_nav(Nav::Right, cx)))
            .on_action(cx.listener(|this, _: &Up, _, cx| this.key_nav(Nav::Up, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.key_nav(Nav::Down, cx)))
            .on_action(cx.listener(|this, _: &JumpBack, _, cx| this.key_nav(Nav::Jump { on: false }, cx)))
            .on_action(cx.listener(|this, _: &JumpOn, _, cx| this.key_nav(Nav::Jump { on: true }, cx)))
            .on_action(cx.listener(|this, _: &Select, _, cx| this.key_nav(Nav::Select, cx)))
            .on_action(cx.listener(|this, _: &Back, _, cx| this.key_nav(Nav::Back, cx)))
            .on_action(cx.listener(|this, _: &Find, _, cx| {
                // "/" is bound to Find, the keyboard's Start; on the search
                // page it is a character.
                if this.search_in_front() || this.settings_typing() || this.requests_typing() {
                    cx.propagate();
                } else {
                    this.key_nav(Nav::Search, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Details, _, cx| {
                // Y is bound to Details; on the search page it is a letter.
                if this.search_in_front() || this.settings_typing() || this.requests_typing() {
                    cx.propagate();
                } else {
                    this.key_nav(Nav::Details, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Secondary, _, cx| {
                // X is bound to Secondary; on the search page it is a letter,
                // so let the key press go on to `search_key`.
                if this.search_in_front() || this.settings_typing() || this.requests_typing() {
                    cx.propagate();
                } else {
                    this.key_nav(Nav::Secondary, cx);
                }
            }))
            // A held Enter repeats as Select; let go, it does not (nav.rs).
            .on_key_up(cx.listener(|this, event: &gpui::KeyUpEvent, _, _| {
                if event.keystroke.key == "enter" {
                    this.enter_down = false;
                }
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if this.settings_key(event, cx) || this.requests_key(event, cx) || this.search_key(event, cx) {
                    return;
                }
                // Backspace with nothing to rub out is Escape, as over a
                // video. Held, it does not close page after page.
                if event.keystroke.key == "backspace" && !event.is_held {
                    this.key_nav(Nav::Back, cx);
                }
            }))
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(hsla(0., 0., 0., 1.))
            .font_family("Patrick Hand");
        root.child(Home::mouse(cx.entity()))
    }
}

/// How wide `text` runs, in Latin letters: the characters of Chinese,
/// Japanese and Korean, and full-width forms, take two. A title of 20 of
/// them is as wide as one of 40 letters, and wants the smaller size too.
pub(super) fn text_width(text: &str) -> usize {
    text.chars()
        .map(|c| match c as u32 {
            // Marks that join the letter before them (a decomposed accent,
            // or Japanese voicing marks) take no room of their own.
            0x0300..=0x036F | 0x3099..=0x309A => 0,
            _ if wide(c) => 2,
            _ => 1,
        })
        .sum()
}

fn wide(c: char) -> bool {
    matches!(
        c as u32,
        0x1100..=0x115F
            | 0x2E80..=0x303E
            | 0x3041..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA000..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x20000..=0x3FFFD
    )
}

#[cfg(test)]
mod width_tests {
    use super::text_width;

    #[test]
    fn wide_letters_count_twice() {
        assert_eq!(text_width("Frieren"), 7);
        assert_eq!(text_width("葬送のフリーレン"), 16);
        assert_eq!(text_width("스파이 패밀리"), 13);
        assert_eq!(text_width("ＡＢＣ"), 6);
        // Accented Latin is one each, composed or not; so is a voiced kana.
        assert_eq!(text_width("Amélie"), 6);
        assert_eq!(text_width("Ame\u{301}lie"), 6);
        assert_eq!(text_width("\u{304b}\u{3099}"), text_width("が"));
        // Over the long-title line: 12 wide ones are 24.
        assert!(text_width("葬送のフリーレン旅の終わ") > 22);
    }
}
