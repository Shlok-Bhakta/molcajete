//! Game controllers. GPUI only knows keyboards and pointers, so a thread reads
//! pads through gilrs (evdev underneath) and sends the same moves the arrow
//! keys make.

use std::time::{Duration, Instant};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gilrs::{Axis, Button, EventType, Gilrs};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Nav {
    Left,
    Right,
    Up,
    Down,
    Select,
    Back,
    /// Select and Start held together: leave whatever is in front.
    Home,
}

/// How far a stick has to tilt before it counts as a direction.
const TILT: f32 = 0.6;
/// A held stick repeats its direction this often.
const REPEAT: Duration = Duration::from_millis(220);

pub fn controllers() -> UnboundedReceiver<Nav> {
    let (send, receive) = unbounded();
    std::thread::Builder::new()
        .name("controllers".into())
        .spawn(move || read_pads(send))
        .expect("spawn controller thread");
    receive
}

fn read_pads(send: UnboundedSender<Nav>) {
    let mut pads = match Gilrs::new() {
        Ok(pads) => pads,
        Err(error) => {
            eprintln!("molcajete: controllers unavailable: {error}");
            return;
        }
    };
    // Direction the left stick is held in, and when it last fired.
    let mut held: Option<(Nav, Instant)> = None;
    // Whether the Select and Start chord has already fired for this press.
    let mut chord_fired = false;

    loop {
        while let Some(event) = pads.next_event_blocking(Some(Duration::from_millis(40))) {
            if matches!(event.event, EventType::ButtonPressed(Button::Select | Button::Start, _)) {
                let pad = pads.gamepad(event.id);
                if pad.is_pressed(Button::Select) && pad.is_pressed(Button::Start) && !chord_fired {
                    chord_fired = true;
                    if send.unbounded_send(Nav::Home).is_err() {
                        return;
                    }
                }
                continue;
            }
            if matches!(event.event, EventType::ButtonReleased(Button::Select | Button::Start, _)) {
                chord_fired = false;
            }
            let nav = match event.event {
                EventType::ButtonPressed(Button::DPadLeft, _) => Some(Nav::Left),
                EventType::ButtonPressed(Button::DPadRight, _) => Some(Nav::Right),
                EventType::ButtonPressed(Button::DPadUp, _) => Some(Nav::Up),
                EventType::ButtonPressed(Button::DPadDown, _) => Some(Nav::Down),
                EventType::ButtonPressed(Button::South, _) => Some(Nav::Select),
                EventType::ButtonPressed(Button::East, _) => Some(Nav::Back),
                EventType::AxisChanged(Axis::LeftStickX | Axis::LeftStickY, _, _) => {
                    let pad = pads.gamepad(event.id);
                    let (x, y) = (pad.value(Axis::LeftStickX), pad.value(Axis::LeftStickY));
                    let tilt = if x.abs() >= y.abs() {
                        (x.abs() > TILT).then_some(if x > 0.0 { Nav::Right } else { Nav::Left })
                    } else {
                        (y.abs() > TILT).then_some(if y > 0.0 { Nav::Up } else { Nav::Down })
                    };
                    let changed = tilt != held.map(|(nav, _)| nav);
                    held = tilt.map(|nav| (nav, Instant::now()));
                    if changed { tilt } else { None }
                }
                _ => None,
            };
            if let Some(nav) = nav
                && send.unbounded_send(nav).is_err()
            {
                return;
            }
        }
        if let Some((nav, since)) = held
            && since.elapsed() >= REPEAT
        {
            held = Some((nav, Instant::now()));
            if send.unbounded_send(nav).is_err() {
                return;
            }
        }
    }
}
