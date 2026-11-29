//! The on-screen keyboard: drawn over whatever app is open, driven by a
//! controller, typing through a virtual keyboard in the kernel (uinput) so
//! every app sees it as a real keyboard.

use std::time::{Duration, Instant};

use evdev::{AttributeSet, EventType, InputEvent, KeyCode, uinput::VirtualDevice};
use gpui::{Context, Window, div, hsla, prelude::*, px, rgb};

use crate::{
    grab::Key,
    sound::{self, Sound},
};

// Catppuccin Mocha, as on the home screen.
const TEXT: u32 = 0xcdd6f4;
const SUBTEXT: u32 = 0xa6adc8;
const OVERLAY: u32 = 0x45475a;
const LAVENDER: u32 = 0xb4befe;

/// Height of the keyboard window, in layout pixels.
pub const HEIGHT: f32 = 440.;
/// Space kept clear between the keys and the edge of the screen they sit
/// at: TVs can crop the outer few percent of the picture (title safe is
/// 5%, 54 at 1080p).
const SAFE: f32 = 60.;

// ---------------------------------------------------------------- typing --

/// A virtual keyboard device. Created once; the compositor picks it up like a
/// keyboard plugged in over USB.
pub struct Typist {
    device: VirtualDevice,
}

impl Typist {
    pub fn new() -> std::io::Result<Self> {
        let mut keys = AttributeSet::<KeyCode>::new();
        for code in 1..=127 {
            keys.insert(KeyCode::new(code));
        }
        let device = VirtualDevice::builder()?.name("molcajete keyboard").with_keys(&keys)?.build()?;
        Ok(Typist { device })
    }

    fn tap(&mut self, key: KeyCode, shift: bool) {
        let event = |code: KeyCode, value| InputEvent::new(EventType::KEY.0, code.code(), value);
        let mut emit = |events: &[InputEvent]| {
            if let Err(error) = self.device.emit(events) {
                eprintln!("molcajete: typing failed: {error}");
            }
        };
        if shift {
            emit(&[event(KeyCode::KEY_LEFTSHIFT, 1)]);
        }
        emit(&[event(key, 1)]);
        emit(&[event(key, 0)]);
        if shift {
            emit(&[event(KeyCode::KEY_LEFTSHIFT, 0)]);
        }
    }

    pub fn text(&mut self, text: &str) {
        for character in text.chars() {
            match key_for(character) {
                Some((key, shift)) => self.tap(key, shift),
                None => eprintln!("molcajete: no key for {character:?}"),
            }
        }
    }

    pub fn key(&mut self, key: KeyCode) {
        self.tap(key, false);
    }

