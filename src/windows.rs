//! What is open on screen. A thread follows the compositor's window list
//! (over the wlr foreign-toplevel protocol, toplevel.rs), so the home screen
//! knows at once which games are running and what is in front, and can hide
//! Steam's own windows when they pop up. Without the protocol it asks
//! `wlrctl` a few times a second instead.

use std::{
    path::PathBuf,
    process::Command,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{steam::own_window, toplevel::Action};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    pub app_id: String,
    pub title: String,
    /// `steam_app_<id>` for a Steam game whose window is named after its
    /// program instead (Terraria's is `Terraria.bin.x86_64`). Proton games
    /// and many native ones are already named `steam_app_<id>`.
    pub game: Option<String>,
}

impl Window {
    /// `steam_app_<id>` if this is a Steam game's window.
    pub fn steam_game(&self) -> Option<&str> {
        if self.app_id.starts_with("steam_app_") { Some(&self.app_id) } else { self.game.as_deref().filter(|game| game.starts_with("steam_app_")) }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub windows: Vec<Window>,
    /// Which each of `windows` is (`Toplevel::id`), as two of an app's may
    /// have one title. Empty with the list read with `wlrctl`.
    pub ids: Vec<u64>,
    /// The window that has focus, if the compositor says so.
    pub active: Option<Window>,
    pub active_id: Option<u64>,
    /// The window on top of the others, as far as the compositor's window
    /// list shows (`Stacking`); `None` when that is not known (the list read
    /// with `wlrctl`).
    pub top: Option<Window>,
    /// The active window is an app's that was made for a mouse, by its
    /// desktop file (`apps::for_a_mouse`), and not full screen: one that is
    /// (Kodi) was made for a TV, or shows a video.
    pub by_mouse: bool,
    /// A picture in picture is up (`is_small`): not one of `windows`, and
    /// never the active one, as it is over the others and takes no presses.
    pub small: bool,
    /// The home screen's own video is one, or about to be
    /// (home/small_video.rs).
    pub small_video: bool,
}

/// The title of Chrome's picture in picture, a window with no app id: a
/// video in the corner, YouTube's (home/small.rs) or one from the browser.
/// The home screen's own video is given it too, while it is in the corner.
pub const SMALL: &str = "Picture in picture";

/// Whether one is in the corner, over everything (labwc's region "corner").
static CORNER_TAKEN: AtomicBool = AtomicBool::new(false);

pub fn take_corner(taken: bool) {
    CORNER_TAKEN.store(taken, Ordering::Relaxed);
}

/// How far to the right a page, a panel or a question may go: `most`, unless
/// a small video is in the corner. Then they stay beside it.
pub fn right_edge(most: f32) -> f32 {
    if CORNER_TAKEN.load(Ordering::Relaxed) { most.min(BESIDE_CORNER) } else { most }
}

/// The corner starts 65% of the way across.
const BESIDE_CORNER: f32 = 1920. * 0.65 - 34.;

fn is_small(app_id: &str, title: &str) -> bool {
    app_id.is_empty() && title == SMALL
}

fn is_small_video(app_id: &str, title: &str) -> bool {
    app_id == crate::jellyfin::PLAYER_APP_ID && title == SMALL
}

fn in_corner(toplevel: &crate::toplevel::Toplevel) -> bool {
    [is_small, is_small_video].iter().any(|kind| kind(&toplevel.app_id, &toplevel.title))
}

impl Snapshot {
    /// True when Steam (Big Picture or a game it started) has the focus.
    pub fn steam_in_front(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|window| own_window(&window.app_id) || window.steam_game().is_some())
    }

    /// True when Steam's own interface (Big Picture, or one of its windows)
    /// has the focus, as opposed to a game it started. It has an on-screen
    /// keyboard of its own that types there.
    pub fn steam_ui_in_front(&self) -> bool {
        self.active.as_ref().is_some_and(|window| own_window(&window.app_id))
    }

    /// True when the web browser has the focus.
    pub fn browser_in_front(&self) -> bool {
        self.active.as_ref().is_some_and(|window| window.app_id == BROWSER_APP_ID)
    }

    /// True when Discord has the focus (discord.rs).
    pub fn discord_in_front(&self) -> bool {
        self.active.as_ref().is_some_and(|window| window.app_id == crate::discord::APP_ID)
    }

    /// True when something made for a mouse has the focus: the web browser,
    /// Discord, a launcher like Prism Launcher (`MOUSE_APPS`), or an ordinary
    /// app in a window (`by_mouse`). The controllers then drive a pointer.
    pub fn pointer_in_front(&self) -> bool {
        // On the desktop over anything but a game, or a video of the home
        // screen's, which is as it is on the TV: whole screen, and driven by
        // the buttons.
        if DESKTOP.load(Ordering::Relaxed) {
            let video = self.player_in_front() && crate::jellyfin::player_open();
            return !video && self.active.as_ref().is_none_or(|window| window.steam_game().is_none() && !is_minecraft(window));
        }
        self.browser_in_front() || self.discord_in_front() || self.by_mouse || self.active.as_ref().is_some_and(made_for_mouse)
    }

    /// True when YouTube's TV interface has the focus: the controllers
    /// then act as its remote (youtube.rs).
    pub fn youtube_in_front(&self) -> bool {
        self.active.as_ref().is_some_and(|window| window.app_id == crate::youtube::APP_ID)
    }

    /// Whether YouTube's window is open at all.
    pub fn youtube_open(&self) -> bool {
        self.windows.iter().any(|window| window.app_id == crate::youtube::APP_ID)
    }

    pub fn player_in_front(&self) -> bool {
        self.active.as_ref().is_some_and(|window| window.app_id == crate::jellyfin::PLAYER_APP_ID)
    }

    /// The window that has just opened (it was not there `before`) over the
    /// home screen's video, which was in front, if one has.
    pub fn over_the_video(&self, before: &Snapshot) -> Option<&Window> {
        let is_new = |window: &Window| self.windows.iter().zip(&self.ids).any(|(other, id)| other == window && !before.ids.contains(id));
        let others = [&self.active, &self.top].into_iter().flatten().filter(|window| ![HOME_APP_ID, crate::jellyfin::PLAYER_APP_ID].contains(&window.app_id.as_str()));
        others.filter(|_| before.player_in_front()).find(|window| is_new(window))
    }

    /// True when nothing else covers the home screen: it has the focus (or
    /// nothing has), and no other window has been raised over it since. A
    /// window that came up without taking the focus (`Stacking`) covers the
    /// screen while the home screen is still the active window; its
    /// presses then reached the home screen and the game at once.
    pub fn home_in_front(&self) -> bool {
        let home = |window: &Window| window.app_id == HOME_APP_ID;
        !DESKTOP.load(Ordering::Relaxed) && self.active.as_ref().is_none_or(home) && self.top.as_ref().is_none_or(home)
    }
}

pub const HOME_APP_ID: &str = "molcajete";
/// The web browser (Chrome).
pub const BROWSER_APP_ID: &str = "google-chrome";

/// Apps that can only be used with a mouse: game launchers, whose games then
/// read the controller themselves in windows of their own (Minecraft, from
/// Prism Launcher). The pointer is there as soon as one is in front, with no
/// Select + B first, and gone once its game is.
const MOUSE_APPS: [&str; 6] = [
    "org.prismlauncher.PrismLauncher",
    "com.modrinth.theseus",
    "org.multimc.multimc",
    "net.lutris.Lutris",
    "heroic",
    "com.usebottles.bottles",
];

/// Whether `window` is one of `MOUSE_APPS`, however its case comes: X11 names
/// a window after its program, Wayland after its desktop file.
pub fn made_for_mouse(window: &Window) -> bool {
    MOUSE_APPS.iter().any(|app| {
        let short = app.rsplit('.').next().unwrap_or(app);
        window.app_id.eq_ignore_ascii_case(app) || window.app_id.eq_ignore_ascii_case(short)
    })
}

/// Whether `window` is Prism Launcher's own.
pub fn is_prism(window: &Window) -> bool {
    same_app(&window.app_id, "org.prismlauncher.PrismLauncher")
}

/// Whether `window` is Minecraft's, whichever launcher started it, Steam's or
/// not: "Minecraft* 1.21.1", "Minecraft 1.8.9". It opens in a window.
pub fn is_minecraft(window: &Window) -> bool {
    window.app_id.starts_with("Minecraft")
}

/// Whether `window` is a game: one of Steam's, or Minecraft.
pub fn is_game(window: &Window) -> bool {
    window.steam_game().is_some() || is_minecraft(window)
}

/// Set while the desktop is up (home/desktop.rs): windows are then left as
/// they are, none put full screen or behind the home screen, which is not in
/// front whatever the list says.
pub static DESKTOP: AtomicBool = AtomicBool::new(false);

/// Set while the browser shows its tabs and address bar (Y, in the
/// browser): it is then left out of full screen, filling the screen instead.
pub static BROWSER_BARS: AtomicBool = AtomicBool::new(false);

/// Brings the window `target` finds to the front, on a thread of its own:
/// straight through the compositor's window list (toplevel.rs), or with
/// `wlrctl` where the compositor will not answer that way.
pub fn bring_forward(target: Match) {
    request(target, Action::Focus);
}

/// Puts the window `target` finds away, as its title bar would.
pub fn minimize(target: Match) {
    request(target, Action::Minimize);
}

