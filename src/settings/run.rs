//! Running the system's own tools (nmcli, bluetoothctl, wpctl, wlr-randr,
//! systemctl) for the Settings page.
//!
//! Reading is always allowed. Anything that changes the machine goes through
//! `change`, which a test copy (`MOLCAJETE_DRY_LAUNCH`) only logs: a hidden
//! copy taking screenshots must never turn off the Wi-Fi or shut the machine
//! down.

use std::{process::Command, time::Duration};

/// The longest a read may take. bluetoothctl waits for ever for a bluetoothd
/// that is not running, and the page reads everything on one thread: one
/// read that never ends would leave every section as it was first read.
const READ_TIME: Duration = Duration::from_secs(15);

/// The longest a change may take, past the longest any is asked to wait for
/// itself (`nmcli -w 45`, `bluetoothctl --timeout 20`). wpctl waits for ever
/// for a PipeWire that stopped answering, bluetoothctl for a bluetoothd that
/// is not running, wlr-randr for a stuck compositor: without a limit the
/// row said "Turning on…" for good, and each press left one more thread and
/// process waiting.
const CHANGE_TIME: Duration = Duration::from_secs(90);

/// Runs `program` with `args` and returns what it printed, or what went
/// wrong. Output is in English whatever the locale, since it is parsed.
pub fn read(program: &str, args: &[&str]) -> Result<String, String> {
    output(program, args, None, READ_TIME)
}

/// Runs a command that changes the machine, with `input` on its standard
/// input. A test copy only says what it would have run.
pub fn change(program: &str, args: &[&str], input: Option<&str>) -> Result<String, String> {
    if dry() {
        eprintln!("molcajete: settings would run: {program} {}", shown(args));
        return Ok(String::new());
    }
    output(program, args, input, CHANGE_TIME)
}

/// A change that is given up on, and stopped, after `limit`: the error then
/// is `did_not_answer(program)`.
pub fn change_within(program: &str, args: &[&str], limit: Duration) -> Result<String, String> {
    if dry() {
        eprintln!("molcajete: settings would run: {program} {}", shown(args));
        return Ok(String::new());
    }
    output(program, args, None, limit)
}

/// What a command given up on after its time limit says.
pub fn did_not_answer(program: &str) -> String {
    format!("{} did not answer", service(program).unwrap_or(program))
}

/// What a tool talks to, by a name for the TV.
fn service(program: &str) -> Option<&'static str> {
    match program {
        "nmcli" => Some("The network service"),
        "bluetoothctl" => Some("Bluetooth"),
        "wpctl" | "pw-dump" | "pw-cli" => Some("The sound service"),
        _ => None,
    }
}

/// The first line of what a failed tool said, in its own words; not the
/// library's, when the service it talks to is not there to be asked
/// ("dbus[241]: arguments to dbus_connection_get_object_path_data()...").
fn failure(program: &str, said: Option<&str>) -> String {
    const NOBODY: [&str; 8] = [
        "dbus[",
        "NMClient",
        "NetworkManager is not running",
        "D-Bus",
        "DBus",
        "connect to PipeWire",
        "can't connect",
        "system bus",
    ];
    match (said, service(program)) {
        (Some(said), Some(service)) if NOBODY.iter().any(|sign| said.contains(sign)) => format!("{service} is not running"),
        (Some(said), _) => clean_error(said),
        (None, _) => format!("{program} failed"),
    }
}

/// Runs a change and returns everything it printed, whether or not it says
/// it worked: bluetoothctl prints its errors on standard output and its exit
/// code does not always tell (it exits 0 when its timeout runs out). A test
/// copy gets nothing back.
pub fn change_all(program: &str, args: &[&str]) -> Result<String, String> {
    if dry() {
        eprintln!("molcajete: settings would run: {program} {}", shown(args));
        return Ok(String::new());
    }
    let out = match crate::tools::run_within(Command::new(program).args(args).env("LC_ALL", "C"), CHANGE_TIME, None) {
        Ok(out) => out,
        Err(crate::tools::Unanswered::TimedOut) => return Err(did_not_answer(program)),
        Err(crate::tools::Unanswered::NotStarted(error)) => return Err(format!("{program}: {error}")),
    };
    Ok(strip_ansi(&format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))))
}

/// Whether changes are only pretended: in a test copy, and always in the
/// unit tests, which run on the real machine.
pub fn dry() -> bool {
    cfg!(test) || crate::dry_launch()
}

/// The arguments as they would be typed, with passwords left out.
fn shown(args: &[&str]) -> String {
    let mut out = Vec::new();
    let mut hide = false;
    for arg in args {
        out.push(if hide { "••••" } else { arg });
        hide = matches!(*arg, "password" | "wifi-sec.psk");
    }
    out.join(" ")
}

