//! A pointer for the controller while the web browser is in front, and over
//! anything at all while the controller is a mouse (Select + B): the left
//! stick moves it, A clicks, the right stick scrolls (see input.rs for the
//! buttons).
//!
//! The pointer goes to the compositor through the wlr virtual-pointer
//! protocol, so it only reaches the session this copy runs in (a hidden test
//! copy moves its own hidden pointer, never the TV's). It is placed by
//! absolute position, in 1080p layout units across the whole screen, so the
//! cursor the home screen draws (cursor.rs) is always exactly where the
//! clicks land: the session's own cursor theme is an invisible one.

use std::{
    os::fd::AsFd,
    time::{Duration, Instant},
};

use wayland_client::{
    backend::WaylandError,
    Connection, Dispatch, EventQueue, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_pointer, wl_registry},
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

/// The screen in layout units, as everywhere else in the home screen.
pub const WIDTH: f32 = 1920.;
pub const HEIGHT: f32 = 1080.;

/// How far a stick has to tilt before the pointer moves or the page scrolls.
const DEAD: f32 = 0.15;
/// The pointer's top speed, in layout units a second: across the screen in
/// about 1.3 seconds...
const TOP_SPEED: f32 = 1500.;
/// ...and up to this much faster once the stick has been held all the way
/// over for `BOOST_AFTER`, reached over `BOOST_RAMP`.
const BOOST: f32 = 1.8;
const BOOST_AFTER: Duration = Duration::from_millis(350);
const BOOST_RAMP: Duration = Duration::from_millis(600);
/// How sharply speed grows with tilt: a small tilt is slow enough to land on
/// a link, a full one fast enough to cross the screen.
const CURVE: f32 = 2.4;
/// Scrolling's top speed, in Wayland axis units a second. Chrome scrolls
/// about twelve CSS pixels for each unit (it reads them as wheel clicks of
/// 10), so this is near 1800 pixels a second, two pages, all the way over,
/// and a slow 300 at half way.
const SCROLL_SPEED: f32 = 150.;
/// How often the pointer moves while a stick is held.
pub const TICK: Duration = Duration::from_millis(8);

/// News for the home screen while the pointer is in use.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Browse {
    /// The pointer is now here (layout units), with A held down or not.
    Cursor { x: f32, y: f32, pressed: bool },
    /// B: back a page (Alt+Left), or out of a dialog (Escape) in an app
    /// with no pages.
    Back,
    /// LB and RB: the previous or next tab (Ctrl+Shift+Tab, Ctrl+Tab).
    Tab { next: bool },
    /// Y: show or hide the tabs and the address bar.
    Bars,
}

/// How far past the dead zone a stick is, 0 to 1, and which way it points.
fn tilt(x: f32, y: f32) -> (f32, f32, f32) {
    let length = (x * x + y * y).sqrt();
    if length <= DEAD {
        return (0., 0., 0.);
    }
    let amount = ((length - DEAD) / (1. - DEAD)).min(1.);
    (amount, x / length, y / length)
}

/// The pointer's speed for a stick at (`x`, `y`) (gilrs' axes: up is
/// positive), held all the way over for `full_for`, in layout units a
/// second with down positive.
pub fn velocity(x: f32, y: f32, full_for: Duration) -> (f32, f32) {
    let (amount, dx, dy) = tilt(x, y);
    let ramp = full_for.saturating_sub(BOOST_AFTER).as_secs_f32() / BOOST_RAMP.as_secs_f32();
    let speed = TOP_SPEED * amount.powf(CURVE) * (1. + (BOOST - 1.) * ramp.min(1.));
    (speed * dx, -speed * dy)
}

/// Scrolling speed for a stick at (`x`, `y`), in Wayland axis units a second,
/// right and down positive (Wayland's axes): pushing up scrolls up.
pub fn scroll_velocity(x: f32, y: f32) -> (f32, f32) {
    let (amount, dx, dy) = tilt(x, y);
    let speed = SCROLL_SPEED * amount * amount;
    (speed * dx, -speed * dy)
}

/// Whether a stick at (`x`, `y`) is past the dead zone.
pub fn tilted(x: f32, y: f32) -> bool {
    tilt(x, y).0 > 0.
}

/// A mouse button.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Click {
    Left,
    /// On X in the browser and the other apps made for a mouse, and on B as
    /// the mouse that works everywhere (Select + B).
    Right,
}

/// The pointer: where it is, and the virtual device it moves.
pub struct Pointer {
    device: Option<Device>,
    /// Tried once; a compositor without the protocol is not asked again.
    tried: bool,
    pub x: f32,
    pub y: f32,
    pub pressed: bool,
    /// The right button held down.
    right: bool,
    /// Since when the left stick has been all the way over.
    full_since: Option<Instant>,
    last: Instant,
    scrolling: bool,
}

impl Pointer {
    pub fn new() -> Self {
        Pointer {
            device: None,
            tried: false,
            x: WIDTH / 2.,
            y: HEIGHT / 2.,
            pressed: false,
            right: false,
            full_since: None,
            last: Instant::now(),
            scrolling: false,
        }
    }

