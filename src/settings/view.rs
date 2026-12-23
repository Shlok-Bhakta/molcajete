//! Drawing the Settings page, laid out for 1920x1080 and scaled to the
//! screen. True black, type only, thin lines: focus is a short coloured
//! mark and brighter words, never a filled block. Everything sits at least
//! 96 units inside the edges and drifts with the rest of the interface.

use std::time::{Duration, Instant};

use gpui::{AnyElement, Div, Window, div, prelude::*, px, relative, rgb};

use super::{
    CLOSE_TIME, DIM_AFTER, Kind, MOVE_TIME, OPEN_TIME, POPUP_TIME, Popup, ROW_GAP, ROWS_ROOM, Row, SECTIONS, Section, Settings,
    TextFocus, TextFor,
    graph::{self, Line, color},
    nav, stats,
};
use crate::{
    icons::{self, Button, Icon, icon},
    motion::{Curve, ease},
    spot::{self, Spot},
    text::Tails,
};

const TEXT: u32 = 0xcdd6f4;
const SUBTEXT: u32 = 0xa6adc8;
const OVERLAY: u32 = 0x6c7086;
const RED: u32 = 0xf38ba8;
const GREEN: u32 = 0xa6e3a1;

/// The list of sections: its left edge, where the focused one sits, and
/// the height of each.
const LIST_LEFT: f32 = 110.;
const SECTION_ROW: f32 = 64.;
/// The panel of rows.
const PANEL_LEFT: f32 = 600.;

/// The panel's right edge.
fn panel_right() -> f32 {
    crate::windows::right_edge(1824.)
}

const TITLE_TOP: f32 = 92.;
const ROWS_TOP: f32 = 236.;
/// How far a row sits in under the one it belongs to.
const INDENT: f32 = 64.;
/// A row's icon, and the room from it to the words.
const ICON: f32 = 40.;
const ICON_GAP: f32 = 24.;

impl Settings {
    /// The page, and how much of it is there: under 1 while it comes and
    /// goes, over what it was opened from.
    pub fn view(&mut self, window: &mut Window, k: f32, dx: f32, dy: f32, clock: String) -> Option<(AnyElement, f32)> {
        if self.is_gone() {
            return None;
        }
        let u = |x: f32| px(x * k);
        if self.animating() {
            window.request_animation_frame();
        }
        let section = self.section();
        let hue = section.color();
        // In: fade up and slide in a little. Out: fade away.
        // Leaving eases in: a moment, then gone.
        let shown = match self.closing {
            Some(at) => 1. - Curve::EASE_IN.at(at.elapsed().as_secs_f32() / CLOSE_TIME.as_secs_f32()),
            None => ease(self.opened, OPEN_TIME),
        };
        let idle = self.last_input.elapsed().saturating_sub(DIM_AFTER);
        let dim = 1. - 0.6 * (idle.as_secs_f32() / 1.5).min(1.);

        let page = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(gpui::black())
            .opacity(shown * dim)
            .child(self.list_view(k, dx, dy))
            .child(self.panel_view(k, dx + (1. - shown) * 40., dy))
            .child(
                div()
                    .absolute()
                    .top(u(crate::home::CLOCK_TOP + dy))
                    .right(u(96. - dx))
                    .text_size(u(40.))
                    .text_color(rgb(SUBTEXT))
                    .child(clock),
            )
            .child(self.foot_view(k, dx, dy))
            .children(self.popup_view(k, dx, dy, hue));
        Some((page.into_any_element(), shown))
    }

    fn list_view(&mut self, k: f32, dx: f32, dy: f32) -> Div {
        let u = |x: f32| px(x * k);
        self.list_scroll.set(self.section as f32);
        let scroll = self.list_scroll.now();
        let entered = if self.in_rows { 1. } else { 0. };
        let mut list = div().absolute().left(u(LIST_LEFT + dx)).top(u(dy)).w(u(440.)).h_full();
        for (index, section) in SECTIONS.iter().enumerate() {
            // They all fit, beside the rows: only the mark moves.
            let focus = (1. - (index as f32 - scroll).abs()).max(0.);
            let top = ROWS_TOP + index as f32 * SECTION_ROW;
            let size = 36. + 8. * focus;
            let words = if focus > 0.5 { if self.in_rows { color(TEXT, 0.6) } else { color(TEXT, 1.) } } else { color(TEXT, 0.55) };
            list = list.child(
                div()
                    .absolute()
                    .left_0()
                    .top(u(top))
                    .h(u(SECTION_ROW))
                    .flex()
                    .items_center()
                    .gap(u(16.))
                    // Dimmed while focus is in the rows: one mark is where it is.
                    .child(div().w(u(24. * focus)).h(u(10.)).rounded(u(5.)).bg(color(ACCENT, 0.9 - 0.6 * entered)))
                    .child(icon(section.icon(), u(30. + 6. * focus), color(section.color(), 0.5 + 0.4 * focus)))
                    .child(div().text_size(u(size)).text_color(words).child(section.name()))
                    .child(spot::past(Spot::Section(index), u(18.), u(16.))),
            );
        }
        list
    }

