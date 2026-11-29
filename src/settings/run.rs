//! Running the system's own tools (nmcli, bluetoothctl, wpctl, wlr-randr,
//! systemctl) for the Settings page.
//!
//! Reading is always allowed. Anything that changes the machine goes through
//! `change`, which a test copy (`MOLCAJETE_DRY_LAUNCH`) only logs: a hidden
//! copy taking screenshots must never turn off the Wi-Fi or shut the machine
//! down.

use std::{
    io::Write,
    process::{Command, Stdio},
};

/// Runs `program` with `args` and returns what it printed, or what went
/// wrong. Output is in English whatever the locale, since it is parsed.
pub fn read(program: &str, args: &[&str]) -> Result<String, String> {
    output(program, args, None)
}

/// Runs a command that changes the machine, with `input` on its standard
/// input. A test copy only says what it would have run.
pub fn change(program: &str, args: &[&str], input: Option<&str>) -> Result<String, String> {
    if dry() {
        eprintln!("molcajete: settings would run: {program} {}", shown(args));
        return Ok(String::new());
    }
    output(program, args, input)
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
    let out = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("{program}: {error}"))?;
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

fn output(program: &str, args: &[&str], input: Option<&str>) -> Result<String, String> {
    let mut child = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("{program}: {error}"))?;
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        let _ = stdin.write_all(input.as_bytes());
    }
    let out = child.wait_with_output().map_err(|error| format!("{program}: {error}"))?;
    let stdout = strip_ansi(&String::from_utf8_lossy(&out.stdout));
    if out.status.success() {
        Ok(stdout)
    } else {
        let stderr = strip_ansi(&String::from_utf8_lossy(&out.stderr));
        let said = stderr.lines().chain(stdout.lines()).map(str::trim).find(|line| !line.is_empty());
        Err(said.map(clean_error).unwrap_or_else(|| format!("{program} failed")))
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
    fn passwords_are_not_logged() {
        assert_eq!(shown(&["dev", "wifi", "connect", "Home", "password", "hunter2"]), "dev wifi connect Home password ••••");
    }
}
