//! The machine's status for the corner of the home screen: how it is on the
//! network, and how charged each wireless controller is. Read on a thread
//! of its own every little while, never on the interface thread.
//!
//! A wireless controller's battery is a "power supply" in /sys whose scope
//! is "Device" (the laptop's own battery is "System"). Its `device` link
//! points at the controller's HID device, and the controller's input device
//! sits under that same HID device, so a battery belongs to the joystick
//! whose sysfs path starts with the battery's device path. Pads on a USB
//! dongle that does not pass the charge on (the 8BitDo 2C's) have none.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Duration,
};

use crate::settings::{controllers, network};

/// How often the status is read again.
pub const EVERY: Duration = Duration::from_secs(20);

/// At or under this, a controller's battery is low, and then nearly empty.
pub const LOW: u8 = 15;
pub const CRITICAL: u8 = 5;
/// A warned controller is warned again only after it has charged past this.
const RECHARGED: u8 = 25;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Link {
    #[default]
    Offline,
    Wired,
    /// The network's name and its signal as bars, 1 to 4.
    Wifi { ssid: String, bars: u8 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct PadBattery {
    /// Tells two of the same controller apart: its battery's device path.
    pub id: String,
    pub name: String,
    /// 0 to 100. Drivers that only say "Low" or "High" get a rough number.
    pub percent: u8,
    pub charging: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub link: Link,
    pub pads: Vec<PadBattery>,
}

/// How the machine reaches the network, from `nmcli -t -f DEVICE,TYPE,STATE,
/// CONNECTION dev status` and `nmcli -t -f IN-USE,SSID,SIGNAL,SECURITY dev
/// wifi list`. A cable wins over Wi-Fi, as NetworkManager prefers it too.
pub fn link_from(devices: &[network::Device], wifi_list: &str) -> Link {
    if devices.iter().any(|device| device.kind == "ethernet" && device.connected()) {
        return Link::Wired;
    }
    let Some(device) = devices.iter().find(|device| device.kind == "wifi" && device.connected()) else {
        return Link::Offline;
    };
    let networks = network::parse_wifi_list(wifi_list, &[]);
    match networks.iter().find(|wifi| wifi.in_use) {
        Some(wifi) => Link::Wifi { ssid: wifi.ssid.clone(), bars: wifi.bars() },
        // Connected, but the list has not caught up yet.
        None => Link::Wifi { ssid: device.connection.clone(), bars: 3 },
    }
}

/// A joystick from `/proc/bus/input/devices`: its name and its sysfs path
/// (the `S: Sysfs=` line, under /sys).
#[derive(Clone, Debug, PartialEq)]
pub struct Joystick {
    pub name: String,
    pub sysfs: PathBuf,
}

pub fn parse_joysticks(text: &str) -> Vec<Joystick> {
    let mut found = Vec::new();
    for block in text.split("\n\n") {
        let (mut name, mut sysfs, mut joystick, mut virtual_pad) = (String::new(), None, false, false);
        for line in block.lines() {
            if let Some(rest) = line.strip_prefix("I: ") {
                virtual_pad = rest.split_whitespace().any(|field| field == "Bus=0006");
            } else if let Some(rest) = line.strip_prefix("N: Name=") {
                name = rest.trim().trim_matches('"').to_string();
            } else if let Some(rest) = line.strip_prefix("S: Sysfs=") {
                sysfs = Some(Path::new("/sys").join(rest.trim().trim_start_matches('/')));
            } else if let Some(rest) = line.strip_prefix("H: Handlers=") {
                joystick = rest.split_whitespace().any(|handler| handler.starts_with("js"));
            }
        }
        if let (true, false, Some(sysfs)) = (joystick, virtual_pad, sysfs)
            && !name.is_empty()
        {
            found.push(Joystick { name: controllers::tidy(&name), sysfs });
        }
    }
    found
}

/// One controller's battery as /sys has it.
#[derive(Clone, Debug, PartialEq)]
pub struct Supply {
    /// Where its `device` link leads.
    pub device: PathBuf,
    pub capacity: Option<u8>,
    /// "Full", "High", "Normal", "Low", "Critical", "Unknown".
    pub level: String,
    /// "Charging", "Discharging", "Full"...
    pub status: String,
}

impl Supply {
    fn percent(&self) -> Option<u8> {
        self.capacity.map(|capacity| capacity.min(100)).or(match self.level.as_str() {
            "Full" => Some(100),
            "High" => Some(80),
            "Normal" => Some(50),
            "Low" => Some(LOW),
            "Critical" => Some(CRITICAL),
            _ => None,
        })
    }
}

/// The controllers that report a charge, each with its own battery.
pub fn match_pads(joysticks: &[Joystick], supplies: &[Supply]) -> Vec<PadBattery> {
    let mut pads = Vec::new();
    for supply in supplies {
        let Some(pad) = joysticks.iter().find(|pad| pad.sysfs.starts_with(&supply.device)) else { continue };
        let Some(percent) = supply.percent() else { continue };
        pads.push(PadBattery {
            id: supply.device.display().to_string(),
            name: pad.name.clone(),
            percent,
            charging: matches!(supply.status.as_str(), "Charging" | "Full"),
        });
    }
    pads
}

fn read_trim(path: &Path) -> String {
    std::fs::read_to_string(path).map(|text| text.trim().to_string()).unwrap_or_default()
}

/// The controllers' batteries in /sys.
fn supplies() -> Vec<Supply> {
    let Ok(entries) = std::fs::read_dir("/sys/class/power_supply") else { return Vec::new() };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| read_trim(&path.join("scope")) == "Device" && read_trim(&path.join("type")) == "Battery")
        .filter_map(|path| {
            Some(Supply {
                device: std::fs::canonicalize(path.join("device")).ok()?,
                capacity: read_trim(&path.join("capacity")).parse().ok(),
                level: read_trim(&path.join("capacity_level")),
                status: read_trim(&path.join("status")),
            })
        })
        .collect()
}

/// `MOLCAJETE_PREVIEW_PADS`, for screenshots: made-up controllers as
/// "Name:percent" pairs split by commas; a `+` after the percent means
/// charging ("Xbox Wireless Controller:12,DualSense:80+").
fn preview_pads() -> Option<Vec<PadBattery>> {
    let text = std::env::var("MOLCAJETE_PREVIEW_PADS").ok().filter(|_| crate::test_copy())?;
    Some(
        text.split(',')
            .filter_map(|pair| {
                let (name, percent) = pair.rsplit_once(':')?;
                let charging = percent.ends_with('+');
                Some(PadBattery { id: name.trim().to_string(), name: name.trim().to_string(), percent: percent.trim_end_matches('+').trim().parse().ok()?, charging })
            })
            .collect(),
    )
}

pub fn read() -> Status {
    let run = |args: &[&str]| {
        crate::tools::output_within(std::process::Command::new("nmcli").args(args).env("LC_ALL", "C"), std::time::Duration::from_secs(10))
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
            .unwrap_or_default()
    };
    let devices = network::parse_devices(&run(&["-t", "-f", "DEVICE,TYPE,STATE,CONNECTION", "dev", "status"]));
    // The list is only asked for on Wi-Fi, and never rescanned from here:
    // a scan every 20 seconds would slow the network down.
    let wifi_list = if devices.iter().any(|device| device.kind == "wifi" && device.connected()) {
        run(&["-t", "-f", "IN-USE,SSID,SIGNAL,SECURITY", "dev", "wifi", "list", "--rescan", "no"])
    } else {
        String::new()
    };
    let pads = preview_pads().unwrap_or_else(|| {
        let joysticks = parse_joysticks(&std::fs::read_to_string("/proc/bus/input/devices").unwrap_or_default());
        match_pads(&joysticks, &supplies())
    });
    Status { link: link_from(&devices, &wifi_list), pads }
}

/// Reads the status now and then every `EVERY`, until `send` says stop.
pub fn watch(send: impl Fn(Status) -> bool + Send + 'static) {
    // Out of threads (or memory): carry on without it rather than take the
    // home screen down; the corner shows no network or batteries.
    if let Err(error) = std::thread::Builder::new()
        .name("status".into())
        .spawn(move || {
            loop {
                if !send(read()) {
                    return;
                }
                std::thread::sleep(EVERY);
            }
        })
    {
        eprintln!("molcajete: could not start the status thread: {error}");
    }
}

/// How low a controller's battery is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Band {
    Fine,
    Low,
    Critical,
}

