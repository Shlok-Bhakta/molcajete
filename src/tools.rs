//! Running other programs without trusting them to finish. `wlrctl`,
//! `nmcli` and `tailscale` can all hang (a compositor or daemon that stops
//! answering), and some are run on threads the home screen cannot do
//! without: the window watcher, or the interface thread while it starts. A
//! hang there left a black screen for good.

use std::{
    io::Read,
    os::unix::process::CommandExt,
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

/// Runs `command` and waits at most `limit` for it, with what it prints on
/// standard output. One still running then is killed, with anything it
/// started, and counts as no answer (`None`), as does one that would not
/// start.
pub fn output_within(command: &mut Command, limit: Duration) -> Option<Output> {
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).process_group(0).spawn().ok()?;
    // Read on a thread of its own, so the wait can end.
    let mut stdout = child.stdout.take()?;
    let reading = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        out
    });
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(Output { status, stdout: reading.join().unwrap_or_default(), stderr: Vec::new() }),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                // SAFETY: kill only sends a signal, to the group this child leads.
                unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// Runs a shell command, waiting at most `limit`; see `output_within`.
pub fn sh_within(command: &str, limit: Duration) -> Option<Output> {
    output_within(Command::new("sh").arg("-c").arg(command), limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_that_answers_is_heard() {
        let out = sh_within("echo hello", Duration::from_secs(5)).unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"hello\n");
    }

    #[test]
    fn one_that_hangs_is_given_up_on_and_killed_with_what_it_started() {
        let started = Instant::now();
        // The shell's child would hold the output open if only the shell died.
        assert!(sh_within("sleep 30; echo late", Duration::from_millis(200)).is_none());
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn one_that_cannot_start_is_no_answer() {
        assert!(output_within(&mut Command::new("/nonexistent/program"), Duration::from_secs(1)).is_none());
    }
}
