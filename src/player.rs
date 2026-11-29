//! Controls drawn over a playing video: title, a timeline with chapter marks,
//! scrubbing with preview frames, pause. They show on any button press and
//! fade away a few seconds later.

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use gpui::{Context, ObjectFit, Window, div, hsla, img, linear_color_stop, linear_gradient, prelude::*, px, rgb};

use crate::jellyfin::Media;

const TEXT: u32 = 0xcdd6f4;
const SUBTEXT: u32 = 0xa6adc8;
const OVERLAY: u32 = 0x585b70;
const LAVENDER: u32 = 0xb4befe;
const GREEN: u32 = 0xa6e3a1;

/// How long the controls stay after the last button press.
const SHOW_FOR: Duration = Duration::from_secs(4);
/// Paused, they stay longer, then go too so a paused frame is not burned in
/// next to bright controls.
const PAUSED_SHOW_FOR: Duration = Duration::from_secs(45);
/// A scrub is applied when the stick has been still this long.
pub const SCRUB_SETTLE: Duration = Duration::from_millis(900);
const SCRUB_STEP: f64 = 10.;

pub struct PlayerView {
    pub media: Media,
    pub position: f64,
    pub duration: f64,
    pub paused: bool,
    /// Where a scrub would land, while scrubbing.
    pub scrub: Option<f64>,
    pub scrubbed_at: Instant,
    pub preview: Option<(f64, PathBuf)>,
    shown_at: Instant,
    last_input: Instant,
    /// A short message in the corner, such as the subtitle track.
    pub note: Option<(String, Instant)>,
    /// False while mpv is not in front (the home screen is, say): the
    /// controls are an overlay above every window, so they hide then.
    pub in_front: bool,
}

impl PlayerView {
    pub fn new(media: Media, cx: &mut Context<Self>) -> Self {
        // Repaint for fades and the clock even when nothing is reported.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        let position = media.resume_ticks as f64 / 10_000_000.;
        PlayerView {
            media,
            position,
            duration: 0.,
            paused: false,
            scrub: None,
            scrubbed_at: Instant::now(),
            preview: None,
            shown_at: Instant::now(),
            last_input: Instant::now(),
            note: None,
            // Shown once mpv takes the focus; until then the home screen is
            // still in front.
            in_front: false,
        }
    }

    pub fn visible(&self) -> bool {
        let limit = if self.paused || self.scrub.is_some() { PAUSED_SHOW_FOR } else { SHOW_FOR };
        self.last_input.elapsed() < limit
    }

    pub fn show(&mut self) {
        if !self.visible() {
            self.shown_at = Instant::now();
        }
        self.last_input = Instant::now();
    }

    pub fn hide(&mut self) {
        self.last_input = Instant::now() - PAUSED_SHOW_FOR * 2;
        self.scrub = None;
    }

    /// The chapter `at` falls in, by index.
    fn chapter_at(&self, at: f64) -> Option<usize> {
        self.media.chapters.iter().rposition(|(start, _)| *start <= at + 0.5)
    }

    /// True when the current chapter is an opening or intro worth skipping.
    pub fn in_opening(&self) -> bool {
        self.chapter_at(self.position).is_some_and(|index| {
            let name = self.media.chapters[index].1.to_lowercase();
            ["opening", "intro", "op"].iter().any(|word| name == *word || name.starts_with(&format!("{word} ")))
        })
    }

    pub fn scrub_by(&mut self, direction: f64) -> f64 {
        let from = self.scrub.unwrap_or(self.position);
        let limit = if self.duration > 0. { (self.duration - 1.).max(0.) } else { f64::MAX };
        let to = (from + direction * SCRUB_STEP).clamp(0., limit);
        self.scrub = Some(to);
        self.scrubbed_at = Instant::now();
        to
    }

    pub fn next_chapter(&self) -> Option<f64> {
        self.media.chapters.iter().map(|(start, _)| *start).find(|start| *start > self.position + 1.)
    }

    pub fn previous_chapter(&self) -> Option<f64> {
        let current = self.chapter_at(self.position)?;
        let start = self.media.chapters[current].0;
        // Within the first few seconds of a chapter, go to the one before.
        if self.position - start > 4. || current == 0 {
            Some(start)
        } else {
            Some(self.media.chapters[current - 1].0)
        }
    }
}

