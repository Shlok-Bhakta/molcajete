//! Bluetooth, through BlueZ's `bluetoothctl`.
//!
//! `bluetoothctl devices` lists every device BlueZ knows: the paired ones,
//! and while a scan runs, the ones nearby. `info` says what each one is and
//! whether it is paired and connected. Pairing a controller or a headset
//! needs no PIN, so it works without a prompt: pair, trust (so it connects
//! again by itself), then connect.

use std::{
    process::{Child, Command, Stdio},
    sync::{Mutex, OnceLock},
};

use super::run;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Device {
    pub address: String,
    pub name: String,
    /// BlueZ's icon name: "input-gaming", "audio-headset", "input-mouse"...
    pub icon: String,
    pub paired: bool,
    pub connected: bool,
    pub trusted: bool,
    /// 0 to 100, for devices that report it.
    pub battery: Option<u8>,
}

impl Device {
    /// What kind of thing it is, in words.
    pub fn kind(&self) -> &'static str {
        match self.icon.as_str() {
            "input-gaming" => "Controller",
            "audio-headset" | "audio-headphones" => "Headphones",
            "audio-card" | "audio-speakers" => "Speaker",
            "input-keyboard" => "Keyboard",
            "input-mouse" => "Mouse",
            "input-tablet" => "Tablet",
            "phone" => "Phone",
            "computer" => "Computer",
            "video-display" => "Screen",
            _ => "Device",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bluetooth {
    /// False when the machine has no Bluetooth (or it is blocked).
    pub present: bool,
    pub powered: bool,
    pub discovering: bool,
    /// Paired first, then the ones found nearby, each by name.
    pub devices: Vec<Device>,
}

/// `bluetoothctl show`: whether there is an adapter, whether it is on, and
/// whether it is looking for devices.
pub fn parse_show(text: &str) -> (bool, bool, bool) {
    let present = text.lines().any(|line| line.starts_with("Controller "));
    let flag = |name: &str| text.lines().any(|line| line.trim() == format!("{name}: yes"));
    (present, flag("Powered"), flag("Discovering"))
}

/// `bluetoothctl devices`: "Device AA:BB:CC:DD:EE:FF Name" lines, and the
/// odd "[NEW] Device ..." line a scan prints. The name may be missing.
pub fn parse_devices(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let rest = line.trim().split_once("Device ")?.1;
            let (address, name) = rest.split_once(' ').unwrap_or((rest, ""));
            is_address(address).then(|| (address.to_string(), name.trim().to_string()))
        })
        .collect()
}

pub fn is_address(text: &str) -> bool {
    text.len() == 17
        && text.split(':').count() == 6
        && text.split(':').all(|part| part.len() == 2 && part.chars().all(|c| c.is_ascii_hexdigit()))
}

/// `bluetoothctl info ADDRESS`: tab-indented "Key: value" lines.
pub fn parse_info(address: &str, text: &str) -> Device {
    let mut device = Device { address: address.to_string(), ..Default::default() };
    let mut alias = None;
    for line in text.lines() {
        let Some((key, value)) = line.trim().split_once(": ") else { continue };
        let value = value.trim();
        match key {
            "Name" => device.name = value.to_string(),
            "Alias" => alias = Some(value.to_string()),
            "Icon" => device.icon = value.to_string(),
            "Paired" => device.paired = value == "yes",
            "Connected" => device.connected = value == "yes",
            "Trusted" => device.trusted = value == "yes",
            // "Battery Percentage: 0x5a (90)"
            "Battery Percentage" => {
                device.battery = value.rsplit_once('(').and_then(|(_, n)| n.trim_end_matches(')').parse().ok());
            }
            _ => {}
        }
    }
    // The alias is the name the owner gave it, or the device's own.
    if let Some(alias) = alias.filter(|alias| !alias.is_empty()) {
        device.name = alias;
    }
    device
}

/// Whether a device found nearby is worth listing: one with no name shows
/// only its address (as "AA-BB-..."), and nobody can tell which it is.
pub fn named(device: &Device) -> bool {
    let name = device.name.trim();
    !name.is_empty() && !is_address(&name.replace('-', ":"))
}

