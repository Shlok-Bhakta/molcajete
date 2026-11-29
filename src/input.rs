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
/// A held stick starts repeating after this long...
const REPEAT_DELAY: Duration = Duration::from_millis(380);
/// ...and then repeats this often.
const REPEAT: Duration = Duration::from_millis(150);

/// What one controller is doing. Kept from the events themselves, one per
/// controller: several pads are connected at once, and gilrs' own cached state
/// can be an event behind, which left a released stick looking held.
#[derive(Default)]
struct Pad {
    x: f32,
    y: f32,
    /// Direction the left stick is held in, and when it next repeats.
    held: Option<(Nav, Instant)>,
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
        while let Some(event) = gilrs.next_event_blocking(Some(Duration::from_millis(30))) {
            let pad = pads.entry(event.id).or_default();
            let nav = match event.event {
                EventType::ButtonPressed(Button::DPadLeft, _) => Some(Nav::Left),
                EventType::ButtonPressed(Button::DPadRight, _) => Some(Nav::Right),
                EventType::ButtonPressed(Button::DPadUp, _) => Some(Nav::Up),
                EventType::ButtonPressed(Button::DPadDown, _) => Some(Nav::Down),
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
                    if tilt == pad.held.map(|(nav, _)| nav) {
                        None
                    } else {
                        pad.held = tilt.map(|nav| (nav, Instant::now() + REPEAT_DELAY));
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
            if let Some((nav, due)) = pad.held
                && now >= due
            {
                pad.held = Some((nav, now + REPEAT));
                if debug {
                    eprintln!("molcajete: pad {id} repeat -> {nav:?} (stick {:.2}, {:.2})", pad.x, pad.y);
                }
                if send.unbounded_send(nav).is_err() {
                    return;
                }
            }
        }
    }
}
