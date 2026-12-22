//! The on-screen keyboard: drawn over whatever app is open, driven by a
//! controller, typing through a virtual keyboard in the kernel (uinput) so
//! every app sees it as a real keyboard. On the search page it edits the home
//! screen's own field instead (see `layout::Board::direct`).
//!
//! The layout and the controller map are ES-DE's (see `layout` and `grab`);
//! the look is ours.

pub mod layout;

use std::time::{Duration, Instant};

use evdev::{AttributeSet, EventType, InputEvent, KeyCode, uinput::VirtualDevice};
use futures::channel::mpsc::UnboundedSender;
use gpui::{Context, MouseButton, Rgba, Window, div, hsla, prelude::*, px, rgb};

pub use layout::{Action, Board};
use layout::{COLUMNS, Cap, ROWS, SLOTS, Slot};

use crate::{
    grab::{Dir, Key},
    icons::{self, Button},
    sound::{self, Sound},
};

// Catppuccin Mocha, as on the home screen.
const TEXT: u32 = 0xcdd6f4;
const SUBTEXT: u32 = 0xa6adc8;
const OVERLAY: u32 = 0x45475a;
const SURFACE: u32 = 0x313244;
const LAVENDER: u32 = 0xb4befe;

/// Height of the keyboard window, in layout pixels.
pub const HEIGHT: f32 = 440.;
/// Space kept clear between the keys and the edge of the screen they sit
/// at: TVs can crop the outer few percent of the picture (title safe is
/// 5%, 54 at 1080p).
const SAFE: f32 = 60.;

/// A key one column wide, the space between keys, and a row's height.
const UNIT: f32 = 100.;
const GAP: f32 = 8.;
const KEY_H: f32 = 52.;

/// Animations: short and ease-out, so the keyboard keeps up with the thumb.
const SLIDE_TIME: Duration = Duration::from_millis(200);
const RING_TIME: Duration = Duration::from_millis(140);
const FLASH_TIME: Duration = Duration::from_millis(180);
const LAYER_TIME: Duration = Duration::from_millis(160);

// ---------------------------------------------------------------- typing --

/// One key press, with the modifiers held around it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tap {
    pub key: KeyCode,
    pub shift: bool,
    pub ctrl: bool,
}

impl Tap {
    fn plain(key: KeyCode) -> Self {
        Tap { key, shift: false, ctrl: false }
    }
}

/// The key presses that type `text`.
fn letters(text: &str) -> Vec<Tap> {
    text.chars()
        .filter_map(|character| {
            let tap = key_for(character).map(|(key, shift)| Tap { key, shift, ctrl: false });
            if tap.is_none() {
                eprintln!("molcajete: no key for {character:?}");
            }
            tap
        })
        .collect()
}

/// The key presses that carry out an action in another app.
pub fn taps(action: Action) -> Vec<Tap> {
    match action {
        Action::Type(text) => letters(text),
        Action::Backspace => vec![Tap::plain(KeyCode::KEY_BACKSPACE)],
        // Select all, then delete it: what a text box can be cleared with
        // from outside.
        Action::Clear => vec![Tap { key: KeyCode::KEY_A, shift: false, ctrl: true }, Tap::plain(KeyCode::KEY_BACKSPACE)],
        Action::Field { back } => vec![Tap { key: KeyCode::KEY_TAB, shift: back, ctrl: false }],
        Action::Cursor(dir) => vec![Tap::plain(match dir {
            Dir::Left => KeyCode::KEY_LEFT,
            Dir::Right => KeyCode::KEY_RIGHT,
            Dir::Up => KeyCode::KEY_UP,
            Dir::Down => KeyCode::KEY_DOWN,
        })],
        Action::Enter | Action::Accept => vec![Tap::plain(KeyCode::KEY_ENTER)],
        Action::Moved | Action::Bumped | Action::Layer | Action::Close | Action::Nothing => Vec::new(),
    }
}

/// A virtual keyboard device. Created once; the compositor picks it up like a
/// keyboard plugged in over USB. A test copy (`MOLCAJETE_DRY_LAUNCH`) makes
/// none, since every session on the machine would see it, and only logs.
pub struct Typist {
    device: Option<VirtualDevice>,
}