/// Asks for `action` on `target`'s window on the window request thread:
/// one request at a time, in the order they were made, so a later one (the
/// home button) is never overtaken by an earlier one still waiting on the
/// compositor (a video coming forward).
fn request(target: Match, action: Action) {
    static REQUESTS: std::sync::OnceLock<std::sync::Mutex<std::sync::mpsc::Sender<(Match, Action)>>> = std::sync::OnceLock::new();
    let requests = REQUESTS.get_or_init(|| {
        std::sync::Mutex::new(crate::tools::serial("windows-ask", false, |(target, action): (Match, Action)| {
            let at = Instant::now();
            if act_now(&target, action, || true) && action == Action::Focus {
                raised(target, at);
            }
        }))
    });
    let _ = requests.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).send((target, action));
}

/// Closes the app `target` finds: a Steam game by ending its processes
/// (many ignore a polite close), anything else by asking its window to
/// close. On a thread of its own. A test copy only says it would end a game.
pub fn stop(target: Match) {
    match target.steam_stop() {
        Some(command) if crate::dry_launch() => eprintln!("molcajete: would run: {command}"),
        Some(command) => {
            std::thread::spawn(move || {
                let _ = Command::new("sh").arg("-c").arg(command).status();
            });
        }
        None => request(target, Action::Close),
    }
}

/// Asks `target`'s window for `action` on this thread, if `go` still says
/// yes when the request is about to go: through the compositor's window
/// list, or with `wlrctl` where that cannot be used. Back within twice
/// `WLRCTL_TIME` at most.
/// Whether the request went (through either way).
fn act_now(target: &Match, action: Action, go: fn() -> bool) -> bool {
    match crate::toplevel::act(action, &target.app_id, target.title.as_deref(), WLRCTL_TIME, go) {
        Ok(went) => went,
        Err(error) if go() => {
            eprintln!("molcajete: asking {} to {} with wlrctl: {error}", target.app_id, action.wlrctl());
            crate::tools::sh_within(&target.wlrctl(action.wlrctl()), WLRCTL_TIME).is_some_and(|out| out.status.success())
        }
        Err(_) => false,
    }
}

/// Windows asked to come forward from here, for the window thread to put
/// on top of its `Stacking`: one already active is raised without a word
/// in the window list (the home screen asked for over a game that never
/// took the focus).
/// With when it was asked for: windows that opened after that are newer.
static RAISED: Mutex<Vec<(Match, Instant)>> = Mutex::new(Vec::new());

fn raised(target: Match, at: Instant) {
    let mut raised = RAISED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    // Only the window thread takes them, and only while it follows the
    // list itself: without it (`wlrctl`), a few at most are kept.
    if raised.len() >= 8 {
        raised.remove(0);
    }
    raised.push((target, at));
}

/// Whether the TV is still nobody's: no game or app on its way, no video.
fn nothing_coming() -> bool {
    !handoff_pending() && !crate::jellyfin::player_wanted()
}

/// How a shelf item finds its window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub app_id: String,
    pub title: Option<String>,
}

/// Whether two app ids are one app's: a desktop file gives the name of its
/// X11 window ("PrismLauncher"), while on Wayland the same window goes by
/// the file's own ("org.prismlauncher.PrismLauncher").
fn same_app(a: &str, b: &str) -> bool {
    let full = |id: &str| id.split('.').count() >= 3 && !id.contains(char::is_whitespace);
    let last = |id: &str| id.rsplit('.').next().unwrap_or(id).to_lowercase();
    a == b || (own_window(a) && own_window(b)) || (full(a) != full(b) && last(a) == last(b))
}

impl Match {
    pub fn app(app_id: &str) -> Self {
        Match { app_id: app_id.into(), title: None }
    }

    pub fn titled(app_id: &str, title: &str) -> Self {
        Match { app_id: app_id.into(), title: Some(title.into()) }
    }

    pub fn finds(&self, window: &Window) -> bool {
        (same_app(&window.app_id, &self.app_id) || window.game.as_ref() == Some(&self.app_id))
            && self.title.as_ref().is_none_or(|title| &window.title == title)
    }

    /// The window to bring forward for this, by the name the compositor
    /// knows it by (a game found through Steam's id has an app id of its
    /// own).
    pub fn front(&self, windows: &[Window]) -> Match {
        // The newest of its windows: a game started from a launcher (Minecraft
        // from Prism Launcher) is the one to come back to.
        match windows.iter().rev().find(|window| self.title.is_none() && self.finds(window)) {
            Some(window) => Match::app(&window.app_id),
            None => self.clone(),
        }
    }

    /// For a Steam game, a shell command that ends it. Many games ignore a
    /// polite close request, so its processes are ended directly: Steam puts
    /// `SteamAppId=<id>` in the environment of everything it launches. They
    /// get four seconds to go by themselves; Java, half a minute: that is
    /// Minecraft, which saves its world on the way out, and one cut off in
    /// the middle of it can lose it.
    pub fn steam_stop(&self) -> Option<String> {
        let id = self.app_id.strip_prefix("steam_app_").filter(|id| id.chars().all(|c| c.is_ascii_digit()))?;
        Some(format!(
                "pids=; for p in /proc/[0-9]*; do \
                   grep -qxzE 'Steam(App|Game)Id={id}' \"$p/environ\" 2>/dev/null && pids=\"$pids ${{p#/proc/}}\"; \
                 done; \
                 [ -n \"$pids\" ] || exit 0; kill -TERM $pids; tries=8; \
                 for p in $pids; do grep -qx java /proc/$p/comm 2>/dev/null && tries=60; done; \
                 while [ $tries -gt 0 ]; do \
                   sleep 0.5; tries=$((tries - 1)); left=; \
                   for p in $pids; do [ -d /proc/$p ] && left=1; done; [ -n \"$left\" ] || exit 0; \
                 done; \
                 kill -KILL $pids 2>/dev/null; true"
        ))
    }

    /// The `wlrctl toplevel <action>` that picks this window. Steam's are
    /// tried by one name, then the other.
    pub fn wlrctl(&self, action: &str) -> String {
        let title = self.title.as_ref().map(|title| format!(" {}", quote(&format!("title:{title}")))).unwrap_or_default();
        let by = |app_id: &str| format!("wlrctl toplevel {action} {}{title}", quote(&format!("app_id:{app_id}")));
        if own_window(&self.app_id) { crate::steam::WINDOWS.map(by).join(" || ") } else { by(&self.app_id) }
    }
}

/// `Watcher::fill`, with `filled` the games' windows seen before.
fn fill_once(filled: &mut Vec<String>, snapshot: &Snapshot, windowed: &[Window]) -> Vec<String> {
    filled.retain(|app_id| snapshot.windows.iter().any(|window| &window.app_id == app_id));
    let mut new: Vec<String> = Vec::new();
    for window in snapshot.windows.iter().filter(|window| window.steam_game().is_some() || made_for_mouse(window) || is_minecraft(window)) {
        if !filled.contains(&window.app_id) && !new.contains(&window.app_id) {
            new.push(window.app_id.clone());
        }
    }
    filled.extend(new.iter().cloned());
    new.into_iter().filter(|app_id| windowed.iter().any(|window| &window.app_id == app_id)).collect()
}

/// Steam's own windows that should never cover a game or the home screen.
/// Big Picture is left alone: it shows when asked for.
const STEAM_CLUTTER: [&str; 6] = ["Steam", "Special Offers", "Launching...", "Steam - News", "Friends List", "Steam Settings"];

/// Apps that always fill the TV. If one leaves full screen (some do from
/// their own menus), it is put back.
const KEEP_FULLSCREEN: [&str; 5] = ["org.jellyfin.JellyfinDesktop", BROWSER_APP_ID, "mpv", crate::youtube::APP_ID, crate::discord::APP_ID];

/// How often the window list is looked at anyway, for what no window event
/// announces: a game's name found later, and the screen left empty.
const TICK: Duration = Duration::from_millis(400);

