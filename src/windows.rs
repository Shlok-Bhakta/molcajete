//! What is open on screen. A thread asks the compositor for its window list
//! (through `wlrctl`, over the wlr foreign-toplevel protocol) a few times a
//! second, so the home screen knows which games are running, what is in
//! front, and can hide Steam's own windows when they pop up.

use std::{process::Command, time::Duration};

use futures::channel::mpsc::{UnboundedReceiver, unbounded};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    pub app_id: String,
    pub title: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub windows: Vec<Window>,
    /// The window that has focus, if the compositor says so.
    pub active: Option<Window>,
}

impl Snapshot {
    /// True when Steam (Big Picture or a game it started) has the focus.
    pub fn steam_in_front(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|window| window.app_id == "steamwebhelper" || window.app_id.starts_with("steam_app_"))
    }

    pub fn player_in_front(&self) -> bool {
        self.active.as_ref().is_some_and(|window| window.app_id == crate::jellyfin::PLAYER_APP_ID)
    }

    /// True when nothing else covers the home screen.
    pub fn home_in_front(&self) -> bool {
        self.active.as_ref().is_none_or(|window| window.app_id == HOME_APP_ID)
    }
}

pub const HOME_APP_ID: &str = "molcajete";

/// How a shelf item finds its window.
#[derive(Clone, Debug)]
pub struct Match {
    pub app_id: String,
    pub title: Option<String>,
}

impl Match {
    pub fn app(app_id: &str) -> Self {
        Match { app_id: app_id.into(), title: None }
    }

    pub fn titled(app_id: &str, title: &str) -> Self {
        Match { app_id: app_id.into(), title: Some(title.into()) }
    }

    pub fn finds(&self, window: &Window) -> bool {
        window.app_id == self.app_id && self.title.as_ref().is_none_or(|title| &window.title == title)
    }

    /// A shell command that closes this app. Many games ignore a polite
    /// close request, so a Steam game's processes are ended directly: Steam
    /// puts `SteamAppId=<id>` in the environment of everything it launches.
    pub fn stop(&self) -> String {
        match self.app_id.strip_prefix("steam_app_").filter(|id| id.chars().all(|c| c.is_ascii_digit())) {
            Some(id) => format!(
                "pids=; for p in /proc/[0-9]*; do \
                   grep -qxz 'SteamAppId={id}' \"$p/environ\" 2>/dev/null && pids=\"$pids ${{p#/proc/}}\"; \
                 done; \
                 [ -n \"$pids\" ] && kill -TERM $pids; sleep 4; \
                 [ -n \"$pids\" ] && kill -KILL $pids 2>/dev/null; true"
            ),
            None => self.wlrctl("close"),
        }
    }

    /// Arguments for `wlrctl toplevel <action>` that pick this window.
    pub fn wlrctl(&self, action: &str) -> String {
        let mut command = format!("wlrctl toplevel {action} {}", quote(&format!("app_id:{}", self.app_id)));
        if let Some(title) = &self.title {
            command.push(' ');
            command.push_str(&quote(&format!("title:{title}")));
        }
        command
    }
}

/// Steam's own windows that should never cover a game or the home screen.
/// Big Picture is left alone: it shows when asked for.
const STEAM_CLUTTER: [&str; 6] = ["Steam", "Special Offers", "Launching...", "Steam - News", "Friends List", "Steam Settings"];

/// Apps that always fill the TV. If one leaves full screen (some do from
/// their own menus), it is put back.
const KEEP_FULLSCREEN: [&str; 3] = ["org.jellyfin.JellyfinDesktop", "google-chrome", "mpv"];

pub fn watch() -> UnboundedReceiver<Snapshot> {
    let (send, receive) = unbounded();
    std::thread::Builder::new()
        .name("windows".into())
        .spawn(move || {
            let mut last = None;
            loop {
                if let Some(snapshot) = snapshot() {
                    tidy();
                    if last.as_ref() != Some(&snapshot) {
                        if send.unbounded_send(snapshot.clone()).is_err() {
                            return;
                        }
                        last = Some(snapshot);
                    }
                }
                std::thread::sleep(Duration::from_millis(400));
            }
        })
        .expect("spawn window thread");
    receive
}

/// The window that has focus right now, asked once.
pub fn active_now() -> Option<Window> {
    list(&["state:active"])?.into_iter().next()
}

fn snapshot() -> Option<Snapshot> {
    let windows = list(&[])?;
    let active = list(&["state:active"])?.into_iter().next();
    Some(Snapshot { windows, active })
}

/// Hides Steam's pop-ups and keeps full-screen apps full screen.
fn tidy() {
    let run = |command: String| {
        let _ = Command::new("sh").arg("-c").arg(command).status();
    };
    if let Some(visible) = list(&["state:unminimized"]) {
        for window in visible {
            if window.app_id == "steamwebhelper" && STEAM_CLUTTER.contains(&window.title.as_str()) {
                run(Match::titled(&window.app_id, &window.title).wlrctl("minimize"));
            }
        }
    }
    if let Some(windowed) = list(&["state:unfullscreen", "state:unminimized"]) {
        for window in windowed {
            if KEEP_FULLSCREEN.contains(&window.app_id.as_str()) {
                run(Match::app(&window.app_id).wlrctl("fullscreen"));
            }
        }
    }
}

fn list(filters: &[&str]) -> Option<Vec<Window>> {
    let output = Command::new("wlrctl").arg("toplevel").arg("list").args(filters).output().ok()?;
    // wlrctl exits non-zero when nothing matches; that is an empty list.
    let text = String::from_utf8_lossy(&output.stdout);
    Some(
        text.lines()
            .filter_map(|line| {
                let (app_id, title) = line.split_once(": ").or_else(|| line.strip_suffix(':').map(|id| (id, "")))?;
                Some(Window { app_id: app_id.into(), title: title.into() })
            })
            .collect(),
    )
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}