fn clock(seconds: f64) -> String {
    let seconds = seconds.max(0.) as u64;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

impl Render for PlayerView {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let k = f32::from(window.viewport_size().width) / 1920.;
        let u = |x: f32| px(x * k);
        let root = div().size_full().relative().font_family("Patrick Hand");
        if !self.in_front {
            return root;
        }

        // Fade in over 180 ms when shown, out over 400 ms when the time is up.
        let limit = if self.paused || self.scrub.is_some() { PAUSED_SHOW_FOR } else { SHOW_FOR };
        let since_input = self.last_input.elapsed();
        let alpha = if since_input < limit {
            (self.shown_at.elapsed().as_secs_f32() / 0.18).min(1.)
        } else {
            1. - ((since_input - limit).as_secs_f32() / 0.4).min(1.)
        };
        if alpha < 1. && alpha > 0. {
            window.request_animation_frame();
        }
        if alpha <= 0. {
            return root;
        }

        let black = hsla(0., 0., 0., 1.);
        let clear = hsla(0., 0., 0., 0.);
        let shown = self.scrub.unwrap_or(self.position);
        let fraction = |at: f64| if self.duration > 0. { (at / self.duration).clamp(0., 1.) as f32 } else { 0. };
        let bar_width = 1680.;
        let chapter = self.chapter_at(shown).map(|index| self.media.chapters[index].1.clone()).filter(|name| !name.is_empty());

        // Timeline: track, played part, chapter marks, and the scrub point.
        let mut bar = div()
            .relative()
            .w(u(bar_width))
            .h(u(8.))
            .rounded_full()
            .bg(rgb(OVERLAY))
            .child(div().absolute().left_0().top_0().h_full().w(u(bar_width * fraction(self.position))).rounded_full().bg(rgb(LAVENDER)));
        for (start, _) in self.media.chapters.iter().skip(1) {
            bar = bar.child(div().absolute().top(u(-4.)).left(u(bar_width * fraction(*start) - 1.)).w(u(3.)).h(u(16.)).bg(rgb(TEXT)).rounded_full());
        }
        let knob_x = bar_width * fraction(shown);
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

        // While scrubbing: a preview frame (when Jellyfin has them) and the time.
        let preview = self.scrub.map(|at| {
            let frame = self.preview.as_ref().filter(|(when, _)| (when - at).abs() < 15.).map(|(_, path)| path.clone());
            let card_w = 360.;
            let left = (knob_x - card_w / 2.).clamp(0., bar_width - card_w);
            div()
                .absolute()
                .bottom(u(40.))
                .left(u(left))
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
                .child(div().text_size(u(34.)).text_color(rgb(TEXT)).child(clock(at)))
        });

        let hint = if self.in_opening() {
            div().text_size(u(30.)).text_color(rgb(GREEN)).child("▲  Skip opening")
        } else {
            div().text_size(u(22.)).text_color(rgb(SUBTEXT)).child("A pause  ·  ◀ ▶ scrub  ·  ▲ ▼ chapters  ·  X subtitles  ·  B back")
        };

        root.opacity(alpha)
            // Shade top and bottom so the controls read over any picture.
            .child(div().absolute().top_0().left_0().w_full().h(u(260.)).bg(linear_gradient(
                180.,
                linear_color_stop(hsla(0., 0., 0., 0.75), 0.),
                linear_color_stop(clear, 1.),
            )))
            .child(div().absolute().bottom_0().left_0().w_full().h(u(440.)).bg(linear_gradient(
                0.,
                linear_color_stop(hsla(0., 0., 0., 0.88), 0.),
                linear_color_stop(clear, 1.),
            )))
            .child(
                div()
                    .absolute()
                    .top(u(56.))
                    .left(u(120.))
                    .flex()
                    .flex_col()
                    .child(div().text_size(u(60.)).text_color(rgb(TEXT)).child(self.media.title.clone()))
                    .child(div().text_size(u(28.)).text_color(rgb(SUBTEXT)).child(self.media.line.clone())),
            )
            .children(self.paused.then(|| {
                // Two outlined bars: a pause sign that is mostly black.
                let bar = || div().w(u(34.)).h(u(120.)).rounded(u(10.)).border_4().border_color(rgb(TEXT));
                div().absolute().top_0().left_0().size_full().flex().items_center().justify_center().child(
                    div().flex().gap(u(30.)).child(bar()).child(bar()),
                )
            }))
            .children(self.note.as_ref().filter(|(_, at)| at.elapsed() < Duration::from_secs(3)).map(|(note, _)| {
                div().absolute().top(u(64.)).right(u(120.)).text_size(u(30.)).text_color(rgb(TEXT)).child(note.clone())
            }))
            .child(
                div()
                    .absolute()
                    .bottom(u(70.))
                    .left(u(120.))
                    .w(u(bar_width))
                    .flex()
                    .flex_col()
                    .gap(u(18.))
                    .child(div().relative().w_full().h(u(0.)).children(preview))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_size(u(30.))
                            .text_color(rgb(TEXT))
                            .child(clock(shown))
                            .child(div().text_color(rgb(SUBTEXT)).child(chapter.unwrap_or_default()))
                            .child(clock(self.duration)),
                    )
                    .child(bar)
                    .child(div().flex().justify_center().pt(u(8.)).child(hint)),
            )
    }
}