pub fn watch() -> UnboundedReceiver<Snapshot> {
    let (send, receive) = unbounded();
    // Out of threads (or memory): carry on without it rather than take the
    // home screen down; what is in front is not followed.
    if let Err(error) = std::thread::Builder::new()
        .name("windows".into())
        .spawn(move || {
            let mut watcher = Watcher { send, last: None, bare: 0, games: Games::default(), filled: Vec::new(), for_a_mouse: Default::default() };
            let mut stacking = Stacking::default();
            let mut under = Under::default();
            // Told by the compositor the moment anything changes, so coming
            // back to the home screen, or a game opening, is seen at once.
            // Without the protocol, or if it fails, the list is asked for
            // with `wlrctl` a few times a second instead.
            let followed = crate::toplevel::follow(TICK, |windows, tick| {
                let (small, others, back_to) = under.see(windows);
                if let Some(target) = back_to {
                    bring_forward(target);
                }
                // The pictures too, so that one that is a window again is
                // not taken for one that has just opened, over the rest.
                let stacked: Vec<_> = others.iter().chain(windows.iter().filter(|toplevel| in_corner(toplevel))).cloned().collect();
                let windows = others;
                let windows = windows.as_slice();
                let all: Vec<Window> = windows.iter().map(window).collect();
                let ids = windows.iter().map(|toplevel| toplevel.id).collect();
                let active = windows.iter().find(|toplevel| toplevel.active);
                let (active, active_id) = (active.map(window), active.map(|toplevel| toplevel.id));
                let asked = std::mem::take(&mut *RAISED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
                let top = stacking.see(&stacked, &asked).map(window);
                let visible: Vec<Window> = windows.iter().filter(|toplevel| !toplevel.minimized).map(window).collect();
                let windowed: Vec<Window> =
                    windows.iter().filter(|toplevel| !toplevel.minimized && !toplevel.fullscreen).map(window).collect();
                let [small, small_video] = small;
                let by_mouse = windows.iter().any(|toplevel| toplevel.active && !toplevel.fullscreen);
                let Some(snapshot) = watcher.see(Snapshot { windows: all, ids, active, active_id, top, by_mouse, small, small_video }) else { return false };
                let fill = watcher.fill(&snapshot, &windowed);
                tidy(Some(&visible), Some(&windowed), &fill, true);
                watcher.check_bare(&snapshot, || Some(visible), tick);
                true
            });
            if let Err(error) = followed {
                eprintln!("molcajete: following windows with wlrctl instead: {error}");
            }
            if watcher.send.is_closed() {
                return;
            }
            loop {
                if let Some(snapshot) = snapshot() {
                    let Some(snapshot) = watcher.see(snapshot) else { return };
                    // Steam's pop-ups first, then full screen, each from a
                    // fresh look.
                    tidy(list(&["state:unminimized"]).as_deref(), None, &[], false);
                    let windowed = list(&["state:unfullscreen", "state:unminimized"]);
                    let fill = windowed.as_deref().map(|windowed| watcher.fill(&snapshot, windowed)).unwrap_or_default();
                    tidy(None, windowed.as_deref(), &fill, false);
                    watcher.check_bare(&snapshot, || list(&["state:unminimized"]), true);
                }
                std::thread::sleep(TICK);
            }
        })
    {
        eprintln!("molcajete: could not start the window thread: {error}");
    }
    receive
}

fn window(toplevel: &crate::toplevel::Toplevel) -> Window {
    Window { app_id: toplevel.app_id.clone(), title: toplevel.title.clone(), game: None }
}

/// Keeps a picture in picture out of the way: it takes the focus as it
/// opens, and when it is clicked, and the window that had it gets it back.
/// Not from the home screen's own video while it still fills the screen, or
/// does again: that one is on its way out of the corner, to be watched.
#[derive(Default)]
struct Under {
    /// The windows that have been in front, the last one first. More than
    /// one, since that may be the video itself, before it was small.
    active: Vec<u64>,
    /// When it was last given the focus back.
    returned: Option<Instant>,
}

impl Under {
    /// Whether there is a picture (a browser's, the home screen's own), and
    /// the windows without them, the one it took the focus from still the
    /// active one: to be given it back.
    fn see(&mut self, windows: &[crate::toplevel::Toplevel]) -> ([bool; 2], Vec<crate::toplevel::Toplevel>, Option<Match>) {
        let mut back_to = None;
        let mut others: Vec<_> = windows.iter().filter(|toplevel| !in_corner(toplevel)).cloned().collect();
        if let Some(active) = others.iter().find(|toplevel| toplevel.active) {
            let id = active.id;
            self.active.retain(|other| *other != id && windows.iter().any(|toplevel| toplevel.id == *other));
            self.active.insert(0, id);
        } else if windows.iter().any(|toplevel| in_corner(toplevel) && toplevel.active && !toplevel.fullscreen)
            // Put away on purpose, it stays so (the home screen, as the
            // desktop starts).
            && let Some(at) = self.active.iter().find_map(|id| others.iter().position(|toplevel| toplevel.id == *id && !toplevel.minimized))
        {
            let before = &mut others[at];
            before.active = true;
            if self.returned.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
                self.returned = Some(Instant::now());
                back_to = Some(match before.app_id.as_str() {
                    HOME_APP_ID => Match::app(HOME_APP_ID),
                    app_id => Match::titled(app_id, &before.title),
                });
            }
        }
        ([is_small, is_small_video].map(|kind| windows.iter().any(|toplevel| kind(&toplevel.app_id, &toplevel.title))), others, back_to)
    }
}

/// What the window thread keeps between looks at the screen.
struct Watcher {
    send: UnboundedSender<Snapshot>,
    last: Option<Snapshot>,
    /// How many ticks in a row the screen has been seen empty.
    bare: u32,
    games: Games,
    /// Games' windows already put full screen once (see `fill`).
    filled: Vec<String>,
    /// The apps whose desktop files have been read, and whether each is made
    /// for a mouse.
    for_a_mouse: std::collections::HashMap<String, bool>,
}

impl Watcher {
    /// The games' windows (Steam's, and games added to it from outside its
    /// store) and launchers' (`MOUSE_APPS`) to put full screen: each once, if
    /// it is out of full screen when first seen, as a console shows them. Some open in
    /// a window (Minecraft), and there is no title bar here to make them
    /// bigger. One put in a window later, from its own settings, stays so.
    fn fill(&mut self, snapshot: &Snapshot, windowed: &[Window]) -> Vec<String> {
        // Windows on the desktop, and full screen again back on the TV.
        if DESKTOP.load(Ordering::Relaxed) {
            self.filled.clear();
            return Vec::new();
        }
        fill_once(&mut self.filled, snapshot, windowed)
    }

    /// Takes in one look at the screen and sends it on if it changed.
    /// Returns it with its games named, or None once the home screen has
    /// stopped listening.
    fn see(&mut self, mut snapshot: Snapshot) -> Option<Snapshot> {
        self.games.name(&mut snapshot);
        snapshot.by_mouse = snapshot.by_mouse
            && snapshot.active.as_ref().is_some_and(|window| {
                someones_app(window) && !is_game(window) && *self.for_a_mouse.entry(window.app_id.clone()).or_insert_with(|| crate::apps::for_a_mouse(&window.app_id))
            });
        {
            // Held while noting, so a hand-off starting meanwhile cannot be
            // written over.
            let mut handoff = HANDOFF.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let pending = handoff.is_some_and(|until| Instant::now() < until);
            if let Some(home) = front_note(snapshot.home_in_front() || DESKTOP.load(Ordering::Relaxed), pending) {
                // Steam's "Launching..." and its other pop-ups come before the
                // game itself: still on its way.
                if !home && !snapshot.active.as_ref().is_some_and(is_steam_clutter) {
                    *handoff = None;
                }
                note_front(home);
            }
        }
        // Sent before any tidying, so the home screen hears about a new
        // window (mpv starting) as soon as possible.
        if self.last.as_ref() != Some(&snapshot) {
            self.send.unbounded_send(snapshot.clone()).ok()?;
            self.last = Some(snapshot.clone());
        }
        Some(snapshot)
    }

    /// Nothing has the focus and nothing but the home screen is open (of
    /// `visible`, the windows not minimized), as when Steam quits while the
    /// home screen is minimized (it steps back that way when it starts
    /// behind a game). The TV would stay black: bring it back. Steam's
    /// pop-ups, hidden as they come (`tidy`), do not count: a game that quits
    /// with Steam still running leaves them behind. Seen on two
    /// ticks in a row, so a window that is just changing hands is left
    /// alone, and never while a video is starting or playing: between two
    /// episodes there is a moment with no mpv window, and the home screen
    /// must not take the TV.
    fn check_bare(&mut self, snapshot: &Snapshot, visible: impl FnOnce() -> Option<Vec<Window>>, tick: bool) {
        let lone = snapshot.active.is_none()
            && !DESKTOP.load(Ordering::Relaxed)
            && only_home_left(&snapshot.windows)
            // Steam's "Launching..." is hidden too: a game on its way may
            // show nothing for a while.
            && !handoff_pending()
            && !crate::jellyfin::player_wanted()
            && visible().is_some_and(|open| open.iter().all(|window| window.app_id == HOME_APP_ID));
        if !lone {
            self.bare = 0;
        } else if tick {
            self.bare += 1;
            // On this thread, and only if nothing started meanwhile, so a
            // game or video on its way is never covered.
            let at = Instant::now();
            if self.bare == 2 && nothing_coming() && act_now(&Match::app(HOME_APP_ID), Action::Focus, nothing_coming) {
                raised(Match::app(HOME_APP_ID), at);
            }
        }
    }
}

/// Which window is on top, from the order the window list shows windows
/// being raised in. labwc raises a window when it opens, when it comes back
/// from minimized and when it is focused (and when it is asked to come
/// forward, active or not), but it only offers the focus to an X11 window
/// that takes the focus itself, as Wine's do: a Proton game that does not
/// take it covers the screen while the home screen stays the active window.
#[derive(Default)]
struct Stacking {
    /// Window ids, bottom first.
    order: Vec<u64>,
    /// Each window's minimized and active state at the last look, and when
    /// it was first seen.
    known: std::collections::HashMap<u64, (bool, bool)>,
    seen: std::collections::HashMap<u64, Instant>,
    /// The highest id in the first look. The compositor lists the windows
    /// already open newest first, and then each new one as it opens.
    first: Option<u64>,
}

