//! The controller a phone makes: an Xbox pad in the kernel (uinput), which
//! this home screen, Steam and every game see as one plugged in.

use evdev::{
    AbsInfo, AbsoluteAxisCode as Axis, AttributeSet, BusType, EventType, InputEvent, InputId, KeyCode, UinputAbsSetup, uinput::VirtualDevice,
};

/// The buttons, by the page's names for them: each one's bit in what it
/// sends is its place here. Select is first, so that Select and Start (and
/// the other two-button shortcuts) go down in the order they are read in.
/// X is BTN_NORTH and Y is BTN_WEST, as the kernel's own driver sends them.
const KEYS: [(&str, KeyCode); 11] = [
    ("select", KeyCode::BTN_SELECT),
    ("start", KeyCode::BTN_START),
    ("home", KeyCode::BTN_MODE),
    ("a", KeyCode::BTN_SOUTH),
    ("b", KeyCode::BTN_EAST),
    ("x", KeyCode::BTN_NORTH),
    ("y", KeyCode::BTN_WEST),
    ("lb", KeyCode::BTN_TL),
    ("rb", KeyCode::BTN_TR),
    ("ls", KeyCode::BTN_THUMBL),
    ("rs", KeyCode::BTN_THUMBR),
];
/// The ones that are axes on this pad, after the buttons: the triggers and
/// the d-pad, with where each one pushes its axis to.
const PUSHES: [(&str, Axis, i32); 6] = [
    ("lt", Axis::ABS_Z, 255),
    ("rt", Axis::ABS_RZ, 255),
    ("up", Axis::ABS_HAT0Y, -1),
    ("down", Axis::ABS_HAT0Y, 1),
    ("left", Axis::ABS_HAT0X, -1),
    ("right", Axis::ABS_HAT0X, 1),
];
const STICKS: [Axis; 4] = [Axis::ABS_X, Axis::ABS_Y, Axis::ABS_RX, Axis::ABS_RY];
/// As far as a stick goes.
const FULL: i32 = 32767;

/// The names and their bits, for the page's script.
pub fn names() -> String {
    let names = KEYS.iter().map(|(name, _)| name).chain(PUSHES.iter().map(|(name, ..)| name));
    let bits: Vec<String> = names.enumerate().map(|(bit, name)| format!("{name}:{}", 1u32 << bit)).collect();
    format!("{{{}}}", bits.join(","))
}

/// Everything held at one moment: down is positive on the sticks, as in the
/// kernel and on a screen.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct State {
    buttons: u32,
    sticks: [i32; 4],
}

impl State {
    /// As the page says it: the buttons in hexadecimal, then the sticks.
    pub fn parse(text: &str) -> Option<State> {
        let mut words = text.split(' ');
        let buttons = u32::from_str_radix(words.next()?, 16).ok()?;
        let mut sticks = [0; 4];
        for stick in &mut sticks {
            *stick = words.next()?.parse::<i32>().ok()?.clamp(-FULL, FULL);
        }
        words.next().is_none().then_some(State { buttons, sticks })
    }

    fn push(&self, axis: Axis) -> i32 {
        PUSHES.iter().enumerate().filter(|(at, push)| push.1 == axis && self.buttons >> (KEYS.len() + at) & 1 == 1).map(|(_, push)| push.2).sum()
    }
}

/// What the pad does to get from one state to the next. Buttons go down in
/// `KEYS`' order, before anything moves, and come up in the other order,
/// after: Select is down for the whole of a shortcut.
fn events(from: &State, to: &State) -> Vec<InputEvent> {
    let changed = from.buttons ^ to.buttons;
    let key = |down: bool| {
        move |(at, (_, key)): (usize, &(&str, KeyCode))| {
            (changed >> at & 1 == 1 && (to.buttons >> at & 1 == 1) == down).then(|| InputEvent::new(EventType::KEY.0, key.0, down as i32))
        }
    };
    let moved = |axis: Axis, from: i32, to: i32| (from != to).then(|| InputEvent::new(EventType::ABSOLUTE.0, axis.0, to));
    let mut out: Vec<InputEvent> = KEYS.iter().enumerate().filter_map(key(true)).collect();
    out.extend([Axis::ABS_Z, Axis::ABS_RZ, Axis::ABS_HAT0X, Axis::ABS_HAT0Y].into_iter().filter_map(|axis| moved(axis, from.push(axis), to.push(axis))));
    out.extend(STICKS.into_iter().enumerate().filter_map(|(at, axis)| moved(axis, from.sticks[at], to.sticks[at])));
    out.extend(KEYS.iter().enumerate().rev().filter_map(key(false)));
    out
}

/// A test copy makes none, since every session on the machine would see it,
/// and says what it would do.
pub struct Pad {
    device: Option<VirtualDevice>,
    now: State,
}

impl Pad {
    pub fn new() -> std::io::Result<Pad> {
        let device = if crate::test_copy() { None } else { Some(Self::plug_in()?) };
        Ok(Pad { device, now: State::default() })
    }