    fn panel_view(&mut self, k: f32, dx: f32, dy: f32) -> Div {
        let u = |x: f32| px(x * k);
        let section = self.section();
        let hue = section.color();
        let changed = ease(self.section_at, MOVE_TIME);
        let rows = self.rows();
        let title = div()
            .absolute()
            .left(u(PANEL_LEFT + dx))
            .top(u(TITLE_TOP + dy))
            .flex()
            .items_center()
            .gap(u(28.))
            .text_size(u(96.))
            .line_height(relative(1.))
            .text_color(rgb(TEXT))
            .opacity(0.4 + 0.6 * changed)
            .child(icon(section.icon(), u(72.), color(hue, 0.85)))
            .child(section.name());

        let body = if section == Section::Activity {
            self.graphs_view(k)
        } else {
            let focus = self.in_rows.then_some(self.row);
            let target = focus.map_or(0., |focus| nav::scroll_to(&rows, focus, self.scroll.now(), ROW_GAP, ROWS_ROOM));
            self.scroll.set(target);
            let scroll = self.scroll.now();
            let moved = ease(self.moved_at, MOVE_TIME);
            let mut y = 0.;
            // The list reaches 60 left of the rows, and a little right, so the
            // focus mark there, and what lights up under a mouse, are not cut
            // off.
            let width = panel_right() - PANEL_LEFT;
            let mut list = div().relative().ml(u(-60.)).w(u(width + 90.)).h(u(ROWS_ROOM)).overflow_hidden();
            let mut below = 0;
            for (index, row) in rows.iter().enumerate() {
                let height = nav::Place::height(row);
                let top = y - scroll;
                y += height + ROW_GAP;
                // A row going past either end fades, gone before its words
                // are cut through.
                let mut shown = nav::shown(top, height, ROWS_ROOM);
                // A heading at the end is nothing without a row under it.
                if matches!(row.kind, Kind::Heading)
                    && let Some(next) = rows.get(index + 1)
                {
                    shown = shown.min(nav::shown(y - scroll, nav::Place::height(next), ROWS_ROOM));
                }
                if top + height > ROWS_ROOM && shown < 0.5 && !matches!(row.kind, Kind::Heading) {
                    below += 1;
                }
                if shown <= 0. {
                    continue;
                }
                let focused = focus == Some(index);
                let grow = if focused { moved } else { 0. };
                let place = (index, nav::Place::focusable(row) && shown > 0.5);
                let row = row_view(row, place, focused, grow, hue, k, self.started_since());
                list = list.child(row.absolute().left(u(60.)).top(u(top)).w(u(width)).h(u(height)).opacity(shown));
            }
            // Said, as nothing else shows a list goes on.
            let more = (below > 0).then(|| {
                div().absolute().top(u(ROWS_ROOM + 14.)).left_0().text_size(u(24.)).line_height(relative(1.)).text_color(rgb(OVERLAY)).child(format!("{below} more below"))
            });
            // A note at the foot of the page takes its place.
            div().relative().child(list).children(more.filter(|_| self.note.is_none())).into_any_element()
        };
        // A new section's rows rise into place.
        let rows = div()
            .absolute()
            .left(u(PANEL_LEFT + dx))
            .top(u(ROWS_TOP + dy + (1. - changed) * 24.))
            .w(u(panel_right() - PANEL_LEFT))
            .opacity(0.3 + 0.7 * changed)
            .child(body);
        div().absolute().top_0().left_0().size_full().child(title).child(rows)
    }

    fn started_since(&self) -> f32 {
        self.opened.elapsed().as_secs_f32()
    }