impl Typist {
    pub fn new(name: &str) -> std::io::Result<Self> {
        if crate::dry_launch() {
            return Ok(Typist { device: None });
        }
        let mut keys = AttributeSet::<KeyCode>::new();
        for code in 1..=127 {
            keys.insert(KeyCode::new(code));
        }
        // A remote's play and pause, which YouTube's TV interface takes.
        keys.insert(KeyCode::KEY_PLAYPAUSE);
        let device = VirtualDevice::builder()?.name(name).with_keys(&keys)?.build()?;
        Ok(Typist { device: Some(device) })
    }

    pub fn act(&mut self, action: Action) {
        for tap in taps(action) {
            self.tap(tap);
        }
    }

    /// Takes `back` letters off the end, then types `text`. A few at a time:
    /// the kernel keeps 64 changes for a reader, some eight letters with
    /// their Shift, and drops what does not fit while the compositor is busy.
    pub fn write(&mut self, back: usize, text: &str) {
        for (n, tap) in std::iter::repeat_n(Tap::plain(KeyCode::KEY_BACKSPACE), back).chain(letters(text)).enumerate() {
            if n > 0 && n % 4 == 0 && self.device.is_some() {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            self.tap(tap);
        }
    }

    fn tap(&mut self, tap: Tap) {
        let modifiers = [(tap.ctrl, KeyCode::KEY_LEFTCTRL), (tap.shift, KeyCode::KEY_LEFTSHIFT)];
        let held: Vec<KeyCode> = modifiers.iter().filter(|(on, _)| *on).map(|(_, key)| *key).collect();
        self.chord(&held, tap.key);
    }

    /// Presses `key` with the `held` modifiers down around it, as in
    /// Alt+Left or Ctrl+Shift+Tab.
    pub fn chord(&mut self, held: &[KeyCode], key: KeyCode) {
        let Some(device) = self.device.as_mut() else {
            eprintln!("molcajete: would type {held:?} + {key:?}");
            return;
        };
        let event = |code: KeyCode, value| InputEvent::new(EventType::KEY.0, code.code(), value);
        let mut emit = |events: &[InputEvent]| {
            if let Err(error) = device.emit(events) {
                eprintln!("molcajete: typing failed: {error}");
            }
        };
        for modifier in held {
            emit(&[event(*modifier, 1)]);
        }
        emit(&[event(key, 1)]);
        emit(&[event(key, 0)]);
        for modifier in held.iter().rev() {
            emit(&[event(*modifier, 0)]);
        }
    }
}

/// The key and shift state that type a character on a US layout.
fn key_for(character: char) -> Option<(KeyCode, bool)> {
    use KeyCode as K;
    const LETTERS: [KeyCode; 26] = [
        K::KEY_A, K::KEY_B, K::KEY_C, K::KEY_D, K::KEY_E, K::KEY_F, K::KEY_G, K::KEY_H, K::KEY_I,
        K::KEY_J, K::KEY_K, K::KEY_L, K::KEY_M, K::KEY_N, K::KEY_O, K::KEY_P, K::KEY_Q, K::KEY_R,
        K::KEY_S, K::KEY_T, K::KEY_U, K::KEY_V, K::KEY_W, K::KEY_X, K::KEY_Y, K::KEY_Z,
    ];
    const DIGITS: [KeyCode; 10] =
        [K::KEY_0, K::KEY_1, K::KEY_2, K::KEY_3, K::KEY_4, K::KEY_5, K::KEY_6, K::KEY_7, K::KEY_8, K::KEY_9];
    Some(match character {
        'a'..='z' => (LETTERS[character as usize - 'a' as usize], false),
        'A'..='Z' => (LETTERS[character as usize - 'A' as usize], true),
        '0'..='9' => (DIGITS[character as usize - '0' as usize], false),
        ')' => (K::KEY_0, true),
        '!' => (K::KEY_1, true),
        '@' => (K::KEY_2, true),
        '#' => (K::KEY_3, true),
        '$' => (K::KEY_4, true),
        '%' => (K::KEY_5, true),
        '^' => (K::KEY_6, true),
        '&' => (K::KEY_7, true),
        '*' => (K::KEY_8, true),
        '(' => (K::KEY_9, true),
        ' ' => (K::KEY_SPACE, false),
        '-' => (K::KEY_MINUS, false),
        '_' => (K::KEY_MINUS, true),
        '=' => (K::KEY_EQUAL, false),
        '+' => (K::KEY_EQUAL, true),
        '[' => (K::KEY_LEFTBRACE, false),
        '{' => (K::KEY_LEFTBRACE, true),
        ']' => (K::KEY_RIGHTBRACE, false),
        '}' => (K::KEY_RIGHTBRACE, true),
        ';' => (K::KEY_SEMICOLON, false),
        ':' => (K::KEY_SEMICOLON, true),
        '\'' => (K::KEY_APOSTROPHE, false),
        '"' => (K::KEY_APOSTROPHE, true),
        '`' => (K::KEY_GRAVE, false),
        '~' => (K::KEY_GRAVE, true),
        '\\' => (K::KEY_BACKSLASH, false),
        '|' => (K::KEY_BACKSLASH, true),
        ',' => (K::KEY_COMMA, false),
        '<' => (K::KEY_COMMA, true),
        '.' => (K::KEY_DOT, false),
        '>' => (K::KEY_DOT, true),
        '/' => (K::KEY_SLASH, false),
        '?' => (K::KEY_SLASH, true),
        _ => return None,
    })
}

// ------------------------------------------------------------------ view --

/// The help line under the keys: each button the keyboard uses where it is
/// shown, as its glyph, and what it does.
pub fn help(direct: bool) -> Vec<(&'static [Button], &'static str)> {
    let mut items: Vec<(&'static [Button], &'static str)> =
        vec![(&[Button::A][..], "press"), (&[Button::B], "close"), (&[Button::LB], "delete"), (&[Button::RB], "space"), (&[Button::LT], "shift")];
    if direct {
        items.extend([(&[Button::RT][..], "accents"), (&[Button::Start], "results")]);
    } else {
        items.extend([
            (&[Button::X][..], "next field"),
            (&[Button::Y], "previous field"),
            (&[Button::RightStick], "text cursor"),
            (&[Button::Start], "enter"),
            (&[Button::R3], "top or bottom"),
        ]);
    }
    items
}

fn ease_out(since: Option<Instant>, length: Duration) -> f32 {
    let Some(since) = since else { return 1. };
    let t = (since.elapsed().as_secs_f32() / length.as_secs_f32()).min(1.);
    1. - (1. - t).powi(3)
}

/// A colour between two, `t` of the way from `from` to `to`.
fn mix(from: u32, to: u32, t: f32) -> Rgba {
    let (a, b): (Rgba, Rgba) = (rgb(from), rgb(to));
    let lerp = |x: f32, y: f32| x + (y - x) * t;
    Rgba { r: lerp(a.r, b.r), g: lerp(a.g, b.g), b: lerp(a.b, b.b), a: 1. }
}

/// Where a key sits in the grid, in layout pixels: x, y, width, height.
fn rect(slot: &Slot) -> [f32; 4] {
    [
        slot.col as f32 * (UNIT + GAP),
        slot.row as f32 * (KEY_H + GAP),
        slot.cols as f32 * UNIT + (slot.cols - 1) as f32 * GAP,
        slot.rows as f32 * KEY_H + (slot.rows - 1) as f32 * GAP,
    ]
}

pub struct KeyboardView {
    pub board: Board,
    opened: Instant,
    /// Sits at the top of the screen instead of the bottom, for text boxes
    /// that the keyboard would cover.
    pub at_top: bool,
    /// The focus ring glides from here (x, y, width, height) since
    /// `moved_at`.
    ring_from: [f32; 4],
    moved_at: Option<Instant>,
    /// The key last pressed, and when: it lights up for a moment.
    flash: Option<(usize, Instant)>,
    /// When the layer last changed: the new labels fade in.
    layer_at: Option<Instant>,
    /// Keys clicked with a mouse go where the controllers' presses do.
    clicks: UnboundedSender<Key>,
}

impl KeyboardView {
    pub fn new(board: Board, clicks: UnboundedSender<Key>, cx: &mut Context<Self>) -> Self {
        // Slow repaint for the drift.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        let ring_from = rect(&SLOTS[board.focused()]);
        KeyboardView { board, opened: Instant::now(), at_top: false, ring_from, moved_at: None, flash: None, layer_at: None, clicks }
    }