/// `limit`: how long to wait before giving up on it and stopping it, with
/// everything it started (`tools::run_within`).
fn output(program: &str, args: &[&str], input: Option<&str>, limit: Duration) -> Result<String, String> {
    let mut command = Command::new(program);
    command.args(args).env("LC_ALL", "C");
    let out = match crate::tools::run_within(&mut command, limit, input.map(str::as_bytes)) {
        Ok(out) => Ok(out),
        Err(crate::tools::Unanswered::TimedOut) => return Err(did_not_answer(program)),
        Err(crate::tools::Unanswered::NotStarted(error)) => Err(error),
    }
    .map_err(|error| format!("{program}: {error}"))?;
    let stdout = strip_ansi(&String::from_utf8_lossy(&out.stdout));
    if out.status.success() {
        Ok(stdout)
    } else {
        let stderr = strip_ansi(&String::from_utf8_lossy(&out.stderr));
        let said = stderr.lines().chain(stdout.lines()).map(str::trim).find(|line| !line.is_empty());
        Err(failure(program, said))
    }
}

/// "Error: Connection activation failed: (7) Secrets were required..." reads
/// as "Connection activation failed: Secrets were required...".
fn clean_error(line: &str) -> String {
    let line = line.strip_prefix("Error: ").unwrap_or(line);
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    // Drop NetworkManager's "(7) " reason numbers.
    while let Some(start) = rest.find('(') {
        let (before, after) = rest.split_at(start);
        out.push_str(before);
        match after[1..].find(')') {
            Some(end) if after[1..=end].chars().all(|c| c.is_ascii_digit()) && end > 0 => {
                rest = after[end + 2..].trim_start();
            }
            _ => {
                out.push('(');
                rest = &after[1..];
            }
        }
    }
    out.push_str(rest);
    out.trim().trim_end_matches('.').to_string()
}

/// Removes terminal colour codes (`ESC [ ... m`) and the prompt redraws
/// bluetoothctl prints even into a pipe.
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => {
                if chars.peek() == Some(&'[') {
                    chars.next();
                    for c in chars.by_ref() {
                        if c.is_ascii_alphabetic() {
                            break;
                        }
                    }
                }
            }
            // Bluetoothctl's own prompt markers.
            '\u{1}' | '\u{2}' | '\r' => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn colour_codes_are_removed() {
        assert_eq!(strip_ansi("\u{1b}[0;94m[bluetooth]\u{1b}[0m# Device AA"), "[bluetooth]# Device AA");
        assert_eq!(strip_ansi("plain\r\n"), "plain\n");
    }

    #[test]
    fn errors_read_plainly() {
        assert_eq!(
            clean_error("Error: Connection activation failed: (7) Secrets were required, but not provided."),
            "Connection activation failed: Secrets were required, but not provided"
        );
        assert_eq!(clean_error("Failed (not really) to x"), "Failed (not really) to x");
    }

    #[test]
    fn a_service_that_is_not_there_is_named() {
        for (program, said, words) in [
            ("bluetoothctl", "dbus[241]: arguments to dbus_connection_get_object_path_data() were incorrect", "Bluetooth is not running"),
            ("nmcli", "Error: Could not create NMClient object: Could not connect: No such file or directory.", "The network service is not running"),
            ("nmcli", "Error: NetworkManager is not running.", "The network service is not running"),
            ("wpctl", "Could not connect to PipeWire", "The sound service is not running"),
            ("pw-dump", "E 13:04:24.1397 mod.rt ../src/modules/module-rt.c:215:pw_rtkit_bus_get: Failed to connect to system bus: Failed", "The sound service is not running"),
            // What it says of the thing asked for stays.
            ("nmcli", "Error: No network with SSID 'Home' found.", "No network with SSID 'Home' found"),
            ("df", "df: /x: No such file or directory", "df: /x: No such file or directory"),
        ] {
            assert_eq!(failure(program, Some(said)), words);
        }
        assert_eq!(failure("df", None), "df failed");
        assert_eq!(did_not_answer("bluetoothctl"), "Bluetooth did not answer");
    }

    #[test]
    fn a_read_that_never_ends_gives_up() {
        let start = Instant::now();
        let limit = Duration::from_millis(200);
        assert_eq!(output("sleep", &["30"], None, limit), Err("sleep did not answer".into()));
        assert!(start.elapsed() < Duration::from_secs(5));
        assert_eq!(output("echo", &["hi"], None, limit).as_deref(), Ok("hi\n"));
        // Closing its output first does not make it done.
        let start = Instant::now();
        assert_eq!(output("sh", &["-c", "exec >&- 2>&-; exec sleep 30"], None, limit), Err("sh did not answer".into()));
        assert!(start.elapsed() < Duration::from_secs(5));
        // A change's input (a Wi-Fi password) still reaches it.
        assert_eq!(output("cat", &[], Some("hunter2"), limit).as_deref(), Ok("hunter2"));
    }

    #[test]
    fn passwords_are_not_logged() {
        assert_eq!(shown(&["dev", "wifi", "connect", "Home", "password", "hunter2"]), "dev wifi connect Home password ••••");
    }

    #[test]
    fn bad_error_text_never_panics() {
        for text in crate::fuzz::texts("Error: Connection activation failed: (7) Secrets were required (\u{1b}[31mred\u{1b}[0m) ()(12x) (é)") {
            clean_error(&text);
            strip_ansi(&text);
        }
    }
}