    /// The name and numbers of the wired Xbox 360 pad: what every game knows.
    fn plug_in() -> std::io::Result<VirtualDevice> {
        let keys: AttributeSet<KeyCode> = KEYS.iter().map(|(_, key)| *key).collect();
        let mut pad = VirtualDevice::builder()?.name("Microsoft X-Box 360 pad").input_id(InputId::new(BusType::BUS_USB, 0x045e, 0x028e, 0x110)).with_keys(&keys)?;
        let stick = STICKS.map(|axis| (axis, AbsInfo::new(0, -FULL - 1, FULL, 16, 128, 0)));
        let trigger = [Axis::ABS_Z, Axis::ABS_RZ].map(|axis| (axis, AbsInfo::new(0, 0, 255, 0, 0, 0)));
        let hat = [Axis::ABS_HAT0X, Axis::ABS_HAT0Y].map(|axis| (axis, AbsInfo::new(0, -1, 1, 0, 0, 0)));
        for (axis, info) in stick.into_iter().chain(trigger).chain(hat) {
            pad = pad.with_absolute_axis(&UinputAbsSetup::new(axis, info))?;
        }
        pad.build()
    }

    pub fn hold(&mut self, state: State) {
        let events = events(&self.now, &state);
        self.now = state;
        if events.is_empty() {
            return;
        }
        match self.device.as_mut() {
            Some(device) => {
                if let Err(error) = device.emit(&events) {
                    eprintln!("molcajete: a phone's controller: {error}");
                }
            }
            None => eprintln!("molcajete: a phone's controller: {state:?}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(names_held: &str) -> u32 {
        let all: Vec<&str> = KEYS.iter().map(|(name, _)| *name).chain(PUSHES.iter().map(|(name, ..)| *name)).collect();
        names_held.split(' ').map(|name| 1 << all.iter().position(|one| *one == name).unwrap()).sum()
    }

    fn holding(names: &str) -> State {
        State::parse(&format!("{:x} 0 0 0 0", bits(names))).unwrap()
    }

    fn told(from: &State, to: &State) -> Vec<(u16, u16, i32)> {
        events(from, to).iter().map(|event| (event.event_type().0, event.code(), event.value())).collect()
    }

    #[test]
    fn shortcuts_go_down_select_first_and_come_up_select_last() {
        let (idle, louder) = (State::default(), holding("select up"));
        assert_eq!(told(&idle, &louder), [(1, 314, 1), (3, 17, -1)]);
        assert_eq!(told(&louder, &idle), [(3, 17, 0), (1, 314, 0)]);
        assert_eq!(told(&idle, &holding("select start")), [(1, 314, 1), (1, 315, 1)]);
        assert_eq!(told(&holding("select start"), &idle), [(1, 315, 0), (1, 314, 0)]);
    }

    #[test]
    fn says_only_what_changed() {
        let tilted = State::parse("8 100 -32767 0 0").unwrap();
        assert_eq!(told(&State::default(), &tilted), [(1, 304, 1), (3, 0, 100), (3, 1, -32767)]);
        assert_eq!(told(&tilted, &tilted), []);
        assert_eq!(told(&holding("left"), &holding("right rt")), [(3, 5, 255), (3, 16, 1)]);
        // Both ways at once is neither.
        assert_eq!(told(&holding("left"), &holding("left right")), [(3, 16, 0)]);
    }

    #[test]
    fn the_page_and_the_pad_agree_on_the_buttons() {
        let names = names();
        for (name, bit) in [("select", 1), ("start", 2), ("a", 8), ("rs", 1024), ("lt", 2048), ("right", 65536)] {
            assert!(names.contains(&format!("{name}:{bit}")), "{name}: {names}");
            assert_eq!(bits(name), bit);
        }
    }

    #[test]
    #[ignore = "plugs in a controller that every session on this machine sees"]
    fn the_kernel_makes_the_pad() {
        let mut pad = Pad { device: Some(Pad::plug_in().unwrap()), now: State::default() };
        let node = pad.device.as_mut().unwrap().enumerate_dev_nodes_blocking().unwrap().next().unwrap().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let seen = evdev::Device::open(&node).unwrap();
        assert_eq!((seen.name(), seen.input_id().vendor(), seen.input_id().product()), (Some("Microsoft X-Box 360 pad"), 0x045e, 0x028e));
        assert!(KEYS.iter().all(|(_, key)| seen.supported_keys().unwrap().contains(*key)));
        // A nudge, far less than what counts as pushed: no button, which
        // would wake the TV.
        pad.hold(State::parse("0 1000 0 0 -1000").unwrap());
        // Read as it stands: the home screen on the TV has taken the pad for
        // itself by now, and its events reach nobody else.
        let axes = seen.get_abs_state().unwrap();
        assert_eq!([0, 1, 3, 4, 16, 17].map(|axis| axes[axis].value), [1000, 0, 0, -1000, 0, 0]);
        assert_eq!([0, 2, 16].map(|axis| (axes[axis].minimum, axes[axis].maximum)), [(-32768, 32767), (0, 255), (-1, 1)]);
    }

    #[test]
    fn nonsense_is_no_state() {
        assert_eq!(State::parse("0 99999 0 0 -99999"), Some(State { buttons: 0, sticks: [FULL, 0, 0, -FULL] }));
        for text in ["", "0", "0 0 0 0", "0 0 0 0 0 0", "g 0 0 0 0", "0 a 0 0 0", "fffffffff 0 0 0 0"] {
            assert_eq!(State::parse(text), None, "{text:?}");
        }
        for text in crate::fuzz::texts("1ffff 32767 -32767 12 0") {
            if let Some(state) = State::parse(&text) {
                events(&State::default(), &state);
                events(&state, &State::default());
            }
        }
    }
}
