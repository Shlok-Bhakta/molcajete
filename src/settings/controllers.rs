//! The controllers plugged in or paired, from `/proc/bus/input/devices`:
//! the kernel's list of input devices, readable without opening any of
//! them (the home screen and the keyboard already hold them open).
//!
//! A controller is a device with a joystick handler (`js0`). A pad often
//! also makes a keyboard and a mouse device for its extra buttons; those
//! have no joystick handler and are left out.

/// One controller.
#[derive(Clone, Debug, PartialEq)]
pub struct Pad {
    pub name: String,
    /// "USB", "Wireless receiver", "Bluetooth", "Virtual".
    pub link: &'static str,
}

pub fn parse(text: &str) -> Vec<Pad> {
    let mut pads = Vec::new();
    for block in text.split("\n\n") {
        let mut bus = "";
        let mut name = String::new();
        let mut joystick = false;
        // Made by a program (uinput, right under /devices/virtual/input):
        // Steam's mirror of a real pad while Steam Input is on, or a test
        // pad. Not a controller of its own. A Bluetooth LE pad comes through
        // uhid, under /devices/virtual/misc/uhid, and is a real one.
        let mut made = false;
        for line in block.lines() {
            if let Some(rest) = line.strip_prefix("I: ") {
                bus = rest.split_whitespace().find_map(|field| field.strip_prefix("Bus=")).unwrap_or("");
            } else if let Some(rest) = line.strip_prefix("N: Name=") {
                name = rest.trim().trim_matches('"').to_string();
            } else if let Some(rest) = line.strip_prefix("H: Handlers=") {
                joystick = rest.split_whitespace().any(|handler| handler.starts_with("js"));
            } else if let Some(rest) = line.strip_prefix("S: Sysfs=") {
                made = rest.trim().starts_with("/devices/virtual/input/");
            }
        }
        // Only a USB one, as the mirrors say they are: an old parallel-port
        // pad (bus 15) has no parent device and sits there too.
        if !joystick || (made && bus == "0003") || name.is_empty() {
            continue;
        }
        let link = match bus {
            "0005" => "Bluetooth",
            "0006" => "Virtual",
            "0003" if name.to_lowercase().contains("wireless") => "Wireless receiver",
            "0003" => "USB",
            _ => "Plugged in",
        };
        // The phone pads and the on-screen keyboard make virtual devices.
        if link == "Virtual" {
            continue;
        }
        pads.push(Pad { name: tidy(&name), link });
    }
    pads
}

/// "8BitDo 8BitDo Ultimate 2C Wireless Controller" reads as
/// "8BitDo Ultimate 2C Wireless Controller", and Sony's company name is
/// just "Sony": "Sony Interactive Entertainment DualSense Wireless
/// Controller" was too long for its card.
pub fn tidy(name: &str) -> String {
    let name = ["Sony Interactive Entertainment", "Sony Computer Entertainment"]
        .iter()
        .find_map(|company| name.trim().strip_prefix(company).map(|rest| format!("Sony{rest}")))
        .unwrap_or_else(|| name.to_string());
    let words: Vec<&str> = name.split_whitespace().collect();
    let mut out: Vec<&str> = Vec::new();
    for word in words {
        if out.last().is_some_and(|last| last.eq_ignore_ascii_case(word)) {
            continue;
        }
        out.push(word);
    }
    out.join(" ")
}

pub fn read() -> Vec<Pad> {
    std::fs::read_to_string("/proc/bus/input/devices").map(|text| parse(&text)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICES: &str = "I: Bus=0003 Vendor=2dc8 Product=310a Version=0111\n\
N: Name=\"8BitDo 8BitDo Ultimate 2C Wireless Controller Keyboard\"\n\
P: Phys=usb-0000:00:14.0-1.3/input1\n\
H: Handlers=sysrq kbd leds event23 \n\
B: EV=12001f\n\
\n\
I: Bus=0003 Vendor=2dc8 Product=310a Version=0114\n\
N: Name=\"8BitDo Ultimate 2C Wireless Controller\"\n\
P: Phys=usb-0000:00:14.0-1.3/input0\n\
H: Handlers=event27 js0 \n\
B: ABS=3003f\n\
\n\
I: Bus=0005 Vendor=045e Product=0b13 Version=0511\n\
N: Name=\"Xbox Wireless Controller\"\n\
S: Sysfs=/devices/virtual/misc/uhid/0005:045E:0B13.0009/input/input41\n\
H: Handlers=event30 js1 \n\
\n\
I: Bus=0003 Vendor=045e Product=028e Version=0114\n\
N: Name=\"Microsoft X-Box 360 pad\"\n\
H: Handlers=event31 js2 \n\
\n\
I: Bus=0006 Vendor=0000 Product=0000 Version=0000\n\
N: Name=\"molcajete phone pad\"\n\
H: Handlers=event40 js3 \n\
\n\
I: Bus=0003 Vendor=045e Product=028e Version=0001\n\
N: Name=\"Microsoft X-Box 360 pad 0\"\n\
S: Sysfs=/devices/virtual/input/input125\n\
H: Handlers=event25 js4 \n\
\n\
I: Bus=0015 Vendor=0001 Product=0001 Version=0100\n\
N: Name=\"NES pad\"\n\
S: Sysfs=/devices/virtual/input/input7\n\
H: Handlers=event7 js5 \n";

    #[test]
    fn only_joysticks_are_controllers() {
        let pads = parse(DEVICES);
        assert_eq!(
            pads,
            vec![
                Pad { name: "8BitDo Ultimate 2C Wireless Controller".into(), link: "Wireless receiver" },
                Pad { name: "Xbox Wireless Controller".into(), link: "Bluetooth" },
                Pad { name: "Microsoft X-Box 360 pad".into(), link: "USB" },
                Pad { name: "NES pad".into(), link: "Plugged in" },
            ]
        );
        assert!(parse("").is_empty());
    }

    #[test]
    fn doubled_brand_names_are_tidied() {
        assert_eq!(tidy("8BitDo 8BitDo Ultimate 2C"), "8BitDo Ultimate 2C");
        assert_eq!(tidy("  Sony   Controller "), "Sony Controller");
        assert_eq!(tidy("Sony Interactive Entertainment DualSense Wireless Controller"), "Sony DualSense Wireless Controller");
        assert_eq!(tidy("Sony Computer Entertainment Wireless Controller"), "Sony Wireless Controller");
    }

    #[test]
    fn a_bad_device_list_never_panics() {
        for text in crate::fuzz::texts(DEVICES) {
            for pad in parse(&text) {
                tidy(&pad.name);
            }
            tidy(&text);
        }
    }
}
