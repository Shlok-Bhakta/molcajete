//! Exclusive controller reading for the on-screen keyboard.
//!
//! While the keyboard is open, every controller is grabbed (EVIOCGRAB), so its
//! buttons go only to the keyboard and not also to the app behind it. When the
//! keyboard closes, the grab is released and the pads behave as before.

use std::{
    os::fd::AsRawFd,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use evdev::{AbsoluteAxisCode, Device, EventSummary, KeyCode};
use futures::channel::mpsc::UnboundedSender;

use crate::input::Held;

/// What the keyboard needs from a controller.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    Left,
    Right,
    Up,
    Down,
    /// A: press the key under the cursor.
    Press,
    /// A still held down: repeats only on keys worth holding (⌫).
    PressHeld,
    /// B: delete the character before the text cursor.
    Erase,
    /// X: a space.
    Space,
    /// Y: shift for the next letter.
    Shift,
    /// The bumpers: previous and next field (Shift+Tab and Tab).
    PreviousField,
    NextField,
    /// The triggers: move the text cursor.
    CursorLeft,
    CursorRight,
    /// Start: Enter.
    Enter,
    /// Select + Y, or the home button: close the keyboard.
    Close,
    /// Right stick click: move the keyboard to the other end of the screen.
    Flip,
}

/// How far a stick has to tilt before it counts, as a share of its range.
const TILT: f32 = 0.6;

/// Starts grabbing every controller and sending keyboard moves until `open`
/// goes false.
pub fn grab(open: Arc<AtomicBool>, send: UnboundedSender<Key>) {
    for (path, device) in evdev::enumerate() {
        let is_pad = device.supported_keys().is_some_and(|keys| keys.contains(KeyCode::BTN_SOUTH));
        if !is_pad {
            continue;
        }
        let (open, send) = (open.clone(), send.clone());
        let _ = std::thread::Builder::new().name("keyboard-pad".into()).spawn(move || {
            if let Err(error) = read(device, &open, &send) {
                eprintln!("molcajete: keyboard could not use {}: {error}", path.display());
            }
        });
    }
}

/// The buttons that repeat while held, and what they send first. A sends
/// `PressHeld` when it repeats.
fn repeating(code: KeyCode) -> Option<Key> {
    match code {
        KeyCode::BTN_DPAD_LEFT => Some(Key::Left),
        KeyCode::BTN_DPAD_RIGHT => Some(Key::Right),
        KeyCode::BTN_DPAD_UP => Some(Key::Up),
        KeyCode::BTN_DPAD_DOWN => Some(Key::Down),
        KeyCode::BTN_SOUTH => Some(Key::Press),
        KeyCode::BTN_EAST => Some(Key::Erase),
        _ => None,
    }
}