impl Stacking {
    /// Takes in the window list (oldest first) and the windows asked to
    /// come forward since the last look, and returns the window on top that
    /// is shown: not minimized, not one of Steam's pop-ups, hidden as they
    /// come (`tidy`), and not a picture in the corner. That one is over all of
    /// them, but where it stops being one (home/small_video.rs) it is behind
    /// them until it is asked for.
    fn see<'a>(&mut self, windows: &'a [crate::toplevel::Toplevel], asked: &[(Match, Instant)]) -> Option<&'a crate::toplevel::Toplevel> {
        self.order.retain(|id| windows.iter().any(|toplevel| toplevel.id == *id));
        self.known.retain(|id, _| windows.iter().any(|toplevel| toplevel.id == *id));
        self.seen.retain(|id, _| windows.iter().any(|toplevel| toplevel.id == *id));
        let first = *self.first.get_or_insert_with(|| windows.iter().map(|toplevel| toplevel.id).max().unwrap_or(0));
        // Newer is larger: the first look's windows came newest first.
        let age = |id: u64| if id <= first { -(id as i128) } else { id as i128 };
        // First, as they were asked for, before anything new this look.
        // The window `toplevel::act` picked: the newest that matches. One
        // minimized, or not seen before, comes forward with a word in the
        // list, below. Should a newer one alike have closed about when it
        // was asked for, which of the two was raised cannot be told from
        // here: this one is, erring toward the home screen not counting as
        // in front (the home button brings it back) rather than taking
        // presses behind a game.
        for (target, at) in asked {
            let picked = windows
                .iter()
                .filter(|toplevel| toplevel.app_id == target.app_id && target.title.as_ref().is_none_or(|title| &toplevel.title == title))
                .max_by_key(|toplevel| age(toplevel.id));
            if let Some(toplevel) = picked.filter(|toplevel| !toplevel.minimized && self.known.contains_key(&toplevel.id)) {
                self.raise(toplevel.id);
            }
            // Windows that opened after it was asked for, seen before this
            // look (it is taken in after the request is done): over it.
            let mut newer: Vec<(Instant, u64)> = self.seen.iter().filter(|(_, seen)| *seen > at).map(|(id, seen)| (*seen, *id)).collect();
            newer.sort();
            for (_, id) in newer {
                self.raise(id);
            }
        }
        let now = Instant::now();
        for toplevel in windows {
            self.seen.entry(toplevel.id).or_insert(now);
            if in_corner(toplevel) {
                self.known.insert(toplevel.id, (toplevel.minimized, false));
                self.order.retain(|other| *other != toplevel.id);
                self.order.insert(0, toplevel.id);
                continue;
            }
            let raise = match self.known.insert(toplevel.id, (toplevel.minimized, toplevel.active)) {
                // Opened minimized (Steam's pop-ups by a window rule): at the bottom.
                None if toplevel.minimized => {
                    self.order.insert(0, toplevel.id);
                    false
                }
                None => true,
                Some((was_minimized, was_active)) => {
                    (was_minimized && !toplevel.minimized) || (!was_active && toplevel.active)
                }
            };
            if raise {
                self.raise(toplevel.id);
            }
        }
        self.order.iter().rev().find_map(|id| {
            windows.iter().find(|toplevel| {
                toplevel.id == *id && !toplevel.minimized && !in_corner(toplevel) && !steam_clutter(&toplevel.app_id, &toplevel.title)
            })
        })
    }

    fn raise(&mut self, id: u64) {
        self.order.retain(|other| *other != id);
        self.order.push(id);
    }
}

/// Nothing open but the home screen, the spare mpv (with no video wanted, it
/// waits minimized) and Steam's hidden pop-ups.
fn only_home_left(windows: &[Window]) -> bool {
    windows
        .iter()
        .all(|window| [HOME_APP_ID, crate::jellyfin::PLAYER_APP_ID].contains(&window.app_id.as_str()) || is_steam_clutter(window))
}

/// Set once this copy is on its way out, so its last look at the screen
/// (its own window gone, the game behind it in front) is not noted.
static QUITTING: AtomicBool = AtomicBool::new(false);

/// Where the running copy notes whether the home screen is in front, so the
/// next copy (after an update or a crash) knows whether to take the screen or
/// to stay behind the game or Big Picture that was in front. One per display,
/// so a hidden test copy does not write over the real one.
fn front_file() -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    let display = std::env::var("WAYLAND_DISPLAY").ok()?;
    Some(PathBuf::from(runtime).join(format!("molcajete-front-{display}")))
}

/// What the front file says now: 0 not written yet, 1 home, 2 other.
static NOTED: AtomicU8 = AtomicU8::new(0);

/// Written only when it changes: the window watcher asks every look.
fn note_front(home: bool) {
    if QUITTING.load(Ordering::Relaxed) {
        return;
    }
    let value = if home { 1 } else { 2 };
    if NOTED.swap(value, Ordering::Relaxed) == value {
        return;
    }
    if let Some(path) = front_file() {
        let _ = std::fs::write(path, if home { "home\n" } else { "other\n" });
    }
}

/// Until when something the home screen started (or brought forward) has to
/// take the TV, if it is on its way. Long enough for a Steam game to start.
static HANDOFF: Mutex<Option<Instant>> = Mutex::new(None);
const HANDOFF_WAIT: Duration = Duration::from_secs(60);

/// Whether something the home screen started is still on its way to the TV.
pub fn handoff_pending() -> bool {
    HANDOFF.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).is_some_and(|until| Instant::now() < until)
}

/// One of Steam's own windows that is hidden whenever it shows up.
fn is_steam_clutter(window: &Window) -> bool {
    steam_clutter(&window.app_id, &window.title)
}

/// Whether `window` is an app someone opened, to be found again from the
/// home screen: not the home screen's own, its player's, Steam's, nor a game
/// of Steam's (which has a tile of its own, `library::running_game`), nor
/// one with no name to find it by.
pub fn someones_app(window: &Window) -> bool {
    let ours = [HOME_APP_ID, crate::jellyfin::PLAYER_APP_ID, crate::youtube::APP_ID, crate::discord::APP_ID];
    !window.app_id.is_empty() && window.steam_game().is_none() && !ours.contains(&window.app_id.as_str()) && !own_window(&window.app_id)
}

fn steam_clutter(app_id: &str, title: &str) -> bool {
    own_window(app_id) && STEAM_CLUTTER.contains(&title)
}

/// What to note about the front from one look at the screen: something else
/// in front is noted at once (the hand-off is done); the home screen in front
/// only once nothing it started is still on its way (it never came, or came
/// and went), so a slow game is not taken over by a copy started meanwhile.
fn front_note(home_in_front: bool, handoff_pending: bool) -> Option<bool> {
    match (home_in_front, handoff_pending) {
        (false, _) => Some(false),
        (true, false) => Some(true),
        (true, true) => None,
    }
}

/// Whether the home screen was in front when the copy before this one ended.
pub fn home_was_in_front() -> bool {
    front_file().and_then(|path| std::fs::read_to_string(path).ok()).is_some_and(|text| text.trim() == "home")
}

/// Called just before quitting on purpose (an update, or Settings' restart),
/// which only happens with the home screen in front: notes that, so the next
/// copy takes the screen, unless something just started is still on its way
/// to the TV. Then stops noting what is in front.
pub fn quitting() {
    // Not a quick death, however soon after starting (health.rs).
    crate::health::stopped();
    let handoff = HANDOFF.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if !handoff.is_some_and(|until| Instant::now() < until) {
        note_front(true);
    }
    QUITTING.store(true, Ordering::Relaxed);
}

/// Called as the home screen starts something (a game, an app) or brings it
/// forward: the TV is that window's from now, though it may take a while to
/// appear. A copy started after a crash in between then leaves it alone.
pub fn handing_over() {
    let mut handoff = HANDOFF.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    *handoff = Some(Instant::now() + HANDOFF_WAIT);
    note_front(false);
}

