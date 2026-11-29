//! Game controllers. GPUI only knows keyboards and pointers, so a thread reads
//! pads through gilrs (evdev underneath) and sends the same moves the arrow
//! keys make.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gilrs::{Axis, Button, EventType, GamepadId, Gilrs};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Nav {
    Left,
    Right,
    Up,
    Down,
    Select,
    Back,
    /// Select and Start held together: back to the home screen from
    /// anywhere, Steam included, leaving whatever was open running.
    Home,
    /// The controller's home button. Steam owns it while Steam is in front;
    /// everywhere else it means home.
    HomeButton,
    /// X (the left face button): close the focused tile's app, from the home
    /// screen only.
    Secondary,
    /// Select + Y: open or close the on-screen keyboard.
    Keyboard,
    /// Y (the top face button) alone: the details page of the focused show
    /// or movie.
    Details,
}

/// How far a stick has to tilt before it counts as a direction.
const TILT: f32 = 0.6;
/// A held direction starts repeating after this long...
const REPEAT_DELAY: Duration = Duration::from_millis(380);
/// ...then repeats this often...
const REPEAT: Duration = Duration::from_millis(150);
/// ...and this often once it has been held this long.
const FAST_AFTER: Duration = Duration::from_millis(1500);
const REPEAT_FAST: Duration = Duration::from_millis(70);

/// The wait before the next repeat of something held for `held` so far.
pub fn repeat_gap(held: Duration) -> Duration {
    if held >= FAST_AFTER { REPEAT_FAST } else { REPEAT }
}

/// A direction (or button) being held down, and when it next repeats.
/// Shared with the on-screen keyboard's own controller reading.
#[derive(Clone, Copy, Debug)]
pub struct Held<T> {
    pub what: T,
    since: Instant,
    due: Instant,
}

impl<T: Copy> Held<T> {
    /// Pressed at `now`: the press itself has already been sent.
    pub fn new(what: T, now: Instant) -> Self {
        Held { what, since: now, due: now + REPEAT_DELAY }
    }

    /// Returns what to send again if a repeat is due at `now`.
    pub fn repeat(&mut self, now: Instant) -> Option<T> {
        if now < self.due {
            return None;
        }
        // Counted from when it was due, so a slightly late wake-up does not
        // stretch the rhythm; but never more than one repeat behind.
        let next = self.due + repeat_gap(self.due - self.since);
        self.due = if next > now { next } else { now + repeat_gap(now - self.since) };
        Some(self.what)
    }

    /// How long until the next repeat is due, from `now`.
    pub fn wait(&self, now: Instant) -> Duration {
        self.due.saturating_duration_since(now)
    }
}

/// What one controller is doing. Kept from the events themselves, one per
/// controller: several pads are connected at once, and gilrs' own cached state
/// can be an event behind, which left a released stick looking held.
#[derive(Default)]
struct Pad {
    x: f32,
    y: f32,
    /// Direction the left stick is held in.
    stick: Option<Held<Nav>>,
    /// D-pad direction held down; the latest pressed wins.
    dpad: Option<Held<Nav>>,
    select: bool,
    start: bool,
}

impl Pad {
    fn tilt(&self) -> Option<Nav> {
        if self.x.abs() >= self.y.abs() {
            (self.x.abs() > TILT).then_some(if self.x > 0.0 { Nav::Right } else { Nav::Left })
        } else {
            (self.y.abs() > TILT).then_some(if self.y > 0.0 { Nav::Up } else { Nav::Down })
        }
    }

    fn holds(&mut self) -> impl Iterator<Item = &mut Held<Nav>> {
        self.stick.iter_mut().chain(self.dpad.iter_mut())
    }
}

fn dpad(button: Button) -> Option<Nav> {
    match button {
        Button::DPadLeft => Some(Nav::Left),
        Button::DPadRight => Some(Nav::Right),
        Button::DPadUp => Some(Nav::Up),
        Button::DPadDown => Some(Nav::Down),
        _ => None,
    }
}

/// `keyboard_open` is set while the on-screen keyboard has the controllers
/// grabbed; their events then go to the keyboard instead of here.
pub fn controllers(keyboard_open: Arc<AtomicBool>) -> UnboundedReceiver<Nav> {
    let (send, receive) = unbounded();
    // Test copies (screenshots in a hidden session) must not react to the
    // controllers of the real session.
    if std::env::var_os("MOLCAJETE_NO_CONTROLLERS").is_some() {
        std::mem::forget(send);
        return receive;
    }
    std::thread::Builder::new()
        .name("controllers".into())
        .spawn(move || read_pads(send, keyboard_open))
        .expect("spawn controller thread");
    receive
}