pub fn band(pad: &PadBattery) -> Band {
    match pad.percent {
        _ if pad.charging => Band::Fine,
        0..=CRITICAL => Band::Critical,
        p if p <= LOW => Band::Low,
        _ => Band::Fine,
    }
}

/// Says once when a controller's battery runs low, and once more when it
/// is nearly empty; again only after it has been charged.
#[derive(Default)]
pub struct LowWatch {
    warned: HashMap<String, Band>,
    /// Where what was said is kept, so a restart of the home screen (an
    /// update) does not say it again. None in tests.
    file: Option<PathBuf>,
    /// What was said has changed since it was last written down.
    unsaved: bool,
}

impl LowWatch {
    /// The watch, with what was said earlier in this session: kept in the
    /// session's runtime folder, so it lasts until the machine restarts.
    pub fn kept() -> LowWatch {
        let file = std::env::var_os("XDG_RUNTIME_DIR").and_then(|dir| {
            // The display may be a socket's whole path: kept as one name. One
            // that is not text is not kept at all.
            let display = match std::env::var("WAYLAND_DISPLAY") {
                Ok(display) => display,
                Err(std::env::VarError::NotPresent) => String::new(),
                Err(std::env::VarError::NotUnicode(_)) => return None,
            };
            let display = display.replace('%', "%25").replace('/', "%2F");
            Some(PathBuf::from(dir).join(format!("molcajete-low-batteries-{display}")))
        });
        let text = file.as_ref().and_then(|file| std::fs::read_to_string(file).ok()).unwrap_or_default();
        LowWatch { warned: parse_warned(&text), file, unsaved: false }
    }

