//! The top right corner of the home screen: the clock, and beside it how
//! the machine is on the network, how charged each wireless controller is,
//! and the sleep timer while it runs. Small dim marks in thin lines, which
//! drift with everything else.

use std::time::Instant;

use gpui::{BoxShadow, Div, div, hsla, prelude::*, px, rgb};

use super::{GREEN, Home, RED, SUBTEXT, YELLOW, sleep};
use crate::{
    clock,
    status::{self, Link, PadBattery},
};

/// Four rising bars, as many lit as the signal is strong.
pub(super) fn wifi_glyph(bars: u8, k: f32) -> Div {
    let u = |x: f32| px(x * k);
    div().h(u(22.)).flex().items_end().gap(u(4.)).children((1..=4u8).map(|bar| {
        let lit = bar <= bars;
        div().w(u(6.)).h(u(4. + 4.5 * bar as f32)).rounded(u(2.)).bg(if lit { rgb(SUBTEXT).into() } else { hsla(0., 0., 1., 0.14) })
    }))
}

/// The colour a controller's charge is drawn in: dim when fine, yellow when
/// low, red when nearly empty, green while it charges.
pub(super) fn battery_color(pad: &PadBattery) -> u32 {
    if pad.charging {
        return GREEN;
    }
    match status::band(pad) {
        status::Band::Fine => SUBTEXT,
        status::Band::Low => YELLOW,
        status::Band::Critical => RED,
    }
}

/// A battery: a thin outline with a nub, filled as far as it is charged.
pub(super) fn battery_glyph(pad: &PadBattery, k: f32) -> Div {
    let u = |x: f32| px(x * k);
    let tone = battery_color(pad);
    let inner = 26. * (pad.percent as f32 / 100.).clamp(0.08, 1.);
    div()
        .flex()
        .items_center()
        .child(
            div()
                .w(u(34.))
                .h(u(18.))
                .p(u(2.))
                .rounded(u(4.))
                .border_1()
                .border_color(rgb(tone))
                .child(div().h_full().w(u(inner)).rounded(u(2.)).bg(rgb(tone).opacity(0.8))),
        )
        .child(div().w(u(3.)).h(u(8.)).rounded_r(u(2.)).bg(rgb(tone)))
}

/// The network as a mark and a word or two.
pub(super) fn link_view(link: &Link, k: f32, with_name: bool) -> Div {
    let u = |x: f32| px(x * k);
    let words = |text: String, tone: u32| div().text_size(u(28.)).text_color(rgb(tone)).child(text);
    match link {
        Link::Wifi { ssid, bars } => {
            // A long name (up to 32 wide letters) stops at the edge of what
            // holds it, with an ellipsis.
            div()
                .flex()
                .items_center()
                .gap(u(10.))
                .max_w_full()
                .min_w_0()
                .child(div().flex_none().child(wifi_glyph(*bars, k)))
                .children(with_name.then(|| words(ssid.clone(), SUBTEXT).min_w_0().truncate()))
        }
        Link::Wired => div().child(words("Wired".into(), SUBTEXT)),
        Link::Offline => div().child(words("Offline".into(), SUBTEXT)),
    }
}

/// One controller's charge: the battery, and the number beside it.
pub(super) fn pad_view(pad: &PadBattery, k: f32) -> Div {
    let u = |x: f32| px(x * k);
    let percent = format!("{}%", pad.percent);
    div()
        .flex()
        .items_center()
        .gap(u(8.))
        .child(battery_glyph(pad, k))
        .child(div().text_size(u(28.)).text_color(rgb(battery_color(pad))).child(percent))
}

impl Home {
    /// The row along the top right: timer, controllers, network, clock.
    pub(super) fn corner_view(&self, k: f32) -> Div {
        let u = |x: f32| px(x * k);
        let now = Instant::now();
        let what = if self.timer_ends() == sleep::Ends::TvOff { "TV off" } else { "Sleep" };
        let when = match self.sleep.left(now) {
            Some(left) => Some(format!("in {}", sleep::left_words(left))),
            // "Sleep after this episode"
            None => self.sleep.after_video().then(|| self.sleep.words().replace("After", "after")),
        };
        let tone = if self.sleep.warning() { YELLOW } else { SUBTEXT };
        let timer = when.map(|when| div().text_size(u(28.)).text_color(rgb(tone)).child(format!("{what} {when}")));
        div()
            .flex()
            .justify_end()
            .items_center()
            .gap(u(30.))
            .children(timer)
            .children(self.status.pads.iter().map(|pad| pad_view(pad, k)))
            .child(link_view(&self.status.link, k, false))
            .child(div().text_size(u(40.)).text_color(rgb(SUBTEXT)).child(clock::now()))
    }
}

/// Soft shade behind the top right corner, so the clock reads over a bright
/// picture: a blurred shadow of an empty box has no edges. The box goes far
/// past the corner of the screen, so that it only fades to the left and
/// down; `width` is how much of it is on the screen, which is well past what
/// is in the corner.
pub(super) fn shade(width: f32, k: f32, dx: f32, dy: f32) -> Div {
    let u = |x: f32| px(x * k);
    let shadow = BoxShadow::new(px(0.), px(0.), hsla(0., 0., 0., 0.8)).blur_radius(u(90.));
    div().absolute().top(u(-200. + dy)).right(u(-200. - dx)).w(u(width + 200.)).h(u(390.)).shadow(vec![shadow])
}

/// How far down the clock is: in the same place on every page, so that it
/// stays put as one opens over another.
pub(crate) const CLOCK_TOP: f32 = 64.;

/// The clock alone in the top right corner over a page's picture, in its
/// shade.
pub(crate) fn clock_over_art(k: f32, dx: f32, dy: f32) -> [Div; 2] {
    let u = |x: f32| px(x * k);
    let time = div().absolute().right(u(96. - dx)).top(u(CLOCK_TOP + dy)).text_size(u(40.)).text_color(rgb(SUBTEXT)).child(clock::now());
    [shade(420., k, dx, dy), time]
}