    fn graphs_view(&self, k: f32) -> AnyElement {
        let u = |x: f32| px(x * k);
        let history = self.history();
        let slide = (history.at.elapsed().as_secs_f32() / stats::EVERY.as_secs_f32()).clamp(0., 1.);
        let latest = history.latest().copied().unwrap_or_default();
        let percent = |value: Option<f32>| value.map_or("–".to_string(), |value| format!("{:.0}%", value * 100.));
        let degrees = |value: Option<f32>| value.map_or("–".to_string(), |value| format!("{value:.0}°"));
        // Beside a small video in the corner, lower ones: the first two leave
        // it their right half.
        let beside = panel_right() < 1824.;
        let (w, h, gap) = (596., if beside { 150. } else { 212. }, 28.);
        let peak = |pick: &dyn Fn(&stats::Sample) -> Option<f32>| history.samples.iter().filter_map(pick).fold(0., f32::max);
        let net_peak = peak(&|s| s.down).max(peak(&|s| s.up));
        let net_top = stats::nice_ceiling(net_peak, 125_000.);
        let watts_peak = peak(&|s| s.gpu_watts).max(peak(&|s| s.battery_watts));
        let watts_top = stats::nice_ceiling(watts_peak, 20.);
        // The graphics card's draw, as nvidia-smi reports it, else the
        // battery's charge or discharge rate. Not the whole machine's.
        let watts_words = match (latest.gpu_watts, latest.battery_watts) {
            (Some(watts), _) => format!("Graphics card {watts:.0} W"),
            (None, Some(watts)) => format!("Battery {watts:.0} W"),
            (None, None) => "–".into(),
        };
        let temp_peak = peak(&|s| s.cpu_temp).max(peak(&|s| s.gpu_temp));
        // Over each graph, its peak over the two minutes shown (the
        // graph's own scale is rounded up from that, so it is not named).
        // Nothing until there is a reading; a measured 0 is still a peak.
        let measured = |pick: &dyn Fn(&stats::Sample) -> Option<f32>| history.samples.iter().any(|sample| pick(sample).is_some());
        let peak_words = |shown: bool, words: String| if shown { format!("peak {words}") } else { String::new() };
        let memory_words = latest
            .memory_bytes
            .map(|(used, total)| format!("{:.1} of {:.0} GB", used as f64 / 1e9, total as f64 / 1e9))
            .unwrap_or_else(|| "–".into());
        let line = |name: &'static str, color: u32, pick: fn(&stats::Sample) -> Option<f32>| Line { values: history.series(pick), color, name };
        let cards = vec![
            graph::card("Processor", percent(latest.cpu), vec![line("CPU", 0xfab387, |s| s.cpu)], 1., String::new(), slide, w, h, k),
            graph::card("Graphics", percent(latest.gpu), vec![line("GPU", 0xa6e3a1, |s| s.gpu)], 1., String::new(), slide, w, h, k),
            graph::card("Memory", memory_words, vec![line("In use", 0xcba6f7, |s| s.memory)], 1., String::new(), slide, w, h, k),
            graph::card(
                "Temperature",
                format!("CPU {}   GPU {}", degrees(latest.cpu_temp), degrees(latest.gpu_temp)),
                vec![line("CPU", 0xfab387, |s| s.cpu_temp), line("GPU", 0xa6e3a1, |s| s.gpu_temp)],
                100.,
                peak_words(measured(&|s| s.cpu_temp.or(s.gpu_temp)), format!("{temp_peak:.0}°")),
                slide,
                w,
                h,
                k,
            ),
            graph::card(
                "Network",
                format!("↓ {}", latest.down.map_or("–".into(), stats::bytes_rate)),
                vec![line("Down", 0x89dceb, |s| s.down), line("Up", 0xf5c2e7, |s| s.up)],
                net_top,
                peak_words(measured(&|s| s.down.or(s.up)), stats::bytes_rate(net_peak)),
                slide,
                w,
                h,
                k,
            ),
            graph::card(
                "Power",
                watts_words,
                vec![line("Graphics", 0xa6e3a1, |s| s.gpu_watts), line("Battery", 0xf9e2af, |s| s.battery_watts)],
                watts_top,
                peak_words(measured(&|s| s.gpu_watts.or(s.battery_watts)), format!("{watts_peak:.0} W")),
                slide,
                w,
                h,
                k,
            ),
        ];
        let mut grid = div().flex().flex_wrap().gap(u(gap)).w(u(w * 2. + gap));
        for (index, card) in cards.into_iter().enumerate() {
            grid = grid.child(card);
            if beside && index < 2 {
                grid = grid.child(div().w(u(w)).h(u(h)));
            }
        }
        let note = if history.samples.len() < 2 { "Measuring…" } else { "The last two minutes" };
        div()
            .flex()
            .flex_col()
            .gap(u(14.))
            .child(grid)
            .child(div().text_size(u(24.)).text_color(rgb(OVERLAY)).child(note))
            .into_any_element()
    }