fn read_pads(send: UnboundedSender<Nav>, keyboard_open: Arc<AtomicBool>) {
    let mut gilrs = match Gilrs::new() {
        Ok(gilrs) => gilrs,
        Err(error) => {
            eprintln!("molcajete: controllers unavailable: {error}");
            return;
        }
    };
    let debug = std::env::var_os("MOLCAJETE_DEBUG").is_some();
    let mut pads: HashMap<GamepadId, Pad> = HashMap::new();
    let mut grabbed = false;

    loop {
        // Buttons released while the keyboard had the pads never reached us;
        // start from a clean state once they are back.
        let now_grabbed = keyboard_open.load(Ordering::Relaxed);
        if grabbed && !now_grabbed {
            pads.clear();
        }
        grabbed = now_grabbed;
        if grabbed {
            std::thread::sleep(Duration::from_millis(30));
            continue;
        }
        // Wake for the next repeat that is due, or every 30 ms to notice the
        // keyboard opening.
        let now = Instant::now();
        let wait = pads
            .values()
            .flat_map(|pad| pad.stick.iter().chain(&pad.dpad))
            .map(|held| held.wait(now))
            .fold(Duration::from_millis(30), Duration::min);
        if let Some(event) = gilrs.next_event_blocking(Some(wait)) {
            let now = Instant::now();
            let pad = pads.entry(event.id).or_default();
            let nav = match event.event {
                EventType::ButtonPressed(button, _) if dpad(button).is_some() => {
                    let nav = dpad(button);
                    pad.dpad = nav.map(|nav| Held::new(nav, now));
                    nav
                }
                EventType::ButtonReleased(button, _) if dpad(button).is_some() => {
                    if pad.dpad.is_some_and(|held| Some(held.what) == dpad(button)) {
                        pad.dpad = None;
                    }
                    None
                }
                EventType::ButtonPressed(Button::South, _) => Some(Nav::Select),
                EventType::ButtonPressed(Button::East, _) => Some(Nav::Back),
                EventType::ButtonPressed(Button::North, _) if pad.select => Some(Nav::Keyboard),
                EventType::ButtonPressed(Button::North, _) => Some(Nav::Details),
                EventType::ButtonPressed(Button::West, _) => Some(Nav::Secondary),
                EventType::ButtonPressed(Button::Mode, _) => Some(Nav::HomeButton),
                EventType::ButtonPressed(button @ (Button::Select | Button::Start), _) => {
                    let both_before = pad.select && pad.start;
                    if button == Button::Select { pad.select = true } else { pad.start = true }
                    (pad.select && pad.start && !both_before).then_some(Nav::Home)
                }
                EventType::ButtonReleased(Button::Select, _) => {
                    pad.select = false;
                    None
                }
                EventType::ButtonReleased(Button::Start, _) => {
                    pad.start = false;
                    None
                }
                EventType::AxisChanged(axis @ (Axis::LeftStickX | Axis::LeftStickY), value, _) => {
                    if axis == Axis::LeftStickX { pad.x = value } else { pad.y = value }
                    let tilt = pad.tilt();
                    if tilt == pad.stick.map(|held| held.what) {
                        None
                    } else {
                        pad.stick = tilt.map(|nav| Held::new(nav, now));
                        tilt
                    }
                }
                EventType::Disconnected => {
                    pads.remove(&event.id);
                    None
                }
                _ => None,
            };
            if let Some(nav) = nav {
                if debug {
                    eprintln!("molcajete: pad {} {:?} -> {nav:?}", event.id, event.event);
                }
                if send.unbounded_send(nav).is_err() {
                    return;
                }
            }
        }
        let now = Instant::now();
        for (id, pad) in &mut pads {
            let (x, y) = (pad.x, pad.y);
            for held in pad.holds() {
                if let Some(nav) = held.repeat(now) {
                    if debug {
                        eprintln!("molcajete: pad {id} repeat -> {nav:?} (stick {x:.2}, {y:.2})");
                    }
                    if send.unbounded_send(nav).is_err() {
                        return;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The moments (in ms after the press) a hold repeats, checking every
    /// millisecond for `for_ms`.
    fn repeats(for_ms: u64) -> Vec<u64> {
        let start = Instant::now();
        let mut held = Held::new((), start);
        (0..=for_ms).filter(|&ms| held.repeat(start + Duration::from_millis(ms)).is_some()).collect()
    }

    #[test]
    fn gap_speeds_up_after_a_while() {
        assert_eq!(repeat_gap(Duration::ZERO), REPEAT);
        assert_eq!(repeat_gap(Duration::from_millis(1499)), REPEAT);
        assert_eq!(repeat_gap(Duration::from_millis(1500)), REPEAT_FAST);
        assert_eq!(repeat_gap(Duration::from_secs(10)), REPEAT_FAST);
    }

    #[test]
    fn held_repeats_after_a_delay_then_faster() {
        let times = repeats(2000);
        // 380 ms to the first, then every 150 ms until 1.5 s, then every 70.
        assert_eq!(&times[..8], &[380, 530, 680, 830, 980, 1130, 1280, 1430]);
        assert_eq!(&times[8..], &[1580, 1650, 1720, 1790, 1860, 1930, 2000]);
    }

    #[test]
    fn a_late_check_sends_one_repeat_not_a_burst() {
        let start = Instant::now();
        let mut held = Held::new((), start);
        let late = start + Duration::from_millis(1000);
        assert!(held.repeat(late).is_some());
        assert!(held.repeat(late).is_none());
        assert_eq!(held.wait(late), REPEAT);
    }

    #[test]
    fn nothing_before_the_first_delay() {
        let start = Instant::now();
        let mut held = Held::new((), start);
        assert!(held.repeat(start).is_none());
        assert!(held.repeat(start + Duration::from_millis(379)).is_none());
        assert_eq!(held.wait(start), REPEAT_DELAY);
    }
}
