//! A mouse of a phone's own (uinput), for its page's trackpad: every window
//! takes it as one plugged in, with no need to make the controller a mouse.

use evdev::{AttributeSet, EventType, InputEvent, KeyCode, RelativeAxisCode as Axis, uinput::VirtualDevice};

const BUTTONS: [KeyCode; 2] = [KeyCode::BTN_LEFT, KeyCode::BTN_RIGHT];
/// One notch of a wheel, in the kernel's finer units.
const NOTCH: i32 = 120;
/// The furthest one message moves it: a finger across the whole phone.
const FURTHEST: i32 = 2000;

/// What a phone does with it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Does {
    Move { x: i32, y: i32 },
    /// The buttons down now: 1 the left one, 2 the right one.
    Hold(u8),
    /// Up is positive, in `NOTCH`ths.
    Scroll(i32),
}

impl Does {
    pub fn parse(text: &str) -> Option<Does> {
        let words: Vec<&str> = text.split(' ').collect();
        let number = |word: &str| word.parse::<i32>().ok().map(|number| number.clamp(-FURTHEST, FURTHEST));
        Some(match words[..] {
            ["move", x, y] => Does::Move { x: number(x)?, y: number(y)? },
            ["hold", buttons] => Does::Hold(buttons.parse().ok().filter(|buttons| *buttons < 1 << BUTTONS.len())?),
            ["scroll", far] => Does::Scroll(number(far)?),
            _ => return None,
        })
    }
}

/// What the kernel is told for it, given the buttons down and the part of a
/// notch scrolled so far.
fn events(does: Does, held: &mut u8, scrolled: &mut i32) -> Vec<InputEvent> {
    let moved = |axis: Axis, by: i32| (by != 0).then(|| InputEvent::new(EventType::RELATIVE.0, axis.0, by));
    match does {
        Does::Move { x, y } => [moved(Axis::REL_X, x), moved(Axis::REL_Y, y)].into_iter().flatten().collect(),
        Does::Hold(buttons) => {
            let changed = std::mem::replace(held, buttons) ^ buttons;
            let of = |(at, key): (usize, &KeyCode)| (changed >> at & 1 == 1).then(|| InputEvent::new(EventType::KEY.0, key.0, (buttons >> at & 1) as i32));
            BUTTONS.iter().enumerate().filter_map(of).collect()
        }
        // Programs that know the finer units use those; the rest, whole notches.
        Does::Scroll(far) => {
            *scrolled += far;
            let notches = *scrolled / NOTCH;
            *scrolled -= notches * NOTCH;
            [moved(Axis::REL_WHEEL_HI_RES, far), moved(Axis::REL_WHEEL, notches)].into_iter().flatten().collect()
        }
    }
}

/// A test copy makes none, as with the pad.
pub struct Mouse {
    device: Option<VirtualDevice>,
    held: u8,
    scrolled: i32,
}

impl Mouse {
    pub fn new() -> std::io::Result<Mouse> {
        let device = if crate::test_copy() { None } else { Some(Self::plug_in()?) };
        Ok(Mouse { device, held: 0, scrolled: 0 })
    }

    fn plug_in() -> std::io::Result<VirtualDevice> {
        let buttons: AttributeSet<KeyCode> = BUTTONS.into_iter().collect();
        let axes: AttributeSet<Axis> = [Axis::REL_X, Axis::REL_Y, Axis::REL_WHEEL, Axis::REL_WHEEL_HI_RES].into_iter().collect();
        VirtualDevice::builder()?.name("molcajete phone mouse").with_keys(&buttons)?.with_relative_axes(&axes)?.build()
    }

    pub fn does(&mut self, does: Does) {
        let events = events(does, &mut self.held, &mut self.scrolled);
        if events.is_empty() {
            return;
        }
        match self.device.as_mut() {
            Some(device) => {
                if let Err(error) = device.emit(&events) {
                    eprintln!("molcajete: a phone's mouse: {error}");
                }
            }
            None => eprintln!("molcajete: a phone's mouse: {does:?}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_clicks_and_scrolls() {
        let (mut held, mut scrolled) = (0, 0);
        let mut told = |text: &str| -> Vec<(u16, u16, i32)> {
            events(Does::parse(text).unwrap(), &mut held, &mut scrolled).iter().map(|event| (event.event_type().0, event.code(), event.value())).collect()
        };
        assert_eq!(told("move 3 -4"), [(2, 0, 3), (2, 1, -4)]);
        assert_eq!(told("move 0 0"), []);
        assert_eq!(told("hold 1"), [(1, 272, 1)]);
        assert_eq!(told("hold 1"), []);
        assert_eq!(told("hold 2"), [(1, 272, 0), (1, 273, 1)]);
        assert_eq!(told("hold 0"), [(1, 273, 0)]);
        // A notch comes once enough has added up, either way.
        assert_eq!(told("scroll 100"), [(2, 11, 100)]);
        assert_eq!(told("scroll 50"), [(2, 11, 50), (2, 8, 1)]);
        assert_eq!(told("scroll -270"), [(2, 11, -270), (2, 8, -2)]);
    }

    #[test]
    fn nonsense_does_nothing() {
        for text in ["", "move", "move 1", "move a b", "hold 4", "hold -1", "scroll", "scroll 1 2", "wheel 1"] {
            assert_eq!(Does::parse(text), None, "{text:?}");
        }
        assert_eq!(Does::parse("move 99999 -99999"), Some(Does::Move { x: FURTHEST, y: -FURTHEST }));
        let (mut held, mut scrolled) = (0, 0);
        for text in crate::fuzz::texts("move 12 -30").into_iter().chain(crate::fuzz::texts("scroll 2000")) {
            if let Some(does) = Does::parse(&text) {
                events(does, &mut held, &mut scrolled);
            }
        }
    }

    #[test]
    #[ignore = "plugs in a mouse that every session on this machine sees"]
    fn the_kernel_makes_the_mouse() {
        let mut device = Mouse::plug_in().unwrap();
        let node = device.enumerate_dev_nodes_blocking().unwrap().next().unwrap().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let seen = evdev::Device::open(&node).unwrap();
        assert_eq!(seen.name(), Some("molcajete phone mouse"));
        assert!(BUTTONS.iter().all(|key| seen.supported_keys().unwrap().contains(*key)));
        assert_eq!(seen.supported_relative_axes().unwrap().iter().count(), 4);
    }
}
