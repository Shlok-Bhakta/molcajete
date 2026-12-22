//! The DevTools connection to a Chrome of ours, over the pipe Chrome opens
//! with `--remote-debugging-pipe`: it reads commands on fd 3 and writes
//! replies and events on fd 4, as JSON messages each ended by a NUL byte.
//! Only the process holding the other ends can reach it (unlike a debugging
//! port, which every local program could, and these profiles hold a Google
//! and a Discord sign-in), and it needs no websocket.
//!
//! What is said on it is each app's own: YouTube's puts `shim.js` in every
//! page (youtube/driver.rs), and Discord's reads who is talking
//! (discord/voice.rs). Chrome quits when the pipe closes, so it is held
//! until Chrome exits, by the app's helper (`molcajete --youtube`,
//! `molcajete --discord`).

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::process::{Command, ExitStatus};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

/// What to tell Chrome, as its news comes in. Kept apart from the pipe so
/// the conversation can be tested on its own.
pub trait Driver {
    /// Whose Chrome it is, for the session log.
    const APP: &'static str;

    /// The first commands.
    fn start(&mut self) -> Vec<Value>;

    /// What to send in answer to one message from Chrome.
    fn on_message(&mut self, message: &Value) -> Vec<Value>;
}

/// Numbers the commands, and keeps those not yet answered: the page
/// (session) each was for, and its method.
#[derive(Default)]
pub struct Commands {
    sent: u64,
    pending: HashMap<u64, (Option<String>, &'static str)>,
}

impl Commands {
    pub fn command(&mut self, session: Option<String>, method: &'static str, params: Value) -> Value {
        self.sent += 1;
        let mut message = json!({ "id": self.sent, "method": method, "params": params });
        if let Some(session) = &session {
            message["sessionId"] = json!(session);
        }
        self.pending.insert(self.sent, (session, method));
        message
    }

    /// Follows every page, existing or new, and (`hold`) keeps each new one
    /// waiting before it runs anything.
    pub fn follow_pages(&mut self, hold: bool) -> Value {
        let params = json!({
            "autoAttach": true,
            "waitForDebuggerOnStart": hold,
            "flatten": true,
            "filter": [{ "type": "page" }],
        });
        self.command(None, "Target.setAutoAttach", params)
    }