    fn device(&mut self) -> Option<&mut Device> {
        if !self.tried {
            self.tried = true;
            match Device::connect() {
                Ok(device) => self.device = Some(device),
                Err(error) => eprintln!("molcajete: no virtual pointer: {error}"),
            }
        }
        self.device.as_mut()
    }

    /// The pointer comes into use: put it where the cursor will be drawn.
    pub fn start(&mut self) {
        self.last = Instant::now();
        self.full_since = None;
        let (x, y) = (self.x, self.y);
        if let Some(device) = self.device() {
            device.move_to(x, y);
        }
    }

    /// The pointer goes out of use: nothing may stay held down.
    pub fn stop(&mut self) {
        self.button(Click::Left, false);
        self.button(Click::Right, false);
        if self.scrolling {
            self.scrolling = false;
            if let Some(device) = self.device() {
                device.scroll_stop();
            }
        }
        self.full_since = None;
    }

    /// A button pressed (`true`) or let go.
    pub fn button(&mut self, click: Click, down: bool) {
        let held = if click == Click::Left { &mut self.pressed } else { &mut self.right };
        if down == std::mem::replace(held, down) {
            return;
        }
        if let Some(device) = self.device() {
            device.button(if click == Click::Left { BTN_LEFT } else { BTN_RIGHT }, down);
        }
    }

    /// Whether either button is held down (the cursor shows it).
    pub fn held(&self) -> bool {
        self.pressed || self.right
    }

    /// Moves the pointer and scrolls for the time since the last tick, with
    /// the left stick at `left` and the right one at `right`. Returns true
    /// when the pointer moved.
    pub fn tick(&mut self, now: Instant, left: (f32, f32), right: (f32, f32)) -> bool {
        // A long gap (nothing held) must not turn into one big jump.
        let elapsed = now.saturating_duration_since(self.last).min(TICK * 4).as_secs_f32();
        self.last = now;
        let (amount, ..) = tilt(left.0, left.1);
        if amount >= 0.95 {
            self.full_since.get_or_insert(now);
        } else {
            self.full_since = None;
        }
        let full_for = self.full_since.map_or(Duration::ZERO, |since| now - since);
        let (vx, vy) = velocity(left.0, left.1, full_for);
        let (x, y) = ((self.x + vx * elapsed).clamp(0., WIDTH - 1.), (self.y + vy * elapsed).clamp(0., HEIGHT - 1.));
        let moved = (x, y) != (self.x, self.y);
        (self.x, self.y) = (x, y);
        let (sx, sy) = scroll_velocity(right.0, right.1);
        let scrolling = sx != 0. || sy != 0.;
        let stopped = self.scrolling && !scrolling;
        self.scrolling = scrolling;
        if (moved || scrolling || stopped)
            && let Some(device) = self.device()
        {
            if moved {
                device.move_to(x, y);
            }
            if scrolling {
                device.scroll(sx * elapsed, sy * elapsed);
            } else if stopped {
                device.scroll_stop();
            }
        }
        moved
    }
}

/// The virtual pointer itself, on a Wayland connection of its own.
struct Device {
    connection: Connection,
    queue: EventQueue<State>,
    pointer: ZwlrVirtualPointerV1,
    started: Instant,
}

