//! Drawing the video controls: the timeline and buttons, "Skip opening",
//! the next episode card, the starting card and the tracks panel.

use super::*;
use crate::text::Tails;

/// How wide the video's title may be, in 1080p pixels.
const TITLE_WIDTH: f32 = 940.;

fn clock(seconds: f64) -> String {
    let seconds = seconds.max(0.) as u64;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

/// A ring on a dim track: the bright part runs clockwise from `from` (in
/// turns, 0 at the top) for `share` of a turn, `stroke` thick in 1080p units.
fn arc_ring(diameter: f32, stroke: f32, from: f32, share: f32, color: u32, k: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let stroke = stroke * k;
            let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let center = (f32::from(bounds.origin.x) + width / 2., f32::from(bounds.origin.y) + height / 2.);
            let radius = width.min(height) / 2. - stroke;
            let arc = |from: f32, share: f32| {
                let steps = ((96. * share).ceil() as usize).max(2);
                let mut path = PathBuilder::stroke(px(stroke));
                for step in 0..=steps {
                    let turn = from + share * step as f32 / steps as f32;
                    let angle = -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * turn;
                    let at = point(px(center.0 + radius * angle.cos()), px(center.1 + radius * angle.sin()));
                    if step == 0 { path.move_to(at) } else { path.line_to(at) }
                }
                path.build()
            };
            if let Ok(path) = arc(0., 1.) {
                window.paint_path(path, rgb(OVERLAY));
            }
            if share > 0.
                && let Ok(path) = arc(from, share.min(1.))
            {
                window.paint_path(path, rgb(color));
            }
        },
    )
    .size(px(diameter * k))
}

/// A ring that empties clockwise from the top as `fraction` goes to 0.
fn ring(diameter: f32, fraction: f32, k: f32) -> impl IntoElement {
    arc_ring(diameter, 4., 0., fraction, TEXT, k)
}

/// Black over one end of its parent, `height` of it: `dark` from the edge
/// (180 degrees for the top one, 0 for the bottom) until `held` of the way,
/// and fading out from there. Two of them, one shorter, are dark behind the
/// words and leave no line where the shade starts.
fn shade(from: f32, height: f32, dark: f32, held: f32) -> gpui::Div {
    let band = div().absolute().left_0().w_full().h(gpui::relative(height));
    let band = if from == 0. { band.bottom_0() } else { band.top_0() };
    band.bg(linear_gradient(from, linear_color_stop(hsla(0., 0., 0., dark), held), linear_color_stop(hsla(0., 0., 0., 0.), 1.)))
}

