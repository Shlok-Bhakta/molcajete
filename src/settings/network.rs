//! Wi-Fi and Ethernet, through NetworkManager's `nmcli`.
//!
//! Lists use nmcli's terse mode (`-t`), where fields are split by `:` and a
//! `:` or `\` inside a value is escaped with a backslash (an access point's
//! BSSID is `DC\:08\:...`). Each access point is one line, so a network
//! with several (a mesh, 2.4 and 5 GHz) is listed once, at its strongest.
//!
//! A password never goes on a command line, where every user on the machine
//! could read it: a new network's profile is made first with no password,
//! then brought up with the password handed over on standard input.

use std::{collections::HashMap, time::Duration};

use super::run;

/// One Wi-Fi network in range.
#[derive(Clone, Debug, PartialEq)]
pub struct Wifi {
    pub ssid: String,
    /// 0 to 100.
    pub signal: u8,
    /// "WPA2", "WPA1 WPA2", "WPA3", "" for an open network.
    pub security: String,
    pub in_use: bool,
    /// The saved profile for this network, if it has been joined before.
    pub saved: Option<String>,
}

impl Wifi {
    pub fn secured(&self) -> bool {
        !self.security.trim().is_empty() && self.security.trim() != "--"
    }

    /// Networks that need a user name and a certificate (802.1X) cannot be
    /// set up from a controller.
    pub fn enterprise(&self) -> bool {
        self.security.contains("802.1X")
    }

    /// WEP, the old security from before WPA. Its keys are not WPA passwords
    /// and it is joined differently, so it is not offered here.
    pub fn wep(&self) -> bool {
        self.security.contains("WEP")
    }

    /// WPA3 and nothing older: joins with SAE instead of a WPA2 key.
    pub fn wpa3_only(&self) -> bool {
        self.security.contains("WPA3") && !self.security.contains("WPA2") && !self.security.contains("WPA1")
    }

    /// Signal as bars, 0 to 4.
    pub fn bars(&self) -> u8 {
        match self.signal {
            0..=19 => 1,
            20..=44 => 2,
            45..=69 => 3,
            _ => 4,
        }
    }
}

/// A network device: Ethernet or Wi-Fi.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Device {
    pub name: String,
    pub kind: String,
    /// "connected", "disconnected", "unavailable" (no cable), "connecting
    /// (getting IP configuration)"...
    pub state: String,
    pub connection: String,
}

impl Device {
    pub fn connected(&self) -> bool {
        self.state == "connected"
    }
}

/// The details `nmcli dev show` gives for one device.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Details {
    pub address: Option<String>,
    pub gateway: Option<String>,
    pub dns: Vec<String>,
    pub hardware: Option<String>,
    /// "1000 Mb/s"; "unknown" is left out.
    pub speed: Option<String>,
}

/// A saved connection profile.
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub name: String,
    pub uuid: String,
    pub kind: String,
    /// The device it is up on; empty when it is not.
    pub device: String,
    /// For Wi-Fi, the network it is for, when read (the name is usually the
    /// same, but can be anything).
    pub ssid: Option<String>,
}

impl Profile {
    /// Whether this is a saved Wi-Fi profile for network `ssid`.
    pub fn is_for(&self, ssid: &str) -> bool {
        self.kind == "802-11-wireless" && self.ssid.as_deref().unwrap_or(&self.name) == ssid
    }
}

/// The profile for network `ssid`, the one that is up first.
pub fn profile_for<'a>(profiles: &'a [Profile], ssid: &str) -> Option<&'a Profile> {
    let mut matching = profiles.iter().filter(|profile| profile.is_for(ssid));
    let first = matching.next()?;
    Some(std::iter::once(first).chain(matching).find(|profile| !profile.device.is_empty()).unwrap_or(first))
}

/// Everything the Network section shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Network {
    pub wifi_on: bool,
    /// False when there is no Wi-Fi hardware (or it is blocked by a switch).
    pub wifi_hardware: bool,
    pub ethernet: Option<Device>,
    pub ethernet_details: Details,
    pub wifi_device: Option<Device>,
    pub wifi_details: Details,
    pub networks: Vec<Wifi>,
    pub profiles: Vec<Profile>,
}

