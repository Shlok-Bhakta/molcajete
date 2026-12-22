//! Small line icons and controller button glyphs, bundled into the program.
//!
//! - `Icon`: line drawings from Lucide (ISC licence, `assets/icons`), for the
//!   Settings sections and rows and the Settings tile.
//! - `Button`: the Xbox controller's buttons from Kenney's Input Prompts
//!   (CC0, `assets/glyphs`), for every hint that names a button.
//!
//! GPUI draws an SVG as a mask in one colour, so each is tinted where it is
//! used. Both sets are outlines, which keeps them thin lines on an OLED.

use gpui::{Div, Hsla, Pixels, SharedString, Stateful, Svg, div, prelude::*, rgb, svg};

use crate::{
    input::Nav,
    spot::{self, Spot},
};

/// A line icon from Lucide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Activity,
    Battery,
    BatteryCharging,
    BatteryFull,
    BatteryLow,
    BatteryMedium,
    Bluetooth,
    Cable,
    Chip,
    Clock,
    Cross,
    Download,
    EyeOff,
    Gamepad,
    Gauge,
    Gear,
    Globe,
    Grid,
    HardDrive,
    Headphones,
    HeadphonesOff,
    House,
    Image,
    Info,
    Keyboard,
    Laptop,
    Lock,
    Memory,
    MicOff,
    Monitor,
    Moon,
    Mouse,
    Music,
    Phone,
    Play,
    Plug,
    Power,
    Refresh,
    Restart,
    Scale,
    Search,
    Speaker,
    Tablet,
    Tag,
    Terminal,
    Trash,
    Tv,
    Volume,
    VolumeOff,
    Wifi,
    WifiHigh,
    WifiLow,
    WifiZero,
}

impl Icon {
    pub fn svg(self) -> &'static [u8] {
        macro_rules! file {
            ($name:literal) => {
                include_bytes!(concat!("../assets/icons/", $name, ".svg")).as_slice()
            };
        }
        match self {
            Icon::Activity => file!("activity"),
            Icon::Battery => file!("battery"),
            Icon::BatteryCharging => file!("battery-charging"),
            Icon::BatteryFull => file!("battery-full"),
            Icon::BatteryLow => file!("battery-low"),
            Icon::BatteryMedium => file!("battery-medium"),
            Icon::Bluetooth => file!("bluetooth"),
            Icon::Cable => file!("ethernet-port"),
            Icon::Chip => file!("cpu"),
            Icon::Clock => file!("clock"),
            Icon::Cross => file!("x"),
            Icon::Download => file!("download"),
            Icon::EyeOff => file!("eye-off"),
            Icon::Gamepad => file!("gamepad-2"),
            Icon::Gauge => file!("gauge"),
            Icon::Gear => file!("settings"),
            Icon::Globe => file!("globe"),
            Icon::Grid => file!("layout-grid"),
            Icon::HardDrive => file!("hard-drive"),
            Icon::Headphones => file!("headphones"),
            Icon::HeadphonesOff => file!("headphone-off"),
            Icon::House => file!("house"),
            Icon::Image => file!("image"),
            Icon::Info => file!("info"),
            Icon::Keyboard => file!("keyboard"),
            Icon::Laptop => file!("laptop"),
            Icon::Lock => file!("lock"),
            Icon::Memory => file!("memory-stick"),
            Icon::MicOff => file!("mic-off"),
            Icon::Monitor => file!("monitor"),
            Icon::Moon => file!("moon"),
            Icon::Mouse => file!("mouse"),
            Icon::Music => file!("music"),
            Icon::Phone => file!("smartphone"),
            Icon::Play => file!("circle-play"),
            Icon::Plug => file!("plug"),
            Icon::Power => file!("power"),
            Icon::Refresh => file!("refresh-cw"),
            Icon::Restart => file!("rotate-ccw"),
            Icon::Scale => file!("scaling"),
            Icon::Search => file!("search"),
            Icon::Speaker => file!("speaker"),
            Icon::Tablet => file!("tablet"),
            Icon::Tag => file!("tag"),
            Icon::Terminal => file!("terminal"),
            Icon::Trash => file!("trash-2"),
            Icon::Tv => file!("tv"),
            Icon::Volume => file!("volume-2"),
            Icon::VolumeOff => file!("volume-x"),
            Icon::Wifi => file!("wifi"),
            Icon::WifiHigh => file!("wifi-high"),
            Icon::WifiLow => file!("wifi-low"),
            Icon::WifiZero => file!("wifi-zero"),
        }
    }

    /// The Wi-Fi fan with as many arcs as `bars` (0 to 4) of signal.
    pub fn wifi(bars: u8) -> Icon {
        match bars {
            0 | 1 => Icon::WifiZero,
            2 => Icon::WifiLow,
            3 => Icon::WifiHigh,
            _ => Icon::Wifi,
        }
    }

    /// A battery about as full as `percent`, or charging.
    pub fn battery(percent: u32, charging: bool) -> Icon {
        match percent {
            _ if charging => Icon::BatteryCharging,
            0..=15 => Icon::Battery,
            16..=40 => Icon::BatteryLow,
            41..=75 => Icon::BatteryMedium,
            _ => Icon::BatteryFull,
        }
    }
}