impl PlayerView {
    fn controls(&self, k: f32, now: Instant, cx: &Context<Self>) -> AnyElement {
        let u = |x: f32| px(x * k);
        let black = hsla(0., 0., 0., 1.);
        let shown = self.scrub.unwrap_or(self.position);
        let length = self.length();
        let fraction = |at: f64| if length > 0. { (at / length).clamp(0., 1.) as f32 } else { 0. };
        // The bar and knob glide; the numbers show where they are headed.
        let (played, knob) = self.timeline.at(now);
        let bar_width = mouse::BAR.1;
        let chapter = self.chapter_at(shown).map(|index| self.media.chapters[index].1.clone()).filter(|name| !name.is_empty());

        // Timeline: track, played part, chapter marks, and the scrub point.
        let mut bar = div()
            .relative()
            .w(u(bar_width))
            .h(u(8.))
            .rounded_full()
            .bg(rgb(OVERLAY))
            .child(div().absolute().left_0().top_0().h_full().w(u(bar_width * fraction(played))).rounded_full().bg(rgb(LAVENDER)));
        for (start, _) in self.media.chapters.iter().skip(1) {
            bar = bar.child(div().absolute().top(u(-4.)).left(u(bar_width * fraction(*start) - 1.)).w(u(3.)).h(u(16.)).bg(rgb(TEXT)).rounded_full());
        }
        let knob_x = bar_width * fraction(knob);
        bar = bar.child(
            div()
                .absolute()
                .top(u(-11.))
                .left(u(knob_x - 15.))
                .size(u(30.))
                .rounded_full()
                .border_4()
                .border_color(rgb(TEXT))
                .bg(black),
        );
        bar = bar.child(self.grip(k, cx));

        // While scrubbing: a preview frame (when Jellyfin has them) and the
        // time. It fades out at the last scrub point.
        let scrubbing = self.scrubbing.value_at(now);
        let preview = (scrubbing > 0.).then(|| self.scrub.unwrap_or(self.last_scrub)).map(|at| {
            let frame = self.preview.as_ref().filter(|(when, _)| (when - at).abs() < 15.).map(|(_, path)| path.clone());
            // The picture stays over the bar; the time alone stays over the
            // knob, which can be at either end.
            let (card_w, left) = match frame {
                Some(_) => (360., (knob_x - 180.).clamp(0., bar_width - 360.)),
                None => (180., knob_x - 90.),
            };
            div()
                .absolute()
                .bottom(u(40. - 12. * (1. - scrubbing)))
                .left(u(left))
                .opacity(scrubbing)
                .w(u(card_w))
                .flex()
                .flex_col()
                .items_center()
                .gap(u(10.))
                .children(frame.map(|path| {
                    div()
                        .w(u(card_w))
                        .h(u(card_w * 9. / 16.))
                        .rounded(u(14.))
                        .border_2()
                        .border_color(rgb(TEXT))
                        .overflow_hidden()
                        .child(img(path).size_full().rounded(u(12.)).object_fit(ObjectFit::Cover))
                }))
                // Up where the shade behind the controls has faded out: on a
                // dark patch of its own, to read over a bright picture.
                .child(div().px(u(16.)).rounded_full().bg(black.opacity(0.65)).text_size(u(34.)).text_color(rgb(TEXT)).child(clock(at)))
        });

        // A and B answer a pop-up first (see `Home::player_nav`).
        let mut items: Vec<(&[Button], &str)> = if self.scrub.is_some() {
            vec![(&[Button::A][..], "go there"), (&[Button::B], "cancel")]
        } else if self.skip_up() {
            vec![(&[Button::A][..], "skip opening"), (&[Button::B], "dismiss")]
        } else if self.next_up() {
            vec![(&[Button::A][..], "play now"), (&[Button::B], "not now")]
        } else {
            vec![(&[Button::A][..], if self.paused { "play" } else { "pause" })]
        };
        let chapters = !self.media.chapters.is_empty();
        items.push((&[Button::LeftRight][..], "scrub"));
        if self.scrub.is_some() {
            // What else moves it, and not the rest: the row has no room.
            items.push((&[Button::LB, Button::RB], "a minute"));
            if chapters {
                items.push((&[Button::UpDown], "chapters"));
            }
        } else {
            items.extend([(&[Button::UpDown][..], if chapters { "chapters" } else { "a minute" }), (&[Button::X], "audio and subtitles")]);
            if self.shrinks {
                items.push((&[Button::Y], "in the corner"));
            }
        }
        let hint = icons::hints(items, u(22.), rgb(SUBTEXT));
        // Nothing, not "−0:00", until the video has said how long it is.
        let speed = comfort::speed_words().map(|speed| format!("{speed}  ·  ")).unwrap_or_default();
        let remaining = (length > 0.).then(|| format!("{speed}−{}", clock((length - shown).max(0.))));
        // When it ends if played from here without stopping.
        let ends = (length > 0.).then(|| {
            let then = self.then.map(|then| format!(", {then}")).unwrap_or_default();
            format!("Ends at {}{then}", crate::clock::after((length - self.position) / comfort::speed()))
        });
        // Out of the way of the preview frame, which reaches up into it.
        let paused = self.pause_sign.value_at(now) * (1. - scrubbing);

        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            // Shade top and bottom so the controls read over any picture.
            .child(div().absolute().top_0().left_0().w_full().h(u(420.)).child(shade(180., 1., 0.5, 0.35)).child(shade(180., 0.8, 0.6, 0.)))
            // The one at the bottom ends below the subtitles, which are up
            // out of its way: it is drawn over them.
            .child(div().absolute().bottom_0().left_0().w_full().h(u(290.)).child(shade(0., 1., 0.6, 0.6)).child(shade(0., 0.9, 0.7, 0.)))
            .child(
                div()
                    .absolute()
                    .top(u(56.))
                    .left(u(120.))
                    .flex()
                    .flex_col()
                    // At most two lines, clear of the messages said top right
                    // (the widest, the sleep timer's, starts about 1100 in).
                    .child(
                        div()
                            .max_w(u(TITLE_WIDTH))
                            .text_size(u(60.))
                            .line_height(u(76.))
                            .text_color(rgb(TEXT))
                            .line_clamp(2)
                            .tails(u(60.))
                            .text_ellipsis()
                            .child(self.media.title.clone()),
                    )
                    .child(div().text_size(u(28.)).text_color(rgb(SUBTEXT)).child(super::names::which(&self.media.line).to_string())),
            )
            .children((paused > 0.).then(|| {
                // Two outlined bars: a pause sign that is mostly black.
                // Dark inside, so it shows on a bright picture too.
                let bar = || div().w(u(34.)).h(u(120.)).rounded(u(10.)).border_4().border_color(rgb(TEXT)).bg(hsla(0., 0., 0., 0.55));
                div().absolute().top_0().left_0().size_full().flex().items_center().justify_center().opacity(paused).child(
                    div().flex().gap(u(30.)).child(bar()).child(bar()),
                )
            }))
            .children(self.note.as_ref().map(|note| {
                let shown = note.shown.value_at(now);
                div()
                    .absolute()
                    .top(u(64.))
                    .right(u(120. - 24. * (1. - shown)))
                    .opacity(shown)
                    .text_size(u(30.))
                    .text_color(rgb(TEXT))
                    .child(note.text.clone())
            }))
            .children(self.cross(k, cx))
            .child(
                div()
                    .absolute()
                    .bottom(u(70.))
                    .left(u(mouse::BAR.0))
                    .w(u(bar_width))
                    .flex()
                    .flex_col()
                    .gap(u(18.))
                    .child(div().relative().w_full().h(u(0.)).children(preview))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_end()
                            .text_size(u(30.))
                            .text_color(rgb(TEXT))
                            .child(div().w(u(300.)).child(clock(shown)))
                            .child(div().text_color(rgb(SUBTEXT)).child(chapter.unwrap_or_default()))
                            .child(div().w(u(300.)).flex().justify_end().children(remaining)),
                    )
                    .child(bar)
                    .child(
                        div()
                            .relative()
                            .flex()
                            .justify_center()
                            .pt(u(4.))
                            .child(hint)
                            .children(ends.map(|ends| {
                                div().absolute().top(u(4.)).right_0().text_size(u(24.)).text_color(rgb(SUBTEXT)).child(ends)
                            })),
                    ),
            )
            .into_any_element()
    }

    /// "Skip opening", bottom right, `lift` above its resting place, at
    /// `fade` of its own opacity.
    fn skip_pill(&self, k: f32, lift: f32, fade: f32, now: Instant, cx: &Context<Self>) -> Option<AnyElement> {
        let skip = self.skip.as_ref()?;
        let pop = skip.pop.value_at(now);
        let u = |x: f32| px(x * k);
        let pill = if skip.done || self.panel.is_some() { div() } else { mouse::presses(div(), Nav::Select, cx) };
        Some(
            pill
                .absolute()
                .right(u(120.))
                .bottom(u(90. + lift - POP_RISE * (1. - pop)))
                .opacity(pop * fade)
                .flex()
                .items_center()
                .gap(u(18.))
                .pl(u(30.))
                .pr(u(if skip.done { 30. } else { 14. }))
                .py(u(10.))
                .rounded_full()
                .border_2()
                .border_color(rgb(if skip.done { SUBTEXT } else { TEXT }))
                .bg(hsla(0., 0., 0., 0.6))
                .child(div().text_size(u(30.)).text_color(rgb(TEXT)).child(if skip.done { "Opening skipped" } else { "Skip opening" }))
                .children((!skip.done).then(|| crate::icons::line([crate::icons::Button::A.into()], u(30.), rgb(TEXT))))
                .into_any_element(),
        )
    }

    /// The next episode: its picture with the countdown ring, its name.
    fn next_card(&self, k: f32, lift: f32, fade: f32, now: Instant, cx: &Context<Self>) -> Option<AnyElement> {
        let card = self.next.as_ref()?;
        let pop = card.pop.value_at(now);
        let next = self.up_next.as_ref()?;
        let u = |x: f32| px(x * k);
        let width = 420.;
        let seconds = card.left.max(0.).ceil() as u64;
        let name = format!("Next: {}", next.media.line);
        let picture = div()
            .relative()
            .w(u(width))
            .h(u(width * 9. / 16.))
            .rounded(u(14.))
            .border_2()
            .border_color(rgb(TEXT))
            .overflow_hidden()
            .bg(hsla(0., 0., 0., 1.))
            .children(next.still.clone().map(|still| img(still).size_full().rounded(u(12.)).object_fit(ObjectFit::Cover)))
            // Darken the picture under the ring so the count reads.
            .child(div().absolute().top_0().left_0().size_full().bg(hsla(0., 0., 0., 0.35)))
            // Nothing counts with nobody there, or when it need not.
            .children((!self.unattended && comfort::next() == comfort::Next::Soon).then(|| {
                div().absolute().top_0().left_0().size_full().flex().items_center().justify_center().child(
                    div()
                        .relative()
                        .size(u(96.))
                        .child(ring(96., (card.left.max(0.) / COUNTDOWN) as f32, k))
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .size_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(u(40.))
                                .text_color(rgb(TEXT))
                                .child(seconds.to_string()),
                        ),
                )
            }));
        let asks = self.unattended.then(|| div().text_size(u(36.)).text_color(rgb(TEXT)).child("Still watching?"));
        let card = if self.panel.is_some() { div() } else { mouse::presses(div(), Nav::Select, cx) };
        Some(
            card.absolute()
                .right(u(120.))
                .bottom(u(90. + lift - POP_RISE * (1. - pop)))
                .opacity(pop * fade)
                .w(u(width + 32.))
                .p(u(16.))
                .flex()
                .flex_col()
                .gap(u(12.))
                .rounded(u(22.))
                .border_2()
                .border_color(hsla(0., 0., 1., 0.16))
                .bg(hsla(0., 0., 0., 1.))
                .child(picture)
                .children(asks)
                .child(div().text_size(u(30.)).text_color(rgb(TEXT)).line_clamp(2).child(name))
                .child(crate::icons::hints([(&[crate::icons::Button::A][..], "play now"), (&[crate::icons::Button::B][..], "not now")], u(24.), rgb(SUBTEXT)))
                .into_any_element(),
        )
    }

    /// The spinner over a stream that has stopped for want of more, on a
    /// soft dark patch so it shows over any picture; words under it when it
    /// goes on.
    fn waiting_sign(&self, k: f32, now: Instant) -> Option<AnyElement> {
        let shown = self.waiting.value_at(now);
        if shown <= 0. {
            return None;
        }
        let u = |x: f32| px(x * k);
        let dry = self.dry.map_or(Duration::ZERO, |since| now.saturating_duration_since(since));
        let spun = dry.as_secs_f32() / SPIN.as_secs_f32();
        let share = 0.22 + 0.08 * (spun * std::f32::consts::TAU).sin();
        let patch = || hsla(0., 0., 0., 0.6);
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .opacity(shown)
                .child(div().relative().p(u(26.)).rounded_full().bg(patch()).child(arc_ring(84., 6., spun.fract(), share, LAVENDER, k)))
                .children((dry >= DRY_LONG).then(|| {
                    div().absolute().top(u(640.)).left_0().w_full().flex().justify_center().child(
                        div().px(u(28.)).py(u(10.)).rounded(u(20.)).bg(patch()).text_size(u(30.)).text_color(rgb(TEXT)).child("Waiting for more of the stream"),
                    )
                }))
                .into_any_element(),
        )
    }

    /// "Starting" (or, after B, "Stopping") with the title, on black over
    /// everything: the home screen behind, and mpv's window while it is
    /// still empty.
    fn start_card(&self, k: f32, now: Instant) -> Option<AnyElement> {
        let start = self.start.as_ref()?;
        let shown = start.card.value_at(now);
        if shown <= 0. {
            return None;
        }
        let words = start.words_at(now);
        let u = |x: f32| px(x * k);
        let spun = now.saturating_duration_since(start.since).as_secs_f32() / SPIN.as_secs_f32();
        // The bright part runs round and breathes a little as it goes.
        let share = 0.22 + 0.08 * (spun * std::f32::consts::TAU).sin();
        let verb = if start.cancelled { "Stopping" } else { "Starting" };
        let hint = (!start.cancelled).then(|| {
            div()
                .absolute()
                .bottom(u(70.))
                .left_0()
                .w_full()
                .flex()
                .justify_center()
                .opacity(words)
                .child(crate::icons::hints([(&[crate::icons::Button::B][..], "cancel")], u(24.), rgb(SUBTEXT)))
        });
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .opacity(shown)
                .bg(hsla(0., 0., 0., 1.))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(u(18.))
                        // The words settle into place as the card comes in.
                        .pt(u(POP_RISE * (1. - words)))
                        .opacity(words)
                        .child(arc_ring(84., 6., spun.fract(), share, LAVENDER, k))
                        .child(div().h(u(22.)))
                        .child(
                            div()
                                .max_w(u(1500.))
                                .text_center()
                                .line_clamp(2)
                                .text_size(u(60.))
                                .text_color(rgb(TEXT))
                                .child(format!("{verb} {}…", self.media.title)),
                        )
                        .children((!self.media.line.is_empty()).then(|| {
                            div()
                                .max_w(u(1500.))
                                .text_center()
                                .text_size(u(30.))
                                .text_color(rgb(SUBTEXT))
                                .child(self.media.line.clone())
                        }))
                        // Room is kept for it, so nothing moves when it comes.
                        .child(
                            div()
                                .h(u(40.))
                                .text_size(u(26.))
                                .text_color(rgb(SUBTEXT))
                                .children(start.slow_at(now).then_some("Still loading. One that streams in can take a minute.")),
                        ),
                )
                .children(hint)
                .into_any_element(),
        )
    }

    /// The audio and subtitle panel on the right.
    fn tracks_panel(&self, k: f32, now: Instant, cx: &Context<Self>) -> Option<AnyElement> {
        let panel = self.panel.as_ref().or(self.closed_panel.as_ref())?;
        let alpha = self.panel_shown.value_at(now);
        if alpha <= 0. {
            return None;
        }
        let u = |x: f32| px(x * k);
        // No English sound: Y switches the show when it's out (english.rs).
        let lacks = self.lacks_english();
        let on = lacks && self.media.series_id.as_deref().is_some_and(crate::english::is_on);
        let english = lacks.then_some(if on { "No English sound in this version. Switching to English once a dub is out." } else { "No English sound in this version." });
        let mut hints: Vec<(&[crate::icons::Button], &str)> = match panel.timing {
            true => vec![(&[crate::icons::Button::LeftRight][..], "earlier or later"), (&[crate::icons::Button::A], "done")],
            false => vec![(&[crate::icons::Button::A][..], "choose"), (&[crate::icons::Button::B], "close")],
        };
        if lacks && !on {
            hints.push((&[crate::icons::Button::Y][..], "English when it's out"));
        }
        let fits = self.tracks_that_fit();
        let column = |index: usize, heading: &str| {
            let rows = self.column(index);
            let count = rows.len();
            let first = super::tracks::scrolled(panel.first[index], panel.row[index], count, fits);
            div()
                .flex()
                .flex_col()
                .gap(u(8.))
                .w(u(if index == 0 { 460. } else { 540. }))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_end()
                        .pb(u(10.))
                        .text_color(rgb(SUBTEXT))
                        .child(div().text_size(u(28.)).child(heading.to_string()))
                        .children((first > 0).then(|| div().pr(u(20.)).text_size(u(24.)).child(format!("{first} above")))),
                )
                .children(rows.into_iter().enumerate().skip(first).take(fits).map(|(row, (track, label))| {
                    let selected = match track {
                        Some(track) => track.selected,
                        None => !self.tracks.iter().any(|track| !track.audio && track.selected),
                    };
                    let focused = panel.ring.value_at((index, row), now);
                    mouse::chooses(div(), index, row, cx)
                        .flex()
                        .items_center()
                        .gap(u(12.))
                        .px(u(16.))
                        .py(u(8.))
                        .rounded(u(12.))
                        .border_2()
                        .border_color(gpui::Hsla::from(rgb(LAVENDER)).opacity(focused))
                        .child(
                            div()
                                .w(u(24.))
                                .text_size(u(26.))
                                .text_color(rgb(GREEN))
                                .child(if selected { "✓" } else { "" }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .text_size(u(28.))
                                .text_color(if selected { rgb(TEXT).into() } else { mix(SUBTEXT, TEXT, focused) })
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(label.to_string()),
                        )
                }))
                // Its place is kept at the end of the list, or the panel
                // would jump.
                .children((count > fits).then(|| {
                    let more = count - first - fits;
                    div().px(u(52.)).text_size(u(24.)).text_color(rgb(SUBTEXT)).child(if more > 0 { format!("{more} more") } else { "\u{a0}".into() })
                }))
                // How it is watched, under a line (comfort.rs).
                .child(div().pt(u(12.)).mt(u(8.)).border_t_1().border_color(hsla(0., 0., 1., 0.16)).children(comfort::ROWS[index].iter().enumerate().map(|(n, row)| {
                        let focused = panel.ring.value_at((index, count + n), now);
                        let value = if *row == comfort::Row::Timing && panel.timing { format!("‹  {}  ›", row.value()) } else { row.value() };
                        mouse::chooses(div(), index, count + n, cx)
                            .flex()
                            .justify_between()
                            .pl(u(52.))
                            .pr(u(20.))
                            .py(u(8.))
                            .rounded(u(12.))
                            .border_2()
                            .border_color(gpui::Hsla::from(rgb(LAVENDER)).opacity(focused))
                            .text_size(u(28.))
                            .child(div().text_color(mix(SUBTEXT, TEXT, focused)).child(row.name()))
                            .child(div().text_color(rgb(TEXT)).child(value))
                })))
        };
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .opacity(alpha)
                .bg(linear_gradient(
                    90.,
                    linear_color_stop(hsla(0., 0., 0., 0.), 0.),
                    // The subtitles still read under it.
                    linear_color_stop(hsla(0., 0., 0., 0.35), 0.45),
                ))
                .child(
                    // The quick settings panel's look: true black with a
                    // thin line around it, over the dimmed video.
                    div()
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .absolute()
                        .top(u(60.))
                        // Slides in a little from the right as it fades in.
                        .right(u(96. - 40. * (1. - alpha)))
                        .px(u(48.))
                        .py(u(40.))
                        .rounded(u(28.))
                        .bg(hsla(0., 0., 0., 1.))
                        .border_2()
                        .border_color(hsla(0., 0., 1., 0.16))
                        .flex()
                        .flex_col()
                        .gap(u(30.))
                        .child(div().flex().gap(u(40.)).child(column(0, "Audio")).child(column(1, "Subtitles")))
                        .children(english.map(|words| div().max_w(u(760.)).text_size(u(26.)).text_color(rgb(SUBTEXT)).child(words)))
                        .child(crate::icons::hints(hints, u(24.), rgb(SUBTEXT))),
                )
                .into_any_element(),
        )
    }
}