    fn foot_view(&self, k: f32, dx: f32, dy: f32) -> Div {
        let u = |x: f32| px(x * k);
        const BACK: (&[Button], &str) = (&[Button::B], "back");
        let hint: Vec<(&[Button], &str)> = if self.popup.is_some() {
            Vec::new()
        } else if self.in_rows {
            let rows = self.rows();
            match rows.get(self.row).map(|row| &row.kind) {
                Some(Kind::Choose { .. } | Kind::Slider(_)) => vec![(&[Button::LeftRight][..], "change"), BACK],
                // The cable's details open with A.
                Some(Kind::Info(_)) if rows[self.row].key == super::Key::Cable => vec![(&[Button::A][..], "details"), BACK],
                Some(Kind::Info(_) | Kind::Bar { .. } | Kind::Swatch { .. }) => vec![BACK],
                _ => vec![(&[Button::A][..], "choose"), BACK],
            }
        } else if self.section() == Section::Activity {
            vec![(&[Button::B][..], "close")]
        } else {
            vec![(&[Button::A][..], "open"), (&[Button::B], "close")]
        };
        let note = self.note.as_ref().map(|(text, error, at)| {
            let age = at.elapsed();
            let fade = Duration::from_millis(220);
            let shown = (age.as_secs_f32() / fade.as_secs_f32()).min(1.).min((super::NOTE_TIME.saturating_sub(age)).as_secs_f32() / fade.as_secs_f32());
            div()
                .text_size(u(34.))
                .text_color(if *error { rgb(RED) } else { rgb(TEXT) })
                .opacity(shown.clamp(0., 1.))
                .child(text.clone())
        });
        div()
            .absolute()
            .left(u(PANEL_LEFT + dx))
            .top(u(968. + dy))
            .w(u(panel_right() - PANEL_LEFT))
            .flex()
            .justify_between()
            .items_center()
            .child(note.unwrap_or_else(div))
            .child(icons::hints(hint, u(26.), rgb(SUBTEXT)))
    }