    /// Where the focus ring is drawn now, on its way to key `to`.
    fn ring(&self, to: usize) -> [f32; 4] {
        let (from, to) = (self.ring_from, rect(&SLOTS[to]));
        let glide = ease_out(self.moved_at, RING_TIME);
        std::array::from_fn(|i| from[i] + (to[i] - from[i]) * glide)
    }

    /// A controller press: moves focus or changes layer here, and returns
    /// what the home screen has to do.
    pub fn key(&mut self, key: Key, cx: &mut Context<Self>) -> Action {
        let before = self.board.focused();
        let action = self.board.input(key);
        let now = Instant::now();
        match action {
            Action::Moved => {
                // From wherever the ring is now, so quick presses and
                // repeats glide on instead of snapping back a key.
                self.ring_from = self.ring(before);
                self.moved_at = Some(now);
            }
            Action::Layer => self.layer_at = Some(now),
            _ => {}
        }
        // The key that did it lights up: the focused one for A, or the one
        // on the grid a shoulder button or trigger stands for.
        let lit = match key {
            Key::Press => Some(before),
            Key::Click(slot) => Some(slot),
            Key::Backspace => Some(layout::slot_of(Cap::Delete)),
            Key::Space => Some(layout::slot_of(Cap::Space)),
            Key::Shift => Some(layout::slot_of(Cap::Shift)),
            Key::Alt if self.board.alt_available() => Some(layout::slot_of(Cap::Alt)),
            _ => None,
        };
        if let Some(slot) = lit
            && action != Action::Bumped
        {
            self.flash = Some((slot, now));
        }
        match action {
            Action::Moved => sound::play(Sound::Move),
            Action::Bumped => sound::play(Sound::Bump),
            Action::Layer | Action::Type(_) | Action::Backspace | Action::Clear | Action::Field { .. } | Action::Cursor(_) | Action::Enter => {
                sound::play(Sound::Key)
            }
            // Closing plays its own sound.
            Action::Accept | Action::Close | Action::Nothing => {}
        }
        cx.notify();
        action
    }
}

impl Render for KeyboardView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let k = f32::from(window.viewport_size().width) / 1920.;
        let u = |x: f32| px(x * k);
        // Small slow drift, so the outlines never rest on the same pixels.
        let phase = self.opened.elapsed().as_secs_f32() / 300. * std::f32::consts::TAU;
        let dx = phase.sin() * 10.;
        let dy = (phase * 0.7).cos() * 3.;
        // Slides in from its edge when it opens.
        let arrived = ease_out(Some(self.opened), SLIDE_TIME);
        let ring = self.ring(self.board.focused());
        let glide = ease_out(self.moved_at, RING_TIME);
        let layer_in = ease_out(self.layer_at, LAYER_TIME);
        let flash = self.flash.map(|(slot, at)| (slot, 1. - ease_out(Some(at), FLASH_TIME)));
        if arrived < 1. || glide < 1. || layer_in < 1. || flash.is_some_and(|(_, left)| left > 0.) {
            window.request_animation_frame();
        }
        let slide = (1. - arrived) * 60. * if self.at_top { -1. } else { 1. };

