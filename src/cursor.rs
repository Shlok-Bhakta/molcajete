//! The controller's pointer, drawn over the web browser (and over anything
//! while the controller is a mouse, Select + B), and the card that shows the
//! browser's controls the first time it opens.
//!
//! The session's cursor theme is an invisible one (nothing should hover over
//! a game), so the home screen draws this pointer itself, on a see-through
//! layer above every window that lets every click through to the page below.
//! The pointer itself is moved by pointer.rs; this only follows it.
//!
//! An arrow, light with a dark edge, as a mouse has everywhere else. OLED: it
//! fades away a few seconds after it stops, so it never rests on one spot.

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use gpui::{
    Bounds, Context, KeyDownEvent, Keystroke, Modifiers, Pixels, PlatformInput, Size, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div, hsla,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    point, prelude::*, px, rgb, svg,
};

use crate::{
    icons::{self, Button},
    pointer::{HEIGHT, WIDTH},
};

// Catppuccin Mocha, as everywhere else.
const TEXT: u32 = 0xcdd6f4;
const SUBTEXT: u32 = 0xa6adc8;
const LAVENDER: u32 = 0xb4befe;
const CRUST: u32 = 0x11111b;

/// The arrow's square, in layout units (1080p): 24 of the drawing's own.
const ARROW: f32 = 48.;
/// Where the arrow points, in the drawing's units.
const TIP: (f32, f32) = (4., 3.);
/// The arrow, and the same with a wide line around it for its dark edge. A
/// drawing is a mask in one colour (icons.rs), so each colour is one of its own.
const FILL: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#000" d="M4 3v15.2l3.6-3.3 2.4 5.5 2.7-1.2-2.4-5.4h4.9z"/></svg>"##;
const EDGE: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#000" stroke="#000" stroke-width="2.4" stroke-linejoin="round" d="M4 3v15.2l3.6-3.3 2.4 5.5 2.7-1.2-2.4-5.4h4.9z"/></svg>"##;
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
const CONTROLS: [(Keys, &str); 8] = [
    (Keys::Words("Left stick"), "Move the pointer"),
    (Keys::Each(&[Button::A]), "Click"),
    (Keys::Each(&[Button::X]), "Right click"),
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
pub fn window_options(screen: Size<Pixels>) -> WindowOptions {
    layer_options("molcajete-cursor", screen)
}

/// A see-through layer over the whole screen, by this name. `screen` is its
/// size in layout pixels: a fixed 1920x1080 was half as wide as a 4K TV at
/// scale 1, in the middle of it.
pub fn layer_options(name: &'static str, screen: Size<Pixels>) -> WindowOptions {
    WindowOptions {
        titlebar: None,
        focus: false,
        app_id: Some(name.into()),
        window_background: WindowBackgroundAppearance::Transparent,
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(0.), px(0.)),
            size: screen,
        })),
        kind: WindowKind::LayerShell(LayerShellOptions {
            namespace: name.into(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            keyboard_interactivity: KeyboardInteractivity::None,
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// The same over what other layers keep for themselves too (the desktop's
/// bar).
pub fn whole_options(name: &'static str, screen: Size<Pixels>) -> WindowOptions {
    let mut options = layer_options(name, screen);
    if let WindowKind::LayerShell(layer) = &mut options.kind {
        layer.exclusive_zone = Some(px(-1.));
    }
    options
}

/// A see-through layer over everything, `size` large and `edge` in from the
/// top left corner, by this name.
pub fn corner_options(name: &'static str, size: Size<Pixels>, edge: Pixels) -> WindowOptions {
    let mut options = layer_options(name, size);
    if let WindowKind::LayerShell(layer) = &mut options.kind {
        layer.anchor = Anchor::TOP | Anchor::LEFT;
        layer.margin = Some((edge, px(0.), px(0.), edge));
    }
    options
}

/// Hides the compositor's pointer, where it is over a window of ours, until
/// it next moves: GPUI does so for letters typed, and has no other way to ask.
pub fn hide_pointer(window: &mut Window, cx: &mut gpui::App) {
    let letter = Keystroke { modifiers: Modifiers::default(), key: String::new(), key_char: Some(String::new()) };
    window.defer(cx, |window, cx| {
        window.dispatch_event(PlatformInput::KeyDown(KeyDownEvent { keystroke: letter, is_held: false, prefer_character_input: false }), cx);
    });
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
            // A held A shrinks the arrow a little, onto its tip: the click is felt.
            let size = if self.pressed { ARROW * 0.86 } else { ARROW } * k;
            let (left, top) = (self.x * kx - TIP.0 / 24. * size, self.y * ky - TIP.1 / 24. * size);
            // The dark edge keeps it visible on white pages as well as dark ones.
            let drawn = |drawing: &'static [u8], color: u32| svg().data(drawing).absolute().top_0().left_0().size(px(size)).text_color(rgb(color));
            root = root.child(
                div()
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .size(px(size))
                    .opacity(pointer)
                    .child(drawn(EDGE, CRUST))
                    .child(drawn(FILL, if self.pressed { LAVENDER } else { TEXT })),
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