    fn popup_view(&mut self, k: f32, dx: f32, dy: f32, hue: u32) -> Option<AnyElement> {
        let caret_on = (self.opened.elapsed().as_millis() / 530).is_multiple_of(2);
        let (popup, shown) = match &self.popup {
            Some(popup) => (popup.clone(), ease(self.popup_at, POPUP_TIME)),
            None => {
                let (popup, gone) = self.popup_gone()?;
                (popup.clone(), 1. - gone)
            }
        };
        let u = |x: f32| px(x * k);
        // Nearly black behind a text box, since the keyboard is see-through.
        let darkness = if matches!(popup, Popup::Text { .. }) { 0.94 } else { 0.8 };
        let backdrop = div().absolute().top_0().left_0().size_full().occlude().bg(gpui::black().opacity(darkness * shown));
        // Text boxes sit high, above the keyboard.
        let (top, width): (f32, f32) = match popup {
            Popup::Text { .. } => (110., 1000.),
            Popup::List { .. } => (210., 760.),
            Popup::Phones { .. } => (230., 1180.),
            _ => (250., 900.),
        };
        let card = spot::panel(div())
            .absolute()
            .top(u(top + dy + (1. - shown) * 28.))
            .left(u(((1920. - width) / 2.).min(crate::windows::right_edge(1920.) - width) + dx))
            .w(u(width))
            .px(u(52.))
            .py(u(44.))
            .rounded(u(32.))
            .bg(gpui::black())
            .border_2()
            .border_color(gpui::hsla(0., 0., 1., 0.16))
            .opacity(shown)
            .flex()
            .flex_col()
            .gap(u(14.));
        let title = |text: String| div().text_size(u(52.)).line_height(relative(1.1)).text_color(rgb(TEXT)).child(text);
        let line = |text: String, tone: u32| div().text_size(u(30.)).text_color(rgb(tone)).child(text);
        let card = match &popup {
            Popup::Ask { title: words, body, buttons, at } => card
                .child(title(words.clone()))
                .children(body.iter().map(|text| line(text.clone(), SUBTEXT)))
                .child(
                    div()
                        .mt(u(18.))
                        .flex()
                        .flex_col()
                        .gap(u(6.))
                        .children(buttons.iter().enumerate().map(|(index, (label, _))| button(label, index, index == *at, k))),
                ),
            Popup::List { title: words, options, at, current, .. } => {
                // Seven at a time, the focused one kept in view.
                let start = at.saturating_sub(3).min(options.len().saturating_sub(7));
                card.child(title(words.clone())).child(div().mt(u(10.)).flex().flex_col().gap(u(4.)).children(
                    options.iter().enumerate().skip(start).take(7).map(|(index, option)| {
                        let label = if index == *current { format!("{option}   (in use)") } else { option.clone() };
                        button(&label, index, index == *at, k)
                    }),
                ))
            }
            Popup::Text { purpose, text, show, focus, error } => {
                let (words, secret) = match purpose {
                    TextFor::Password { ssid, .. } => (format!("Password for {ssid}"), !*show),
                    TextFor::HiddenName => ("The network's name".to_string(), false),
                };
                let shown_text = if secret { "•".repeat(text.chars().count()) } else { text.clone() };
                let field_focus = *focus == TextFocus::Field;
                let field = div()
                    .mt(u(10.))
                    .h(u(96.))
                    .px(u(28.))
                    .rounded(u(24.))
                    .border_4()
                    .border_color(if field_focus { color(hue, 0.9) } else { color(TEXT, 0.14) })
                    .flex()
                    .items_center()
                    // Text longer than the box shows its end, where the
                    // caret is and the typing happens: packed to the end, it
                    // overflows at the start. Shorter text stays at the start,
                    // the space after it taken by the growing filler.
                    .justify_end()
                    .overflow_hidden()
                    .text_size(u(46.))
                    .text_color(rgb(TEXT))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .child(div().whitespace_nowrap().child(shown_text))
                            .child(div().flex_none().ml(u(4.)).w(u(3.)).h(u(50.)).when(field_focus && caret_on, |caret| caret.bg(rgb(hue)))),
                    )
                    .child(div().flex_1())
                    .child(spot::over(Spot::Field, u(20.)));
                let names = Popup::text_buttons(purpose);
                let names = [names[0], if *show { "Hide password" } else { names[1] }, names[2]];
                let show_button = matches!(purpose, TextFor::Password { .. });
                card.child(title(words))
                    .child(field)
                    .children(error.clone().map(|error| line(error, RED)))
                    .child(
                        div().mt(u(10.)).flex().gap(u(18.)).children(
                            names
                                .iter()
                                .enumerate()
                                .filter(|(index, _)| *index != 1 || show_button)
                                .map(|(index, name)| button(name, index, *focus == TextFocus::Button(index), k).px(u(28.))),
                        ),
                    )
                    .child(icons::line(
                        [
                            Button::A.into(),
                            "on the box brings up the keyboard.".into(),
                            Button::Start.into(),
                            match purpose {
                                TextFor::Password { .. } => "on the keyboard joins.",
                                TextFor::HiddenName => "on the keyboard goes on to the password.",
                            }
                            .into(),
                        ],
                        u(30.),
                        rgb(OVERLAY),
                    ))
            }
            Popup::Phones { link, at } => {
                let words = |text: &'static str| div().text_size(u(30.)).line_height(relative(1.35)).text_color(rgb(SUBTEXT)).child(text);
                let phones = crate::phones::connected();
                let here = (!phones.is_empty()).then(|| div().text_size(u(30.)).text_color(rgb(GREEN)).child(format!("Connected: {}", phones.join(", "))));
                let (code, said) = match link {
                    Ok(link) => (crate::home::qr_view(link, 400., k), [
                        "Point the phone's camera at the code. It has to be on the same network.",
                        "Upright it's a remote you can type with. On its side it's a gamepad, one more player in a game.",
                    ]),
                    Err(why) => (None, [*why, ""]),
                };
                card.child(
                    div().flex().items_center().gap(u(52.)).children(code).child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(u(18.))
                            .child(title("Use a phone".into()))
                            .children(said.into_iter().filter(|text| !text.is_empty()).map(words))
                            .children(here)
                            .child(div().mt(u(8.)).flex().flex_col().gap(u(6.)).child(button("Done", 0, *at == 0, k)).child(button("Forget every phone", 1, *at == 1, k))),
                    ),
                )
            }
            Popup::Trial { until, at, applied, .. } => {
                let left = until.saturating_duration_since(Instant::now()).as_secs_f32().ceil() as u32;
                let words = if *applied { format!("It goes back by itself in {left} seconds.") } else { "Changing the picture…".into() };
                card.child(title("Keep this picture?".into()))
                    .child(line(words, SUBTEXT))
                    .child(
                        div()
                            .mt(u(18.))
                            .flex()
                            .gap(u(18.))
                            .child(button("Keep it", 0, *at == 0, k).px(u(28.)))
                            .child(button("Go back", 1, *at == 1, k).px(u(28.))),
                    )
            }
        };
        Some(div().absolute().top_0().left_0().size_full().child(backdrop).child(card).into_any_element())
    }
}