    /// The command this message answers, if it answers one, with a refusal
    /// said in the session log.
    pub fn answered(&mut self, app: &str, message: &Value) -> Option<(Option<String>, &'static str)> {
        let (session, method) = self.pending.remove(&message["id"].as_u64()?)?;
        if let Some(error) = message.get("error") {
            eprintln!("molcajete: {app}: {method} failed: {error}");
        }
        Some((session, method))
    }
}

/// The pipe to Chrome, for more than one to write to: what is written at
/// once (a message) goes whole, never in the middle of another.
#[derive(Clone)]
pub struct ToChrome(Arc<Mutex<File>>);

impl Write for ToChrome {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).write_all(bytes)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Starts Chrome (`chrome`, which must ask for `--remote-debugging-pipe`) with the pipe on fds 3 and 4, drives it with
/// `driver` until it exits, and returns how it exited.
///
/// It takes over fds 3 and 4 of this whole process while Chrome starts, so
/// it is only for a process doing nothing else meanwhile: an app's helper.
///
/// `also` is given the pipe to Chrome once it is up, for commands that do not
/// answer anything it says (youtube/small.rs).
pub fn run<D: Driver>(mut chrome: Command, driver: &mut D, also: impl FnOnce(ToChrome)) -> io::Result<ExitStatus> {
    let (chrome_reads, we_write) = pipe()?;
    let (we_read, chrome_writes) = pipe()?;
    // Every end out of the way of 3 and 4 first, so placing one there never
    // closes another. Ours stay closed on exec: Chrome gets only its own.
    let (chrome_reads, chrome_writes) = (high(chrome_reads)?, high(chrome_writes)?);
    let (we_write, we_read) = (high(we_write)?, high(we_read)?);
    // Placed on 3 and 4 in this process, where Chrome inherits them. This
    // process starts nothing else, and so the pipe Command uses to report a
    // failed exec can never be put over them, as it could from pre_exec.
    let fd3 = place(&chrome_reads, 3)?;
    let fd4 = place(&chrome_writes, 4)?;
    drop((chrome_reads, chrome_writes));
    let child = chrome.spawn();
    drop((fd3, fd4));
    let mut child = child?;

    let to = ToChrome(Arc::new(Mutex::new(File::from(we_write))));
    also(to.clone());
    converse(driver, BufReader::new(File::from(we_read)), to);
    child.wait()
}

/// The most one message from Chrome may take. Its messages here are a few
/// kilobytes; a longer one is skipped to its end rather than kept growing.
const MAX_MESSAGE: usize = 16 << 20;

/// Talks to Chrome: the first command, then an answer to each message read
/// from `from`, until Chrome closes its end, which it does as it exits.
/// Events keep coming for as long as the page is followed, so they are read
/// (and mostly dropped) all along, never left to fill the pipe. Nothing
/// Chrome sends can stop the reading early: garbage is skipped, and once the
/// pipe to Chrome breaks it is only read.
pub fn converse<D: Driver>(driver: &mut D, mut from: impl BufRead, mut to: impl Write) {
    let mut writable = send::<D>(&mut to, driver.start());
    let mut message = Vec::new();
    loop {
        match read_message(&mut from, &mut message) {
            Read::End => break,
            Read::TooLong => continue,
            Read::Message => {}
        }
        let Ok(message) = serde_json::from_slice::<Value>(&message) else {
            continue;
        };
        let answer = driver.on_message(&message);
        if writable && !answer.is_empty() {
            writable = send::<D>(&mut to, answer);
        }
    }
}

/// What one read of a message found.
#[derive(Debug, PartialEq)]
enum Read {
    /// A message, in `message`: up to a NUL, or what was left at the end.
    Message,
    /// One over `MAX_MESSAGE`, skipped to its NUL.
    TooLong,
    /// Chrome closed the pipe (or it failed).
    End,
}

/// Reads the next NUL-ended message into `message`.
fn read_message(from: &mut impl BufRead, message: &mut Vec<u8>) -> Read {
    message.clear();
    let mut too_long = false;
    loop {
        let available = match from.fill_buf() {
            Ok(available) => available,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Read::End,
        };
        if available.is_empty() {
            return match (too_long, message.is_empty()) {
                (true, _) => Read::TooLong,
                (false, true) => Read::End,
                // The last message, cut short of its NUL.
                (false, false) => Read::Message,
            };
        }
        let (taken, ended) = match available.iter().position(|byte| *byte == 0) {
            Some(nul) => (nul, true),
            None => (available.len(), false),
        };
        if !too_long {
            message.extend_from_slice(&available[..taken]);
            if message.len() > MAX_MESSAGE {
                too_long = true;
                message.clear();
                message.shrink_to_fit();
            }
        }
        from.consume(taken + usize::from(ended));
        if ended {
            return if too_long { Read::TooLong } else { Read::Message };
        }
    }
}

/// Writes `messages`; false once the pipe is broken.
fn send<D: Driver>(to: &mut impl Write, messages: Vec<Value>) -> bool {
    for message in messages {
        let mut bytes = message.to_string().into_bytes();
        bytes.push(0);
        if let Err(error) = to.write_all(&bytes) {
            eprintln!("molcajete: {}: could not write to Chrome: {error}", D::APP);
            return false;
        }
    }
    true
}

/// A pipe, both ends closed on exec: (read, write).
fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    // SAFETY: pipe2 writes two new descriptors into `fds`, which are then
    // owned here alone.
    unsafe {
        if libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])))
    }
}

/// `fd` moved to a number of 10 or more, still closed on exec.
fn high(fd: OwnedFd) -> io::Result<OwnedFd> {
    // SAFETY: duplicates a descriptor owned here; the copy is owned by the
    // result, and the original closes as `fd` drops.
    let moved = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 10) };
    if moved < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(moved) })
}

/// A pipe's end on the number Chrome looks for it on, for as long as this
/// lives. Whatever this process had there (a driver's own socket, say) is
/// back once it is dropped.
struct Placed {
    target: RawFd,
    was: Option<OwnedFd>,
}

/// A copy of `fd` on `target`, left open across exec.
fn place(fd: &OwnedFd, target: RawFd) -> io::Result<Placed> {
    // SAFETY: what is at `target`, if anything, is kept in a copy (closed on
    // exec) and put back by `Placed`, so whoever owns it here only finds it
    // missing meanwhile, when nothing else runs. dup2 clears close-on-exec on
    // the copy it makes.
    unsafe {
        let was = libc::fcntl(target, libc::F_DUPFD_CLOEXEC, 10);
        let was = (was >= 0).then(|| OwnedFd::from_raw_fd(was));
        if libc::dup2(fd.as_raw_fd(), target) < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Placed { target, was })
    }
}

