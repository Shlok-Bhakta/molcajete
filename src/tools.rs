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

/// A thread of its own that runs jobs one at a time, in the order they are
/// sent, so two that arrive together never overlap or overtake each other.
/// With `latest_only`, jobs that piled up while one ran are skipped but for
/// the newest: only the last word counts (a cast, say). The thread ends when
/// every sender is gone.
pub fn serial<T: Send + 'static>(name: &str, latest_only: bool, mut run: impl FnMut(T) + Send + 'static) -> std::sync::mpsc::Sender<T> {
    let (send, receive) = std::sync::mpsc::channel::<T>();
    let _ = std::thread::Builder::new().name(name.into()).spawn(move || {
        while let Ok(mut job) = receive.recv() {
            if latest_only {
                while let Ok(newer) = receive.try_recv() {
                    job = newer;
                }
            }
            run(job);
        }
    });
    send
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
    fn jobs_sent_together_run_one_at_a_time_in_order() {
        // The first is slow, as a focus request waiting on the compositor
        // is; a second sent right after must neither overlap nor overtake it
        // (two threads let it do both).
        let done = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = done.clone();
        let jobs = serial("test-serial", false, move |(name, wait): (&str, u64)| {
            seen.lock().unwrap().push(format!("{name} start"));
            std::thread::sleep(Duration::from_millis(wait));
            seen.lock().unwrap().push(format!("{name} end"));
        });
        jobs.send(("video forward", 80)).unwrap();
        jobs.send(("home forward", 0)).unwrap();
        drop(jobs);
        let deadline = Instant::now() + Duration::from_secs(5);
        while done.lock().unwrap().len() < 4 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(*done.lock().unwrap(), ["video forward start", "video forward end", "home forward start", "home forward end"]);
    }

    #[test]
    fn with_latest_only_a_burst_comes_down_to_its_last_word() {
        // Two casts within milliseconds of each other while YouTube is still
        // restarting for an earlier one: only the newest is opened.
        let (gate_send, gate) = std::sync::mpsc::channel::<()>();
        let gate = std::sync::Mutex::new(gate);
        let done = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = done.clone();
        let casts = serial("test-latest", true, move |code: u32| {
            if code == 1 {
                let _ = gate.lock().unwrap().recv();
            }
            seen.lock().unwrap().push(code);
        });
        casts.send(1).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        casts.send(2).unwrap();
        casts.send(3).unwrap();
        gate_send.send(()).unwrap();
        drop(casts);
        let deadline = Instant::now() + Duration::from_secs(5);
        while done.lock().unwrap().len() < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(*done.lock().unwrap(), [1, 3]);
    }

    #[test]
    fn one_that_cannot_start_is_no_answer() {
        assert!(output_within(&mut Command::new("/nonexistent/program"), Duration::from_secs(1)).is_none());
    }
}