        let board = &self.board;
        let focused = board.focused();
        let keys = SLOTS.iter().enumerate().map(|(i, slot)| {
            let [x, y, w, h] = rect(slot);
            let (label, word) = match slot.cap {
                Cap::Char(_) => (board.text(slot.cap).unwrap_or(""), false),
                Cap::Delete => ("⌫", true),
                Cap::Ok => ("OK", true),
                Cap::Shift => ("⇧ Shift", true),
                Cap::Alt => ("Alt", true),
                Cap::Space => ("Space", true),
                Cap::Clear => ("Clear", true),
                Cap::Cancel => ("Cancel", true),
            };
            let blank = label.is_empty() || (slot.cap == Cap::Alt && !board.alt_available());
            let lit = (slot.cap == Cap::Shift && board.shift) || (slot.cap == Cap::Alt && board.alt);
            let flashing = flash.and_then(|(at, left)| (at == i).then_some(left)).unwrap_or(0.);
            let (border, text) = if blank {
                (SURFACE, OVERLAY)
            } else if lit {
                (TEXT, TEXT)
            } else if i == focused {
                (OVERLAY, TEXT)
            } else {
                (OVERLAY, SUBTEXT)
            };
            div()
                .absolute()
                .left(u(x))
                .top(u(y))
                .w(u(w))
                .h(u(h))
                .flex()
                .items_center()
                .justify_center()
                .rounded(u(12.))
                .border_2()
                .border_color(mix(border, LAVENDER, flashing))
                .text_size(u(if word { 24. } else { 30. }))
                .text_color(mix(text, LAVENDER, flashing))
                // New labels fade in when shift or alt changes the layer.
                .when(matches!(slot.cap, Cap::Char(_)), |key| key.opacity(0.35 + 0.65 * layer_in))
                .hover(|style| style.bg(hsla(0., 0., 1., 0.12)))
                .on_mouse_down(MouseButton::Left, cx.listener(move |view, _, _, _| {
                    let _ = view.clicks.unbounded_send(Key::Click(i));
                }))
                .child(label)
        });
        // The focus ring glides from where it was to the focused key.
        let [x, y, w, h] = ring;
        let ring = div().absolute().left(u(x)).top(u(y)).w(u(w)).h(u(h)).rounded(u(12.)).border_4().border_color(rgb(LAVENDER));
        let width = COLUMNS as f32 * UNIT + (COLUMNS - 1) as f32 * GAP;
        let height = ROWS as f32 * KEY_H + (ROWS - 1) as f32 * GAP;
        let grid = div().relative().w(u(width)).h(u(height)).children(keys).child(ring);

        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_end()
            .when(self.at_top, |area| area.justify_start())
            .pt(u(if self.at_top { SAFE } else { 12. }))
            .pb(u(if self.at_top { 12. } else { SAFE }))
            .font_family("Patrick Hand")
            .child(
                div()
                    .relative()
                    .left(u(dx))
                    .top(u(slide + dy))
                    .opacity(arrived)
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(u(10.))
                    .p(u(14.))
                    .rounded(u(20.))
                    // Mostly black, so the keys read over a busy app and the
                    // panel rests; solid on the search page, whose results
                    // are laid out above it.
                    .bg(hsla(0., 0., 0., if board.direct { 1. } else { 0.85 }))
                    .border_2()
                    .border_color(rgb(OVERLAY))
                    .child(grid)
                    .child(icons::hints(help(board.direct), u(18.), rgb(SUBTEXT))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tap(key: KeyCode, shift: bool) -> Tap {
        Tap { key, shift, ctrl: false }
    }

    #[test]
    fn us_keys_for_every_character_the_layout_types() {
        // Every text any key types through the virtual keyboard, in either
        // layer it has there, has a key on a US layout.
        let mut typed = 0;
        for shift in [false, true] {
            let board = Board { shift, ..Board::new(false) };
            for slot in SLOTS {
                for character in board.text(slot.cap).unwrap_or("").chars() {
                    assert!(key_for(character).is_some(), "{character:?}");
                    typed += 1;
                }
            }
        }
        // All 94 printable ASCII characters other than space are on the board.
        assert_eq!(typed, 94);
    }

    #[test]
    fn us_key_and_shift_for_each_character() {
        let row = |text: &str, keys: &[KeyCode], shift: bool| {
            for (character, key) in text.chars().zip(keys) {
                assert_eq!(key_for(character), Some((*key, shift)), "{character:?}");
            }
        };
        use KeyCode as K;
        let digits = [K::KEY_1, K::KEY_2, K::KEY_3, K::KEY_4, K::KEY_5, K::KEY_6, K::KEY_7, K::KEY_8, K::KEY_9, K::KEY_0, K::KEY_MINUS, K::KEY_EQUAL];
        row("1234567890-=", &digits, false);
        row("!@#$%^&*()_+", &digits, true);
        let top = [K::KEY_Q, K::KEY_W, K::KEY_E, K::KEY_R, K::KEY_T, K::KEY_Y, K::KEY_U, K::KEY_I, K::KEY_O, K::KEY_P, K::KEY_LEFTBRACE, K::KEY_RIGHTBRACE];
        row("qwertyuiop[]", &top, false);
        row("QWERTYUIOP{}", &top, true);
        let middle = [K::KEY_A, K::KEY_S, K::KEY_D, K::KEY_F, K::KEY_G, K::KEY_H, K::KEY_J, K::KEY_K, K::KEY_L, K::KEY_SEMICOLON, K::KEY_APOSTROPHE, K::KEY_BACKSLASH];
        row("asdfghjkl;'\\", &middle, false);
        row("ASDFGHJKL:\"|", &middle, true);
        let bottom = [K::KEY_GRAVE, K::KEY_Z, K::KEY_X, K::KEY_C, K::KEY_V, K::KEY_B, K::KEY_N, K::KEY_M, K::KEY_COMMA, K::KEY_DOT, K::KEY_SLASH];
        row("`zxcvbnm,./", &bottom, false);
        row("~ZXCVBNM<>?", &bottom, true);
        assert_eq!(key_for(' '), Some((K::KEY_SPACE, false)));
        assert_eq!(key_for('é'), None);
        assert_eq!(key_for('\n'), None);
    }

    #[test]
    fn taps_for_each_action() {
        assert_eq!(taps(Action::Type("aB")), vec![tap(KeyCode::KEY_A, false), tap(KeyCode::KEY_B, true)]);
        assert_eq!(taps(Action::Type(" ")), vec![tap(KeyCode::KEY_SPACE, false)]);
        // Characters with no US key are skipped, not typed as something else.
        assert_eq!(taps(Action::Type("é")), vec![]);
        assert_eq!(taps(Action::Backspace), vec![tap(KeyCode::KEY_BACKSPACE, false)]);
        assert_eq!(taps(Action::Clear), vec![Tap { key: KeyCode::KEY_A, shift: false, ctrl: true }, tap(KeyCode::KEY_BACKSPACE, false)]);
        assert_eq!(taps(Action::Field { back: false }), vec![tap(KeyCode::KEY_TAB, false)]);
        assert_eq!(taps(Action::Field { back: true }), vec![tap(KeyCode::KEY_TAB, true)]);
        assert_eq!(taps(Action::Cursor(Dir::Left)), vec![tap(KeyCode::KEY_LEFT, false)]);
        assert_eq!(taps(Action::Cursor(Dir::Right)), vec![tap(KeyCode::KEY_RIGHT, false)]);
        assert_eq!(taps(Action::Cursor(Dir::Up)), vec![tap(KeyCode::KEY_UP, false)]);
        assert_eq!(taps(Action::Cursor(Dir::Down)), vec![tap(KeyCode::KEY_DOWN, false)]);
        assert_eq!(taps(Action::Enter), vec![tap(KeyCode::KEY_ENTER, false)]);
        assert_eq!(taps(Action::Accept), vec![tap(KeyCode::KEY_ENTER, false)]);
        for quiet in [Action::Moved, Action::Bumped, Action::Layer, Action::Close, Action::Nothing] {
            assert_eq!(taps(quiet), vec![], "{quiet:?}");
        }
    }

    #[test]
    fn keys_fit_inside_title_safe() {
        // The panel around the grid, with its padding and the drift, stays
        // 60 px inside the sides of a 1080p screen.
        let width = COLUMNS as f32 * UNIT + (COLUMNS - 1) as f32 * GAP + 2. * 14. + 2. * 10.;
        assert!((1920. - width) / 2. >= SAFE, "{width}");
        // And the window has room for the rows, the help line and the safe edge.
        let height = ROWS as f32 * KEY_H + (ROWS - 1) as f32 * GAP + 2. * 14. + 10. + 26. + SAFE + 12. + 2. * 3.;
        assert!(height <= HEIGHT, "{height}");
    }

    #[test]
    fn help_names_the_buttons() {
        let says = |direct: bool, button: Button, words: &str| help(direct).iter().any(|(buttons, what)| buttons == &[button] && *what == words);
        let names = |direct: bool, button: Button| help(direct).iter().any(|(buttons, _)| buttons.contains(&button));
        for direct in [false, true] {
            for (button, words) in [(Button::A, "press"), (Button::B, "close"), (Button::LB, "delete"), (Button::RB, "space"), (Button::LT, "shift")] {
                assert!(says(direct, button, words), "{button:?} {words} missing");
            }
            // Alt is only offered where it works; the rest only where they do.
            assert_eq!(names(direct, Button::RT), direct);
            for elsewhere in [Button::X, Button::Y, Button::RightStick, Button::R3] {
                assert_eq!(names(direct, elsewhere), !direct, "{elsewhere:?}");
            }
        }
        assert!(says(false, Button::X, "next field") && says(false, Button::Y, "previous field"));
        assert!(says(false, Button::Start, "enter") && says(true, Button::Start, "results"));
    }
}
