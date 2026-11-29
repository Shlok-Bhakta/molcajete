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
    std::thread::Builder::new()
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
        .expect("spawn update thread");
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