fn read(mut device: Device, open: &AtomicBool, send: &UnboundedSender<Key>) -> std::io::Result<()> {
    // The home screen holds the pads while it is in front (input.rs) and
    // lets go within a moment of the keyboard opening.
    let mut tries = 0;
    while let Err(error) = device.grab() {
        tries += 1;
        if tries >= 50 || !open.load(Ordering::Relaxed) {
            return Err(error);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // Stick ranges, to turn raw values into -1..1.
    let ranges = device.get_abs_state().ok();
    let scale = |axis: AbsoluteAxisCode, value: i32| -> f32 {
        let Some(info) = ranges.as_ref().map(|state| state[axis.0 as usize]) else { return 0. };
        let (min, max) = (info.minimum as f32, info.maximum as f32);
        if max <= min { 0. } else { (value as f32 - min) / (max - min) * 2. - 1. }
    };
    let (mut x, mut y) = (0f32, 0f32);
    // The stick and the buttons that repeat while held (d-pad, A, B) are kept
    // apart, so a stick resting at the centre does not end a d-pad hold.
    let mut stick: Option<Held<Key>> = None;
    let mut button: Option<Held<Key>> = None;
    let mut select = false;
    let mut triggers = [false; 2];
    let fd = device.as_raw_fd();

    while open.load(Ordering::Relaxed) {
        // Wait up to 50 ms for input, so closing the keyboard is noticed
        // quickly, or less when a repeat is due sooner.
        let now = Instant::now();
        let wait = stick.iter().chain(&button).map(|held| held.wait(now).as_micros().div_ceil(1000) as i32).fold(50, i32::min);
        let mut poll = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        let ready = unsafe { libc::poll(&mut poll, 1, wait) };
        if ready > 0 {
            for event in device.fetch_events()? {
                let now = Instant::now();
                let key = match event.destructure() {
                    EventSummary::Key(_, code, 1) if repeating(code).is_some() => {
                        let key = repeating(code);
                        button = key.map(|key| Held::new(key, now));
                        key
                    }
                    EventSummary::Key(_, code, 1) => match code {
                        // Linux's names for these two are swapped relative to
                        // the labels on Xbox-style pads: the X button sends
                        // BTN_NORTH (0x133) and the Y button BTN_WEST (0x134).
                        KeyCode::BTN_NORTH => Some(Key::Space),
                        KeyCode::BTN_WEST if select => Some(Key::Close),
                        KeyCode::BTN_WEST => Some(Key::Shift),
                        KeyCode::BTN_TL => Some(Key::PreviousField),
                        KeyCode::BTN_TR => Some(Key::NextField),
                        KeyCode::BTN_TL2 => Some(Key::CursorLeft),
                        KeyCode::BTN_TR2 => Some(Key::CursorRight),
                        KeyCode::BTN_START => Some(Key::Enter),
                        KeyCode::BTN_MODE => Some(Key::Close),
                        KeyCode::BTN_THUMBR => Some(Key::Flip),
                        KeyCode::BTN_SELECT => {
                            select = true;
                            None
                        }
                        _ => None,
                    },
                    EventSummary::Key(_, KeyCode::BTN_SELECT, 0) => {
                        select = false;
                        None
                    }
                    EventSummary::Key(_, code, 0) => {
                        if button.is_some_and(|held| Some(held.what) == repeating(code)) {
                            button = None;
                        }
                        None
                    }
                    // Some pads report the d-pad as a hat instead of buttons.
                    EventSummary::AbsoluteAxis(_, hat @ (AbsoluteAxisCode::ABS_HAT0X | AbsoluteAxisCode::ABS_HAT0Y), value) => {
                        let (back, forward) =
                            if hat == AbsoluteAxisCode::ABS_HAT0X { (Key::Left, Key::Right) } else { (Key::Up, Key::Down) };
                        let key = match value {
                            -1 => Some(back),
                            1 => Some(forward),
                            _ => None,
                        };
                        match key {
                            Some(key) => button = Some(Held::new(key, now)),
                            // Centred: ends a hold on this axis only.
                            None if button.is_some_and(|held| held.what == back || held.what == forward) => button = None,
                            None => {}
                        }
                        key
                    }
                    // Analog triggers: a press past halfway counts once.
                    EventSummary::AbsoluteAxis(_, axis @ (AbsoluteAxisCode::ABS_Z | AbsoluteAxisCode::ABS_RZ), value) => {
                        let pressed = (scale(axis, value) + 1.) / 2. > 0.5;
                        let slot = usize::from(axis == AbsoluteAxisCode::ABS_RZ);
                        let fire = pressed && !triggers[slot];
                        triggers[slot] = pressed;
                        fire.then_some(if slot == 0 { Key::CursorLeft } else { Key::CursorRight })
                    }
                    EventSummary::AbsoluteAxis(_, axis @ (AbsoluteAxisCode::ABS_X | AbsoluteAxisCode::ABS_Y), value) => {
                        if axis == AbsoluteAxisCode::ABS_X { x = scale(axis, value) } else { y = scale(axis, value) }
                        let tilt = if x.abs() >= y.abs() {
                            (x.abs() > TILT).then_some(if x > 0. { Key::Right } else { Key::Left })
                        } else {
                            // evdev's Y grows downwards.
                            (y.abs() > TILT).then_some(if y > 0. { Key::Down } else { Key::Up })
                        };
                        if tilt == stick.map(|held| held.what) {
                            None
                        } else {
                            stick = tilt.map(|key| Held::new(key, now));
                            tilt
                        }
                    }
                    _ => None,
                };
                if let Some(key) = key
                    && send.unbounded_send(key).is_err()
                {
                    return Ok(());
                }
            }
        }
        let now = Instant::now();
        for held in stick.iter_mut().chain(&mut button) {
            if let Some(key) = held.repeat(now)
                && send.unbounded_send(if key == Key::Press { Key::PressHeld } else { key }).is_err()
            {
                return Ok(());
            }
        }
    }
    device.ungrab()
}
