//! The DevTools connection to YouTube's Chrome, over the pipe Chrome opens
//! with `--remote-debugging-pipe`: it reads commands on fd 3 and writes
//! replies and events on fd 4, as JSON messages each ended by a NUL byte.
//! Only the process holding the other ends can reach it (unlike a debugging
//! port, which every local program could, and this profile holds a Google
//! sign-in), and it needs no websocket.
//!
//! Its one job is `shim.js`: added to every page as it opens (before
//! YouTube's own scripts), for as long as the page lives, since the app
//! reloads and moves about by itself. A script added this way is dropped
//! when the connection closes, and Chrome quits when the pipe closes, so
//! the connection is held until Chrome exits (see youtube.rs for who holds
//! it).
//!
//! Chrome starts on about:blank. Each page is attached as it appears, paused
//! before it runs anything, is given the shim and a black background, then
//! let go; the first one is then sent to YouTube, and about:blank is dropped
//! from its history so YouTube's Back can never land on it. The background:
//! about:blank is white, and the window shows it for about 300 ms, all over
//! the TV, before YouTube's first paint.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::process::{Command, ExitStatus};

use serde_json::{Value, json};

/// Answers YouTube's extended MediaSource.isTypeSupported probes as a 4K
/// SDR TV does (see the file).
pub const SHIM: &str = include_str!("shim.js");

/// What shows where a page paints nothing (about:blank, while Chrome opens):
/// the TV's black, not a white flash.
fn black() -> Value {
    json!({ "r": 0, "g": 0, "b": 0, "a": 1 })
}

/// What to tell Chrome, as its news comes in. Kept apart from the pipe so
/// the conversation can be tested on its own.
pub struct Driver {
    /// Where the first page goes once it has the shim.
    url: String,
    /// The first page's session: the one sent to `url`.
    first: Option<String>,
    navigated: bool,
    /// Whether YouTube's page has replaced about:blank in it.
    arrived: bool,
    /// Whether about:blank has been dropped from the first page's history.
    tidied: bool,
    /// Commands sent and not yet answered: their session and method.
    pending: HashMap<u64, (Option<String>, &'static str)>,
    next: u64,
}

impl Driver {
    pub fn new(url: &str) -> Self {
        Driver { url: url.to_string(), first: None, navigated: false, arrived: false, tidied: false, pending: HashMap::new(), next: 1 }
    }

    fn command(&mut self, session: Option<String>, method: &'static str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(session) = &session {
            message["sessionId"] = json!(session);
        }
        self.pending.insert(id, (session, method));
        message
    }

    /// The first command: attach to every page, existing or new, and hold
    /// each new one before it runs anything.
    pub fn start(&mut self) -> Vec<Value> {
        let params = json!({
            "autoAttach": true,
            "waitForDebuggerOnStart": true,
            "flatten": true,
            "filter": [{ "type": "page" }],
        });
        vec![self.command(None, "Target.setAutoAttach", params)]
    }

    /// What to send in answer to one message from Chrome.
    pub fn on_message(&mut self, message: &Value) -> Vec<Value> {
        if let Some(id) = message["id"].as_u64() {
            return self.on_reply(id, message);
        }
        let session = message["sessionId"].as_str().map(str::to_owned);
        let params = &message["params"];
        match message["method"].as_str() {
            Some("Target.attachedToTarget") => {
                let Some(attached) = params["sessionId"].as_str().map(str::to_owned) else {
                    return Vec::new();
                };
                if self.first.is_none() {
                    self.first = Some(attached.clone());
                }
                // Page.enable first: without it the script was not kept.
                vec![
                    self.command(Some(attached.clone()), "Page.enable", json!({})),
                    self.command(Some(attached.clone()), "Page.addScriptToEvaluateOnNewDocument", json!({ "source": SHIM })),
                    self.command(Some(attached), "Emulation.setDefaultBackgroundColorOverride", json!({ "color": black() })),
                ]
            }
            // YouTube is in: once its page has loaded (any sooner and Chrome
            // can still be swapping the page's process, and refuses), drop
            // about:blank from the history, once.
            Some("Page.frameNavigated")
                if self.navigated
                    && session.is_some()
                    && session == self.first
                    && params["frame"]["parentId"].is_null()
                    && params["frame"]["url"].as_str().is_some_and(|url| url != "about:blank") =>
            {
                self.arrived = true;
                Vec::new()
            }
            Some("Page.loadEventFired") if self.arrived && !self.tidied && session.is_some() && session == self.first => {
                self.tidied = true;
                vec![self.command(session, "Page.resetNavigationHistory", json!({}))]
            }
            _ => Vec::new(),
        }
    }