/// A line icon `size` square, in `color`.
pub fn icon(icon: Icon, size: Pixels, color: impl Into<Hsla>) -> Svg {
    svg().data(icon.svg()).flex_none().size(size).text_color(color.into())
}

/// A button on the controller, as Kenney's Xbox glyphs draw it. The pads
/// people use with this are Xbox-style (and Steam maps others to it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    A,
    B,
    X,
    Y,
    LB,
    RB,
    LT,
    RT,
    /// The menu button, which games call Start.
    Start,
    /// The view button, which games call Select or Back.
    Select,
    /// The Xbox button.
    Home,
    /// The d-pad's left and right, or up and down.
    LeftRight,
    UpDown,
    RightStick,
    /// The right stick pressed in.
    R3,
}

impl Button {
    pub fn svg(self) -> &'static [u8] {
        macro_rules! file {
            ($name:literal) => {
                include_bytes!(concat!("../assets/glyphs/", $name, ".svg")).as_slice()
            };
        }
        match self {
            Button::A => file!("button_a_outline"),
            Button::B => file!("button_b_outline"),
            Button::X => file!("button_x_outline"),
            Button::Y => file!("button_y_outline"),
            Button::LB => file!("lb_outline"),
            Button::RB => file!("rb_outline"),
            Button::LT => file!("lt_outline"),
            Button::RT => file!("rt_outline"),
            Button::Start => file!("button_menu_outline"),
            Button::Select => file!("button_view_outline"),
            Button::Home => file!("guide_outline"),
            Button::LeftRight => file!("dpad_horizontal_outline"),
            Button::UpDown => file!("dpad_vertical_outline"),
            Button::RightStick => file!("stick_r"),
            Button::R3 => file!("rs_outline"),
        }
    }

    /// The face buttons keep their own colours (Catppuccin's take on the
    /// Xbox green, red, blue and yellow); the rest take the words' colour.
    pub fn tint(self) -> Option<u32> {
        match self {
            Button::A => Some(0xa6e3a1),
            Button::B => Some(0xf38ba8),
            Button::X => Some(0x89b4fa),
            Button::Y => Some(0xf9e2af),
            _ => None,
        }
    }
}

/// A button's glyph for words `text_size` tall: a little taller than the
/// letters, since the drawing has a margin. `color` is used unless the
/// button has its own.
pub fn glyph(button: Button, text_size: Pixels, color: impl Into<Hsla>) -> Svg {
    let color = button.tint().map_or_else(|| color.into(), |tint| rgb(tint).into());
    svg().data(button.svg()).flex_none().size(text_size * 1.5).text_color(color)
}

/// A piece of a line of help.
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Glyph(Button),
    Text(SharedString),
}

impl From<Button> for Part {
    fn from(button: Button) -> Part {
        Part::Glyph(button)
    }
}

