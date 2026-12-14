//! The controller's pointer, drawn over the web browser (and over anything
//! while the controller is a mouse, Select + B), and the card that shows the
//! browser's controls the first time it opens.
//!
//! The session's cursor theme is an invisible one (nothing should hover over
//! a game), so the home screen draws this pointer itself, on a see-through
//! layer above every window that lets every click through to the page below.
//! The pointer itself is moved by pointer.rs; this only follows it.
//!
//! OLED: a thin ring with a dot in the middle, never a filled shape, and it
//! fades away a few seconds after it stops, so it never rests on one spot.

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use gpui::{
    Bounds, Context, Pixels, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div, hsla,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point, prelude::*, px, rgb, size,
};

use crate::{
    icons::{self, Button},
    pointer::{HEIGHT, WIDTH},
};

// Catppuccin Mocha, as everywhere else.
const TEXT: u32 = 0xcdd6f4;
const SUBTEXT: u32 = 0xa6adc8;
const LAVENDER: u32 = 0xb4befe;

/// The ring's size, and its line, in layout units (1080p).
const RING: f32 = 40.;
const LINE: f32 = 3.;
/// The pointer fades out after resting this long...
const REST: Duration = Duration::from_millis(3500);
/// ...over this long.
const FADE: Duration = Duration::from_millis(500);
/// How long the controls card stays up, and how long it takes to go.
const HINT_FOR: Duration = Duration::from_secs(12);
const HINT_FADE: Duration = Duration::from_millis(600);

/// The buttons for one of the browser's controls on the card.
enum Keys {
    /// No glyph for it: the left stick.
    Words(&'static str),
    /// Either of these.
    Each(&'static [Button]),
    /// These held together.
    Together(&'static [Button]),
}

/// The browser's controls, for the card.
const CONTROLS: [(Keys, &str); 7] = [
    (Keys::Words("Left stick"), "Move the pointer"),
    (Keys::Each(&[Button::A]), "Click"),
    (Keys::Each(&[Button::RightStick]), "Scroll"),
    (Keys::Each(&[Button::B]), "Back a page"),
    (Keys::Each(&[Button::LB, Button::RB]), "Previous and next tab"),
    (Keys::Each(&[Button::Y]), "Show the tabs and the address bar"),
    (Keys::Together(&[Button::Select, Button::Y]), "Keyboard, for a text box you clicked"),
];

pub struct CursorView {
    x: f32,
    y: f32,
    pressed: bool,
    /// When the pointer last moved or clicked.
    moved: Instant,
    /// When the controls card came up, if it is showing.
    hint: Option<Instant>,
}

impl CursorView {
    pub fn new(x: f32, y: f32, hint: bool) -> Self {
        let now = Instant::now();
        CursorView { x, y, pressed: false, moved: now, hint: hint.then_some(now) }
    }

    pub fn moved(&mut self, x: f32, y: f32, pressed: bool) {
        (self.x, self.y, self.pressed) = (x, y, pressed);
        self.moved = Instant::now();
    }

    /// Any press puts the controls card away early, once it has been up two
    /// seconds: a press right away must not hide it before it can be read.
    pub fn dismiss_hint(&mut self) {
        if let Some(at) = self.hint
            && (Duration::from_secs(2)..HINT_FOR).contains(&at.elapsed())
        {
            self.hint = Some(Instant::now() - HINT_FOR);
        }
    }

    /// Whether anything is still on screen, or about to be.
    fn showing(&self, now: Instant) -> (f32, f32) {
        let rested = now.saturating_duration_since(self.moved);
        let pointer = 1. - (rested.saturating_sub(REST).as_secs_f32() / FADE.as_secs_f32()).min(1.);
        let hint = self.hint.map_or(0., |at| {
            1. - (now.saturating_duration_since(at).saturating_sub(HINT_FOR).as_secs_f32() / HINT_FADE.as_secs_f32()).min(1.)
        });
        (pointer, hint)
    }
}

/// The overlay window: a see-through layer over everything, that never takes
/// the keyboard. Its input region is emptied once it is open (`open`), so
/// every click goes through to the browser.
pub fn window_options() -> WindowOptions {
    WindowOptions {
        titlebar: None,
        focus: false,
        app_id: Some("molcajete-cursor".into()),
        window_background: WindowBackgroundAppearance::Transparent,
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(WIDTH), px(HEIGHT)),
        })),
        kind: WindowKind::LayerShell(LayerShellOptions {
            namespace: "molcajete-cursor".into(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            keyboard_interactivity: KeyboardInteractivity::None,
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// Lets every click through: an empty input region.
pub fn click_through(window: &mut Window) {
    let none: [Bounds<Pixels>; 0] = [];
    window.set_input_region(Some(&none));
}

/// Where the home screen notes that the controls card has been shown.
fn hint_file() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))?;
    Some(state.join("molcajete/browser-hint-shown"))
}

/// Whether the controls card should come up: only the first time the
/// browser opens. A test copy shows it every time and notes nothing.
pub fn take_hint() -> bool {
    if crate::dry_launch() {
        return true;
    }
    let Some(path) = hint_file() else { return false };
    if path.exists() {
        return false;
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, "");
    true
}

impl Render for CursorView {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let viewport = window.viewport_size();
        let (kx, ky) = (f32::from(viewport.width) / WIDTH, f32::from(viewport.height) / HEIGHT);
        let k = kx.min(ky);
        let u = |x: f32| px(x * k);
        let (pointer, hint) = self.showing(now);
        let rested = now.saturating_duration_since(self.moved);
        let fading_pointer = rested >= REST && pointer > 0.;
        let fading_hint = self.hint.is_some_and(|at| now.saturating_duration_since(at) >= HINT_FOR) && hint > 0.;
        if fading_pointer || fading_hint {
            window.request_animation_frame();
        }
        let mut root = div().size_full().relative().font_family("Patrick Hand");