impl Drop for Placed {
    fn drop(&mut self) {
        // SAFETY: closes the copy `place` made, or puts back what it covered.
        unsafe {
            match &self.was {
                Some(was) => libc::dup3(was.as_raw_fd(), self.target, libc::O_CLOEXEC),
                None => libc::close(self.target),
            }
        };
    }
}

/// A helper's exit code for how its Chrome went: Chrome's own code, or 128
/// plus the signal that ended it, as a shell says it, so a Chrome that
/// crashed (or was killed) as it started reads as a failure to the tile
/// (home/apps.rs `launch_app`), not as a clean exit. 127 for a Chrome that
/// is not installed and 126 for one that cannot run, so the tile says why.
pub fn exit_code(app: &str, ended: io::Result<ExitStatus>) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    match ended {
        Ok(status) => status.code().or_else(|| status.signal().map(|signal| 128 + signal)).unwrap_or(1),
        Err(error) => {
            eprintln!("molcajete: {app}: could not start Chrome: {error}");
            match error.kind() {
                io::ErrorKind::NotFound => 127,
                io::ErrorKind::PermissionDenied => 126,
                _ => 1,
            }
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A driver that only answers each page it is told of.
    #[derive(Default)]
    struct Follower(Commands);

    impl Driver for Follower {
        const APP: &'static str = "test";

        fn start(&mut self) -> Vec<Value> {
            vec![self.0.follow_pages(true)]
        }

        fn on_message(&mut self, message: &Value) -> Vec<Value> {
            self.0.answered(Self::APP, message);
            let page = message["params"]["sessionId"].as_str().map(str::to_owned);
            page.map(|page| self.0.command(Some(page), "Page.enable", json!({}))).into_iter().collect()
        }
    }

    pub fn methods(messages: &[Value]) -> Vec<&str> {
        messages.iter().map(|message| message["method"].as_str().unwrap()).collect()
    }

    pub fn attached(session: &str, kind: &str, waiting: bool) -> Value {
        json!({
            "method": "Target.attachedToTarget",
            "params": { "sessionId": session, "targetInfo": { "type": kind, "url": "about:blank" }, "waitingForDebugger": waiting },
        })
    }

    #[test]
    fn answers_are_matched_to_their_commands_once() {
        let mut commands = Commands::default();
        let first = commands.command(None, "One", json!({}));
        let second = commands.command(Some("A".into()), "Two", json!({}));
        assert!(first.get("sessionId").is_none() && second["sessionId"] == "A");
        assert_eq!(commands.answered("test", &json!({ "id": second["id"], "result": {} })), Some((Some("A".into()), "Two")));
        assert_eq!(commands.answered("test", &json!({ "id": second["id"], "result": {} })), None);
        assert_eq!(commands.answered("test", &json!({ "method": "An.event" })), None);
        assert_eq!(commands.answered("test", &json!({ "id": first["id"], "error": { "message": "no" } })), Some((None, "One")));
    }

    #[test]
    fn a_chrome_that_crashed_is_not_a_clean_exit() {
        use std::os::unix::process::ExitStatusExt;
        let code = |raw: i32| exit_code("test", Ok(ExitStatus::from_raw(raw)));
        assert_eq!(code(0), 0);
        assert_eq!(code(21 << 8), 21);
        // Ended by SIGSEGV, SIGTRAP (a failed CHECK) or SIGKILL.
        assert_eq!((code(11), code(5), code(9)), (139, 133, 137));
        assert_eq!(exit_code("test", Err(io::ErrorKind::NotFound.into())), 127);
        assert_eq!(exit_code("test", Err(io::ErrorKind::PermissionDenied.into())), 126);
    }

    #[test]
    fn the_pipe_is_on_3_and_4_with_nul_ended_messages() {
        // `run` takes over fds 3 and 4 of the whole process, which is only
        // sound where nothing else is starting programs at the same time:
        // the helper, or this test run again on its own.
        if std::env::var_os("MOLCAJETE_PIPE_TEST").is_none() {
            let status = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "devtools::tests::the_pipe_is_on_3_and_4_with_nul_ended_messages", "--test-threads=1"])
                .env("MOLCAJETE_PIPE_TEST", "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        // A stand-in Chrome: reads the first command on fd 3, answers on
        // fd 4, and exits (closing the pipe) with whether the command was
        // the one expected.
        let mut chrome = Command::new("bash");
        chrome.arg("-c").arg(
            r#"IFS= read -r -d '' line <&3 || exit 2
               [[ $line == *'"method":"Target.setAutoAttach"'* ]] || exit 3
               printf '{"id":1,"result":{}}\0' >&4"#,
        );
        // What the driver already had open there (the lowest free numbers)
        // is as it was.
        let mine: Vec<(io::PipeReader, io::PipeWriter)> = (0..4).map(|_| io::pipe().unwrap()).collect();
        assert!(mine.iter().any(|(reads, writes)| reads.as_raw_fd() <= 4 || writes.as_raw_fd() <= 4));
        let status = run(chrome, &mut Follower::default(), |_| ()).unwrap();
        assert_eq!(status.code(), Some(0));
        for (mut reads, mut writes) in mine {
            writes.write_all(b"mine").unwrap();
            drop(writes);
            assert_eq!(io::read_to_string(&mut reads).unwrap(), "mine");
        }
    }

    /// What `converse` sent Chrome while reading `stream`, by method.
    pub fn conversed<D: Driver>(driver: &mut D, stream: &[u8]) -> Vec<String> {
        let mut sent = Vec::new();
        converse(driver, std::io::Cursor::new(stream), &mut sent);
        sent.split(|byte| *byte == 0)
            .filter(|message| !message.is_empty())
            .map(|message| serde_json::from_slice::<Value>(message).unwrap()["method"].as_str().unwrap().to_string())
            .collect()
    }

    pub fn nul_joined(messages: &[Value]) -> Vec<u8> {
        messages.iter().flat_map(|message| message.to_string().into_bytes().into_iter().chain([0])).collect()
    }

    #[test]
    fn garbage_from_chrome_is_skipped_and_the_reading_goes_on() {
        let mut stream = b"\0\0{not json\0\xff\xfe\0[1,2\0".to_vec();
        // A reply nobody asked for, ids of the wrong kind, an event with no
        // method and one with no session.
        stream.extend(nul_joined(&[
            json!({ "id": 999, "result": {} }),
            json!({ "id": -1, "result": {} }),
            json!({ "id": "1", "result": {} }),
            json!({ "params": {} }),
            json!({ "method": "Target.attachedToTarget", "params": {} }),
            attached("A", "page", true),
        ]));
        // The last message, cut off before its NUL.
        stream.extend_from_slice(br#"{"method":"Page.loadEventFired","sessionId":"A""#);
        assert_eq!(
            conversed(&mut Follower::default(), &stream),
            ["Target.setAutoAttach", "Page.enable"],
            "the first command, then the page attached once garbage was passed"
        );
    }

    #[test]
    fn a_huge_message_is_skipped_without_being_kept() {
        let mut stream = vec![b'a'; MAX_MESSAGE + 1_000_000];
        stream.push(0);
        stream.extend(nul_joined(&[attached("A", "page", true)]));
        let mut from = std::io::Cursor::new(&stream);
        let mut message = Vec::new();
        assert_eq!(read_message(&mut from, &mut message), Read::TooLong);
        assert!(message.capacity() < MAX_MESSAGE, "not kept: {}", message.capacity());
        assert_eq!(read_message(&mut from, &mut message), Read::Message);
        assert_eq!(read_message(&mut from, &mut message), Read::End);
        assert_eq!(conversed(&mut Follower::default(), &stream).len(), 2, "and the next message is answered");
        // Huge and never ended: the reading still finishes.
        assert_eq!(conversed(&mut Follower::default(), &vec![b'{'; MAX_MESSAGE * 2]), ["Target.setAutoAttach"]);
    }

    #[test]
    fn a_broken_pipe_to_chrome_leaves_it_read_to_the_end() {
        struct Broken(usize);
        impl Write for Broken {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0 += 1;
                if self.0 > 1 { Err(io::ErrorKind::BrokenPipe.into()) } else { Ok(bytes.len()) }
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let stream = nul_joined(&[attached("A", "page", true), attached("B", "page", true), attached("C", "page", true)]);
        let mut from = std::io::Cursor::new(&stream);
        converse(&mut Follower::default(), &mut from, Broken(0));
        assert_eq!(from.position() as usize, stream.len(), "everything read");
    }
}