/// What `handing_over` waited for is not coming (its program was not
/// there): the home screen keeps the TV.
pub fn handed_over_nothing() {
    *HANDOFF.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

/// The window that has focus right now, asked once.
pub fn active_now() -> Option<Window> {
    list(&["state:active"])?.into_iter().next()
}

fn snapshot() -> Option<Snapshot> {
    let kinds = [is_small, is_small_video];
    let is = |window: &Window| kinds.map(|kind| kind(&window.app_id, &window.title));
    let all = list(&[])?;
    let [small, small_video] = [0, 1].map(|kind| all.iter().any(|window| is(window)[kind]));
    let windows = all.into_iter().filter(|window| is(window) == [false; 2]).collect();
    let active = list(&["state:active"])?.into_iter().find(|window| is(window) == [false; 2]);
    Some(Snapshot { windows, active, small, small_video, ..Snapshot::default() })
}

/// Hides Steam's pop-ups and keeps full-screen apps full screen. On the
/// watcher's thread, so a compositor that stops answering holds it up once
/// per look at most: after one request through its window list fails (or
/// with `native` false, when the list is polled with `wlrctl` because the
/// compositor does not offer it), the rest go straight to `wlrctl`, and a
/// `wlrctl` that fails ends the tidying for this look.
fn tidy(visible: Option<&[Window]>, windowed: Option<&[Window]>, fill: &[String], mut native: bool) {
    // On the desktop they are windows like any other.
    if DESKTOP.load(Ordering::Relaxed) {
        return;
    }
    let mut ask = |target: Match, action: Action| -> bool {
        if native {
            match crate::toplevel::act(action, &target.app_id, target.title.as_deref(), WLRCTL_TIME, || true) {
                Ok(_) => return true,
                Err(error) => {
                    eprintln!("molcajete: asking {} to {} with wlrctl: {error}", target.app_id, action.wlrctl());
                    native = false;
                }
            }
        }
        crate::tools::sh_within(&target.wlrctl(action.wlrctl()), WLRCTL_TIME).is_some_and(|out| out.status.success())
    };
    for window in visible.unwrap_or_default() {
        if is_steam_clutter(window) && !ask(Match::titled(&window.app_id, &window.title), Action::Minimize) {
            return;
        }
    }
    // A game's windows are all asked for at once, by its app id.
    let mut asked: Vec<&str> = Vec::new();
    for window in windowed.unwrap_or_default() {
        let bars = window.app_id == BROWSER_APP_ID && BROWSER_BARS.load(Ordering::Relaxed);
        let keep = KEEP_FULLSCREEN.contains(&window.app_id.as_str()) && !bars;
        let first = fill.contains(&window.app_id) && !asked.contains(&window.app_id.as_str());
        if (keep || first) && !ask(Match::app(&window.app_id), Action::Fullscreen) {
            return;
        }
        if first {
            asked.push(&window.app_id);
        }
    }
}

/// Windows that are known not to be games.
fn known(app_id: &str) -> bool {
    app_id.starts_with("steam_app_")
        || app_id.starts_with(HOME_APP_ID)
        || own_window(app_id)
        || app_id == crate::jellyfin::PLAYER_APP_ID
        || KEEP_FULLSCREEN.contains(&app_id)
}

/// Finds which Steam game a window belongs to when its name does not say.
/// Steam puts `SteamAppId=<id>` in the environment of every game it starts;
/// a game's window is named after its program.
#[derive(Default)]
struct Games {
    /// Names already worked out, and names that are not games.
    named: std::collections::HashMap<String, Option<String>>,
    /// When the running programs were last looked through.
    looked: Option<std::time::Instant>,
    /// When each open window was first seen.
    seen: std::collections::HashMap<String, std::time::Instant>,
    /// Since when a game added to Steam from outside its store has been seen
    /// running. Only windows that came after are put down to it.
    added_since: Option<std::time::Instant>,
    /// Whether the last look put a window down to such a game, for want of a
    /// better match: looked at again until it ends.
    guessed: bool,
}

impl Games {
    fn name(&mut self, snapshot: &mut Snapshot) {
        let now = std::time::Instant::now();
        for window in &snapshot.windows {
            self.seen.entry(window.app_id.clone()).or_insert(now);
        }
        let unknown = |window: &Window| !known(&window.app_id);
        let new = snapshot.windows.iter().any(|window| unknown(window) && !self.named.contains_key(&window.app_id));
        // A window not yet matched may belong to a game still starting up, so
        // it is looked for again now and then, but not on every pass.
        let again = self.looked.is_none_or(|at| at.elapsed() > Duration::from_secs(5))
            && (self.guessed
                || snapshot.windows.iter().any(|window| unknown(window) && self.named.get(&window.app_id) == Some(&None)));
        if new || again {
            self.looked = Some(now);
            let (programs, added) = game_programs();
            if added.is_empty() {
                self.added_since = None;
            } else {
                self.added_since.get_or_insert(now);
            }
            self.guessed = false;
            for window in snapshot.windows.iter().filter(|window| unknown(window)) {
                let game = game_of(window, &programs);
                // A window that was open before the game started (Kodi, say)
                // is not one of its own.
                let since = self.added_since.is_some_and(|since| self.seen.get(&window.app_id).is_some_and(|seen| *seen >= since));
                // Started by Prism Launcher, and not by way of Steam: not
                // put down to another game that is still running.
                let own = is_minecraft(window).then(crate::prism::playing_id).flatten();
                let guess = added_game(game.is_some() || own.is_some() || !since, &added);
                self.guessed |= guess.is_some();
                self.named.insert(window.app_id.clone(), own.or(game).or(guess));
            }
        }
        // Forget windows that have closed: the same program may be another
        // game next time.
        self.named.retain(|app_id, _| snapshot.windows.iter().any(|window| &window.app_id == app_id));
        self.seen.retain(|app_id, _| snapshot.windows.iter().any(|window| &window.app_id == app_id));
        for window in snapshot.windows.iter_mut().chain(snapshot.active.iter_mut()).chain(snapshot.top.iter_mut()) {
            window.game = self.named.get(&window.app_id).cloned().flatten();
        }
    }
}

/// The Steam game (`steam_app_<id>`) a window belongs to, from the running
/// games' program names. Most windows are named after their program; some
/// engines name every game's window after themselves (Godot's "Godot_Engine"
/// for Slay the Spire 2, whose program is "SlayTheSpire2"), and those carry
/// the game's name as their title instead.
fn game_of(window: &Window, programs: &[(String, String)]) -> Option<String> {
    let title = squash(&window.title);
    programs
        .iter()
        .find(|(program, _)| program.eq_ignore_ascii_case(&window.app_id))
        .or_else(|| {
            programs.iter().find(|(program, _)| {
                // Without an extension ("Game.x86_64"), and never an empty name.
                let stem = program.split_once('.').map_or(program.as_str(), |(stem, _)| stem);
                !title.is_empty() && (squash(program) == title || squash(stem) == title)
            })
        })
        .map(|(_, id)| format!("steam_app_{id}"))
}

/// Letters and digits only, in lower case: "Slay the Spire 2" and
/// "SlayTheSpire2" both become "slaythespire2".
fn squash(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// A window no program name or title ties to a game, while games added to
/// Steam from outside its store (`added`, their ids) run: put down to the
/// one running, if there is only one. Such a game is often a launcher that
/// starts another program (Prism Launcher starting Minecraft in Java), whose
/// windows are named after neither.
fn added_game(matched: bool, added: &[String]) -> Option<String> {
    match added {
        [only] if !matched => Some(format!("steam_app_{only}")),
        _ => None,
    }
}

/// The program names of the running Steam games, with each one's game id,
/// and the ids of the running games added to Steam from outside its store.
fn game_programs() -> (Vec<(String, String)>, Vec<String>) {
    let mut programs = Vec::new();
    let mut added = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else { return (programs, added) };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(environ) = std::fs::read(path.join("environ")) else { continue };
        let Some(id) = game_id(&environ) else { continue };
        if id.parse::<u64>().is_ok_and(|id| id > u32::MAX as u64) && !added.contains(&id) {
            added.push(id.clone());
        }
        if let Some(program) = std::fs::read_link(path.join("exe")).ok().and_then(|exe| Some(exe.file_name()?.to_string_lossy().into_owned())) {
            programs.push((program, id));
        }
    }
    (programs, added)
}

/// The game a process belongs to, from its environment: `SteamAppId`, or
/// for a game added to Steam from outside its store, whose `SteamAppId` is
/// only half of it, `SteamGameId`, the id its tile and Steam start it by.
pub fn game_id(environ: &[u8]) -> Option<String> {
    let var = |name: &[u8]| {
        environ.split(|&byte| byte == 0).find_map(|var| var.strip_prefix(name)).and_then(|id| std::str::from_utf8(id).ok())
    };
    let app = var(b"SteamAppId=").filter(|id| !id.is_empty() && *id != "0")?;
    match var(b"SteamGameId=").and_then(|id| id.parse::<u64>().ok()) {
        Some(game) if game > u32::MAX as u64 => Some(game.to_string()),
        _ => Some(app.to_string()),
    }
}

/// The longest a request about windows may take, through the compositor's
/// list or a `wlrctl`. Either answers in milliseconds; one that hangs (a
/// compositor not answering) is given up on rather than holding the window
/// watcher, or the start, for ever.
const WLRCTL_TIME: Duration = Duration::from_secs(2);

fn list(filters: &[&str]) -> Option<Vec<Window>> {
    let output = crate::tools::output_within(Command::new("wlrctl").arg("toplevel").arg("list").args(filters), WLRCTL_TIME)?;
    answer(output.status.code(), &String::from_utf8_lossy(&output.stdout))
}

/// What one `wlrctl toplevel list` said, from its exit code (`None` when a
/// signal ended it) and its output. wlrctl 0.2 now and then aborts on an
/// assertion, with no output: that is no answer, not an empty screen. Read as
/// "nothing open", it made the home screen take the TV from a playing video
/// and take the controller back, so presses meant for the video restarted it.
/// Exit 1 with no output is "nothing matches", an empty list.
fn answer(code: Option<i32>, stdout: &str) -> Option<Vec<Window>> {
    if !matches!(code, Some(0 | 1)) {
        return None;
    }
    Some(
        stdout
            .lines()
            .filter_map(|line| {
                let (app_id, title) = line.split_once(": ").or_else(|| line.strip_suffix(':').map(|id| (id, "")))?;
                Some(Window { app_id: app_id.into(), title: title.into(), game: None })
            })
            .collect(),
    )
}

pub fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::{BROWSER_APP_ID, HOME_APP_ID, KEEP_FULLSCREEN, Match, Snapshot, Stacking, Window, added_game, answer, fill_once, front_note, game_id, game_of, known, only_home_left, quote, someones_app};
    use crate::toplevel::Toplevel;

    fn toplevel(id: u64, app_id: &str, active: bool, minimized: bool) -> Toplevel {
        Toplevel { id, app_id: app_id.into(), title: String::new(), active, minimized, fullscreen: false }
    }

    /// The app id on top after each look, in order.
    fn tops(looks: &[(Vec<Toplevel>, Vec<Match>)]) -> Vec<Option<String>> {
        let mut stacking = Stacking::default();
        looks
            .iter()
            .map(|(windows, asked)| {
                // Asked for just now.
                let asked: Vec<(Match, std::time::Instant)> = asked.iter().map(|target| (target.clone(), std::time::Instant::now())).collect();
                stacking.see(windows, &asked).map(|top| top.app_id.clone())
            })
            .collect()
    }

    #[test]
    fn a_game_that_never_takes_the_focus_still_covers_the_home_screen() {
        let home = |active| toplevel(1, HOME_APP_ID, active, false);
        let game = toplevel(2, "steam_app_1478500", false, false);
        let tops = tops(&[
            (vec![home(true)], vec![]),
            // The game's window opens; the home screen is still active.
            (vec![home(true), game.clone()], vec![]),
            // The home button: the home screen is asked forward.
            (vec![home(true), game.clone()], vec![Match::app(HOME_APP_ID)]),
            // A on its tile brings it back over the home screen.
            (vec![home(true), game.clone()], vec![Match::app("steam_app_1478500")]),
        ]);
        assert_eq!(tops, [Some(HOME_APP_ID.into()), Some("steam_app_1478500".into()), Some(HOME_APP_ID.into()), Some("steam_app_1478500".into())]);
        let snapshot = |top: &str| Snapshot {
            windows: vec![],
            active: Some(Window { app_id: HOME_APP_ID.into(), title: String::new(), game: None }),
            top: Some(Window { app_id: top.into(), title: String::new(), game: None }),
            ..Default::default()
        };
        assert!(!snapshot("steam_app_1478500").home_in_front());
        assert!(snapshot(HOME_APP_ID).home_in_front());
    }

    #[test]
    fn windows_that_open_minimized_or_are_put_away_do_not_cover_it() {
        let home = |active| toplevel(1, HOME_APP_ID, active, false);
        let tops = tops(&[
            (vec![home(true)], vec![]),
            // Steam's pop-ups, minimized by a window rule as they open; and
            // the spare mpv, which waits minimized.
            (vec![home(true), toplevel(2, "steamwebhelper", false, true), toplevel(3, "mpv", false, true)], vec![]),
            // A video: mpv comes back and takes the focus.
            (vec![home(false), toplevel(3, "mpv", true, false)], vec![]),
            // It ends: its window closes and the home screen is focused.
            (vec![home(true)], vec![]),
            // Big Picture takes the focus, then is minimized.
            (vec![home(false), toplevel(4, "steamwebhelper", true, false)], vec![]),
            (vec![home(true), toplevel(4, "steamwebhelper", false, true)], vec![]),
        ]);
        let home = Some(HOME_APP_ID.to_string());
        assert_eq!(tops, [home.clone(), home.clone(), Some("mpv".into()), home.clone(), Some("steamwebhelper".into()), home]);
    }

    #[test]
    fn a_game_opening_after_the_home_screen_was_asked_forward_stays_over_it() {
        let home = toplevel(1, HOME_APP_ID, true, false);
        let game = toplevel(2, "steam_app_1478500", false, false);
        // The home screen was asked forward, then the game opened, all
        // before the window thread looked again.
        let tops = tops(&[(vec![home.clone()], vec![]), (vec![home, game], vec![Match::app(HOME_APP_ID)])]);
        assert_eq!(tops, [Some(HOME_APP_ID.into()), Some("steam_app_1478500".into())]);
    }

    #[test]
    fn a_game_seen_after_the_home_screen_was_asked_forward_stays_over_it() {
        // The request is taken in at the look after the one that saw the
        // game open, though the game opened after it was made.
        let home = toplevel(1, HOME_APP_ID, true, false);
        let game = toplevel(2, "steam_app_1478500", false, false);
        let mut stacking = Stacking::default();
        assert_eq!(stacking.see(std::slice::from_ref(&home), &[]).map(|top| top.id), Some(1));
        let asked = std::time::Instant::now();
        assert_eq!(stacking.see(&[home.clone(), game.clone()], &[]).map(|top| top.id), Some(2));
        assert_eq!(stacking.see(&[home, game], &[(Match::app(HOME_APP_ID), asked)]).map(|top| top.id), Some(2));
    }

    #[test]
    fn of_two_windows_alike_the_newest_comes_forward() {
        let home = toplevel(1, HOME_APP_ID, true, false);
        let older = toplevel(2, "steam_app_1", false, false);
        let newer = toplevel(3, "steam_app_1", false, false);
        let tops = tops(&[
            (vec![home.clone()], vec![]),
            (vec![home.clone(), older.clone()], vec![]),
            (vec![home.clone(), older.clone(), newer.clone()], vec![]),
            (vec![home.clone(), older.clone(), newer.clone()], vec![Match::app(HOME_APP_ID)]),
            // Back to the game: `act` brings the newest forward.
            (vec![home.clone(), older.clone(), newer], vec![Match::app("steam_app_1")]),
            // It closes: the older one, still behind the home screen, is not on top.
            (vec![home, older], vec![]),
        ]);
        let (home, game) = (Some(HOME_APP_ID.to_string()), Some("steam_app_1".to_string()));
        assert_eq!(tops, [home.clone(), game.clone(), game.clone(), home.clone(), game, home]);
    }

    #[test]
    fn a_minimized_window_asked_for_comes_forward_with_the_list() {
        let home = toplevel(1, HOME_APP_ID, true, false);
        let game = |minimized| toplevel(2, "steam_app_1", false, minimized);
        let tops = tops(&[
            (vec![home.clone()], vec![]),
            (vec![home.clone(), game(true)], vec![]),
            // Asked for while minimized: nothing yet...
            (vec![home.clone(), game(true)], vec![Match::app("steam_app_1")]),
            // ...until the list says it is back.
            (vec![home, game(false)], vec![]),
        ]);
        let (home, game) = (Some(HOME_APP_ID.to_string()), Some("steam_app_1".to_string()));
        assert_eq!(tops, [home.clone(), home.clone(), home, game]);
    }

    #[test]
    fn steams_pop_ups_never_count_as_on_top() {
        let mut stacking = Stacking::default();
        let mut launching = toplevel(2, "steamwebhelper", false, false);
        launching.title = "Launching...".into();
        let windows = [toplevel(1, HOME_APP_ID, true, false), launching];
        let top = stacking.see(&windows, &[]);
        assert_eq!(top.map(|top| top.app_id.as_str()), Some(HOME_APP_ID));
    }

    #[test]
    fn without_the_window_order_only_the_focus_counts() {
        let window = |app_id: &str| Some(Window { app_id: app_id.into(), title: String::new(), game: None });
        assert!(Snapshot { windows: vec![], active: window(HOME_APP_ID), ..Default::default() }.home_in_front());
        assert!(Snapshot::default().home_in_front());
        assert!(!Snapshot { windows: vec![], active: window("steam_app_1"), ..Default::default() }.home_in_front());
        // Nothing has the focus, but a game was raised last.
        assert!(!Snapshot { windows: vec![], active: None, top: window("steam_app_1"), ..Default::default() }.home_in_front());
    }

    fn window(app_id: &str, title: &str, game: Option<&str>) -> Window {
        Window { app_id: app_id.into(), title: title.into(), game: game.map(Into::into) }
    }

    #[test]
    fn a_game_window_is_found_by_its_program_or_its_title() {
        let programs = vec![
            ("SlayTheSpire2".to_string(), "2868840".to_string()),
            ("crashpad_handler".to_string(), "2868840".to_string()),
            ("Terraria.bin.x86_64".to_string(), "105600".to_string()),
            ("Celeste.bin.x86_64".to_string(), "504230".to_string()),
        ];
        let game = |app_id: &str, title: &str| game_of(&window(app_id, title, None), &programs);
        // Named after its program.
        assert_eq!(game("Terraria.bin.x86_64", "Terraria: Journey's End").as_deref(), Some("steam_app_105600"));
        // Named after its engine, titled with the game's name.
        assert_eq!(game("Godot_Engine", "Slay the Spire 2").as_deref(), Some("steam_app_2868840"));
        // A program with an extension, by its title.
        assert_eq!(game("UnityPlayer", "Celeste").as_deref(), Some("steam_app_504230"));
        // Neither: not a game.
        assert_eq!(game("Godot_Engine", "Some Other Game"), None);
        assert_eq!(game("org.gnome.Nautilus", ""), None);
    }

    #[test]
    fn a_game_is_put_full_screen_once_when_it_first_opens_in_a_window() {
        let minecraft = window("Minecraft* 1.21.1", "Minecraft", Some("steam_app_1"));
        let celeste = window("steam_app_504230", "Celeste", None);
        let chrome = window("google-chrome", "Page", None);
        let shown = |windows: &[&Window]| Snapshot { windows: windows.iter().map(|window| (*window).clone()).collect(), ..Default::default() };
        let mut filled = Vec::new();
        let all = shown(&[&minecraft, &celeste, &chrome]);
        // Minecraft opens in a window, Celeste full screen: only Minecraft.
        assert_eq!(fill_once(&mut filled, &all, &[minecraft.clone(), chrome.clone()]), ["Minecraft* 1.21.1"]);
        // A launcher made for a mouse too, once, Steam's or not; its later
        // dialogs, named alike, are left as they come.
        let prism = window("org.prismlauncher.PrismLauncher", "", None);
        let with_prism = shown(&[&minecraft, &celeste, &chrome, &prism]);
        assert_eq!(fill_once(&mut filled, &with_prism, std::slice::from_ref(&prism)), ["org.prismlauncher.PrismLauncher"]);
        assert!(fill_once(&mut filled, &with_prism, std::slice::from_ref(&prism)).is_empty());
        // Minecraft from a launcher that is not Steam's, too.
        let alone = window("Minecraft 1.8.9", "", None);
        assert_eq!(fill_once(&mut Vec::new(), &shown(&[&alone, &chrome]), &[alone.clone(), chrome.clone()]), ["Minecraft 1.8.9"]);
        // Put back in a window later, from their own settings: left so.
        assert!(fill_once(&mut filled, &all, &[minecraft.clone(), celeste.clone(), chrome.clone()]).is_empty());
        // Closed and opened again: once more.
        fill_once(&mut filled, &shown(&[&chrome]), std::slice::from_ref(&chrome));
        assert_eq!(fill_once(&mut filled, &all, std::slice::from_ref(&minecraft)), ["Minecraft* 1.21.1"]);
    }

    #[test]
    fn a_game_added_to_steam_is_known_by_its_whole_id() {
        let environ = |vars: &[&str]| vars.iter().flat_map(|var| var.bytes().chain([0])).collect::<Vec<u8>>();
        // Prism Launcher, added to Steam: SteamAppId is the shortcut's appid.
        let prism = environ(&["HOME=/home/x", "SteamAppId=3706030524", "SteamGameId=15917279898591297536"]);
        assert_eq!(game_id(&prism).as_deref(), Some("15917279898591297536"));
        // A Steam game: both the same.
        assert_eq!(game_id(&environ(&["SteamAppId=105600", "SteamGameId=105600"])).as_deref(), Some("105600"));
        assert_eq!(game_id(&environ(&["SteamAppId=105600"])).as_deref(), Some("105600"));
        assert_eq!(game_id(&environ(&["SteamAppId=0", "SteamGameId=15917279898591297536"])), None);
        assert_eq!(game_id(&environ(&["PATH=/bin"])), None);
        // A window nothing names goes to the one game added to Steam running.
        let one = ["15917279898591297536".to_string()];
        assert_eq!(added_game(false, &one).as_deref(), Some("steam_app_15917279898591297536"));
        assert_eq!(added_game(true, &one), None);
        assert_eq!(added_game(false, &[]), None);
        assert_eq!(added_game(false, &[one[0].clone(), "15917279898591297537".into()]), None);
        assert!(Match::app("steam_app_15917279898591297536").steam_stop().unwrap().contains("Steam(App|Game)Id=15917279898591297536"));
    }

    #[test]
    fn a_tile_finds_its_window_by_either_of_its_names() {
        let prism = Match::app("PrismLauncher");
        let window = |app_id: &str| window(app_id, "Prism Launcher 12.0.0", None);
        assert!(prism.finds(&window("org.prismlauncher.PrismLauncher")) && prism.finds(&window("PrismLauncher")));
        assert_eq!(prism.front(&[window("org.prismlauncher.PrismLauncher")]), Match::app("org.prismlauncher.PrismLauncher"));
        assert!(!prism.finds(&window("org.prismlauncher.Other")) && !prism.finds(&window("prism")));
        // Two apps of two makers.
        assert!(!Match::app("org.a.Player").finds(&window("org.b.Player")));
        assert!(!Match::app("1").finds(&window("Minecraft* 1.21.1")));
        assert!(!Match::app("google-chrome").finds(&window("molcajete")));
    }

    #[test]
    fn a_game_tile_finds_its_window_by_steam_id_and_brings_it_forward_by_its_own_name() {
        // Terraria's window is named after its program, not steam_app_105600.
        let tile = Match::app("steam_app_105600");
        let terraria = window("Terraria.bin.x86_64", "Terraria", Some("steam_app_105600"));
        assert!(tile.finds(&terraria));
        assert_eq!(tile.front(std::slice::from_ref(&terraria)), Match::app("Terraria.bin.x86_64"));
        // A launcher and the game it started: the game, the newer.
        let prism = window("org.prismlauncher.PrismLauncher", "Prism Launcher", Some("steam_app_1"));
        let minecraft = window("Minecraft* 1.21.4", "Minecraft* 1.21.4", Some("steam_app_1"));
        assert_eq!(Match::app("steam_app_1").front(&[prism, minecraft]), Match::app("Minecraft* 1.21.4"));
        // Nothing open yet: asked for by the tile's own name.
        assert_eq!(tile.front(&[]), tile);
        // A title narrows it down, and is kept.
        let titled = Match::titled("google-chrome", "YouTube");
        assert!(!titled.finds(&window("google-chrome", "New Tab", None)));
        assert_eq!(titled.front(&[window("google-chrome", "YouTube", None)]), titled);
    }

    #[test]
    fn a_window_that_opens_over_the_video_is_told_apart() {
        let window = |app_id: &str| Window { app_id: app_id.into(), title: "It".into(), game: None };
        let look = |open: &[(&str, u64)], active: &str, top: &str| Snapshot {
            windows: open.iter().map(|(app_id, _)| window(app_id)).collect(),
            ids: open.iter().map(|(_, id)| *id).collect(),
            active: Some(window(active)),
            top: Some(window(top)),
            ..Default::default()
        };
        let before = look(&[(HOME_APP_ID, 1), ("mpv", 2), ("gimp", 3)], "mpv", "mpv");
        let open = [(HOME_APP_ID, 1), ("mpv", 2), ("gimp", 3), ("slow", 4)];
        assert_eq!(look(&open, "slow", "slow").over_the_video(&before), Some(&window("slow")));
        // A game that covers it without taking the focus.
        assert_eq!(look(&open, "mpv", "slow").over_the_video(&before), Some(&window("slow")));
        // Opened behind it; one that was open, gone back to; the home screen.
        assert_eq!(look(&open, "mpv", "mpv").over_the_video(&before), None);
        assert_eq!(look(&open, "gimp", "gimp").over_the_video(&before), None);
        assert_eq!(look(&open, HOME_APP_ID, HOME_APP_ID).over_the_video(&before), None);
        // Not over a video.
        assert_eq!(look(&open, "slow", "slow").over_the_video(&look(&open[..2], HOME_APP_ID, HOME_APP_ID)), None);
    }

    #[test]
    fn a_picture_in_picture_is_no_window_of_the_tvs() {
        let picture = |active: bool| Toplevel { title: "Picture in picture".into(), ..toplevel(9, "", active, false) };
        let mut under = super::Under::default();
        let (small, others, back_to) = under.see(&[toplevel(1, HOME_APP_ID, true, false), toplevel(2, "molcajete-youtube", false, false)]);
        assert!(small == [false; 2] && others.len() == 2 && back_to.is_none());
        // It opens with the focus: the home screen is still in front.
        let look = [toplevel(1, HOME_APP_ID, false, false), toplevel(2, "molcajete-youtube", false, false), picture(true)];
        let (small, others, back_to) = under.see(&look);
        assert!(small == [true, false] && others.len() == 2);
        assert_eq!(back_to, Some(Match::app(HOME_APP_ID)));
        // Asked for once, then given a moment.
        assert_eq!(under.see(&look).2, None);
        assert!(others[0].active && !others[1].active);
        // The home screen minimized, for the desktop: left so.
        let mut under = super::Under { active: vec![1], returned: None };
        assert_eq!(under.see(&[toplevel(1, HOME_APP_ID, false, true), picture(true)]).2, None);
        // Without it, nothing is made active that is not.
        let (_, others, back_to) = under.see(&[toplevel(1, HOME_APP_ID, false, false), picture(false)]);
        assert!(!others[0].active && back_to.is_none());
    }

    #[test]
    fn a_video_out_of_the_corner_is_behind_until_it_is_asked_for() {
        let home = |active| toplevel(1, HOME_APP_ID, active, false);
        let video = |title: &str, active| Toplevel { title: title.into(), ..toplevel(2, "mpv", active, false) };
        let tops = tops(&[
            (vec![home(false), video("Frieren - mpv", true)], vec![]),
            // Into the corner: the home screen is what is under it.
            (vec![home(true), video(super::SMALL, false)], vec![]),
            // Put away, behind it.
            (vec![home(true), video("Frieren - mpv", false)], vec![]),
            (vec![home(false), video("Frieren - mpv", true)], vec![Match::app("mpv")]),
        ]);
        let [mpv, home] = ["mpv", HOME_APP_ID].map(|app_id| Some(app_id.to_string()));
        assert_eq!(tops, [mpv.clone(), home.clone(), home, mpv]);
    }

    #[test]
    fn nor_is_the_home_screens_own_video_in_the_corner() {
        let video = |title: &str| Toplevel { title: title.into(), ..toplevel(9, "mpv", true, false) };
        let mut under = super::Under::default();
        let (small, others, _) = under.see(&[toplevel(1, HOME_APP_ID, false, false), video("Frieren - mpv")]);
        assert!(small == [false; 2] && others.len() == 2);
        // Renamed: on its way there. The focus was its own, so nothing is
        // given it back; the home screen is asked for.
        let (small, others, back_to) = under.see(&[toplevel(1, HOME_APP_ID, false, false), video(super::SMALL)]);
        assert!(small == [false, true] && others.len() == 1 && back_to.is_none());
        // Clicked there, it gives the focus back.
        under.see(&[toplevel(1, HOME_APP_ID, true, false), Toplevel { active: false, ..video(super::SMALL) }]);
        let clicked = [toplevel(1, HOME_APP_ID, false, false), video(super::SMALL)];
        assert_eq!(under.see(&clicked).2, Some(Match::app(HOME_APP_ID)));
        // Shrunk over another window, which had the focus before it: that
        // one gets it, not one put away since.
        let (home, foot) = (toplevel(1, HOME_APP_ID, false, true), |active| toplevel(2, "foot", active, false));
        let mut under = super::Under::default();
        under.see(&[toplevel(1, HOME_APP_ID, true, false)]);
        under.see(&[home.clone(), foot(true), Toplevel { active: false, ..video("Frieren - mpv") }]);
        under.see(&[home.clone(), foot(false), video("Frieren - mpv")]);
        let (_, others, back_to) = under.see(&[home, foot(false), video(super::SMALL)]);
        assert_eq!(back_to, Some(Match::titled("foot", "")));
        assert!(others[1].active && !others[0].active);
        // Full screen again, it keeps it.
        let mut under = super::Under { active: vec![1], returned: None };
        let whole = [toplevel(1, HOME_APP_ID, false, false), Toplevel { fullscreen: true, ..video(super::SMALL) }];
        assert_eq!(under.see(&whole).2, None);
    }

    #[test]
    fn only_a_steam_game_is_ended_by_its_processes() {
        let stop = Match::app("steam_app_2379780").steam_stop().unwrap();
        assert!(stop.contains("Steam(App|Game)Id=2379780"));
        assert!(stop.contains("kill -TERM") && stop.contains("kill -KILL"));
        assert_eq!(Match::app("google-chrome").steam_stop(), None);
        // Not a number: never pasted into the script.
        assert_eq!(Match::app("steam_app_1;reboot").steam_stop(), None);
    }

    #[test]
    fn wlrctl_picks_by_app_id_and_title_quoted() {
        assert_eq!(Match::app("mpv").wlrctl("focus"), "wlrctl toplevel focus 'app_id:mpv'");
        assert_eq!(
            Match::titled("foot", "Someone's \"shell\"").wlrctl("minimize"),
            "wlrctl toplevel minimize 'app_id:foot' 'title:Someone'\\''s \"shell\"'"
        );
        // Steam's by either name.
        assert_eq!(
            Match::titled("steamwebhelper", "Steam").wlrctl("find"),
            "wlrctl toplevel find 'app_id:steam' 'title:Steam' || wlrctl toplevel find 'app_id:steamwebhelper' 'title:Steam'"
        );
    }

    #[test]
    fn steams_windows_are_found_by_either_name() {
        let big_picture = Match::titled("steam", "Steam Big Picture Mode");
        let window = |app_id: &str, title: &str| Window { app_id: app_id.into(), title: title.into(), game: None };
        assert!(big_picture.finds(&window("steam", "Steam Big Picture Mode")) && big_picture.finds(&window("steamwebhelper", "Steam Big Picture Mode")));
        assert!(!big_picture.finds(&window("steam", "Steam")) && !big_picture.finds(&window("steam_app_10", "Steam Big Picture Mode")));
    }

    #[test]
    fn known_apps_are_not_taken_for_games() {
        for app in ["steam_app_10", HOME_APP_ID, "mpv", "steam", "steamwebhelper", BROWSER_APP_ID, crate::discord::APP_ID] {
            assert!(known(app), "{app}");
        }
        assert!(!known("Terraria.bin.x86_64"));
    }

    #[test]
    fn only_apps_someone_opened_get_tiles() {
        assert!(someones_app(&window("org.prismlauncher.PrismLauncher", "", None)));
        assert!(someones_app(&window("Minecraft* 1.21.1", "", None)));
        for app_id in ["", HOME_APP_ID, "mpv", "steamwebhelper", "steam_app_7", crate::youtube::APP_ID] {
            assert!(!someones_app(&window(app_id, "", None)), "{app_id}");
        }
        assert!(!someones_app(&window("Minecraft* 1.21.1", "", Some("steam_app_7"))));
    }

    #[test]
    fn the_pointer_is_on_in_what_is_made_for_a_mouse_alone() {
        let front = |app_id: &str| Snapshot { windows: vec![window(app_id, "", None)], active: Some(window(app_id, "", None)), ..Default::default() };
        let browser = front(BROWSER_APP_ID);
        assert!(browser.browser_in_front() && browser.pointer_in_front() && !browser.discord_in_front());
        let discord = front("molcajete-discord");
        assert!(discord.discord_in_front() && discord.pointer_in_front() && !discord.browser_in_front());
        // Prism Launcher, on Wayland and on X11, however it was started;
        // not the Minecraft it starts.
        assert!(front("org.prismlauncher.PrismLauncher").pointer_in_front());
        assert!(front("prismlauncher").pointer_in_front());
        assert!(!front("Minecraft* 1.21.1").pointer_in_front());
        // An ordinary app in a window (the watcher says so).
        assert!(!front("thunar").pointer_in_front());
        assert!(Snapshot { by_mouse: true, ..front("thunar") }.pointer_in_front());
        // YouTube is driven as a remote, not a pointer.
        assert!(!front(crate::youtube::APP_ID).pointer_in_front());
        // Discord's Chrome as an app window would be named after the site:
        // not this one.
        assert!(!front("chrome-discord.com__app-Default").pointer_in_front());
        for app_id in [HOME_APP_ID, "mpv", "steamwebhelper", "steam_app_10"] {
            assert!(!front(app_id).pointer_in_front(), "{app_id}");
        }
        assert!(!Snapshot::default().pointer_in_front());
        // Behind the home screen, Discord is open but the pointer is off.
        let behind = Snapshot { windows: vec![window("molcajete-discord", "", None), window(HOME_APP_ID, "", None)], active: Some(window(HOME_APP_ID, "", None)), ..Default::default() };
        assert!(!behind.pointer_in_front() && behind.home_in_front());
    }

    #[test]
    fn discord_is_kept_full_screen_and_does_not_keep_the_tv() {
        assert!(KEEP_FULLSCREEN.contains(&"molcajete-discord"));
        let home = window(HOME_APP_ID, "", None);
        assert!(!only_home_left(&[home, window("molcajete-discord", "Discord", None)]));
    }

    #[test]
    fn a_steam_game_in_front_is_steam_but_not_steams_own_interface() {
        let front = |app_id: &str, game: Option<&str>| super::Snapshot { active: Some(window(app_id, "", game)), ..Default::default() };
        // By its name since December 2026, and the one before.
        for name in ["steam", "steamwebhelper"] {
            let big_picture = front(name, None);
            assert!(big_picture.steam_in_front() && big_picture.steam_ui_in_front());
        }
        // A Proton game, and a native one found through its program.
        for game in [front("steam_app_1478500", None), front("Terraria.bin.x86_64", Some("steam_app_105600"))] {
            assert!(game.steam_in_front() && !game.steam_ui_in_front());
        }
        let home = front(HOME_APP_ID, None);
        assert!(!home.steam_in_front() && !home.steam_ui_in_front());
    }

    #[test]
    fn steams_hidden_pop_ups_do_not_keep_the_tv_black() {
        let window = |app_id: &str, title: &str| Window { app_id: app_id.into(), title: title.into(), game: None };
        let home = window(HOME_APP_ID, "");
        assert!(only_home_left(&[home.clone(), window("mpv", "")]));
        assert!(only_home_left(&[home.clone(), window("steam", "Steam"), window("steamwebhelper", "Special Offers")]));
        // Big Picture, a game or an app still open is not the home screen alone.
        assert!(!only_home_left(&[home.clone(), window("steam", "Steam Big Picture Mode")]));
        assert!(!only_home_left(&[home.clone(), window("steam_app_123", "Game")]));
        assert!(!only_home_left(&[home, window(BROWSER_APP_ID, "")]));
    }

    #[test]
    fn the_home_screen_is_noted_in_front_only_once_nothing_it_started_is_on_its_way() {
        assert_eq!(front_note(false, true), Some(false));
        assert_eq!(front_note(false, false), Some(false));
        assert_eq!(front_note(true, true), None);
        assert_eq!(front_note(true, false), Some(true));
    }

    #[test]
    fn a_crashed_wlrctl_is_no_answer_not_an_empty_screen() {
        // Killed by its own assertion (SIGABRT): no exit code, no output.
        assert_eq!(answer(None, ""), None);
        assert_eq!(answer(Some(134), ""), None);
        // Nothing matches.
        assert_eq!(answer(Some(1), ""), Some(vec![]));
        let open = answer(Some(0), "mpv: The Apothecary Diaries\nmolcajete: \nmolcajete:\n").unwrap();
        let ids: Vec<_> = open.iter().map(|window| (window.app_id.as_str(), window.title.as_str())).collect();
        assert_eq!(ids, [("mpv", "The Apothecary Diaries"), ("molcajete", ""), ("molcajete", "")]);
    }

    #[test]
    fn bad_wlrctl_output_never_panics() {
        for text in crate::fuzz::texts("molcajete: molcajete\nmpv: Frieren - E6\nsteam_app_1145360: Hades\ngoogle-chrome:\n") {
            for code in [None, Some(0), Some(1), Some(-1)] {
                for window in answer(code, &text).unwrap_or_default() {
                    known(&window.app_id);
                }
            }
        }
    }

    #[test]
    fn a_window_title_reaches_the_shell_as_one_word_whatever_it_holds() {
        // Titles come from other programs: nothing in one may run.
        let titles = ["it's", "a\"b", "$(touch /tmp/x)", "`id`", "a; b", "x\ny", "\\", "'", "''", "%s", "é漢🎮", "-n", ""];
        let samples: Vec<String> = titles.iter().map(|title| title.to_string()).chain(crate::fuzz::texts("Steam's \"Launching\" $(x) `y` ; z").into_iter().filter(|text| !text.contains('\0') && text.len() < 10_000)).collect();
        for title in samples {
            let out = std::process::Command::new("sh").arg("-c").arg(format!("printf '%s' {}", quote(&title))).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout), title.as_str(), "{title:?}");
        }
    }
}