    /// The controllers to warn about now. A charge counts on every read; a
    /// warning only when `can_show` (one nobody sees is not said, and comes
    /// again once it can be).
    pub fn check(&mut self, pads: &[PadBattery], can_show: bool) -> Vec<(PadBattery, Band)> {
        let before = self.warned.clone();
        let mut warn = Vec::new();
        for pad in pads {
            let now = band(pad);
            let warned = self.warned.entry(pad.id.clone()).or_insert(Band::Fine);
            if pad.charging || pad.percent >= RECHARGED {
                *warned = Band::Fine;
            } else if now > *warned && can_show {
                *warned = now;
                warn.push((pad.clone(), now));
            }
        }
        self.unsaved |= self.warned != before;
        if self.unsaved
            && let Some(file) = &self.file
        {
            // Written whole and then moved into place, so a restart never
            // reads half of it; a failed write is tried again next time.
            // Named so no display's own file could be it.
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            let part = file.with_file_name(name.replacen("molcajete-low-batteries-", "molcajete-low-batteries.part-", 1));
            match std::fs::write(&part, warned_text(&self.warned)).and_then(|()| std::fs::rename(&part, file)) {
                Ok(()) => self.unsaved = false,
                Err(error) => eprintln!("could not keep the low batteries said in {}: {error}", file.display()),
            }
        }
        warn
    }
}

/// What was said, as JSON: each controller's id and "low" or "critical".
fn warned_text(warned: &HashMap<String, Band>) -> String {
    let said: std::collections::BTreeMap<&str, &str> = warned
        .iter()
        .filter_map(|(id, band)| match band {
            Band::Low => Some((id.as_str(), "low")),
            Band::Critical => Some((id.as_str(), "critical")),
            Band::Fine => None,
        })
        .collect();
    serde_json::to_string(&said).unwrap_or_default()
}

