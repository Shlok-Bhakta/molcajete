//! Automatic updates, as seen from the home screen.
//!
//! The updater itself runs outside the app (a systemd timer on the machine).
//! It writes its progress to `~/.local/state/molcajete/update` as `key=value`
//! lines:
//!
//! ```text
//! state=downloading|ready|failed
//! version=<git commit>
//! message=<first line of the commit message>
//! ```
//!
//! The home screen reads that file, shows a short notice, and restarts into a
//! new version once it is ready and nobody is in the middle of something.

use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    time::{Duration, SystemTime},
};

use futures::channel::mpsc::{UnboundedReceiver, unbounded};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Downloading,
    Ready,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    pub version: String,
    pub message: String,
    /// False for a status written long before the home screen started: it
    /// still counts, but is not worth a notice.
    pub fresh: bool,
}

impl Status {
    pub fn short_version(&self) -> &str {
        self.version.get(..7).unwrap_or(&self.version)
    }
}

/// The commit this copy of the app was built from, as told by the session
/// that started it. `None` for test builds and runs outside the TV session.
pub fn running_version() -> Option<String> {
    std::env::var("MOLCAJETE_VERSION").ok().filter(|version| !version.is_empty())
}

fn status_file() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))?;
    Some(state.join("molcajete/update"))
}

/// The updater's status as it is now, if it has written one.
pub fn read_status() -> Option<Status> {
    parse(&fs::read_to_string(status_file()?).ok()?)
}

/// Sends the updater's status each time the file changes.
pub fn watch() -> UnboundedReceiver<Status> {
    let (send, receive) = unbounded();
    // Out of threads (or memory): carry on without it rather than take the
    // home screen down; updates are not followed.
    if let Err(error) = std::thread::Builder::new()
        .name("updates".into())
        .spawn(move || {
            let Some(path) = status_file() else { return };
            let mut seen: Option<SystemTime> = None;
            loop {
                let modified = fs::metadata(&path).and_then(|meta| meta.modified()).ok();
                if modified.is_some() && modified != seen {
                    seen = modified;
                    let fresh = modified
                        .and_then(|time| time.elapsed().ok())
                        .is_some_and(|age| age < Duration::from_secs(120));
                    if let Some(mut status) = fs::read_to_string(&path).ok().and_then(|text| parse(&text)) {
                        status.fresh = fresh;
                        if send.unbounded_send(status).is_err() {
                            return;
                        }
                    }
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        })
    {
        eprintln!("molcajete: could not start the update thread: {error}");
    }
    receive
}

fn parse(text: &str) -> Option<Status> {
    let fields: HashMap<&str, &str> = text.lines().filter_map(|line| line.split_once('=')).collect();
    let state = match *fields.get("state")? {
        "downloading" => State::Downloading,
        "ready" => State::Ready,
        "failed" => State::Failed,
        _ => return None,
    };
    Some(Status {
        state,
        version: fields.get("version").unwrap_or(&"").to_string(),
        message: fields.get("message").unwrap_or(&"").to_string(),
        fresh: true,
    })
}

#[cfg(test)]
mod tests {
    use super::{State, Status, parse};

    #[test]
    fn the_updaters_status_is_read_whatever_order_and_extra_lines() {
        let ready = parse("version=a85fc9e44f69a9830aa4ee694c286b98f8d701d3\nstate=ready\nmessage=Merge pull request #134: x = y\nother=ignored\n").unwrap();
        assert_eq!(ready.state, State::Ready);
        assert_eq!(ready.short_version(), "a85fc9e");
        // Only the first `=` splits: a message can hold more.
        assert_eq!(ready.message, "Merge pull request #134: x = y");
        assert_eq!(parse("state=downloading").unwrap().state, State::Downloading);
        let failed = parse("state=failed\nmessage=It did not start").unwrap();
        assert_eq!((failed.state, failed.version.as_str()), (State::Failed, ""));
    }

    #[test]
    fn a_file_cut_short_or_unknown_is_no_status() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("version=abc"), None);
        assert_eq!(parse("state=rebooting"), None);
        assert_eq!(parse("stat"), None);
    }

    #[test]
    fn a_short_version_is_never_cut_mid_character_or_past_the_end() {
        let status = |version: &str| Status { state: State::Ready, version: version.into(), message: String::new(), fresh: true };
        assert_eq!(status("abc").short_version(), "abc");
        assert_eq!(status("").short_version(), "");
        assert_eq!(status("ééééééé").short_version(), "ééééééé");
    }

    #[test]
    fn a_bad_status_file_never_panics() {
        for text in crate::fuzz::texts("version=a85fc9e44f69a9830aa4ee694c286b98f8d701d3\nstate=ready\nmessage=Merge pull request #134: x = y\n") {
            if let Some(status) = parse(&text) {
                status.short_version();
            }
        }
    }
}