struct State;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ZwlrVirtualPointerManagerV1, ()> for State {
    fn event(_: &mut Self, _: &ZwlrVirtualPointerManagerV1, _: <ZwlrVirtualPointerManagerV1 as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ZwlrVirtualPointerV1, ()> for State {
    fn event(_: &mut Self, _: &ZwlrVirtualPointerV1, _: <ZwlrVirtualPointerV1 as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

/// Linux's codes for the left and right mouse buttons.
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

impl Device {
    fn connect() -> Result<Self, String> {
        let connection = Connection::connect_to_env().map_err(|error| error.to_string())?;
        let (globals, queue) = registry_queue_init::<State>(&connection).map_err(|error| error.to_string())?;
        let handle = queue.handle();
        let manager: ZwlrVirtualPointerManagerV1 =
            globals.bind(&handle, 1..=2, ()).map_err(|_| "the compositor has no virtual pointers".to_string())?;
        // No seat named: the compositor's default one.
        let pointer = manager.create_virtual_pointer(None, &handle, ());
        let mut device = Device { connection, queue, pointer, started: Instant::now() };
        device.send();
        Ok(device)
    }

    fn time(&self) -> u32 {
        self.started.elapsed().as_millis() as u32
    }

    fn move_to(&mut self, x: f32, y: f32) {
        let time = self.time();
        self.pointer.motion_absolute(time, x.round() as u32, y.round() as u32, WIDTH as u32, HEIGHT as u32);
        self.pointer.frame();
        self.send();
    }

    fn button(&mut self, code: u32, down: bool) {
        let state = if down { wl_pointer::ButtonState::Pressed } else { wl_pointer::ButtonState::Released };
        let time = self.time();
        self.pointer.button(time, code, state);
        self.pointer.frame();
        self.send();
    }

    fn scroll(&mut self, dx: f32, dy: f32) {
        let time = self.time();
        self.pointer.axis_source(wl_pointer::AxisSource::Continuous);
        if dy != 0. {
            self.pointer.axis(time, wl_pointer::Axis::VerticalScroll, dy as f64);
        }
        if dx != 0. {
            self.pointer.axis(time, wl_pointer::Axis::HorizontalScroll, dx as f64);
        }
        self.pointer.frame();
        self.send();
    }

    fn scroll_stop(&mut self) {
        let time = self.time();
        self.pointer.axis_source(wl_pointer::AxisSource::Continuous);
        self.pointer.axis_stop(time, wl_pointer::Axis::VerticalScroll);
        self.pointer.axis_stop(time, wl_pointer::Axis::HorizontalScroll);
        self.pointer.frame();
        self.send();
    }

    /// Sends what is queued (what does not fit now, while the compositor is
    /// busy, goes with the next), and reads (without waiting) whatever the
    /// compositor said, so its messages never pile up unread.
    fn send(&mut self) {
        if let Err(error) = self.connection.flush()
            && !matches!(&error, WaylandError::Io(error) if error.kind() == std::io::ErrorKind::WouldBlock)
        {
            eprintln!("molcajete: virtual pointer: {error}");
        }
        let mut poll = libc::pollfd {
            fd: std::os::fd::AsRawFd::as_raw_fd(&self.connection.as_fd()),
            events: libc::POLLIN,
            revents: 0,
        };
        // Safe: one pollfd, no wait.
        let readable = unsafe { libc::poll(&mut poll, 1, 0) } > 0;
        if readable && let Some(guard) = self.connection.prepare_read() {
            let _ = guard.read();
        }
        let _ = self.queue.dispatch_pending(&mut State);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resting_stick_does_nothing() {
        assert_eq!(velocity(0., 0., Duration::ZERO), (0., 0.));
        assert_eq!(velocity(0.1, -0.1, Duration::ZERO), (0., 0.));
        assert_eq!(scroll_velocity(0.12, 0.), (0., 0.));
        assert!(!tilted(0.1, 0.1));
        assert!(tilted(0.5, 0.));
    }

    #[test]
    fn a_small_tilt_is_slow_and_a_full_one_fast() {
        let (slow, _) = velocity(0.4, 0., Duration::ZERO);
        let (fast, _) = velocity(1., 0., Duration::ZERO);
        assert!(slow > 0. && slow < 100., "{slow}");
        assert_eq!(fast, TOP_SPEED);
    }

    #[test]
    fn holding_the_stick_over_speeds_up() {
        assert_eq!(velocity(1., 0., BOOST_AFTER).0, TOP_SPEED);
        let later = velocity(1., 0., BOOST_AFTER + BOOST_RAMP / 2).0;
        assert!((later - TOP_SPEED * (1. + (BOOST - 1.) / 2.)).abs() < 1., "{later}");
        assert!((velocity(1., 0., Duration::from_secs(10)).0 - TOP_SPEED * BOOST).abs() < 0.1);
    }

    #[test]
    fn up_on_the_stick_is_up_on_the_screen() {
        // gilrs: up is positive; the screen's y grows downwards.
        let (_, vy) = velocity(0., 1., Duration::ZERO);
        assert!(vy < 0.);
        let (_, scroll) = scroll_velocity(0., 1.);
        assert!(scroll < 0., "pushing up scrolls up");
    }

    #[test]
    fn the_pointer_stays_on_screen() {
        let mut pointer = Pointer { tried: true, ..Pointer::new() };
        let start = Instant::now();
        let mut now = start;
        for _ in 0..1000 {
            now += TICK;
            pointer.tick(now, (-1., 1.), (0., 0.));
        }
        assert_eq!((pointer.x, pointer.y), (0., 0.));
        for _ in 0..1000 {
            now += TICK;
            pointer.tick(now, (1., -1.), (0., 0.));
        }
        assert_eq!((pointer.x, pointer.y), (WIDTH - 1., HEIGHT - 1.));
    }

    #[test]
    fn going_out_of_use_lets_go_of_both_buttons() {
        let mut pointer = Pointer { tried: true, ..Pointer::new() };
        pointer.button(Click::Left, true);
        pointer.button(Click::Right, true);
        assert!(pointer.pressed && pointer.held());
        pointer.button(Click::Left, false);
        assert!(!pointer.pressed && pointer.held(), "B still down");
        pointer.button(Click::Left, true);
        pointer.stop();
        assert!(!pointer.held());
    }

    #[test]
    fn a_long_pause_is_not_one_big_jump() {
        let mut pointer = Pointer { tried: true, ..Pointer::new() };
        let later = pointer.last + Duration::from_secs(5);
        pointer.tick(later, (1., 0.), (0., 0.));
        assert!(pointer.x - WIDTH / 2. <= TOP_SPEED * (TICK * 4).as_secs_f32() + 0.01);
    }
}
