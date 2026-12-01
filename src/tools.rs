//! Running other programs without trusting them to finish. `wlrctl`,
//! `nmcli` and `tailscale` can all hang (a compositor or daemon that stops
//! answering), and some are run on threads the home screen cannot do
//! without: the window watcher, or the interface thread while it starts. A
//! hang there left a black screen for good.

use std::{
    io::{Read, Write},
    os::unix::process::CommandExt,
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

/// Why `run_within` has nothing to show.
#[derive(Debug)]
pub enum Unanswered {
    /// It would not start.
    NotStarted(std::io::Error),
    /// It was still running, or still holding its output open, at the limit:
    /// it was killed, with everything it started.
    TimedOut,
}

/// Runs `command`, with `input` on its standard input, and waits at most
/// `limit` for it to finish and close its output: one still going then is
/// killed, with anything it started (it leads its own process group). What
/// it prints on both outputs is read, and the input written, on threads, so
/// the wait always ends at the limit, even when something it started in the
/// background still holds the outputs open. (Something that left the group,
/// a daemon in a session of its own, can then keep a reader thread waiting
/// until it closes them: the caller is not kept waiting.)
pub fn run_within(command: &mut Command, limit: Duration, input: Option<&[u8]>) -> Result<Output, Unanswered> {
    let mut child = command
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(Unanswered::NotStarted)?;
    // Written on a thread of its own: a program that fills its output before
    // reading its input would otherwise hold the wait up before it began.
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        let input = input.to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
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
            Ok(Some(status)) => break Some(Output { status, stdout, stderr }),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => break None,
        }
    });
    finished.ok_or(()).map_err(|()| {
        // SAFETY: kill only sends a signal, to the group this child leads.
        unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
        let _ = child.wait();
        Unanswered::TimedOut
    })
}

fn all(pipe: Option<impl Read>) -> Vec<u8> {
    let mut text = Vec::new();
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_end(&mut text);
    }
    text
}

/// Runs `command` and waits at most `limit` for it (`run_within`), with
/// what it printed; no answer (`None`) if it would not start or took too
/// long.
pub fn output_within(command: &mut Command, limit: Duration) -> Option<Output> {
    run_within(command, limit, None).ok()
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
    fn one_that_leaves_something_holding_its_output_is_not_waited_on_for_ever() {
        // It answers and exits, but what it started in the background keeps
        // its output open: the wait still ends at the limit, and the
        // background one is killed with it.
        let marker = std::env::temp_dir().join(format!("molcajete-tools-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let started = Instant::now();
        // The marker's path as an argument, never split by the shell.
        let script = "(sleep 2; touch \"$0\") & echo early";
        assert!(matches!(
            run_within(Command::new("sh").arg("-c").arg(script).arg(&marker), Duration::from_millis(300), None),
            Err(Unanswered::TimedOut)
        ));
        // Well short of the 2 s it would take had it waited for the child.
        assert!(started.elapsed() < Duration::from_millis(1800), "{:?}", started.elapsed());
        std::thread::sleep(Duration::from_millis(2500));
        assert!(!marker.exists(), "what it started was killed with it");
    }

    #[test]
    fn a_big_input_cannot_hold_the_wait_up() {
        // It writes before it reads, more than a pipe holds; were the input
        // written first, both would wait on each other past the limit.
        let started = Instant::now();
        let input = vec![b'x'; 4 << 20];
        let out = run_within(Command::new("sh").arg("-c").arg("head -c 1048576 /dev/zero; cat >/dev/null; echo done >&2"), Duration::from_secs(10), Some(&input));
        assert_eq!(out.unwrap().stderr, b"done\n");
        assert!(started.elapsed() < Duration::from_secs(9));
    }

    #[test]
    fn both_outputs_and_the_input_come_through() {
        let out = run_within(Command::new("sh").arg("-c").arg("read line; echo \"got $line\"; echo oops >&2; exit 3"), Duration::from_secs(5), Some(b"psk\n")).unwrap();
        assert_eq!(out.stdout, b"got psk\n");
        assert_eq!(out.stderr, b"oops\n");
        assert_eq!(out.status.code(), Some(3));
        assert!(matches!(run_within(&mut Command::new("/nonexistent/program"), Duration::from_secs(1), None), Err(Unanswered::NotStarted(_))));
    }

    #[test]
    fn one_that_cannot_start_is_no_answer() {
        assert!(output_within(&mut Command::new("/nonexistent/program"), Duration::from_secs(1)).is_none());
    }
}
