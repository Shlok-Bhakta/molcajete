//! A graph card for the Activity section: a name and the latest value over
//! thin, dim lines that scroll left as samples arrive. Nothing in it is
//! bright and thick, and nothing stays on the same pixels for long.

use gpui::{AnyElement, Hsla, PathBuilder, canvas, div, point, prelude::*, px, rgb};

use super::stats;

const TEXT: u32 = 0xcdd6f4;
const SUBTEXT: u32 = 0xa6adc8;
const OVERLAY: u32 = 0x6c7086;

pub fn color(hex: u32, alpha: f32) -> Hsla {
    let color: Hsla = rgb(hex).into();
    color.opacity(alpha)
}

/// The runs of points of one line (see `stats::points`).
type Runs = Vec<Vec<(f32, f32)>>;

/// One line on a graph.
pub struct Line {
    pub values: Vec<Option<f32>>,
    pub color: u32,
    /// What it is, for the key under the title: "CPU", "Down".
    pub name: &'static str,
}

/// A graph card `w` by `h` (1080p units). `top` is the value at the top of
/// the scale, `value` the words for the newest sample, `slide` how far the
/// lines have scrolled towards the next sample (0 to 1).
#[allow(clippy::too_many_arguments)]
pub fn card(title: &str, value: String, lines: Vec<Line>, top: f32, scale_words: String, slide: f32, w: f32, h: f32, k: f32) -> AnyElement {
    let u = |x: f32| px(x * k);
    let graph_w = w - 48.;
    let graph_h = h - 108.;
    let runs: Vec<(Runs, Hsla)> = lines
        .iter()
        // Two units in from the top and bottom, so a line at 0 or at the top
        // of the scale is not cut in half by the edge.
        .map(|line| (stats::points(&line.values, top, graph_w, graph_h - 4., slide), color(line.color, 0.85)))
        .collect();
    let keys = (lines.len() > 1).then(|| {
        div().flex().gap(u(18.)).children(lines.iter().map(|line| {
            div()
                .flex()
                .items_center()
                .gap(u(8.))
                .child(div().w(u(18.)).h(u(3.)).rounded(u(2.)).bg(color(line.color, 0.85)))
                .child(div().text_size(u(22.)).text_color(rgb(OVERLAY)).child(line.name))
        }))
    });
    // Dim lines at the top, the middle and the bottom of the scale.
    let rule = |at: f32| div().absolute().left_0().top(u(at * graph_h)).w(u(graph_w)).h(u(1.)).bg(color(TEXT, 0.08));
    let lines_canvas = canvas(
        move |_, _, _| (),
        move |bounds, _, window, _| {
            for (runs, hue) in runs {
                for run in runs {
                    if run.len() < 2 {
                        continue;
                    }
                    let mut path = PathBuilder::stroke(px(2.5 * k));
                    let at = |(x, y): (f32, f32)| point(bounds.origin.x + px(x * k), bounds.origin.y + px((y + 2.) * k));
                    path.move_to(at(run[0]));
                    for &point in &run[1..] {
                        path.line_to(at(point));
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, hue);
                    }
                }
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    div()
        .flex_none()
        .w(u(w))
        .h(u(h))
        .px(u(24.))
        .pt(u(16.))
        .rounded(u(24.))
        .border_2()
        .border_color(color(TEXT, 0.08))
        .flex()
        .flex_col()
        .gap(u(6.))
        .child(
            div()
                .flex()
                .items_baseline()
                .justify_between()
                .child(div().text_size(u(34.)).text_color(rgb(SUBTEXT)).child(title.to_string()))
                .child(div().text_size(u(34.)).text_color(rgb(TEXT)).child(value)),
        )
        .child(
            div()
                .h(u(26.))
                .flex()
                .justify_between()
                .items_center()
                .child(keys.map_or_else(|| div().into_any_element(), |keys| keys.into_any_element()))
                .child(div().text_size(u(20.)).text_color(rgb(OVERLAY)).child(scale_words)),
        )
        .child(
            div()
                .relative()
                .mt(u(4.))
                .w(u(graph_w))
                .h(u(graph_h))
                .overflow_hidden()
                .child(rule(0.))
                .child(rule(0.5))
                .child(rule(1.).top(u(graph_h - 1.)))
                .child(lines_canvas),
        )
        .into_any_element()
}