impl Network {
    /// The profile saved for Wi-Fi network `ssid`.
    pub fn profile_for(&self, ssid: &str) -> Option<&Profile> {
        profile_for(&self.profiles, ssid)
    }

    /// Whether the only way online is the Wi-Fi: turning it off, or leaving
    /// its network, would cut the console off.
    pub fn only_wifi_online(&self) -> bool {
        self.wifi_device.as_ref().is_some_and(Device::connected) && !self.ethernet.as_ref().is_some_and(Device::connected)
    }
}

/// Splits one line of terse output into its fields, undoing the escapes.
pub fn split_terse(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => field.extend(chars.next()),
            ':' => fields.push(std::mem::take(&mut field)),
            c => field.push(c),
        }
    }
    fields.push(field);
    fields
}

/// `nmcli -t -f IN-USE,SSID,SIGNAL,SECURITY dev wifi list`: networks in
/// range, one entry per name at its strongest, the one in use first, then
/// saved ones, then by signal. Hidden networks (no name) are left out.
pub fn parse_wifi_list(text: &str, profiles: &[Profile]) -> Vec<Wifi> {
    let mut by_name: HashMap<String, Wifi> = HashMap::new();
    for line in text.lines() {
        let fields = split_terse(line);
        if fields.len() < 4 {
            continue;
        }
        let ssid = fields[1].clone();
        if ssid.is_empty() {
            continue;
        }
        let wifi = Wifi {
            in_use: fields[0].trim() == "*",
            signal: fields[2].trim().parse().unwrap_or(0),
            security: fields[3].trim().to_string(),
            saved: profile_for(profiles, &ssid).map(|profile| profile.uuid.clone()),
            ssid: ssid.clone(),
        };
        match by_name.get_mut(&ssid) {
            Some(known) => {
                known.in_use |= wifi.in_use;
                if wifi.signal > known.signal {
                    known.signal = wifi.signal;
                    known.security = wifi.security;
                }
            }
            None => {
                by_name.insert(ssid, wifi);
            }
        }
    }
    let mut list: Vec<Wifi> = by_name.into_values().collect();
    list.sort_by(|a, b| {
        b.in_use
            .cmp(&a.in_use)
            .then(b.saved.is_some().cmp(&a.saved.is_some()))
            .then(b.signal.cmp(&a.signal))
            .then(a.ssid.to_lowercase().cmp(&b.ssid.to_lowercase()))
    });
    list
}

/// `nmcli -t -f DEVICE,TYPE,STATE,CONNECTION dev status`.
pub fn parse_devices(text: &str) -> Vec<Device> {
    text.lines()
        .map(split_terse)
        .filter(|fields| fields.len() >= 4)
        .map(|fields| Device { name: fields[0].clone(), kind: fields[1].clone(), state: fields[2].clone(), connection: fields[3].clone() })
        .collect()
}

/// `nmcli -t -f NAME,UUID,TYPE,DEVICE con show`.
pub fn parse_profiles(text: &str) -> Vec<Profile> {
    text.lines()
        .map(split_terse)
        .filter(|fields| fields.len() >= 4)
        .map(|fields| Profile { name: fields[0].clone(), uuid: fields[1].clone(), kind: fields[2].clone(), device: fields[3].clone(), ssid: None })
        .collect()
}