/// Paired devices first, connected before not, then by name.
pub fn sort(devices: &mut [Device]) {
    devices.sort_by(|a, b| {
        b.paired.cmp(&a.paired).then(b.connected.cmp(&a.connected)).then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

pub fn read() -> Result<Bluetooth, String> {
    let show = run::read("bluetoothctl", &["show"])?;
    let (present, powered, discovering) = parse_show(&show);
    if !present {
        return Ok(Bluetooth::default());
    }
    let mut devices: Vec<Device> = Vec::new();
    if powered {
        for (address, _) in parse_devices(&run::read("bluetoothctl", &["devices"]).unwrap_or_default()) {
            let info = run::read("bluetoothctl", &["info", &address]).unwrap_or_default();
            let device = parse_info(&address, &info);
            if device.paired || named(&device) {
                devices.push(device);
            }
        }
    }
    sort(&mut devices);
    Ok(Bluetooth { present, powered, discovering: discovering || scanning(), devices })
}

pub fn set_power(on: bool) -> Result<String, String> {
    run::change("bluetoothctl", &["power", if on { "on" } else { "off" }], None)
}

/// The one scan, while it runs. A scan lasts as long as the bluetoothctl
/// that asked for it, so it is a child kept here until it ends.
fn scan_child() -> &'static Mutex<Option<Child>> {
    static SCAN: OnceLock<Mutex<Option<Child>>> = OnceLock::new();
    SCAN.get_or_init(|| Mutex::new(None))
}

/// Looks for devices for `seconds`. Scanning changes nothing, so a test copy
/// may do it too.
pub fn scan(seconds: u32) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    let mut scan = scan_child().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(child) = scan.as_mut()
        && child.try_wait().ok().flatten().is_none()
    {
        return Ok(());
    }
    let child = Command::new("bluetoothctl")
        .args(["--timeout", &seconds.to_string(), "scan", "on"])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("bluetoothctl: {error}"))?;
    *scan = Some(child);
    Ok(())
}

/// Whether our scan is still running.
pub fn scanning() -> bool {
    let mut scan = scan_child().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let running = scan.as_mut().is_some_and(|child| child.try_wait().ok().flatten().is_none());
    if !running {
        *scan = None;
    }
    running
}