/// A button, one of a pop-up's: words, and a thin ring when focused.
fn button(label: &str, index: usize, focused: bool, k: f32) -> Div {
    let u = |x: f32| px(x * k);
    div()
        .h(u(68.))
        .px(u(22.))
        .flex()
        .items_center()
        .rounded(u(20.))
        .border_2()
        .border_color(if focused { color(ACCENT, 0.9) } else { color(TEXT, 0.) })
        .text_size(u(38.))
        .text_color(if focused { rgb(TEXT) } else { rgb(SUBTEXT) })
        .child(label.to_string())
        .child(spot::over(Spot::Choice(index), u(18.)))
}

/// One row: the mark, its icon and the words on the left, the control and
/// quieter facts on the right. Rows that belong to the one above sit in
/// under it, joined to it by a thin line.
/// Focus, values and switches: lavender, as on every page.
const ACCENT: u32 = 0xb4befe;

fn row_view(row: &Row, (index, clicks): (usize, bool), focused: bool, grow: f32, hue: u32, k: f32, seconds: f32) -> Div {
    let u = |x: f32| px(x * k);
    let words = if focused { rgb(TEXT).into() } else { color(TEXT, 0.66) };
    let indent = INDENT * row.depth as f32;
    let height = nav::Place::height(row);
    // Down the middle of the parent's icon, through the gap above as well,
    // so the line runs unbroken past every row in the group.
    let tree = (row.depth > 0).then(|| {
        div().absolute().left(u(ICON / 2. - 1.)).top(u(-ROW_GAP)).w(u(2.)).h(u(height + ROW_GAP)).bg(color(TEXT, 0.14))
    });
    match &row.kind {
        Kind::Heading if row.depth == 0 => {
            // A group: a thin line across, unless it is the first thing on
            // the page, and its name in the section's colour.
            let rule = (index > 0).then(|| div().absolute().left_0().right_0().top(u(if row.label.is_empty() { height / 2. } else { 10. })).h(u(1.)).bg(color(TEXT, 0.14)));
            return div()
                .relative()
                .flex()
                .items_end()
                .pb(u(8.))
                .text_size(u(28.))
                .text_color(color(hue, 0.75))
                .children(rule)
                .child(row.label.clone());
        }
        Kind::Heading => {
            return div()
                .relative()
                .flex()
                .items_end()
                .pb(u(8.))
                .pl(u(indent))
                .text_size(u(26.))
                .text_color(rgb(OVERLAY))
                .children(tree)
                .child(row.label.clone());
        }
        Kind::Pads(pads) => return pads_view(pads, k),
        Kind::Graphs => return div(),
        _ => {}
    }
    // Focus and values are lavender, as everywhere; the section's own
    // colour stays on its icons and headings.
    let accent = ACCENT;
    let right_tone = if focused { rgb(accent).into() } else { color(TEXT, 0.6) };
    let right: AnyElement = if let Some(busy) = &row.busy {
        // A slow breath while it works.
        let pulse = 0.65 + 0.35 * (seconds * 4.).sin();
        div().text_size(u(34.)).text_color(rgb(accent)).opacity(pulse).child(busy.clone()).into_any_element()
    } else {
        match &row.kind {
            Kind::Info(value) => div().text_size(u(34.)).text_color(color(TEXT, 0.55)).truncate().child(value.clone()).into_any_element(),
            Kind::Toggle(on) => switch(*on, accent, k).into_any_element(),
            Kind::Choose { options, at } => {
                let value = options.get(*at).cloned().unwrap_or_default();
                match focused {
                    true => spot::arrows(value, u(34.), right_tone).into_any_element(),
                    false => div().text_size(u(34.)).text_color(right_tone).child(value).into_any_element(),
                }
            }
            Kind::Pick(value) => {
                let text = if focused { format!("{value}  ›") } else { value.clone() };
                div().text_size(u(34.)).text_color(right_tone).child(text).into_any_element()
            }
            Kind::Slider(value) => div()
                .flex()
                .items_center()
                .gap(u(22.))
                .child(div().relative().child(meter(*value, accent, focused, k)).child(spot::slider(index, k)))
                .child(div().w(u(64.)).flex().justify_end().text_size(u(34.)).text_color(right_tone).child(format!("{:.0}", value * 100.)))
                .into_any_element(),
            Kind::Radio(on) => div()
                .text_size(u(34.))
                .text_color(if *on { rgb(hue).into() } else { color(TEXT, 0.) })
                .child(if *on { "In use" } else { "" })
                .into_any_element(),
            Kind::Action => div().text_size(u(34.)).text_color(right_tone).child(if focused { "›" } else { "" }).into_any_element(),
            // The signal is the row's icon; here, whether it is in use or
            // saved, and a lock when it needs a password.
            Kind::Wifi { lock, tag, .. } => div()
                .flex()
                .items_center()
                .gap(u(18.))
                .children(tag.map(|tag| {
                    let tone = if tag == "Connected" { rgb(hue).into() } else { color(TEXT, 0.45) };
                    div().text_size(u(30.)).text_color(tone).child(tag)
                }))
                .child(div().w(u(28.)).flex().justify_center().children(lock.then(|| icon(Icon::Lock, u(26.), color(TEXT, 0.4)))))
                .into_any_element(),
            Kind::Device { tag, on, battery } => div()
                .flex()
                .items_center()
                .gap(u(26.))
                .children(battery.map(|battery| {
                    div()
                        .flex()
                        .items_center()
                        .gap(u(8.))
                        .text_size(u(28.))
                        .text_color(color(TEXT, 0.45))
                        .child(icon(Icon::battery(battery.into(), false), u(30.), color(TEXT, 0.45)))
                        .child(format!("{battery}%"))
                }))
                .child(div().text_size(u(30.)).text_color(if *on { rgb(hue).into() } else { color(TEXT, 0.45) }).child(*tag))
                .into_any_element(),
            Kind::Bar { value, used, parts } => div()
                .flex()
                .items_center()
                .gap(u(24.))
                .child(div().text_size(u(30.)).text_color(color(TEXT, 0.6)).child(value.clone()))
                .child(if parts.is_empty() { meter(*used, accent, focused, k) } else { split_meter(parts, focused, k) })
                .into_any_element(),
            Kind::Swatch { value, color: hue } => div()
                .flex()
                .items_center()
                .gap(u(18.))
                .child(div().size(u(14.)).rounded(u(7.)).bg(color(*hue, 0.75)))
                .child(div().text_size(u(34.)).text_color(color(TEXT, 0.55)).child(value.clone()))
                .into_any_element(),
            Kind::Pads(_) | Kind::Graphs | Kind::Heading => div().into_any_element(),
        }
    };
    let label = div()
        .flex()
        .flex_col()
        .min_w_0()
        .flex_1()
        .child(div().text_size(u(40.)).text_color(words).truncate().child(row.label.clone()))
        .children(row.sub.clone().map(|sub| div().text_size(u(26.)).text_color(color(TEXT, 0.45)).truncate().child(sub)));
    let tone = if focused { rgb(hue).into() } else { color(hue, 0.6) };
    // Buttons ("Select + Start") stand where the icon would, in a column
    // wide enough for two, so the words after them line up.
    let lead = if !row.buttons.is_empty() {
        Some(div().flex_none().w(u(130.)).child(icons::combo(&row.buttons, u(30.), color(TEXT, if focused { 0.9 } else { 0.6 }))))
    } else {
        match (&row.kind, row.icon) {
            (Kind::Wifi { bars, .. }, _) => Some(div().flex_none().child(signal(*bars, tone, k))),
            (_, Some(drawing)) => Some(div().flex_none().child(icon(drawing, u(ICON), tone))),
            _ => None,
        }
    };
    div()
        .relative()
        .flex()
        .items_center()
        .justify_between()
        .gap(u(30.))
        .children(clicks.then(|| spot::past(Spot::Row(index), u(18.), u(20.))))
        .child(div().absolute().left(u(-46.)).top(u(height / 2. - 5.)).w(u(24. * grow)).h(u(10.)).rounded(u(5.)).bg(rgb(accent)))
        .children(tree)
        .child(div().flex().items_center().gap(u(ICON_GAP)).pl(u(indent)).min_w_0().flex_1().children(lead).child(label))
        // A long value leaves its name room, beside a video in the corner too.
        .child(div().flex_none().when(matches!(row.kind, Kind::Info(_)), |value| value.max_w(relative(0.64))).child(right))
}

