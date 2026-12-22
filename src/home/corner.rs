//! The top right corner of the home screen: the clock, and beside it how
//! the machine is on the network, how charged each wireless controller is,
//! and the sleep timer while it runs. Small dim marks in thin lines, which
//! drift with everything else.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use gpui::{BoxShadow, Div, div, hsla, prelude::*, px, rgb};

use super::{GREEN, Home, OVERLAY, RED, SUBTEXT, YELLOW, sleep};
use crate::status::{self, Link, PadBattery};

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
        Link::Offline => div().child(words("Offline".into(), OVERLAY)),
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
        let timer = self.sleep.left(now).map(|left| {
            let tone = if self.sleep.warning() { YELLOW } else { SUBTEXT };
            div().text_size(u(28.)).text_color(rgb(tone)).child(format!("{} in {}", if self.timer_ends() == sleep::Ends::TvOff { "TV off" } else { "Sleep" }, sleep::left_words(left)))
        });
        div()
            .flex()
            .justify_end()
            .items_center()
            .gap(u(30.))
            .children(timer)
            .children(self.status.pads.iter().map(|pad| pad_view(pad, k)))
            .child(link_view(&self.status.link, k, false))
            .child(div().text_size(u(40.)).text_color(rgb(SUBTEXT)).child(clock()))
    }
}

/// Soft shade behind the top right corner, so the clock reads over a bright
/// picture: a blurred shadow of an empty box has no edges. The shadow only
/// reaches full strength where its box is wider than the blur, so `width` is
/// well past what is in the corner.
pub(super) fn shade(width: f32, k: f32, dx: f32, dy: f32) -> Div {
    let u = |x: f32| px(x * k);
    let shadow = BoxShadow::new(px(0.), px(0.), hsla(0., 0., 0., 0.85)).blur_radius(u(80.));
    div().absolute().top(u(-60. + dy)).right(u(-80. - dx)).w(u(width)).h(u(240.)).shadow(vec![shadow])
}

/// The clock alone in the top right corner over a page's picture, in its
/// shade.
pub(crate) fn clock_over_art(k: f32, dx: f32, dy: f32) -> [Div; 2] {
    let u = |x: f32| px(x * k);
    let clock = div().absolute().right(u(96. - dx)).top(u(48. + dy)).text_size(u(40.)).text_color(rgb(SUBTEXT)).child(clock());
    [shade(420., k, dx, dy), clock]
}

/// Local wall-clock time as `7:42`.
pub(super) fn clock() -> String {
    clock_at(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0))
}

/// The time of day at `seconds` after 1970 in the local zone, 12-hour. The C
/// library applies the zone's rules to each moment, so a change to or from
/// daylight saving time shows at once; `tzset` once a minute also picks up
/// a new zone.
pub(super) fn clock_at(seconds: i64) -> String {
    use std::sync::atomic::{AtomicI64, Ordering};
    static ZONE_READ: AtomicI64 = AtomicI64::new(i64::MIN);
    let minute = seconds.div_euclid(60);
    if ZONE_READ.swap(minute, Ordering::Relaxed) != minute {
        unsafe extern "C" {
            fn tzset();
        }
        // Safe: glibc's tzset takes its own lock.
        unsafe { tzset() };
    }
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    let time = seconds as libc::time_t;
    // Safe: localtime_r only writes the `tm` it is given.
    let (hour, minute) = if unsafe { libc::localtime_r(&time, &mut local) }.is_null() {
        (seconds.div_euclid(3600).rem_euclid(24), minute.rem_euclid(60))
    } else {
        (local.tm_hour as i64, local.tm_min as i64)
    };
    format!("{}:{minute:02}", if hour % 12 == 0 { 12 } else { hour % 12 })
}
