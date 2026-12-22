//! A mouse over the video, plugged in, a phone's, or the controller as one:
//! moving it brings the controls, a click pauses, the timeline goes where it
//! is clicked or dragged to, and what the buttons answer can be clicked.
//! Nothing is done here but to the controls; the rest is said to the home
//! screen (home/video.rs).

use gpui::{EventEmitter, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point};

use super::*;

/// The timeline's place, in 1080p pixels: how far in it starts, how long.
pub(super) const BAR: (f32, f32) = (120., 1680.);
/// Moved less than this, a hand has only touched it.
const NUDGE: f32 = 3.;

/// What a mouse asks the home screen for.
pub enum Pointed {
    /// What this button does.
    Press(Nav),
    /// Pause, or play on, whatever the buttons would answer first.
    Pause,
    /// On to there.
    To(f64),
    /// Dragged past there: what is it like?
    Past(f64),
    /// Out of the video.
    Leave,
}

impl EventEmitter<Pointed> for PlayerView {}

/// The mouse, over this video.
#[derive(Default)]
pub(super) struct Mouse {
    at: Option<Point<Pixels>>,
    /// It is what is used now, not the buttons: there is a cross to click.
    pub used: bool,
    dragging: bool,
    /// The picture last asked for while dragging.
    asked: Option<f64>,
    /// The pointer was hidden with the controls.
    hidden: bool,
}

impl PlayerView {
    /// A button of a controller was pressed: the cross goes.
    pub fn buttons_used(&mut self) {
        self.mouse.used = false;
    }

    /// The pointer goes with the controls, and with them only while it is
    /// over the video.
    pub(super) fn hide_pointer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hides = self.points == Some(true) && !self.visible() && self.panel.is_none();
        if std::mem::replace(&mut self.mouse.hidden, hides) != hides && hides {
            crate::cursor::hide_pointer(window, cx);
        }
    }

    /// Where on the video a point of the timeline is.
    fn time_at(&self, at: Point<Pixels>, k: f32) -> f64 {
        time_at(f32::from(at.x) / k, self.length())
    }

    fn drag_to(&mut self, at: f64, cx: &mut Context<Self>) {
        self.show();
        self.scrub = Some(at);
        self.last_scrub = at;
        self.scrubbed_at = Instant::now();
        // Jellyfin's pictures are ten seconds apart.
        if self.mouse.asked.is_none_or(|asked| (asked - at).abs() >= 10.) {
            self.mouse.asked = Some(at);
            cx.emit(Pointed::Past(at));
        }
        cx.notify();
    }

    /// The whole window: a click on the picture itself, and any move.
    pub(super) fn with_mouse(&self, root: gpui::Div, k: f32, cx: &Context<Self>) -> gpui::Div {
        root.on_mouse_move(cx.listener(move |view, event: &MouseMoveEvent, _, cx| {
            let from = *view.mouse.at.get_or_insert(event.position);
            if view.mouse.dragging {
                if event.pressed_button == Some(MouseButton::Left) {
                    let at = view.time_at(event.position, k);
                    return view.drag_to(at, cx);
                }
                view.mouse.dragging = false;
            }
            let moved = event.position - from;
            if f32::from(moved.x).abs().max(f32::from(moved.y).abs()) < NUDGE {
                return;
            }
            view.mouse.at = Some(event.position);
            view.mouse.used = true;
            view.show();
            cx.notify();
        }))
        // Back in the window it is somewhere else, which is not moving it.
        .on_mouse_exit(cx.listener(|view, _: &MouseExitEvent, _, _| view.mouse.at = None))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|view, _: &MouseUpEvent, _, cx| {
                if std::mem::take(&mut view.mouse.dragging) {
                    view.mouse.asked = None;
                    if let Some(at) = view.scrub.take() {
                        cx.emit(Pointed::To(at));
                    }
                }
            }),
        )
        .on_mouse_down(MouseButton::Left, cx.listener(|_, _: &MouseDownEvent, _, cx| cx.emit(Pointed::Pause)))
        .on_mouse_down(MouseButton::Right, cx.listener(|_, _: &MouseDownEvent, _, cx| cx.emit(Pointed::Press(Nav::Secondary))))
    }

    /// The timeline, which is taken hold of a little above and below too.
    pub(super) fn grip(&self, k: f32, cx: &Context<Self>) -> gpui::Div {
        div().absolute().left_0().top(px(-20. * k)).w_full().h(px(48. * k)).on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                if view.length() > 0. {
                    view.mouse.dragging = true;
                    let at = view.time_at(event.position, k);
                    view.drag_to(at, cx);
                }
            }),
        )
    }

    /// The cross, top right, while the mouse is what is used: all of the
    /// corner is it, which a mouse flung there ends up in.
    pub(super) fn cross(&self, k: f32, cx: &Context<Self>) -> Option<AnyElement> {
        let u = |x: f32| px(x * k);
        self.mouse.used.then(|| {
            let circle = div().absolute().top(u(56.)).right(u(40.)).size(u(56.)).flex().items_center().justify_center().rounded_full();
            div()
                .id("leave")
                .group("leave")
                .absolute()
                .top_0()
                .right_0()
                .size(u(136.))
                .child(circle.group_hover("leave", |style| style.bg(hsla(0., 0., 1., 0.16))).child(icons::icon(icons::Icon::Cross, u(34.), rgb(TEXT))))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        cx.emit(Pointed::Leave);
                    }),
                )
                .into_any_element()
        })
    }
}

/// A click on something a button answers: as if that were pressed.
pub(super) fn presses(on: gpui::Div, nav: Nav, cx: &Context<PlayerView>) -> gpui::Div {
    on.on_mouse_down(
        MouseButton::Left,
        cx.listener(move |_, _: &MouseDownEvent, _, cx| {
            cx.stop_propagation();
            cx.emit(Pointed::Press(nav));
        }),
    )
}

/// A click on a row of the tracks panel chooses it.
pub(super) fn chooses(on: gpui::Div, column: usize, row: usize, cx: &Context<PlayerView>) -> gpui::Div {
    on.on_mouse_down(
        MouseButton::Left,
        cx.listener(move |view, _: &MouseDownEvent, _, cx| {
            cx.stop_propagation();
            let Some(panel) = &mut view.panel else { return };
            // Another row than the one being moved: that is done.
            panel.timing &= (panel.column, panel.row[column]) == (column, row);
            (panel.column, panel.row[column]) = (column, row);
            panel.ring.focus_at((column, row), Instant::now());
            cx.emit(Pointed::Press(Nav::Select));
        }),
    )
}

fn time_at(x: f32, length: f64) -> f64 {
    let along = f64::from(((x - BAR.0) / BAR.1).clamp(0., 1.));
    // The very end would be the end of it.
    (along * length).min((length - 1.).max(0.))
}

#[cfg(test)]
mod tests {
    use super::time_at;

    #[test]
    fn the_timeline_goes_where_it_is_clicked() {
        assert_eq!(time_at(120., 1400.), 0.);
        assert_eq!(time_at(960., 1400.), 700.);
        // Off either end of it, and never the end itself.
        assert_eq!(time_at(3., 1400.), 0.);
        assert_eq!(time_at(1900., 1400.), 1399.);
        assert_eq!(time_at(960., 0.), 0.);
    }
}
