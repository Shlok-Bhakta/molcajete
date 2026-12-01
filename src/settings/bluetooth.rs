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
use crate::icons::Icon;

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

/// The drawing for a kind of device (`Device::kind`).
pub fn icon(kind: &str) -> Icon {
    match kind {
        "Controller" => Icon::Gamepad,
        "Headphones" => Icon::Headphones,
        "Speaker" => Icon::Speaker,
        "Keyboard" => Icon::Keyboard,
        "Mouse" => Icon::Mouse,
        "Tablet" => Icon::Tablet,
        "Phone" => Icon::Phone,
        "Computer" => Icon::Laptop,
        "Screen" => Icon::Monitor,
        _ => Icon::Bluetooth,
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

/// The scans running. A scan lasts as long as the bluetoothctl that asked
/// for it, so each is a child kept here until it ends. Usually one; two
/// while a longer one takes over (`keep_scanning`).
fn scan_children() -> &'static Mutex<Vec<Child>> {
    static SCANS: OnceLock<Mutex<Vec<Child>>> = OnceLock::new();
    SCANS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Forgets the scans that have ended; true if one still runs.
fn any_running(scans: &mut Vec<Child>) -> bool {
    scans.retain_mut(|child| child.try_wait().ok().flatten().is_none());
    !scans.is_empty()
}

/// Looks for devices for `seconds`, unless a scan is already running.
/// Scanning changes nothing, so a test copy may do it too.
pub fn scan(seconds: u32) -> Result<(), String> {
    start_scan(seconds, false)
}

/// Looks for devices for `seconds` from now, also when a scan is already
/// running (it may end sooner): pairing needs the device seen throughout.
pub fn keep_scanning(seconds: u32) -> Result<(), String> {
    start_scan(seconds, true)
}

fn start_scan(seconds: u32, longer: bool) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    let mut scans = scan_children().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if any_running(&mut scans) && !longer {
        return Ok(());
    }
    let mut command = Command::new("bluetoothctl");
    command
        .args(["--timeout", &seconds.to_string(), "scan", "on"])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Dies with the home screen, which normally stops it on leaving the
    // page but not after a crash (health.rs ends the process at once): a
    // scan left behind keeps BlueZ looking for half a minute.
    // SAFETY: prctl is async-signal-safe and touches nothing shared.
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(&mut command, || {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let child = command
        .spawn()
        .map_err(|error| format!("bluetoothctl: {error}"))?;
    // A scan already running is left to run out by itself: BlueZ keeps
    // looking while any of them asks, so the devices stay in sight as long
    // as the new one has started before the old one ends (it has seconds).
    scans.push(child);
    Ok(())
}

/// Whether our scan is still running.
pub fn scanning() -> bool {
    any_running(&mut scan_children().lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
}

/// Stops the scan (the Settings page closed).
pub fn stop_scan() {
    let mut scans = scan_children().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    for mut child in scans.drain(..) {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Whether bluetoothctl answered that it was already done: a line of its own
/// like "Failed to pair: org.bluez.Error.AlreadyExists", never just the words
/// somewhere (a nearby device can be named anything).
fn already(out: &str) -> bool {
    out.lines().map(str::trim).any(|line| {
        line.starts_with("Failed to")
            && (line.ends_with("org.bluez.Error.AlreadyExists") || line.ends_with("org.bluez.Error.AlreadyConnected"))
    })
}

/// Whether bluetoothctl's output says it worked: it has to say so (`worked`,
/// or that it already had), since a run that timed out exits 0 too. When
/// not, the line starting "Failed", or `otherwise`.
pub fn outcome(out: &str, worked: &str, otherwise: &str) -> Result<String, String> {
    if out.contains(worked) || already(out) {
        return Ok(String::new());
    }
    let failed = out.lines().map(str::trim).find(|line| line.starts_with("Failed"));
    Err(failed.unwrap_or(otherwise).to_string())
}

/// Where a pairing is, as one bluetoothctl works through it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    /// Waiting for its agent to be registered.
    Agent,
    Pair,
    Trust,
    Connect,
}

/// What to do next in a pairing.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Wait,
    Send(String),
    Done(Result<String, String>),
}

/// Pairing, trusting and connecting a device in one interactive
/// bluetoothctl, so its agent stays registered throughout: a Bluetooth LE
/// controller can ask for a confirmation even when it needs no PIN, and
/// with no agent that fails. Fed everything bluetoothctl has printed so
/// far, it says what to type next.
pub struct Pairing {
    address: String,
    stage: Stage,
    /// Where the current stage's output starts.
    from: usize,
    /// How many yes/no questions have been answered.
    answered: usize,
}

impl Pairing {
    pub fn new(address: &str) -> Pairing {
        Pairing { address: address.to_string(), stage: Stage::Agent, from: 0, answered: 0 }
    }

    fn next_stage(&mut self, stage: Stage, out: &str, command: &str) -> Step {
        self.stage = stage;
        self.from = out.len();
        Step::Send(format!("{command} {}", self.address))
    }

    pub fn step(&mut self, out: &str) -> Step {
        // Any question from the agent (pairing, a passkey to confirm, a
        // service to allow) is answered yes: the user picked this device.
        let questions = out.matches("(yes/no)").count();
        if questions > self.answered {
            self.answered = questions;
            return Step::Send("yes".into());
        }
        // Only whole lines: a read can end halfway through "Failed to pair:
        // org.bluez.Error.AlreadyExists".
        // Output that is not this one grown (never from bluetoothctl) starts
        // over rather than be cut mid-letter.
        let now = out.get(self.from..).unwrap_or(out);
        let now = &now[..now.rfind('\n').map_or(0, |end| end + 1)];
        let failed = || now.lines().map(str::trim).find(|line| line.contains("Failed")).map(str::to_string);
        match self.stage {
            Stage::Agent if now.contains("Agent registered") => self.next_stage(Stage::Pair, out, "pair"),
            Stage::Agent => Step::Wait,
            Stage::Pair if now.contains("Pairing successful") || already(now) => {
                self.next_stage(Stage::Trust, out, "trust")
            }
            Stage::Trust if now.contains("trust succeeded") || now.contains("Failed to set trusted") => {
                self.next_stage(Stage::Connect, out, "connect")
            }
            Stage::Connect if now.contains("Connection successful") || already(now) => Step::Done(Ok(String::new())),
            Stage::Pair | Stage::Connect => failed().map_or(Step::Wait, |line| Step::Done(Err(line))),
            Stage::Trust => Step::Wait,
        }
    }
}

/// Pairs with a device found nearby, then trusts and connects it.
pub fn pair(address: &str) -> Result<String, String> {
    if run::dry() {
        eprintln!("molcajete: settings would pair with {address}");
        return Ok(String::new());
    }
    use std::io::{Read, Write};
    let mut child = Command::new("bluetoothctl")
        .args(["--agent", "NoInputNoOutput"])
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("bluetoothctl: {error}"))?;
    let mut stdin = child.stdin.take().ok_or("bluetoothctl: no input")?;
    let mut stdout = child.stdout.take().ok_or("bluetoothctl: no output")?;
    // Its questions end without a newline, so it is read in pieces.
    let printed = std::sync::Arc::new(Mutex::new(String::new()));
    let reader = printed.clone();
    let _ = std::thread::Builder::new().name("bluetooth-pair".into()).spawn(move || {
        let mut buffer = [0u8; 1024];
        while let Ok(read) = stdout.read(&mut buffer) {
            if read == 0 {
                break;
            }
            reader.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push_str(&String::from_utf8_lossy(&buffer[..read]));
        }
    });
    let mut pairing = Pairing::new(address);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let result = loop {
        let out = run::strip_ansi(&printed.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        match pairing.step(&out) {
            Step::Send(line) => {
                if writeln!(stdin, "{line}").is_err() {
                    break Err("bluetoothctl stopped".to_string());
                }
            }
            Step::Done(result) => break result,
            Step::Wait if std::time::Instant::now() >= deadline => {
                break Err(match pairing.stage {
                    Stage::Agent | Stage::Pair => "Pairing did not finish. Is it in pairing mode?",
                    _ => "It did not connect. Is it on and nearby?",
                }
                .to_string());
            }
            Step::Wait => std::thread::sleep(std::time::Duration::from_millis(100)),
        }
    };
    let _ = writeln!(stdin, "quit");
    drop(stdin);
    std::thread::sleep(std::time::Duration::from_millis(300));
    let _ = child.kill();
    let _ = child.wait();
    result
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

    /// Runs a pairing over a made-up transcript: each entry is what
    /// bluetoothctl prints after the line before was typed.
    fn pair_through(answers: &[&str]) -> (Vec<String>, Step) {
        let mut pairing = Pairing::new("F4:6A:00:00:00:01");
        let mut out = String::new();
        let mut typed = Vec::new();
        for answer in answers {
            out.push_str(answer);
            match pairing.step(&out) {
                Step::Send(line) => typed.push(line),
                Step::Wait => {}
                done => return (typed, done),
            }
        }
        let last = pairing.step(&out);
        (typed, last)
    }

    #[test]
    fn pairs_trusts_and_connects_answering_its_question() {
        let (typed, last) = pair_through(&[
            "Agent registered\n[bluetooth]# ",
            "Attempting to pair with F4:6A:00:00:00:01\n[agent] Accept pairing (yes/no): ",
            "[CHG] Device F4:6A:00:00:00:01 Paired: yes\nPairing successful\n",
            "[CHG] Device F4:6A:00:00:00:01 Trusted: yes\nChanging F4:6A:00:00:00:01 trust succeeded\n",
            "Attempting to connect to F4:6A:00:00:00:01\nConnection successful\n",
        ]);
        assert_eq!(typed, vec!["pair F4:6A:00:00:00:01", "yes", "trust F4:6A:00:00:00:01", "connect F4:6A:00:00:00:01"]);
        assert_eq!(last, Step::Done(Ok(String::new())));
    }

    #[test]
    fn a_failed_pairing_says_why() {
        let (typed, last) = pair_through(&["Agent registered\n", "Attempting to pair with F4:6A:00:00:00:01\nFailed to pair: org.bluez.Error.AuthenticationFailed\n"]);
        assert_eq!(typed, vec!["pair F4:6A:00:00:00:01"]);
        assert_eq!(last, Step::Done(Err("Failed to pair: org.bluez.Error.AuthenticationFailed".into())));
    }

    #[test]
    fn a_line_cut_in_half_is_not_read_yet() {
        let (typed, last) = pair_through(&[
            "Agent registered\n",
            "Failed to pair: org.bluez.Err",
            "or.AlreadyExists\n",
            "Changing F4:6A:00:00:00:01 trust succeeded\n",
            "Failed to connect: org.bluez.Error.AlreadyConnected\n",
        ]);
        assert_eq!(typed, vec!["pair F4:6A:00:00:00:01", "trust F4:6A:00:00:00:01", "connect F4:6A:00:00:00:01"]);
        assert_eq!(last, Step::Done(Ok(String::new())));
    }

    #[test]
    fn a_device_named_like_an_answer_is_not_one() {
        let (_, last) = pair_through(&[
            "Agent registered\n",
            "Pairing successful\n",
            "Changing F4:6A:00:00:00:01 trust succeeded\n",
            "[NEW] Device 11:22:33:44:55:66 AlreadyConnected\n",
            "[NEW] Device 11:22:33:44:55:77 org.bluez.Error.AlreadyConnected\n",
        ]);
        assert_eq!(last, Step::Wait);
        assert!(outcome("[NEW] Device 11:22:33:44:55:77 org.bluez.Error.AlreadyExists\n", "Pairing successful", "no").is_err());
    }

    #[test]
    fn nothing_is_typed_before_the_agent_is_registered() {
        let mut pairing = Pairing::new("F4:6A:00:00:00:01");
        assert_eq!(pairing.step("[bluetooth]# "), Step::Wait);
        // An earlier "Failed" line does not end a later stage.
        let out = "Agent registered\nFailed to register something old\n";
        assert_eq!(pairing.step(out), Step::Send("pair F4:6A:00:00:00:01".into()));
        assert_eq!(pairing.step(out), Step::Wait);
    }

    #[test]
    fn addresses() {
        assert!(is_address("98:7A:14:01:02:03"));
        assert!(!is_address("98:7A:14:01:02"));
        assert!(!is_address("98:7A:14:01:02:0G"));
    }

    #[test]
    fn bad_bluetoothctl_output_never_panics() {
        let sample = format!("{SHOW}\n{INFO}\nDevice 98:7A:14:01:02:03 Xbox Wireless Controller\nAgent registered\n[agent] Confirm passkey 123456 (yes/no):\nPairing successful\nFailed to pair: org.bluez.Error.AlreadyExists\n");
        let mut pairing = Pairing::new("98:7A:14:01:02:03");
        for text in crate::fuzz::texts(&sample) {
            parse_show(&text);
            parse_devices(&text);
            parse_info("98:7A:14:01:02:03", &text).kind();
            is_address(&text);
            let _ = outcome(&text, "successful", "It did not work");
            icon(&text);
            // One pairing fed unrelated outputs in turn, longer and shorter.
            pairing.step(&text);
            Pairing::new(&text).step(&text);
        }
    }
}