/// An on/off switch: a thin ring with a dot that sits right when on.
fn switch(on: bool, hue: u32, k: f32) -> Div {
    let u = |x: f32| px(x * k);
    div()
        .relative()
        .w(u(72.))
        .h(u(38.))
        .rounded(u(19.))
        .border_2()
        .border_color(if on { color(hue, 0.7) } else { color(TEXT, 0.3) })
        .child(div().absolute().top(u(7.)).left(u(if on { 40. } else { 8. })).size(u(20.)).rounded_full().bg(if on { rgb(hue).into() } else { color(TEXT, 0.45) }))
}

/// A thin bar, filled to `value` (0 to 1).
fn meter(value: f32, hue: u32, focused: bool, k: f32) -> Div {
    let u = |x: f32| px(x * k);
    div()
        .w(u(300.))
        .h(u(12.))
        .rounded(u(6.))
        .bg(color(TEXT, 0.14))
        .overflow_hidden()
        .child(div().h_full().w(u(300. * value.clamp(0., 1.))).rounded(u(6.)).bg(color(hue, if focused { 0.95 } else { 0.6 })))
}

/// A drive's bar split into what fills it, each part in its own colour,
/// with a sliver of black between them.
fn split_meter(parts: &[(f32, u32)], focused: bool, k: f32) -> Div {
    let u = |x: f32| px(x * k);
    const WIDE: f32 = 300.;
    const GAP: f32 = 3.;
    div().w(u(WIDE)).h(u(12.)).rounded(u(6.)).bg(color(TEXT, 0.14)).overflow_hidden().flex().children(parts.iter().filter_map(|(share, hue)| {
        let wide = WIDE * share.clamp(0., 1.);
        (wide >= 1.).then(|| {
            div().flex_none().h_full().w(u(wide)).border_r(u(GAP.min(wide / 2.))).border_color(gpui::black()).bg(color(*hue, if focused { 0.95 } else { 0.6 }))
        })
    }))
}

