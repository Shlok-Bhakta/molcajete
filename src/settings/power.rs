//! Power: the battery and its charge limit, the laptop's performance mode
//! (MSI's embedded controller, through the msi-ec driver), and sleep,
//! restart and turn off through systemd.
//!
//! The charge limit and the performance mode are files in /sys that only
//! root may write unless the system's configuration lets this user; when it
//! does not, the page says so instead of failing quietly.

use std::{fs, io::ErrorKind, path::PathBuf};

use super::{run, stats};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Power {
    pub battery: Option<stats::Battery>,
    pub plugged_in: Option<bool>,
    /// Where charging stops, in percent, and the file that holds it when
    /// this user may write it.
    pub charge_limit: Option<u8>,
    pub charge_limit_file: Option<PathBuf>,
    /// msi-ec's "shift mode" (eco, comfort, turbo...) and the ones on offer,
    /// which are empty when this user may not change it.
    pub performance: Option<String>,
    pub performance_modes: Vec<String>,
    /// What logind says about sleeping: "yes", "no", "challenge" (needs a
    /// password), "na" (not supported).
    pub can_sleep: String,
}

pub const CHARGE_LIMITS: [u8; 4] = [50, 60, 80, 100];

/// The limits to choose from: the usual ones, and the one set now if it is
/// another (set outside the home screen), so the row shows what it is.
pub fn limit_choices(current: u8) -> Vec<u8> {
    let mut limits = CHARGE_LIMITS.to_vec();
    if !limits.contains(&current) {
        limits.push(current);
        limits.sort_unstable();
    }
    limits
}

const MSI_EC: &str = "/sys/devices/platform/msi-ec";

pub fn read() -> Power {
    let supplies: Vec<PathBuf> =
        fs::read_dir("/sys/class/power_supply").into_iter().flatten().flatten().map(|entry| entry.path()).collect();
    // The machine's own battery, not a controller's (see `parse_battery`).
    let found = supplies.iter().find_map(|path| Some((path, stats::parse_battery(&fs::read_to_string(path.join("uevent")).ok()?)?)));
    let (battery_dir, battery) = (found.as_ref().map(|(path, _)| *path), found.map(|(_, battery)| battery));
    let plugged_in = supplies
        .iter()
        .find(|path| read_trim(&path.join("type")).as_deref() == Some("Mains"))
        .and_then(|path| read_trim(&path.join("online")))
        .map(|online| online == "1");
    let limit_path = battery_dir.map(|path| path.join("charge_control_end_threshold"));
    let charge_limit = limit_path.as_ref().and_then(|path| read_trim(path)?.parse().ok());
    let charge_limit_file = limit_path.filter(|path| writable(path));
    let shift = PathBuf::from(MSI_EC).join("shift_mode");
    let performance = read_trim(&shift);
    let performance_modes = if writable(&shift) {
        parse_modes(&read_trim(&PathBuf::from(MSI_EC).join("available_shift_modes")).unwrap_or_default())
    } else {
        Vec::new()
    };
    Power { battery, plugged_in, charge_limit, charge_limit_file, performance, performance_modes, can_sleep: can("CanSuspend") }
}

/// Whether this user may write a file (a test copy pretends it may).
fn writable(path: &std::path::Path) -> bool {
    let Ok(name) = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()) else { return false };
    path.exists() && (run::dry() || unsafe { libc::access(name.as_ptr(), libc::W_OK) } == 0)
}

fn read_trim(path: &std::path::Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|text| text.trim().to_string())
}

/// msi-ec lists modes one per line.
pub fn parse_modes(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_string).collect()
}

/// Whether this machine may go to sleep (its configuration can forbid it),
/// or `None` when logind could not be asked.
pub fn sleep_allowed() -> Option<bool> {
    let out = run::read(
        "busctl",
        &["call", "org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager", "CanSuspend"],
    )
    .ok()?;
    Some(!matches!(parse_busctl_string(&out)?.as_str(), "no" | "na"))
}

/// Asks logind whether an action is allowed: "yes", "no", "challenge", "na".
fn can(what: &str) -> String {
    let out = run::read(
        "busctl",
        &["call", "org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager", what],
    )
    .unwrap_or_default();
    parse_busctl_string(&out).unwrap_or_else(|| "na".into())
}

/// `s "yes"` from busctl.
pub fn parse_busctl_string(text: &str) -> Option<String> {
    let rest = text.trim().strip_prefix("s ")?;
    Some(rest.trim_matches('"').to_string())
}

/// The words for each performance mode.
pub fn performance_words(mode: &str) -> String {
    match mode {
        "eco" => "Quiet and cool".into(),
        "comfort" => "Balanced".into(),
        "sport" => "Fast".into(),
        "turbo" => "Fastest, loudest".into(),
        other => other.to_string(),
    }
}