impl Render for PlayerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.pictures.update(cx, |pictures, cx| pictures.trim(window, cx));
        self.tick();
        let now = Instant::now();
        let k = f32::from(window.viewport_size().width) / 1920.;
        let root = div().image_cache(self.pictures.clone()).size_full().relative().font_family("Patrick Hand");
        let mut root = self.with_mouse(root, k, cx);
        self.hide_pointer(window, cx);
        if let Some(frame) = self.demo.as_ref().and_then(|demo| demo.frame.clone()) {
            root = root.child(img(frame).absolute().top_0().left_0().size_full().object_fit(ObjectFit::Cover));
        }
        // Frames only while something on screen moves; the timer in `new`
        // covers the clock and the rest. Nothing is drawn while behind,
        // except the "Starting" card, which comes before mpv is in front.
        let front = self.front.value_at(now);
        let card = self.start_card(k, now);
        // The window is over everything for as long as there is a video, one
        // that waits or is in the corner too: the pointer is then for what is
        // under it.
        let points = self.in_front || card.is_some();
        if self.points != Some(points) {
            self.points = Some(points);
            if points { window.set_input_region(None) } else { crate::cursor::click_through(window) }
        }
        if self.front.moving_at(now) || (front > 0. && self.moving(now)) || card.is_some() {
            window.request_animation_frame();
        }
        if front <= 0. {
            return root.children(card);
        }

        let mut layer = div().absolute().top_0().left_0().size_full().opacity(front).children(self.waiting_sign(k, now));
        let alpha = self.controls.value_at(now);
        if alpha > 0. {
            layer = layer.child(div().absolute().top_0().left_0().size_full().opacity(alpha).child(self.controls(k, now, cx)));
        }
        // The pop-ups rise above the timeline while it shows, and make way
        // for the tracks panel.
        let lift = 170. * alpha;
        let fade = 1. - self.panel_shown.value_at(now);
        layer = layer.children(self.skip_pill(k, lift, fade, now, cx)).children(self.next_card(k, lift, fade, now, cx));
        root.child(layer.children(self.tracks_panel(k, now, cx))).children(card)
    }
}