    fn on_reply(&mut self, id: u64, message: &Value) -> Vec<Value> {
        let Some((session, method)) = self.pending.remove(&id) else {
            return Vec::new();
        };
        if let Some(error) = message.get("error") {
            eprintln!("molcajete: youtube: {method} failed: {error}");
        }
        if method != "Page.addScriptToEvaluateOnNewDocument" {
            return Vec::new();
        }
        // The page has the shim (or, on an error, never will: YouTube still
        // opens, only capped as before). Only now let it run, and only now
        // send the first page on, so the shim is there before YouTube is.
        let mut out = vec![self.command(session.clone(), "Runtime.runIfWaitingForDebugger", json!({}))];
        if session.is_some() && session == self.first && !self.navigated {
            self.navigated = true;
            let url = self.url.clone();
            out.push(self.command(session, "Page.navigate", json!({ "url": url })));
        }
        out
    }
}

/// Starts Chrome (`chrome`, which must ask for `--remote-debugging-pipe`
/// and open about:blank) with the pipe on fds 3 and 4, drives it with
/// `Driver` until it exits, and returns how it exited.
///
/// It takes over fds 3 and 4 of this whole process while Chrome starts, so
/// it is only for a process doing nothing else meanwhile: YouTube's helper.
pub fn run(mut chrome: Command, url: &str) -> io::Result<ExitStatus> {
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

    converse(&mut Driver::new(url), BufReader::new(File::from(we_read)), File::from(we_write));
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
fn converse(driver: &mut Driver, mut from: impl BufRead, mut to: impl Write) {
    let mut writable = send(&mut to, driver.start());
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
            writable = send(&mut to, answer);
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
fn send(to: &mut impl Write, messages: Vec<Value>) -> bool {
    for message in messages {
        let mut bytes = message.to_string().into_bytes();
        bytes.push(0);
        if let Err(error) = to.write_all(&bytes) {
            eprintln!("molcajete: youtube: could not write to Chrome: {error}");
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

/// A copy of `fd` on `target`, left open across exec.
fn place(fd: &OwnedFd, target: RawFd) -> io::Result<OwnedFd> {
    // SAFETY: dup2 onto a number nothing here owns (3 and 4, kept free by
    // `high`); the result owns it. dup2 clears close-on-exec on the copy.
    if unsafe { libc::dup2(fd.as_raw_fd(), target) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(target) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn methods(messages: &[Value]) -> Vec<&str> {
        messages.iter().map(|message| message["method"].as_str().unwrap()).collect()
    }

    fn reply(to: &Value) -> Value {
        json!({ "id": to["id"], "result": {}, "sessionId": to["sessionId"] })
    }

    fn attached(session: &str, kind: &str, waiting: bool) -> Value {
        json!({
            "method": "Target.attachedToTarget",
            "params": { "sessionId": session, "targetInfo": { "type": kind, "url": "about:blank" }, "waitingForDebugger": waiting },
        })
    }

    fn navigated(session: &str, url: &str) -> Value {
        json!({ "method": "Page.frameNavigated", "sessionId": session, "params": { "frame": { "id": "f", "url": url } } })
    }

    #[test]
    fn the_first_page_gets_the_shim_before_it_goes_to_youtube() {
        let mut driver = Driver::new("https://www.youtube.com/tv?v=abc");
        let start = driver.start();
        assert_eq!(methods(&start), ["Target.setAutoAttach"]);
        assert_eq!(start[0]["params"]["waitForDebuggerOnStart"], true);
        assert_eq!(start[0]["params"]["flatten"], true);
        assert!(start[0].get("sessionId").is_none());
        assert!(driver.on_message(&reply(&start[0])).is_empty());

        let setup = driver.on_message(&attached("S1", "page", false));
        assert_eq!(methods(&setup), ["Page.enable", "Page.addScriptToEvaluateOnNewDocument", "Emulation.setDefaultBackgroundColorOverride"]);
        assert!(setup.iter().all(|message| message["sessionId"] == "S1"));
        assert_eq!(setup[1]["params"]["source"], SHIM);
        assert_eq!(setup[2]["params"]["color"], json!({ "r": 0, "g": 0, "b": 0, "a": 1 }));
        // Nothing moves until the script is in.
        assert!(driver.on_message(&reply(&setup[0])).is_empty());
        assert!(driver.on_message(&reply(&setup[2])).is_empty());
        let go = driver.on_message(&reply(&setup[1]));
        assert_eq!(methods(&go), ["Runtime.runIfWaitingForDebugger", "Page.navigate"]);
        assert_eq!(go[1]["params"]["url"], "https://www.youtube.com/tv?v=abc");
        assert_eq!(go[1]["sessionId"], "S1");

        // about:blank leaves the history once YouTube has loaded, once.
        let loaded = |session: &str| json!({ "method": "Page.loadEventFired", "sessionId": session, "params": {} });
        assert!(driver.on_message(&navigated("S1", "about:blank")).is_empty());
        assert!(driver.on_message(&loaded("S1")).is_empty());
        assert!(driver.on_message(&navigated("S1", "https://www.youtube.com/tv?v=abc")).is_empty());
        let tidy = driver.on_message(&loaded("S1"));
        assert_eq!(methods(&tidy), ["Page.resetNavigationHistory"]);
        assert!(driver.on_message(&navigated("S1", "https://www.youtube.com/tv#/watch")).is_empty());
        assert!(driver.on_message(&loaded("S1")).is_empty());
    }

    #[test]
    fn later_pages_get_the_shim_and_stay_where_they_are() {
        let mut driver = Driver::new("https://www.youtube.com/tv");
        driver.start();
        let first = driver.on_message(&attached("S1", "page", false));
        driver.on_message(&reply(&first[1]));
        let setup = driver.on_message(&attached("S2", "page", true));
        assert_eq!(methods(&setup), ["Page.enable", "Page.addScriptToEvaluateOnNewDocument", "Emulation.setDefaultBackgroundColorOverride"]);
        let go = driver.on_message(&reply(&setup[1]));
        assert_eq!(methods(&go), ["Runtime.runIfWaitingForDebugger"]);
        assert_eq!(go[0]["sessionId"], "S2");
        assert!(driver.on_message(&navigated("S2", "https://example.com/")).is_empty());
        let loaded = json!({ "method": "Page.loadEventFired", "sessionId": "S2", "params": {} });
        assert!(driver.on_message(&loaded).is_empty());
    }

    #[test]
    fn youtube_still_opens_if_the_shim_is_refused() {
        let mut driver = Driver::new("https://www.youtube.com/tv");
        driver.start();
        let setup = driver.on_message(&attached("S1", "page", false));
        let refused = json!({ "id": setup[1]["id"], "error": { "code": -32000, "message": "no" }, "sessionId": "S1" });
        assert_eq!(methods(&driver.on_message(&refused)), ["Runtime.runIfWaitingForDebugger", "Page.navigate"]);
    }

    #[test]
    fn the_pipe_is_on_3_and_4_with_nul_ended_messages() {
        // `run` takes over fds 3 and 4 of the whole process, which is only
        // sound where nothing else is starting programs at the same time:
        // the helper, or this test run again on its own.
        if std::env::var_os("MOLCAJETE_PIPE_TEST").is_none() {
            let status = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "youtube::devtools::tests::the_pipe_is_on_3_and_4_with_nul_ended_messages", "--test-threads=1"])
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
        let status = run(chrome, "https://www.youtube.com/tv").unwrap();
        assert_eq!(status.code(), Some(0));
    }

    /// What `converse` sent Chrome while reading `stream`, by method.
    fn conversed(stream: &[u8]) -> Vec<String> {
        let mut sent = Vec::new();
        converse(&mut Driver::new("https://www.youtube.com/tv"), std::io::Cursor::new(stream), &mut sent);
        sent.split(|byte| *byte == 0)
            .filter(|message| !message.is_empty())
            .map(|message| serde_json::from_slice::<Value>(message).unwrap()["method"].as_str().unwrap().to_string())
            .collect()
    }

    fn nul_joined(messages: &[Value]) -> Vec<u8> {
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
            conversed(&stream),
            ["Target.setAutoAttach", "Page.enable", "Page.addScriptToEvaluateOnNewDocument", "Emulation.setDefaultBackgroundColorOverride"],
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
        assert_eq!(conversed(&stream).len(), 4, "and the next message is answered");
        // Huge and never ended: the reading still finishes.
        assert_eq!(conversed(&vec![b'{'; MAX_MESSAGE * 2]), ["Target.setAutoAttach"]);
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
        let stream = nul_joined(&[attached("A", "page", true), attached("B", "page", true), navigated("A", "https://www.youtube.com/tv")]);
        let mut from = std::io::Cursor::new(&stream);
        converse(&mut Driver::new("https://www.youtube.com/tv"), &mut from, Broken(0));
        assert_eq!(from.position() as usize, stream.len(), "everything read");
    }

    #[test]
    fn no_message_from_chrome_makes_the_driver_panic() {
        let conversation = json!([
            { "id": 1, "result": {} },
            attached("A", "page", true),
            { "id": 2, "result": {}, "sessionId": "A" },
            { "id": 3, "result": { "identifier": "1" }, "sessionId": "A" },
            navigated("A", "https://www.youtube.com/tv"),
            { "method": "Page.loadEventFired", "sessionId": "A", "params": { "timestamp": 1.5 } },
            { "id": 5, "error": { "code": -32000, "message": "refused" } },
        ]);
        for value in crate::fuzz::values(&conversation) {
            let mut driver = Driver::new("https://www.youtube.com/tv");
            driver.start();
            for message in value.as_array().cloned().unwrap_or_else(|| vec![value.clone()]) {
                driver.on_message(&message);
            }
        }
        for text in crate::fuzz::texts(&String::from_utf8_lossy(&nul_joined(conversation.as_array().unwrap()))) {
            conversed(text.as_bytes());
        }
    }
}