impl From<&'static str> for Part {
    fn from(text: &'static str) -> Part {
        Part::Text(text.into())
    }
}

impl From<String> for Part {
    fn from(text: String) -> Part {
        Part::Text(text.into())
    }
}

/// A line of glyphs and words, such as "(A) on the box brings up the
/// keyboard", wrapping between pieces when it is too long.
pub fn line(parts: impl IntoIterator<Item = Part>, text_size: Pixels, color: impl Into<Hsla>) -> Div {
    let color = color.into();
    let parts: Vec<Part> = parts.into_iter().collect();
    // Words alone wrap as one paragraph, between any two words.
    if parts.iter().all(|part| matches!(part, Part::Text(_))) {
        let text: Vec<String> = parts.iter().filter_map(|part| if let Part::Text(text) = part { Some(text.to_string()) } else { None }).collect();
        return div().text_size(text_size).text_color(color).child(text.join(" "));
    }
    // A glyph stays on the same line as the words after it.
    let mut pieces: Vec<Div> = Vec::new();
    let mut parts = parts.into_iter().peekable();
    while let Some(part) = parts.next() {
        let piece = div().flex().items_center().gap(text_size * 0.3);
        pieces.push(match part {
            Part::Glyph(button) => {
                let words = match parts.peek() {
                    Some(Part::Text(_)) => parts.next().and_then(|part| if let Part::Text(text) = part { Some(text) } else { None }),
                    _ => None,
                };
                piece.child(glyph(button, text_size, color)).children(words).children(cover(button, text_size))
            }
            Part::Text(text) => piece.child(text),
        });
    }
    div().flex().flex_wrap().items_center().gap_x(text_size * 0.3).text_size(text_size).text_color(color).children(pieces)
}

/// For the mouse: a button's words do what it does (home/mouse.rs).
fn cover(button: Button, text_size: Pixels) -> Option<Stateful<Div>> {
    let nav = match button {
        Button::A => Nav::Select,
        Button::B => Nav::Back,
        Button::X => Nav::Secondary,
        Button::Y => Nav::Details,
        _ => return None,
    };
    Some(spot::past(Spot::Press(nav), text_size * 0.4, text_size * 0.3))
}

/// A hint bar: each button (or buttons, shown together) and what it does,
/// "(A) choose   (B) back", with room between them.
pub fn hints<'a>(items: impl IntoIterator<Item = (&'a [Button], &'a str)>, text_size: Pixels, color: impl Into<Hsla>) -> Div {
    let color = color.into();
    div().flex().flex_wrap().items_center().gap_x(text_size * 1.1).gap_y(text_size * 0.2).text_size(text_size).text_color(color).children(
        items.into_iter().map(|(buttons, words)| {
            div()
                .flex()
                .items_center()
                .gap(text_size * 0.3)
                .children(buttons.iter().map(|button| glyph(*button, text_size, color)))
                .child(div().whitespace_nowrap().child(words.to_string()))
                .children((buttons.len() == 1).then(|| cover(buttons[0], text_size)).flatten())
        }),
    )
}

/// Buttons pressed together: "(Select) + (Start)". LB and RB are the two ways
/// of one thing instead: "(LB) / (RB)".
pub fn combo(buttons: &[Button], text_size: Pixels, color: impl Into<Hsla>) -> Div {
    let color = color.into();
    let mut row = div().flex().items_center().gap(text_size * 0.3).text_size(text_size).text_color(color);
    for (index, button) in buttons.iter().enumerate() {
        if index > 0 {
            row = row.child(if *button == Button::RB { "/" } else { "+" });
        }
        row = row.child(glyph(*button, text_size, color));
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_and_battery_pick_their_drawings() {
        assert_eq!(Icon::wifi(4), Icon::Wifi);
        assert_eq!(Icon::wifi(1), Icon::WifiZero);
        assert_eq!(Icon::battery(90, false), Icon::BatteryFull);
        assert_eq!(Icon::battery(10, false), Icon::Battery);
        assert_eq!(Icon::battery(10, true), Icon::BatteryCharging);
    }
}