    pub fn shifted(&mut self, key: KeyCode) {
        self.tap(key, true);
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

// ---------------------------------------------------------------- layout --

#[derive(Clone, Copy, PartialEq)]
enum Cell {
    Text(&'static str),
    Shift,
    Symbols,
    Space,
    Tab,
    Erase,
    Enter,
}

/// Each row adds up to 10 units wide.
type Row = &'static [(Cell, f32)];

macro_rules! row {
    ($($text:literal),*) => { &[$((Cell::Text($text), 1.)),*] };
}

const BOTTOM: Row =
    &[(Cell::Shift, 1.5), (Cell::Symbols, 1.5), (Cell::Space, 3.), (Cell::Tab, 1.), (Cell::Erase, 1.5), (Cell::Enter, 1.5)];

const LETTERS: [Row; 5] = [
    row!("1", "2", "3", "4", "5", "6", "7", "8", "9", "0"),
    row!("q", "w", "e", "r", "t", "y", "u", "i", "o", "p"),
    row!("a", "s", "d", "f", "g", "h", "j", "k", "l", "@"),
    row!("z", "x", "c", "v", "b", "n", "m", ",", ".", "-"),
    BOTTOM,
];

const SYMBOLS: [Row; 5] = [
    row!("!", "#", "$", "%", "^", "&", "*", "(", ")", "_"),
    row!("=", "+", "[", "]", "{", "}", "\\", "|", "<", ">"),
    row!(";", ":", "'", "\"", "`", "~", "/", "?", ".", ","),
    &[(Cell::Text(".com"), 2.), (Cell::Text("https://"), 3.), (Cell::Text("www."), 2.), (Cell::Text("/"), 1.5), (Cell::Text("?"), 1.5)],
    BOTTOM,
];

pub struct KeyboardView {
    row: usize,
    column: usize,
    /// Shift for the next letter only; pressed twice, it stays on.
    shift: bool,
    caps: bool,
    symbols: bool,
    typist: std::rc::Rc<std::cell::RefCell<Typist>>,
    opened: Instant,
    /// Sits at the top of the screen instead of the bottom, for text boxes
    /// that the keyboard would cover.
    pub at_top: bool,
    /// B closes the keyboard instead of deleting (on the search page, where
    /// the field is the home screen's own). Only changes the help line; the
    /// home screen handles the key.
    pub b_closes: bool,
    /// Drawn on solid black instead of see-through (on the search page,
    /// whose results are laid out above it).
    pub opaque: bool,
}

impl KeyboardView {
    pub fn new(typist: std::rc::Rc<std::cell::RefCell<Typist>>, cx: &mut Context<Self>) -> Self {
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
        KeyboardView {
            row: 1,
            column: 0,
            shift: false,
            caps: false,
            symbols: false,
            typist,
            opened: Instant::now(),
            at_top: false,
            b_closes: false,
            opaque: false,
        }
    }

    fn rows(&self) -> &'static [Row; 5] {
        if self.symbols { &SYMBOLS } else { &LETTERS }
    }

    /// Centre of a cell, in units from the left edge.
    fn centre(row: Row, column: usize) -> f32 {
        row[..column].iter().map(|(_, width)| width).sum::<f32>() + row[column].1 / 2.
    }

    /// The cell in `row` nearest to `x` units from the left edge.
    fn nearest(row: Row, x: f32) -> usize {
        (0..row.len())
            .min_by(|&a, &b| (Self::centre(row, a) - x).abs().total_cmp(&(Self::centre(row, b) - x).abs()))
            .unwrap_or(0)
    }

    fn upper(&self) -> bool {
        self.shift || self.caps
    }

    /// What a text key types: a single letter follows shift and caps; the
    /// longer keys (".com", "https://") always type as written.
    fn typed(&self, text: &'static str) -> String {
        if self.upper() && text.chars().count() == 1 { text.to_uppercase() } else { text.to_string() }
    }

    pub fn key(&mut self, key: Key, cx: &mut Context<Self>) {
        let rows = self.rows();
        let width = rows[self.row].len();
        // Holding A repeats only the ⌫ key.
        if key == Key::PressHeld && !matches!(rows[self.row][self.column].0, Cell::Erase) {
            return;
        }
        sound::play(match key {
            Key::Left | Key::Right | Key::Up | Key::Down => Sound::Move,
            _ => Sound::Key,
        });
        match key {
            Key::Left => self.column = (self.column + width - 1) % width,
            Key::Right => self.column = (self.column + 1) % width,
            Key::Up | Key::Down => {
                let x = Self::centre(rows[self.row], self.column);
                self.row = if key == Key::Up { (self.row + 4) % 5 } else { (self.row + 1) % 5 };
                self.column = Self::nearest(rows[self.row], x);
            }
            Key::Press | Key::PressHeld => self.press(rows[self.row][self.column].0),
            Key::Erase => self.typist.borrow_mut().key(KeyCode::KEY_BACKSPACE),
            Key::Space => self.typist.borrow_mut().text(" "),
            Key::Shift => self.press(Cell::Shift),
            Key::NextField => self.typist.borrow_mut().key(KeyCode::KEY_TAB),
            Key::PreviousField => self.typist.borrow_mut().shifted(KeyCode::KEY_TAB),
            Key::CursorLeft => self.typist.borrow_mut().key(KeyCode::KEY_LEFT),
            Key::CursorRight => self.typist.borrow_mut().key(KeyCode::KEY_RIGHT),
            Key::Enter => self.typist.borrow_mut().key(KeyCode::KEY_ENTER),
            Key::Close | Key::Flip => {}
        }
        cx.notify();
    }

    fn press(&mut self, cell: Cell) {
        match cell {
            Cell::Text(text) => {
                self.typist.borrow_mut().text(&self.typed(text));
                // Shift is used up by a letter, not by ".com" and the like.
                if text.chars().count() == 1 {
                    self.shift = false;
                }
            }
            Cell::Shift => {
                if self.caps {
                    self.caps = false;
                } else if self.shift {
                    (self.shift, self.caps) = (false, true);
                } else {
                    self.shift = true;
                }
            }
            Cell::Symbols => {
                self.symbols = !self.symbols;
                let rows = self.rows();
                self.column = self.column.min(rows[self.row].len() - 1);
            }
            Cell::Space => self.typist.borrow_mut().text(" "),
            Cell::Tab => self.typist.borrow_mut().key(KeyCode::KEY_TAB),
            Cell::Erase => self.typist.borrow_mut().key(KeyCode::KEY_BACKSPACE),
            Cell::Enter => self.typist.borrow_mut().key(KeyCode::KEY_ENTER),
        }
    }
}

impl Render for KeyboardView {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let k = f32::from(window.viewport_size().width) / 1920.;
        let u = |x: f32| px(x * k);
        // Small slow drift, so the outlines never rest on the same pixels.
        let phase = self.opened.elapsed().as_secs_f32() / 300. * std::f32::consts::TAU;
        let dx = phase.sin() * 10.;
        // Slides in from its edge when it opens.
        let t = (self.opened.elapsed().as_secs_f32() / 0.22).min(1.);
        let arrived = 1. - (1. - t).powi(3);
        if t < 1. {
            window.request_animation_frame();
        }
        let slide = (1. - arrived) * 90. * if self.at_top { -1. } else { 1. };
        let unit = 82.;
        let gap = 8.;

        let label = |cell: Cell| -> String {
            match cell {
                Cell::Text(text) => self.typed(text),
                Cell::Shift if self.caps => "⇪ Caps".into(),
                Cell::Shift => "⇧ Shift".into(),
                Cell::Symbols if self.symbols => "abc".into(),
                Cell::Symbols => "#+=".into(),
                Cell::Space => "Space".into(),
                Cell::Tab => "Tab".into(),
                Cell::Erase => "⌫".into(),
                Cell::Enter => "Enter".into(),
            }
        };

        let rows = self.rows();
        let keys = div().flex().flex_col().gap(u(gap)).children(rows.iter().enumerate().map(|(r, row)| {
            div().flex().gap(u(gap)).children(row.iter().enumerate().map(|(c, (cell, width))| {
                let on = r == self.row && c == self.column;
                let lit = matches!(cell, Cell::Shift) && (self.shift || self.caps);
                div()
                    .w(u(unit * width + gap * (width - 1.)))
                    .h(u(52.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(u(12.))
                    .border_color(rgb(if on { LAVENDER } else if lit { TEXT } else { OVERLAY }))
                    .when(on, |key| key.border_4())
                    .when(!on, |key| key.border_2())
                    .text_size(u(26.))
                    .text_color(rgb(if on || lit { TEXT } else { SUBTEXT }))
                    .child(label(*cell))
            }))
        }));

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
                    .top(u(slide))
                    .opacity(arrived)
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(u(10.))
                    .p(u(14.))
                    .rounded(u(20.))
                    // See-through black, so the app behind stays readable and
                    // the panel rests.
                    .bg(hsla(0., 0., 0., if self.opaque { 1. } else { 0.62 }))
                    .border_2()
                    .border_color(rgb(OVERLAY))
                    .child(keys)
                    .child(
                        div()
                            .text_size(u(18.))
                            .text_color(rgb(SUBTEXT))
                            .child(if self.b_closes {
                                "A type · ⌫ delete · X space · Y shift · Start to the results · right stick moves up/down · B or Home closes"
                            } else {
                                "A type · B delete · X space · Y shift · LB/RB previous/next field · triggers move cursor · Start enter · right stick moves up/down · Home closes"
                            }),
                    ),
            )
    }
}