/// Stops the scan (the Settings page closed).
pub fn stop_scan() {
    let mut scan = scan_child().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(mut child) = scan.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Whether bluetoothctl's output says it worked: it has to say so (`worked`,
/// or that it already had), since a run that timed out exits 0 too. When
/// not, the line starting "Failed", or `otherwise`.
pub fn outcome(out: &str, worked: &str, otherwise: &str) -> Result<String, String> {
    if out.contains(worked) || out.contains("AlreadyExists") || out.contains("AlreadyConnected") {
        return Ok(String::new());
    }
    let failed = out.lines().map(str::trim).find(|line| line.starts_with("Failed"));
    Err(failed.unwrap_or(otherwise).to_string())
}

/// Pairs with a device found nearby, then trusts and connects it.
pub fn pair(address: &str) -> Result<String, String> {
    let paired = run::change_all("bluetoothctl", &["--timeout", "30", "pair", address])?;
    if !run::dry() {
        outcome(&paired, "Pairing successful", "Pairing did not finish. Is it in pairing mode?")?;
    }
    let _ = run::change("bluetoothctl", &["trust", address], None);
    connect(address)
}

pub fn connect(address: &str) -> Result<String, String> {
    let out = run::change_all("bluetoothctl", &["--timeout", "20", "connect", address])?;
    if run::dry() {
        return Ok(out);
    }
    outcome(&out, "Connection successful", "It did not connect. Is it on and nearby?")
}

pub fn disconnect(address: &str) -> Result<String, String> {
    run::change("bluetoothctl", &["disconnect", address], None)
}

/// Forgets a paired device. It has to be paired again to come back.
pub fn forget(address: &str) -> Result<String, String> {
    run::change("bluetoothctl", &["remove", address], None)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHOW: &str = "Controller 80:32:53:8C:0D:10 (public)\n\tManufacturer: 0x0002 (2)\n\tName: guac\n\tAlias: guac\n\
                        \tPowered: yes\n\tPowerState: on\n\tDiscoverable: no\n\tPairable: no\n\tDiscovering: no\n";

    const INFO: &str = "Device 98:7A:14:01:02:03 (public)\n\tName: Xbox Wireless Controller\n\tAlias: Xbox Wireless Controller\n\
                        \tAppearance: 0x03c4 (964)\n\tIcon: input-gaming\n\tPaired: yes\n\tBonded: yes\n\tTrusted: no\n\
                        \tBlocked: no\n\tConnected: no\n\tWakeAllowed: yes\n\
                        \tUUID: Human Interface Device    (00001812-0000-1000-8000-00805f9b34fb)\n\
                        \tModalias: usb:v045Ep0B13d0511\n\tBattery Percentage: 0x5a (90)\n";

    #[test]
    fn adapter_state() {
        assert_eq!(parse_show(SHOW), (true, true, false));
        assert_eq!(parse_show(&SHOW.replace("Powered: yes", "Powered: no").replace("Discovering: no", "Discovering: yes")), (true, false, true));
        assert_eq!(parse_show("No default controller available\n"), (false, false, false));
    }

    #[test]
    fn device_lines() {
        let list = parse_devices(
            "Device 98:7A:14:01:02:03 Xbox Wireless Controller\nDevice F1:22:33:44:55:66 G604 LIGHTSPEED\n\
             [NEW] Device 4C:87:5D:00:11:22 4C-87-5D-00-11-22\nDevice 11:22:33:44:55:66\nnot a device line\n",
        );
        assert_eq!(
            list,
            vec![
                ("98:7A:14:01:02:03".to_string(), "Xbox Wireless Controller".to_string()),
                ("F1:22:33:44:55:66".to_string(), "G604 LIGHTSPEED".to_string()),
                ("4C:87:5D:00:11:22".to_string(), "4C-87-5D-00-11-22".to_string()),
                ("11:22:33:44:55:66".to_string(), String::new()),
            ]
        );
    }

    #[test]
    fn device_info() {
        let device = parse_info("98:7A:14:01:02:03", INFO);
        assert_eq!(device.name, "Xbox Wireless Controller");
        assert_eq!(device.kind(), "Controller");
        assert!(device.paired && !device.connected && !device.trusted);
        assert_eq!(device.battery, Some(90));
        // A renamed device goes by its alias.
        let renamed = parse_info("x", &INFO.replace("Alias: Xbox Wireless Controller", "Alias: Player two"));
        assert_eq!(renamed.name, "Player two");
    }

    #[test]
    fn nameless_devices_are_left_out() {
        let device = |name: &str| Device { name: name.into(), ..Default::default() };
        assert!(named(&device("Soundbar")));
        assert!(!named(&device("4C-87-5D-00-11-22")));
        assert!(!named(&device("  ")));
    }

    #[test]
    fn paired_and_connected_come_first() {
        let device = |name: &str, paired, connected| Device { name: name.into(), paired, connected, ..Default::default() };
        let mut list = vec![device("zed", false, false), device("Bee", true, false), device("ant", true, true), device("Cat", false, false)];
        sort(&mut list);
        let names: Vec<&str> = list.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, vec!["ant", "Bee", "Cat", "zed"]);
    }

    #[test]
    fn only_a_run_that_says_so_worked() {
        assert_eq!(outcome("Attempting to connect to F4:6A:00:00:00:01\nConnection successful\n", "Connection successful", "no"), Ok(String::new()));
        assert_eq!(
            outcome("Attempting to connect to F4:6A:00:00:00:01\nFailed to connect: org.bluez.Error.Failed br-connection-page-timeout\n", "Connection successful", "no"),
            Err("Failed to connect: org.bluez.Error.Failed br-connection-page-timeout".into())
        );
        // The timeout ran out (exit 0, nothing said).
        assert_eq!(outcome("Attempting to pair with F4:6A:00:00:00:01\n", "Pairing successful", "Not paired"), Err("Not paired".into()));
        assert!(outcome("Failed to pair: org.bluez.Error.AlreadyExists\n", "Pairing successful", "x").is_ok());
    }

    #[test]
    fn addresses() {
        assert!(is_address("98:7A:14:01:02:03"));
        assert!(!is_address("98:7A:14:01:02"));
        assert!(!is_address("98:7A:14:01:02:0G"));
    }
}
