//! Running the system's own tools (nmcli, bluetoothctl, wpctl, wlr-randr,
//! systemctl) for the Settings page.
//!
//! Reading is always allowed. Anything that changes the machine goes through
//! `change`, which a test copy (`MOLCAJETE_DRY_LAUNCH`) only logs: a hidden
//! copy taking screenshots must never turn off the Wi-Fi or shut the machine
//! down.

use std::{
    io::{Read, Write},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// The longest a read may take. bluetoothctl waits for ever for a bluetoothd
/// that is not running, and the page reads everything on one thread: one
/// read that never ends would leave every section as it was first read.
const READ_TIME: Duration = Duration::from_secs(15);

/// Runs `program` with `args` and returns what it printed, or what went
/// wrong. Output is in English whatever the locale, since it is parsed.
pub fn read(program: &str, args: &[&str]) -> Result<String, String> {
    output(program, args, None, Some(READ_TIME))
}

/// Runs a command that changes the machine, with `input` on its standard
/// input. A test copy only says what it would have run.
pub fn change(program: &str, args: &[&str], input: Option<&str>) -> Result<String, String> {
    if dry() {
        eprintln!("molcajete: settings would run: {program} {}", shown(args));
        return Ok(String::new());
    }
    output(program, args, input, None)
}

/// A change that is given up on, and stopped, after `limit`: the error then
/// is `did_not_answer(program)`.
pub fn change_within(program: &str, args: &[&str], limit: Duration) -> Result<String, String> {
    if dry() {
        eprintln!("molcajete: settings would run: {program} {}", shown(args));
        return Ok(String::new());
    }
    output(program, args, None, Some(limit))
}

/// What a command given up on after its time limit says.
pub fn did_not_answer(program: &str) -> String {
    format!("{program} did not answer")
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

/// `limit`: how long to wait before giving up on it and stopping it.
fn output(program: &str, args: &[&str], input: Option<&str>, limit: Option<Duration>) -> Result<String, String> {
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
    let out = match limit {
        None => child.wait_with_output(),
        Some(limit) => {
            // What it prints is read on threads, so the wait can end.
            let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
            let (send, receive) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let errors = std::thread::spawn(move || all(stderr));
                let out = all(stdout);
                let _ = send.send((out, errors.join().unwrap_or_default()));
            });
            let deadline = Instant::now() + limit;
            // Done printing is not done: it may close its output and go on.
            let finished = receive.recv_timeout(limit).ok().and_then(|(stdout, stderr)| loop {
                match child.try_wait() {
                    Ok(Some(status)) => break Some(Ok(std::process::Output { status, stdout, stderr })),
                    Err(error) => break Some(Err(error)),
                    Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
                    Ok(None) => break None,
                }
            });
            match finished {
                Some(out) => out,
                None => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(did_not_answer(program));
                }
            }
        }
    }
    .map_err(|error| format!("{program}: {error}"))?;
    let stdout = strip_ansi(&String::from_utf8_lossy(&out.stdout));
    if out.status.success() {
        Ok(stdout)
    } else {
        let stderr = strip_ansi(&String::from_utf8_lossy(&out.stderr));
        let said = stderr.lines().chain(stdout.lines()).map(str::trim).find(|line| !line.is_empty());
        Err(said.map(clean_error).unwrap_or_else(|| format!("{program} failed")))
    }
}

/// Everything a pipe gives until it closes.
fn all(pipe: Option<impl Read>) -> Vec<u8> {
    let mut text = Vec::new();
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_end(&mut text);
    }
    text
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
    fn a_read_that_never_ends_gives_up() {
        let start = Instant::now();
        let limit = Some(Duration::from_millis(200));
        assert_eq!(output("sleep", &["30"], None, limit), Err("sleep did not answer".into()));
        assert!(start.elapsed() < Duration::from_secs(5));
        assert_eq!(output("echo", &["hi"], None, limit).as_deref(), Ok("hi\n"));
        // Closing its output first does not make it done.
        let start = Instant::now();
        assert_eq!(output("sh", &["-c", "exec >&- 2>&-; exec sleep 30"], None, limit), Err("sh did not answer".into()));
        assert!(start.elapsed() < Duration::from_secs(5));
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