/// `nmcli -t -f GENERAL.HWADDR,IP4.ADDRESS,IP4.GATEWAY,IP4.DNS,
/// CAPABILITIES.SPEED dev show DEVICE`. Here values are not escaped, and
/// the name ends at the first `:`.
pub fn parse_details(text: &str) -> Details {
    let mut details = Details::default();
    for line in text.lines() {
        let Some((name, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        if value.is_empty() || value == "--" {
            continue;
        }
        let name = name.split('[').next().unwrap_or(name);
        match name {
            "GENERAL.HWADDR" => details.hardware = Some(value.to_string()),
            "IP4.ADDRESS" if details.address.is_none() => {
                details.address = Some(value.split('/').next().unwrap_or(value).to_string())
            }
            "IP4.GATEWAY" => details.gateway = Some(value.to_string()),
            "IP4.DNS" => details.dns.push(value.to_string()),
            "CAPABILITIES.SPEED" if value != "unknown" => details.speed = Some(value.to_string()),
            _ => {}
        }
    }
    details
}

/// `nmcli -t radio wifi` prints "enabled" or "disabled"; `nmcli -t
/// general` would also work. `nmcli -t radio` prints WIFI-HW:WIFI:WWAN-HW:WWAN.
pub fn parse_radio(text: &str) -> (bool, bool) {
    let fields = split_terse(text.lines().next().unwrap_or_default());
    let on = |index: usize| fields.get(index).is_some_and(|field| field.trim() == "enabled");
    (on(0), on(1))
}

/// "1000 Mb/s" reads as "1 Gbps", "29 Mb/s" as "29 Mbps".
pub fn speed_words(speed: &str) -> String {
    let megabits: Option<u32> = speed.split_whitespace().next().and_then(|n| n.parse().ok());
    match megabits {
        Some(mb) if mb >= 1000 && mb % 1000 == 0 => format!("{} Gbps", mb / 1000),
        Some(mb) if mb >= 1000 => format!("{:.1} Gbps", mb as f32 / 1000.),
        Some(mb) => format!("{mb} Mbps"),
        None => speed.to_string(),
    }
}

/// Has the Wi-Fi look for networks again if its list is old (nmcli's
/// "auto"), and waits until it has.
pub fn look_again() {
    let _ = run::read("nmcli", &["-t", "-f", "SSID", "dev", "wifi", "list", "--rescan", "auto"]);
}

/// Reads everything the section shows, the networks as last seen.
pub fn read(ssids: &mut HashMap<String, String>) -> Result<Network, String> {
    let devices = parse_devices(&run::read("nmcli", &["-t", "-f", "DEVICE,TYPE,STATE,CONNECTION", "dev", "status"])?);
    let mut profiles = parse_profiles(&run::read("nmcli", &["-t", "-f", "NAME,UUID,TYPE,DEVICE", "con", "show"]).unwrap_or_default());
    fill_ssids(&mut profiles, ssids);
    let (wifi_hardware, wifi_on) = parse_radio(&run::read("nmcli", &["-t", "radio"]).unwrap_or_default());
    let ethernet = devices.iter().find(|device| device.kind == "ethernet").cloned();
    let wifi_device = devices.iter().find(|device| device.kind == "wifi").cloned();
    let details = |device: &Option<Device>| -> Details {
        match device {
            Some(device) if device.connected() || device.kind == "ethernet" => parse_details(
                &run::read(
                    "nmcli",
                    &["-t", "-f", "GENERAL.HWADDR,IP4.ADDRESS,IP4.GATEWAY,IP4.DNS,CAPABILITIES.SPEED", "dev", "show", &device.name],
                )
                .unwrap_or_default(),
            ),
            _ => Details::default(),
        }
    };
    let networks = if wifi_on && wifi_device.is_some() {
        let list = run::read("nmcli", &["-t", "-f", "IN-USE,SSID,SIGNAL,SECURITY", "dev", "wifi", "list", "--rescan", "no"]).unwrap_or_default();
        parse_wifi_list(&list, &profiles)
    } else {
        Vec::new()
    };
    Ok(Network {
        wifi_on,
        wifi_hardware: wifi_hardware && wifi_device.is_some(),
        ethernet_details: details(&ethernet),
        wifi_details: details(&wifi_device),
        ethernet,
        wifi_device,
        networks,
        profiles,
    })
}

/// Each Wi-Fi profile's network name, asked once per profile and kept in
/// `known` (the page's own, for as long as it is open).
fn fill_ssids(profiles: &mut [Profile], known: &mut HashMap<String, String>) {
    for profile in profiles.iter_mut().filter(|profile| profile.kind == "802-11-wireless") {
        if !known.contains_key(&profile.uuid)
            && let Ok(out) = run::read("nmcli", &["-g", "802-11-wireless.ssid", "con", "show", "uuid", &profile.uuid])
        {
            // -g escapes like terse mode.
            known.insert(profile.uuid.clone(), split_terse(out.trim_end_matches('\n')).join(":"));
        }
        profile.ssid = known.get(&profile.uuid).cloned().filter(|ssid| !ssid.is_empty());
    }
}

pub fn set_wifi(on: bool) -> Result<String, String> {
    run::change("nmcli", &["radio", "wifi", if on { "on" } else { "off" }], None)
}

/// How long nmcli may take to answer a request to scan before it is given
/// up on. NetworkManager answers at once (the results come in over the next
/// few seconds); an nmcli that never answers would leave "Looking…" for ever.
const RESCAN_TIME: Duration = Duration::from_secs(15);

pub fn rescan() -> Result<String, String> {
    rescan_result(run::change_within("nmcli", &["dev", "wifi", "rescan"], RESCAN_TIME))
}

/// What a scan's answer means: only one given up on is an error. Refused
/// when a scan has just run is fine; the list is fresh.
fn rescan_result(answer: Result<String, String>) -> Result<String, String> {
    match answer {
        Err(error) if error == run::did_not_answer("nmcli") => Err("The Wi-Fi did not finish looking".into()),
        _ => Ok(String::new()),
    }
}

/// Brings a saved profile up.
pub fn up(uuid: &str) -> Result<String, String> {
    run::change("nmcli", &["-w", "45", "con", "up", "uuid", uuid], None)
}

pub fn down(uuid: &str) -> Result<String, String> {
    run::change("nmcli", &["con", "down", "uuid", uuid], None)
}

/// Forgets a saved network.
pub fn forget(uuid: &str) -> Result<String, String> {
    run::change("nmcli", &["con", "delete", "uuid", uuid], None)
}

/// Brings a device's connection up again, such as Ethernet after a
/// disconnect.
pub fn device_up(device: &str) -> Result<String, String> {
    run::change("nmcli", &["-w", "45", "dev", "connect", device], None)
}

pub fn device_down(device: &str) -> Result<String, String> {
    run::change("nmcli", &["dev", "disconnect", device], None)
}

/// Whether WPA takes `password`: 8 to 63 characters, or the key itself as 64
/// hex digits.
pub fn password_fits(password: &str) -> bool {
    let count = password.chars().count();
    (8..=63).contains(&count) || (count == 64 && password.chars().all(|c| c.is_ascii_hexdigit()))
}

/// What to give NetworkManager on standard input for a password. Its
/// reader undoes backslash escapes and drops spaces at either end, so
/// backslashes and spaces are escaped to arrive as typed.
pub fn password_file(password: &str) -> String {
    let mut escaped = String::with_capacity(password.len() + 8);
    for c in password.chars() {
        match c {
            '\\' => escaped.push_str("\\\\"),
            ' ' => escaped.push_str("\\ "),
            '\t' => escaped.push_str("\\t"),
            c => escaped.push(c),
        }
    }
    format!("802-11-wireless-security.psk:{escaped}\n")
}

/// Joins a network that has not been joined before. An open network joins
/// straight away; a secured one gets a profile without the password, which
/// is then brought up with the password on standard input. If that fails
/// (a wrong password, most likely) the new profile is removed again.
pub fn join(ssid: &str, password: Option<&str>, hidden: bool, sae: bool, device: Option<&str>) -> Result<String, String> {
    let mut args: Vec<&str> = vec!["-w", "45", "dev", "wifi", "connect", ssid];
    if let Some(device) = device {
        args.extend(["ifname", device]);
    }
    if hidden {
        args.extend(["hidden", "yes"]);
    }
    let Some(password) = password else {
        return run::change("nmcli", &args, None);
    };
    let mut add: Vec<&str> = vec!["con", "add", "type", "wifi", "con-name", ssid, "ssid", ssid, "wifi-sec.key-mgmt", if sae { "sae" } else { "wpa-psk" }];
    add.extend(["ifname", device.unwrap_or("*")]);
    if hidden {
        add.extend(["802-11-wireless.hidden", "yes"]);
    }
    let added = run::change("nmcli", &add, None)?;
    let uuid = parse_added(&added);
    let target = uuid.as_deref().unwrap_or(ssid);
    let kind = if uuid.is_some() { "uuid" } else { "id" };
    let result = run::change("nmcli", &["-w", "45", "con", "up", kind, target, "passwd-file", "/dev/stdin"], Some(&password_file(password)));
    if result.is_err() {
        let _ = run::change("nmcli", &["con", "delete", kind, target], None);
    }
    result
}

/// The new profile's UUID from "Connection 'Home' (6c1c...) successfully added."
pub fn parse_added(text: &str) -> Option<String> {
    // The last brackets: a name can have its own, "Cafe (5G)".
    let start = text.rfind('(')? + 1;
    let end = start + text[start..].find(')')?;
    let uuid = &text[start..end];
    (uuid.len() == 36 && uuid.chars().all(|c| c.is_ascii_hexdigit() || c == '-')).then(|| uuid.to_string())
}

/// What a failed join most likely means, in words for the TV.
pub fn join_error(error: &str) -> String {
    let lower = error.to_lowercase();
    if lower.contains("secrets were required") || lower.contains("802-1x") || lower.contains("psk: property is invalid") {
        "That password did not work".into()
    } else if lower.contains("no network with ssid") {
        "That network is out of range".into()
    } else if lower.contains("timeout") || lower.contains("timed out") {
        "The network did not answer in time".into()
    } else if lower.contains("not authorized") || lower.contains("insufficient privileges") {
        "Not allowed to change the network".into()
    } else {
        error.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scan_that_never_finishes_says_so() {
        let given_up = Err(run::did_not_answer("nmcli"));
        assert_eq!(rescan_result(given_up), Err("The Wi-Fi did not finish looking".into()));
        // Refused because one just ran: the list is fresh, nothing to say.
        assert_eq!(rescan_result(Err("Error: Scanning not allowed immediately following previous scan.".into())), Ok(String::new()));
        assert_eq!(rescan_result(Ok(String::new())), Ok(String::new()));
    }

    const WIFI_LIST: &str = " :Verizon_7PD7ZT:59:WPA2\n\
*:Tomato:50:WPA2\n\
 :Tomato:71:WPA2\n\
 :SpectrumSetup-4A:25:WPA2\n\
 :Spectrum Mobile:25:WPA2 802.1X\n\
 ::49:\n\
 :Coffee \\: Guest:30:\n\
 :Back\\\\slash:12:WPA1 WPA2\n";

    fn profiles() -> Vec<Profile> {
        parse_profiles(
            "Wired connection 1:1755e578-c392-3a1d-8f3a-f21631b65de3:802-3-ethernet:enp46s0\n\
             Tomato:555ef293-ffdc-4718-aa95-cc1a47dc7dde:802-11-wireless:wlp48s0\n\
             tailscale0:e804671e-41ed-410b-989f-bee30ac720aa:tun:tailscale0\n\
             SpectrumSetup-4A:31eb5917-6931-4013-b90d-628645029e11:802-11-wireless:\n",
        )
    }

    #[test]
    fn saved_networks_by_their_network_not_their_name() {
        let profile = |name: &str, uuid: &str, device: &str, ssid: Option<&str>| Profile {
            name: name.into(),
            uuid: uuid.into(),
            kind: "802-11-wireless".into(),
            device: device.into(),
            ssid: ssid.map(String::from),
        };
        let profiles = vec![
            profile("Home", "u-old", "", Some("Home")),
            profile("Home (new)", "u-new", "wlan0", Some("Home")),
            profile("Upstairs", "u-up", "", None),
        ];
        // The one that is up wins over an older one for the same network.
        assert_eq!(profile_for(&profiles, "Home").unwrap().uuid, "u-new");
        // Without the network read, the name stands in for it.
        assert_eq!(profile_for(&profiles, "Upstairs").unwrap().uuid, "u-up");
        assert!(profile_for(&profiles, "Home (new)").is_none());
        let list = parse_wifi_list(" :Home:70:WPA2\n", &profiles);
        assert_eq!(list[0].saved.as_deref(), Some("u-new"));
    }

    #[test]
    fn terse_fields_are_unescaped() {
        assert_eq!(split_terse(r" :Tomato:DC\:08\:DA\:A4\:0C\:86:50"), vec![" ", "Tomato", "DC:08:DA:A4:0C:86", "50"]);
        assert_eq!(split_terse(r"a\\b:"), vec![r"a\b", ""]);
        assert_eq!(split_terse(""), vec![""]);
    }

    #[test]
    fn wifi_list_is_one_entry_per_network_in_use_first() {
        let list = parse_wifi_list(WIFI_LIST, &profiles());
        let names: Vec<&str> = list.iter().map(|wifi| wifi.ssid.as_str()).collect();
        assert_eq!(names, vec!["Tomato", "SpectrumSetup-4A", "Verizon_7PD7ZT", "Coffee : Guest", "Spectrum Mobile", r"Back\slash"]);
        // Tomato is seen through two access points: in use through one,
        // strongest through the other.
        let tomato = &list[0];
        assert!(tomato.in_use);
        assert_eq!(tomato.signal, 71);
        assert_eq!(tomato.saved.as_deref(), Some("555ef293-ffdc-4718-aa95-cc1a47dc7dde"));
        assert!(tomato.secured());
        let coffee = list.iter().find(|wifi| wifi.ssid == "Coffee : Guest").unwrap();
        assert!(!coffee.secured());
        assert!(list.iter().find(|wifi| wifi.ssid == "Spectrum Mobile").unwrap().enterprise());
    }

    #[test]
    fn wpa3_only_networks() {
        let wifi = |security: &str| Wifi { ssid: String::new(), signal: 50, security: security.into(), in_use: false, saved: None };
        assert!(wifi("WPA3").wpa3_only());
        assert!(!wifi("WPA2 WPA3").wpa3_only());
        assert!(!wifi("WPA2").wpa3_only());
        assert!(!wifi("").wpa3_only());
    }

    #[test]
    fn signal_bars() {
        let bars = |signal| Wifi { ssid: String::new(), signal, security: String::new(), in_use: false, saved: None }.bars();
        assert_eq!([bars(0), bars(19), bars(20), bars(44), bars(45), bars(70), bars(100)], [1, 1, 2, 2, 3, 4, 4]);
    }

    #[test]
    fn devices_and_their_state() {
        let devices = parse_devices(
            "enp46s0:ethernet:connected:Wired connection 1\n\
             wlp48s0:wifi:connected:Tomato\n\
             tailscale0:tun:connected (externally):tailscale0\n\
             p2p-dev-wlp48s0:wifi-p2p:disconnected:\n",
        );
        assert_eq!(devices.len(), 4);
        assert_eq!(devices[0], Device { name: "enp46s0".into(), kind: "ethernet".into(), state: "connected".into(), connection: "Wired connection 1".into() });
        assert!(devices[1].connected());
        assert!(!devices[2].connected());
        assert_eq!(devices[3].connection, "");
    }

    #[test]
    fn device_details() {
        let details = parse_details(
            "GENERAL.HWADDR:D8:BB:C1:AE:AB:02\nIP4.ADDRESS[1]:192.168.1.17/24\nIP4.ADDRESS[2]:10.0.0.2/8\n\
             IP4.GATEWAY:192.168.1.1\nIP4.DNS[1]:192.168.1.1\nIP4.DNS[2]:1.1.1.1\nCAPABILITIES.SPEED:1000 Mb/s\n",
        );
        assert_eq!(details.hardware.as_deref(), Some("D8:BB:C1:AE:AB:02"));
        assert_eq!(details.address.as_deref(), Some("192.168.1.17"));
        assert_eq!(details.gateway.as_deref(), Some("192.168.1.1"));
        assert_eq!(details.dns, vec!["192.168.1.1", "1.1.1.1"]);
        assert_eq!(details.speed.as_deref(), Some("1000 Mb/s"));
        let unknown = parse_details("IP4.GATEWAY:\nCAPABILITIES.SPEED:unknown\nGENERAL.HWADDR:--\n");
        assert_eq!(unknown, Details::default());
    }

    #[test]
    fn radio_switches() {
        assert_eq!(parse_radio("enabled:enabled:missing:enabled\n"), (true, true));
        assert_eq!(parse_radio("enabled:disabled:missing:enabled\n"), (true, false));
        assert_eq!(parse_radio(""), (false, false));
    }

    #[test]
    fn speeds_in_words() {
        assert_eq!(speed_words("1000 Mb/s"), "1 Gbps");
        assert_eq!(speed_words("2500 Mb/s"), "2.5 Gbps");
        assert_eq!(speed_words("29 Mb/s"), "29 Mbps");
    }

    #[test]
    fn new_profile_uuid() {
        assert_eq!(
            parse_added("Connection 'Home' (6c1c2bd5-1a5b-4b5e-9a66-4f6f2b4b2f1a) successfully added.\n").as_deref(),
            Some("6c1c2bd5-1a5b-4b5e-9a66-4f6f2b4b2f1a")
        );
        assert_eq!(parse_added("Connection 'A (b)' (oops) successfully added."), None);
        assert_eq!(
            parse_added("Connection 'Cafe (5G)' (6c1c2bd5-1a5b-4b5e-9a66-4f6f2b4b2f1a) successfully added.").as_deref(),
            Some("6c1c2bd5-1a5b-4b5e-9a66-4f6f2b4b2f1a")
        );
    }

    #[test]
    fn password_goes_in_a_secrets_line() {
        assert_eq!(password_file("hunter2:yes"), "802-11-wireless-security.psk:hunter2:yes\n");
        // Spaces (kept at either end) and backslashes arrive as typed.
        assert_eq!(password_file(" a\\b c "), "802-11-wireless-security.psk:\\ a\\\\b\\ c\\ \n");
    }

    #[test]
    fn join_errors_in_words() {
        assert_eq!(join_error("Connection activation failed: Secrets were required, but not provided"), "That password did not work");
        assert_eq!(join_error("No network with SSID 'x' found"), "That network is out of range");
        assert_eq!(join_error("something else"), "something else");
    }

    #[test]
    fn only_wifi_online() {
        let device = |kind: &str, state: &str| Some(Device { name: kind.into(), kind: kind.into(), state: state.into(), connection: String::new() });
        let mut network = Network { wifi_device: device("wifi", "connected"), ethernet: device("ethernet", "connected"), ..Default::default() };
        assert!(!network.only_wifi_online());
        network.ethernet = device("ethernet", "unavailable");
        assert!(network.only_wifi_online());
        network.wifi_device = device("wifi", "disconnected");
        assert!(!network.only_wifi_online());
    }

    #[test]
    fn bad_nmcli_output_never_panics() {
        let profiles = profiles();
        let sample = format!("{WIFI_LIST}\nwlp48s0:wifi:connected:Upstairs\nUpstairs:6c1c0b6e-0000-4000-8000-000000000000:802-11-wireless:wlp48s0\nGENERAL.HWADDR:AA\\:BB\nIP4.ADDRESS[1]:192.168.1.5/24\nIP4.GATEWAY:192.168.1.1\nIP4.DNS[1]:1.1.1.1\nWIFI-PROPERTIES.SPEED:866 Mb/s\nenabled\nenabled\nConnection 'Cafe (5G)' (6c1c0b6e-0000-4000-8000-000000000000) successfully added.\n");
        for text in crate::fuzz::texts(&sample) {
            split_terse(&text);
            parse_wifi_list(&text, &profiles);
            parse_devices(&text);
            parse_profiles(&text);
            parse_details(&text);
            parse_radio(&text);
            speed_words(&text);
            parse_added(&text);
            join_error(&text);
            password_fits(&text);
            password_file(&text);
        }
    }
}