/// What a failed write to /sys means.
fn write_error(error: std::io::Error) -> String {
    match error.kind() {
        ErrorKind::PermissionDenied => "Needs permission from the system's configuration".into(),
        _ => error.to_string(),
    }
}

fn write_sys(path: &std::path::Path, value: &str) -> Result<String, String> {
    if run::dry() {
        eprintln!("molcajete: settings would write {value} to {}", path.display());
        return Ok(String::new());
    }
    fs::write(path, value).map(|_| String::new()).map_err(write_error)
}

pub fn set_charge_limit(file: &std::path::Path, percent: u8) -> Result<String, String> {
    write_sys(file, &percent.to_string())
}

pub fn set_performance(mode: &str) -> Result<String, String> {
    write_sys(&PathBuf::from(MSI_EC).join("shift_mode"), mode)
}

pub fn sleep() -> Result<String, String> {
    // The TV goes off first, while the network is still up (tv.rs).
    crate::tv::turn_off_and_wait(std::time::Duration::from_secs(20));
    run::change("systemctl", &["suspend"], None)
}

pub fn restart() -> Result<String, String> {
    run::change("systemctl", &["reboot"], None)
}

pub fn turn_off() -> Result<String, String> {
    crate::tv::turn_off_and_wait(std::time::Duration::from_secs(20));
    run::change("systemctl", &["poweroff"], None)
}

/// How the charge limit is doing, for its row: the value, and the small
/// print when there is something to say. The limit only stops charging; it
/// never drains the battery, so a battery that was fuller before the limit
/// was set stays there until it runs on battery.
pub fn limit_words(limit: u8, battery: Option<&stats::Battery>) -> (String, Option<String>) {
    let Some(battery) = battery else { return (format!("{limit}%"), None) };
    let percent = (battery.charge * 100.).round() as u32;
    if percent > limit as u32 && battery.status == "Charging" {
        return ("Not working".into(), Some(format!("Set to {limit}%, but it is still charging at {percent}%")));
    }
    // On battery it is going down anyway; only on the charger does it hold.
    if percent > limit as u32 && battery.status != "Discharging" {
        return (format!("{limit}%"), Some(format!("Not charging. It stays at {percent}% until it runs on battery")));
    }
    (format!("{limit}%"), None)
}

/// "99%, plugged in, not charging".
pub fn battery_words(battery: &stats::Battery, plugged_in: Option<bool>) -> String {
    let percent = (battery.charge * 100.).round() as u32;
    let plug = match plugged_in {
        Some(true) => ", plugged in",
        Some(false) => ", on battery",
        None => "",
    };
    let status = match battery.status.as_str() {
        "Charging" => ", charging",
        "Not charging" => ", not charging",
        "Full" => ", full",
        _ => "",
    };
    format!("{percent}%{plug}{status}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logind_answers() {
        assert_eq!(parse_busctl_string("s \"challenge\"\n").as_deref(), Some("challenge"));
        assert_eq!(parse_busctl_string("s \"no\"").as_deref(), Some("no"));
        assert_eq!(parse_busctl_string("Call failed: Access denied"), None);
    }

    #[test]
    fn modes_one_per_line() {
        assert_eq!(parse_modes("eco\ncomfort\nturbo\n"), vec!["eco", "comfort", "turbo"]);
        assert!(parse_modes("").is_empty());
    }

    #[test]
    fn charge_limit_in_words() {
        let battery = |charge: f32, status: &str| stats::Battery { charge, status: status.into(), watts: None };
        // Above the limit and holding: the limit works, it just does not drain.
        assert_eq!(
            limit_words(60, Some(&battery(0.98, "Not charging"))),
            ("60%".into(), Some("Not charging. It stays at 98% until it runs on battery".into()))
        );
        // Above the limit and still charging: it is not being applied.
        assert_eq!(
            limit_words(60, Some(&battery(0.98, "Charging"))),
            ("Not working".into(), Some("Set to 60%, but it is still charging at 98%".into()))
        );
        assert_eq!(limit_words(60, Some(&battery(0.55, "Charging"))), ("60%".into(), None));
        assert_eq!(limit_words(60, Some(&battery(0.98, "Discharging"))), ("60%".into(), None));
        assert_eq!(limit_words(60, None), ("60%".into(), None));
    }

    #[test]
    fn battery_in_words() {
        let battery = stats::Battery { charge: 0.594, status: "Not charging".into(), watts: None };
        assert_eq!(battery_words(&battery, Some(true)), "59%, plugged in, not charging");
        let battery = stats::Battery { charge: 1., status: "Discharging".into(), watts: None };
        assert_eq!(battery_words(&battery, Some(false)), "100%, on battery");
    }

    #[test]
    fn bad_power_output_never_panics() {
        for text in crate::fuzz::texts("eco\ncomfort\nturbo\ns \"challenge\"\n") {
            parse_modes(&text);
            parse_busctl_string(&text);
            performance_words(&text);
        }
    }
}
