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
//! before it runs anything, is given the shim, then let go; the first one is
//! then sent to YouTube, and about:blank is dropped from its history so
//! YouTube's Back can never land on it.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::process::{Command, ExitStatus};

use serde_json::{Value, json};

/// Answers YouTube's extended MediaSource.isTypeSupported probes as a 4K
/// SDR TV does (see the file).
pub const SHIM: &str = include_str!("shim.js");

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
                if params["targetInfo"]["type"] != "page" {
                    // Not asked for, but never left paused.
                    return if params["waitingForDebugger"] == true {
                        vec![self.command(Some(attached), "Runtime.runIfWaitingForDebugger", json!({}))]
                    } else {
                        Vec::new()
                    };
                }
                if self.first.is_none() {
                    self.first = Some(attached.clone());
                }
                // Page.enable first: without it the script was not kept.
                vec![
                    self.command(Some(attached.clone()), "Page.enable", json!({})),
                    self.command(Some(attached), "Page.addScriptToEvaluateOnNewDocument", json!({ "source": SHIM })),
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

    let mut driver = Driver::new(url);
    let mut to = File::from(we_write);
    let mut from = BufReader::new(File::from(we_read));
    let mut writable = send(&mut to, driver.start());
    let mut message = Vec::new();
    // Read until Chrome closes its end, which it does as it exits. Events
    // keep coming for as long as the page is followed, so they are read
    // (and mostly dropped) all along, never left to fill the pipe.
    loop {
        message.clear();
        match from.read_until(0, &mut message) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if message.last() == Some(&0) {
            message.pop();
        }
        let Ok(message) = serde_json::from_slice::<Value>(&message) else {
            continue;
        };
        let answer = driver.on_message(&message);
        if writable && !answer.is_empty() {
            writable = send(&mut to, answer);
        }
    }
    drop(to);
    child.wait()
}

/// Writes `messages`; false once the pipe is broken.
fn send(to: &mut File, messages: Vec<Value>) -> bool {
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
        assert_eq!(methods(&setup), ["Page.enable", "Page.addScriptToEvaluateOnNewDocument"]);
        assert!(setup.iter().all(|message| message["sessionId"] == "S1"));
        assert_eq!(setup[1]["params"]["source"], SHIM);
        // Nothing moves until the script is in.
        assert!(driver.on_message(&reply(&setup[0])).is_empty());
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
        assert_eq!(methods(&setup), ["Page.enable", "Page.addScriptToEvaluateOnNewDocument"]);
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
    fn anything_else_attached_is_never_left_paused() {
        let mut driver = Driver::new("https://www.youtube.com/tv");
        driver.start();
        assert_eq!(methods(&driver.on_message(&attached("W", "service_worker", true))), ["Runtime.runIfWaitingForDebugger"]);
        assert!(driver.on_message(&attached("W2", "service_worker", false)).is_empty());
        // And it is not taken for the first page.
        let setup = driver.on_message(&attached("S1", "page", false));
        assert_eq!(methods(&driver.on_message(&reply(&setup[1]))), ["Runtime.runIfWaitingForDebugger", "Page.navigate"]);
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
}