/// The Wi-Fi fan, its arcs lit as far as the signal is strong (0 to 4
/// bars) over the whole fan drawn faintly.
fn signal(bars: u8, tone: gpui::Hsla, k: f32) -> Div {
    let u = |x: f32| px(x * k);
    div()
        .relative()
        .size(u(ICON))
        .child(icon(Icon::Wifi, u(ICON), color(TEXT, 0.16)).absolute().top_0().left_0())
        .child(icon(Icon::wifi(bars), u(ICON), tone).absolute().top_0().left_0())
}

/// The controllers as cards, one per pad, with a coloured dot each.
fn pads_view(pads: &[super::controllers::Pad], k: f32) -> Div {
    let u = |x: f32| px(x * k);
    const DOTS: [u32; 4] = [0x89b4fa, 0xf38ba8, 0xa6e3a1, 0xf9e2af];
    let card = |dot: u32, name: String, link: String, empty: bool| {
        div()
            .w(u(292.))
            .min_h(u(180.))
            .px(u(26.))
            .py(u(22.))
            .rounded(u(28.))
            .border_2()
            .border_color(color(TEXT, if empty { 0.08 } else { 0.16 }))
            .flex()
            .flex_col()
            .gap(u(8.))
            // Each pad in its own colour, in lines, so it is not taken for
            // the focus mark.
            .child(icon(Icon::Gamepad, u(36.), color(dot, if empty { 0.3 } else { 0.9 })))
            // Two lines fill the card.
            .child(div().text_size(u(30.)).line_height(relative(1.25)).line_clamp(2).tails(u(30.)).text_ellipsis().text_color(color(TEXT, if empty { 0.4 } else { 0.9 })).child(name))
            .child(div().text_size(u(24.)).text_color(color(TEXT, 0.5)).child(link))
    };
    let mut cards: Vec<Div> = pads
        .iter()
        .take(4)
        .enumerate()
        .map(|(index, pad)| card(DOTS[index], pad.name.clone(), pad.link.to_string(), false))
        .collect();
    if pads.is_empty() {
        cards.push(card(DOTS[0], "No controllers yet".into(), "Plug one in, or pair one below".into(), true));
    }
    div().flex().gap(u(18.)).children(cards)
}