fn parse_warned(text: &str) -> HashMap<String, Band> {
    let said: HashMap<String, String> = serde_json::from_str(text).unwrap_or_default();
    said.into_iter()
        .filter_map(|(id, band)| match band.as_str() {
            "low" => Some((id, Band::Low)),
            "critical" => Some((id, Band::Critical)),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(kind: &str, state: &str, connection: &str) -> network::Device {
        network::Device { name: format!("{kind}0"), kind: kind.into(), state: state.into(), connection: connection.into() }
    }

    #[test]
    fn a_cable_wins_over_wifi() {
        let devices = [device("wifi", "connected", "Tomato"), device("ethernet", "connected", "Wired")];
        assert_eq!(link_from(&devices, ""), Link::Wired);
    }

    #[test]
    fn wifi_with_its_signal() {
        let devices = [device("ethernet", "unavailable", ""), device("wifi", "connected", "Tomato")];
        let list = " :Neighbour:80:WPA2\n*:Tomato:50:WPA2\n";
        assert_eq!(link_from(&devices, list), Link::Wifi { ssid: "Tomato".into(), bars: 3 });
        // The list a moment behind the connection.
        assert_eq!(link_from(&devices, ""), Link::Wifi { ssid: "Tomato".into(), bars: 3 });
    }

    #[test]
    fn offline() {
        assert_eq!(link_from(&[device("wifi", "disconnected", ""), device("loopback", "connected (externally)", "lo")], ""), Link::Offline);
        assert_eq!(link_from(&[], ""), Link::Offline);
    }

    const DEVICES: &str = "I: Bus=0003 Vendor=2dc8 Product=310a Version=0114\n\
N: Name=\"8BitDo Ultimate 2C Wireless Controller\"\n\
S: Sysfs=/devices/pci0000:00/0000:00:14.0/usb3/3-1/3-1.3/3-1.3:1.0/input/input32\n\
H: Handlers=event27 js0 \n\
\n\
I: Bus=0005 Vendor=054c Product=0ce6 Version=8100\n\
N: Name=\"Sony Interactive Entertainment DualSense Wireless Controller\"\n\
S: Sysfs=/devices/virtual/misc/uhid/0005:054C:0CE6.0007/input/input41\n\
H: Handlers=event30 js1 \n\
\n\
I: Bus=0005 Vendor=054c Product=0ce6 Version=8100\n\
N: Name=\"Sony Interactive Entertainment DualSense Wireless Controller Motion Sensors\"\n\
S: Sysfs=/devices/virtual/misc/uhid/0005:054C:0CE6.0007/input/input42\n\
H: Handlers=event31 \n\
\n\
I: Bus=0006 Vendor=0000 Product=0000 Version=0000\n\
N: Name=\"molcajete phone pad\"\n\
S: Sysfs=/devices/virtual/input/input50\n\
H: Handlers=event40 js3 \n";

    #[test]
    fn joysticks_with_their_sysfs_paths() {
        let pads = parse_joysticks(DEVICES);
        assert_eq!(pads.len(), 2);
        assert_eq!(pads[0].name, "8BitDo Ultimate 2C Wireless Controller");
        assert_eq!(pads[1].sysfs, Path::new("/sys/devices/virtual/misc/uhid/0005:054C:0CE6.0007/input/input41"));
    }

    #[test]
    fn a_battery_belongs_to_the_pad_under_its_device() {
        let pads = parse_joysticks(DEVICES);
        let supplies = [
            Supply {
                device: "/sys/devices/virtual/misc/uhid/0005:054C:0CE6.0007".into(),
                capacity: Some(12),
                level: "Normal".into(),
                status: "Discharging".into(),
            },
            // A mouse's battery: no controller under it.
            Supply { device: "/sys/devices/virtual/misc/uhid/0005:046D:B023.0003".into(), capacity: Some(40), level: String::new(), status: String::new() },
        ];
        assert_eq!(
            match_pads(&pads, &supplies),
            vec![PadBattery {
                id: "/sys/devices/virtual/misc/uhid/0005:054C:0CE6.0007".into(),
                name: "Sony DualSense Wireless Controller".into(),
                percent: 12,
                charging: false
            }]
        );
    }

    #[test]
    fn a_level_without_a_number() {
        let pads = parse_joysticks(DEVICES);
        let supply = |level: &str, status: &str| Supply {
            device: "/sys/devices/virtual/misc/uhid/0005:054C:0CE6.0007".into(),
            capacity: None,
            level: level.into(),
            status: status.into(),
        };
        assert_eq!(match_pads(&pads, &[supply("Low", "Discharging")])[0].percent, LOW);
        assert!(match_pads(&pads, &[supply("Full", "Full")])[0].charging);
        assert!(match_pads(&pads, &[supply("Unknown", "")]).is_empty());
    }

    fn pad(percent: u8, charging: bool) -> PadBattery {
        PadBattery { id: "one".into(), name: "Xbox Wireless Controller".into(), percent, charging }
    }

    #[test]
    fn low_is_said_once_then_nearly_empty_once() {
        let mut watch = LowWatch::default();
        assert!(watch.check(&[pad(60, false)], true).is_empty());
        assert_eq!(watch.check(&[pad(15, false)], true), vec![(pad(15, false), Band::Low)]);
        assert!(watch.check(&[pad(14, false)], true).is_empty());
        assert!(watch.check(&[pad(9, false)], true).is_empty());
        assert_eq!(watch.check(&[pad(5, false)], true), vec![(pad(5, false), Band::Critical)]);
        assert!(watch.check(&[pad(3, false)], true).is_empty());
    }

    #[test]
    fn charging_resets_the_warning() {
        let mut watch = LowWatch::default();
        assert_eq!(watch.check(&[pad(10, false)], true).len(), 1);
        // Plugged in: fine, and no warning while it charges.
        assert!(watch.check(&[pad(10, true)], true).is_empty());
        // Unplugged again before it got far: low again, said again.
        assert_eq!(watch.check(&[pad(12, false)], true).len(), 1);
        // A reading that bobs back over the line does not say it twice.
        assert!(watch.check(&[pad(16, false)], true).is_empty());
        assert!(watch.check(&[pad(15, false)], true).is_empty());
    }

    #[test]
    fn what_cannot_be_seen_waits() {
        let mut watch = LowWatch::default();
        // Low behind a game: not said, so said once it can be.
        assert!(watch.check(&[pad(10, false)], false).is_empty());
        assert_eq!(watch.check(&[pad(10, false)], true).len(), 1);
        // Charged and run down again behind the game: said again after.
        assert!(watch.check(&[pad(10, true)], false).is_empty());
        assert!(watch.check(&[pad(11, false)], false).is_empty());
        assert_eq!(watch.check(&[pad(11, false)], true).len(), 1);
    }

    #[test]
    fn two_of_the_same_pad_are_watched_apart() {
        let mut watch = LowWatch::default();
        let other = |percent| PadBattery { id: "two".into(), ..pad(percent, false) };
        // The full one does not clear the low one's warning each read.
        assert_eq!(watch.check(&[pad(10, false), other(90)], true).len(), 1);
        assert!(watch.check(&[pad(10, false), other(90)], true).is_empty());
        assert_eq!(watch.check(&[pad(10, false), other(12)], true), vec![(other(12), Band::Low)]);
    }

    #[test]
    fn what_was_said_is_not_said_again_after_a_restart() {
        let dir = std::env::temp_dir().join(format!("molcajete-low-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("molcajete-low-batteries-test");
        let _ = std::fs::remove_file(&file);
        let mut watch = LowWatch { file: Some(file.clone()), ..LowWatch::default() };
        assert_eq!(watch.check(&[pad(12, false)], true).len(), 1);
        assert!(!dir.join("molcajete-low-batteries.part-test").exists());
        // The next copy reads what was said and stays quiet.
        let mut next = LowWatch { warned: parse_warned(&std::fs::read_to_string(&file).unwrap()), file: Some(file.clone()), ..LowWatch::default() };
        assert!(next.check(&[pad(12, false)], true).is_empty());
        // Nearly empty is still said once.
        assert_eq!(next.check(&[pad(4, false)], true).len(), 1);
        // Any id comes back as it was.
        let odd = HashMap::from([("a b\nlow c".to_string(), Band::Critical)]);
        assert_eq!(parse_warned(&warned_text(&odd)), odd);
        assert!(parse_warned("not json").is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_pad_seen_low_at_first_is_warned() {
        let mut watch = LowWatch::default();
        assert_eq!(watch.check(&[pad(4, false)], true), vec![(pad(4, false), Band::Critical)]);
    }

    #[test]
    fn bad_device_lists_and_state_never_panic() {
        let joysticks = "I: Bus=0003 Vendor=045e Product=0b12 Version=0509\nN: Name=\"Xbox Wireless Controller\"\nS: Sysfs=/devices/pci0000:00/input/input31\nH: Handlers=event21 js0\n\nI: Bus=0006 Vendor=0000\nN: Name=\"virtual\"\nH: Handlers=js1\n";
        for text in crate::fuzz::texts(joysticks) {
            parse_joysticks(&text);
        }
        for text in crate::fuzz::texts(r#"{"/sys/class/power_supply/x": "low", "y": "critical", "z": "full"}"#) {
            parse_warned(&text);
        }
        let devices = vec![device("wifi", "connected", "Upstairs"), device("ethernet", "unavailable", "")];
        for text in crate::fuzz::texts("*:Upstairs:72:WPA2\n :Neighbour:40:WPA3\n") {
            link_from(&devices, &text);
            link_from(&[], &text);
        }
    }
}