        if hint > 0. {
            root = root.child(card(k, hint));
        }
        if pointer > 0. {
            // A held A shrinks the ring a little: the click is felt.
            let ring = if self.pressed { RING * 0.8 } else { RING };
            let (cx, cy) = (self.x * kx, self.y * ky);
            let half = ring * k / 2.;
            // A dark edge around the light ring keeps it visible on white
            // pages as well as dark ones.
            root = root.child(
                div()
                    .absolute()
                    .left(px(cx - half))
                    .top(px(cy - half))
                    .size(u(ring))
                    .rounded_full()
                    .border(u(LINE))
                    .border_color(rgb(TEXT))
                    .opacity(pointer)
                    .shadow(vec![gpui::BoxShadow {
                        color: hsla(0., 0., 0., 0.7),
                        offset: point(px(0.), px(0.)),
                        blur_radius: u(2.),
                        spread_radius: u(1.5),
                        inset: false,
                    }])
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().size(u(6.)).rounded_full().bg(rgb(if self.pressed { LAVENDER } else { TEXT }))),
            );
        }
        root
    }
}

/// The controls card, low in the middle of the screen, inside the part of
/// the picture every TV shows.
fn card(k: f32, alpha: f32) -> impl IntoElement {
    let u = |x: f32| px(x * k);
    let rows = CONTROLS.iter().map(|(keys, does)| {
        let keys = match keys {
            Keys::Words(words) => div().text_color(rgb(LAVENDER)).child(*words),
            Keys::Each(buttons) => div()
                .flex()
                .items_center()
                .gap(u(10.))
                .children(buttons.iter().map(|button| icons::glyph(*button, u(30.), rgb(LAVENDER)))),
            Keys::Together(buttons) => icons::combo(buttons, u(30.), rgb(LAVENDER)),
        };
        div()
            .flex()
            .items_center()
            .gap(u(24.))
            .child(div().w(u(170.)).flex_none().flex().child(keys))
            .child(div().text_color(rgb(TEXT)).child(*does))
    });
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom(u(90.))
        .flex()
        .justify_center()
        .opacity(alpha)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(u(6.))
                .px(u(40.))
                .py(u(28.))
                .rounded(u(18.))
                .bg(hsla(240. / 360., 0.23, 0.04, 1.))
                .border(u(1.5))
                .border_color(rgb(LAVENDER))
                .text_size(u(30.))
                .child(div().text_size(u(38.)).text_color(rgb(TEXT)).mb(u(8.)).child("The browser, with a controller"))
                .children(rows)
                .child(
                    div()
                        .mt(u(10.))
                        .child(icons::line([Button::Select.into(), "+".into(), Button::Start.into(), "comes back home".into()], u(24.), rgb(SUBTEXT))),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_fades_after_resting() {
        let view = CursorView::new(0., 0., false);
        let start = view.moved;
        assert_eq!(view.showing(start).0, 1.);
        assert_eq!(view.showing(start + REST).0, 1.);
        assert!((view.showing(start + REST + FADE / 2).0 - 0.5).abs() < 0.01);
        assert_eq!(view.showing(start + REST + FADE).0, 0.);
    }

    #[test]
    fn the_card_shows_once_and_goes() {
        let view = CursorView::new(0., 0., true);
        let start = view.hint.unwrap();
        assert_eq!(view.showing(start).1, 1.);
        assert_eq!(view.showing(start + HINT_FOR + HINT_FADE).1, 0.);
        assert_eq!(CursorView::new(0., 0., false).showing(start).1, 0.);
    }
}
