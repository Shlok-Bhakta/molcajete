//! The home screen: the focused item's art across the whole TV, graded into
//! black, with the shelf names on the left and one ribbon of tiles at the bottom.

mod backdrop;
mod browse;
mod corner;
mod games;
mod idle;
mod logo;
mod quick;
mod ribbon;
mod search;
mod settings;
mod sleep;

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use futures::{
    StreamExt,
    channel::mpsc::{UnboundedSender, unbounded},
};
use gpui::{
    Bounds, Context, Entity, FocusHandle, Pixels, Size, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle,
    WindowKind, WindowOptions, div, hsla,
    layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions},
    linear_color_stop, linear_gradient, point, prelude::*, px, rgb, size,
};

use crate::{
    Back, Details, Down, Find, Left, Right, Secondary, Select, Up,
    cursor::{self, CursorView},
    detail::{self, Detail},
    grab::{self, Key},
    icons::{self, Button},
    input::{self, Nav},
    keyboard::{self, Action, Board, KeyboardView, Typist},
    jellyfin::{self, MediaShelf, PlayerEvent, Session},
    player::{self, PlayerView},
    pointer::Browse,
    library::{self, Item, Shelf},
    motion::{self, Presence, Tween, ease, mix},
    pictures::Pictures,
    sound::{self, Sound},
    status,
    update::{self, State, Status},
    windows::{self, Snapshot},
    youtube,
};

// Catppuccin Mocha. The background is true black so an OLED panel turns those pixels off.
const TEXT: u32 = 0xcdd6f4;
const SUBTEXT: u32 = 0xa6adc8;
const OVERLAY: u32 = 0x6c7086;
const LAVENDER: u32 = 0xb4befe;
const GREEN: u32 = 0xa6e3a1;
const RED: u32 = 0xf38ba8;
const YELLOW: u32 = 0xf9e2af;

/// Seconds for one loop of the whole-screen drift that keeps pixels from resting.
const DRIFT_PERIOD: f32 = 420.0;
/// How far the drift moves, at 1080p. Scales with the screen.
const DRIFT_REACH: f32 = 14.0;

/// How long focus moves take, and pages and larger changes (motion.rs).
pub(crate) const MOVE_TIME: Duration = motion::QUICK;
pub(crate) const FADE_TIME: Duration = motion::ENTER;

/// How many shelf names the list on the left shows at once, and the
/// height of each one's row. More than that scroll.
const NAMES_SHOWN: usize = 7;
const NAME_ROW: f32 = 64.;

/// Names for the shelves remembered between starts (`jellyfin::kept_shelves`).
const KEPT_LISTS: &str = "lists";
const KEPT_LIBRARIES: &str = "libraries";

/// How long a notice stays up before it slides away.
const NOTICE_TIME: Duration = Duration::from_secs(7);
/// A ready update restarts the home screen only after this long without input.
const RESTART_AFTER_IDLE: Duration = Duration::from_secs(4);
/// After handing the screen to an app, the pads are left to it for this long
/// even if the app's window has not come up yet.
const HAND_OVER: Duration = Duration::from_secs(2);
/// Steam pulls itself forward again after the home screen has been asked for:
/// Start (of Select + Start) opens a menu in Big Picture, which raises it.
/// For this long after going home, that is undone.
const STAY_HOME: Duration = Duration::from_secs(2);
/// Steam brings Big Picture up when a game ends. For this long after a game
/// started (or returned to) from here ends, or is closed from here, Big
/// Picture is sent back behind the home screen.
const LEAVE_STEAM: Duration = Duration::from_secs(10);
/// Long enough for the home screen's window to come up after a restart.
const STAY_HOME_AT_START: Duration = Duration::from_secs(5);
/// How long an app just started is shown as opening (and a second A on it
/// ignored) while its window is on its way. Steam can take this long.
const OPENING_WAIT: Duration = Duration::from_secs(30);
/// After B stops a video the home screen is in front at once, and counts as
/// in front this long even while the window watcher still sees mpv, which
/// is being ended behind it.
const LEFT_VIDEO_FOR: Duration = Duration::from_secs(3);
/// For this long after B stops a video, more B presses do nothing: the
/// presses that stopped it must not also close the details page under it.
const BACK_GUARD: Duration = Duration::from_millis(1000);

/// A short message that slides in from a corner and leaves on its own.
struct Notice {
    title: String,
    detail: String,
    color: u32,
    /// Small offset from the usual spot, different for each notice, so no
    /// two notices light exactly the same pixels.
    nudge: (f32, f32),
    since: Instant,
    shown: Presence,
}

/// The Quick Connect code as drawn: kept while it fades away.
struct ConnectShown {
    code: String,
    link: Option<String>,
    shown: Presence,
}

pub struct Home {
    /// Every picture the home screen draws is decoded through this, which
    /// keeps memory bounded (pictures.rs).
    pictures: Entity<Pictures>,
    shelves: Vec<Shelf>,
    shelf: usize,
    /// Focused item in each shelf, remembered when moving between shelves.
    item: Vec<usize>,
    started: Instant,
    focus: FocusHandle,
    /// What is open on screen, from the compositor. Controllers are read
    /// straight from the kernel, so this is how the home screen knows to stop
    /// steering while a game is in front.
    screen: Snapshot,
    notice: Option<Notice>,
    notices_shown: usize,
    last_input: Instant,
    /// Apps just started and not yet seen, by the window they will open and
    /// the command that starts them, and when: their tiles say "Opening"
    /// until that window appears (or `OPENING_WAIT` passes).
    opening: Vec<(windows::Match, String, Instant)>,
    /// The press being handled is a held direction repeating, not a fresh
    /// press: the shelves wrap around only on a fresh one.
    repeating: bool,
    /// The screen's size in layout pixels, once the home window fills it: the
    /// window's own size. GPUI's display size is wrong at fractional scales
    /// (a 4K screen at scale 1.5 reads as 1920x1080); see `screen`.
    full_screen: Option<Size<Pixels>>,
    /// Set when a newer version is installed; the home screen restarts into
    /// it once it is in front and idle.
    restart_pending: bool,
    keyboard: Option<WindowHandle<KeyboardView>>,
    /// Whether the home screen's window has the focus, as the compositor
    /// says the moment it changes (`screen` is only looked at every so often).
    home_active: bool,
    /// When the home screen last came back to the front, until the first
    /// frame after it is drawn (logged with `MOLCAJETE_DEBUG`).
    back_at: Option<Instant>,
    /// Set while the keyboard is open; the controllers are grabbed for it.
    keyboard_open: Arc<AtomicBool>,
    /// Set while the home screen keeps the controllers to itself (input.rs).
    own_pads: Arc<AtomicBool>,
    /// Set while the web browser is in front: the controllers then drive a
    /// pointer (input.rs, pointer.rs).
    browser: Arc<AtomicBool>,
    /// The pointer drawn over the browser, while it is in front (cursor.rs).
    cursor: Option<WindowHandle<CursorView>>,
    /// When the screen was last handed to an app or game from here.
    handed_over: Option<Instant>,
    /// Until when anything coming forward is undone (see `STAY_HOME`).
    stay_home: Option<Instant>,
    /// Until when Big Picture coming forward is undone (see `LEAVE_STEAM`).
    leave_steam: Option<Instant>,
    /// The game last started or returned to from here, and whether its
    /// window has been seen yet. When it closes, the home screen comes back.
    game_from_home: Option<(windows::Match, bool)>,
    keys: UnboundedSender<Key>,
    typist: Option<Typist>,
    jellyfin: Option<Session>,
    /// A Quick Connect code waiting to be approved, shown in the middle,
    /// with the page a phone opens to approve it.
    connect_code: Option<String>,
    connect_link: Option<String>,
    connect_shown: Option<ConnectShown>,
    events: UnboundedSender<Event>,
    /// When focus last moved and where it was before, for the title's rise
    /// and the shelf change.
    moved_at: Instant,
    previous: Option<(usize, usize)>,
    /// The picture behind everything, and the row of tiles (backdrop.rs, ribbon.rs).
    backdrop: backdrop::Backdrop,
    ribbon: ribbon::Ribbon,
    /// While dimmed for being idle (idle.rs): which turn of pictures is
    /// showing and its picture. Zero and none while in use.
    idle_turn: usize,
    idle_picture: Option<std::path::PathBuf>,
    /// The pan and zoom when input last came, eased back from at `woke_at`.
    woke_pan: backdrop::Pan,
    woke_at: Instant,
    /// Whether the last frame was panning, so the first one after input knows.
    was_idle: bool,
    /// The controls drawn over a playing video.
    player: Option<WindowHandle<PlayerView>>,
    /// Which playback the controls belong to.
    playback: Option<u64>,
    /// When B last stopped a video (see `LEFT_VIDEO_FOR`, `BACK_GUARD`).
    left_video: Option<Instant>,
    /// The number of the newest short-list read applied.
    shelves_asked: u64,
    /// The search page, while it is open (search.rs), and after it is
    /// closed while it fades away.
    search: Option<search::Search>,
    search_leaving: Option<search::Search>,
    /// A library search to open once the libraries are read, for screenshots.
    preview_library: Option<String>,
    /// How dim the screen is for being idle; waking brightens it quickly.
    dim: Tween,
    /// A show's or movie's details page, drawn over the shelves. The shelves
    /// keep their focus underneath for when it closes.
    detail: Option<Detail>,
    /// How far the list of shelf names is scrolled, in 1080p units.
    names_scroll: Tween,
    /// The Settings page, while it is open (src/settings, home/settings.rs).
    settings: Option<crate::settings::Settings>,
    /// The quick settings panel the home button opens (quick.rs), kept
    /// while it slides away.
    quick: Option<quick::Quick>,
    sleep: sleep::SleepTimer,
    /// The network and the controllers' batteries, for the corner (corner.rs).
    status: status::Status,
    low_batteries: status::LowWatch,
    /// Set while a video stops before sleeping: which playback, and until
    /// when to wait for it.
    sleep_after_stop: Option<(Option<u64>, Instant)>,
}

/// News from background work: Jellyfin sign-in and library loading.
enum Event {
    Code(String, String),
    SignedIn(Session),
    /// Short lists, numbered by when they were asked for (see `ask_number`).
    Shelves(u64, Vec<MediaShelf>),
    /// One shelf per Jellyfin library (browse.rs).
    Library(Vec<MediaShelf>),
    /// Pictures fetched after their tiles were shown.
    Pictures(Vec<browse::Picture>),
    /// Search results for the question with this number (search.rs).
    Found(u64, Result<Vec<jellyfin::Media>, String>),
    Failed(String),
    /// Something is not ready yet and is being tried again.
    Waiting(String),
    /// From playback number `u64`; others' events are ignored.
    Player(u64, PlayerEvent),
    /// A preview frame for item `String` at the given second.
    Preview(String, f64, std::path::PathBuf),
    Detail(detail::Update),
    /// Fresh game shelves from Steam's files, and the games that just
    /// finished downloading (games.rs).
    Games(Vec<Shelf>, Vec<(String, bool)>),
    /// News for the Settings page from its background threads.
    Settings(u64, crate::settings::Update),
    /// The network and the controllers' batteries, read again.
    Status(status::Status),
    /// The sound, for the quick settings panel.
    QuickAudio(Result<crate::settings::audio::Audio, String>),
    /// A phone casting to YouTube, or stopping it (dial.rs).
    Cast(crate::dial::Cast),
}

impl Home {
    pub fn new(shelves: Vec<Shelf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        cx.observe_window_activation(window, |this, window, cx| {
            this.home_active = window.is_window_active();
            // Coming back to the front: draw a fresh frame straight away
            // rather than show the one left from when it went behind.
            if this.home_active {
                this.back_at.get_or_insert_with(Instant::now);
                cx.notify();
            }
        })
        .detach();
        // Also between frames: a window that is not drawing (behind a game)
        // still hears that the screen changed (a scale tried in Settings).
        cx.observe_window_bounds(window, |this, window, _| {
            this.full_screen = window.is_fullscreen().then(|| window.viewport_size());
        })
        .detach();

        // The compositor focuses every new window. When the home screen
        // starts (after an update, say) while a game or Big Picture is in
        // front, it steps back at once and hands the focus back. But when the
        // copy before was in front itself, the window behind it only got the
        // focus because that copy closed: then the home screen takes it back.
        // That holds even when nothing has the focus yet as it starts: the
        // compositor may hand it to the window behind a moment later.
        let mut stay_home = None;
        let other = windows::active_now().filter(|active| active.app_id != windows::HOME_APP_ID);
        match at_start(windows::home_was_in_front(), other.is_some()) {
            AtStart::TakeTheScreen => stay_home = Some(Instant::now() + STAY_HOME_AT_START),
            AtStart::StepBack => {
                if let Some(other) = other {
                    window.minimize_window();
                    launch(&windows::Match::titled(&other.app_id, &other.title).wlrctl("focus"));
                }
            }
            AtStart::Stay => {}
        }

        let mut screen = windows::watch();
        cx.spawn(async move |this, cx| {
            while let Some(snapshot) = screen.next().await {
                if this.update(cx, |this, cx| {
                    // Coming back from a game or a video counts as input, so
                    // the screen is not found dimmed (idle.rs).
                    // Seen only with the home screen's own window in front,
                    // not in a moment with no window in front at all.
                    let shown = |snapshot: &Snapshot| snapshot.active.as_ref().is_some_and(|window| window.app_id == windows::HOME_APP_ID);
                    let was_shown = shown(&this.screen);
                    if !this.screen.home_in_front() && snapshot.home_in_front() {
                        this.last_input = Instant::now();
                        this.back_at.get_or_insert_with(Instant::now);
                    }
                    let player_was_in_front = this.screen.player_in_front();
                    this.screen = snapshot;
                    this.settle_opening();
                    crate::dial::RUNNING.store(this.screen.youtube_open(), Ordering::Relaxed);
                    let player_in_front = this.screen.player_in_front();
                    // Only a change in what the watcher sees moves the
                    // controls: mpv's first report may already have put
                    // them in front before the watcher noticed mpv.
                    if player_in_front != player_was_in_front {
                        crate::timing::note(|| format!("mpv {}", if player_in_front { "in front" } else { "no longer in front" }));
                    }
                    if let Some(handle) = this.player
                        && player_in_front != player_was_in_front
                    {
                        let _ = handle.update(cx, |view, _, cx| {
                            if view.in_front != player_in_front {
                                view.in_front = player_in_front;
                                // Coming to the front (mpv starting, or going
                                // back to it) shows the controls for a moment.
                                if player_in_front {
                                    view.show();
                                }
                                cx.notify();
                            }
                        });
                    }
                    this.watch_game_from_home();
                    this.keep_home();
                    this.sync_pads();
                    this.sync_browser(cx);
                    // Not seen while away, nor on the update that brings the
                    // home screen back: those changes go straight in place.
                    this.place_running_games(!was_shown || !shown(&this.screen));
                    cx.notify();
                })
                .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        // Moves from the controllers while the on-screen keyboard has them.
        let (keys, mut key_moves) = unbounded();
        cx.spawn(async move |this, cx| {
            while let Some(key) = key_moves.next().await {
                if this.update(cx, |this, cx| this.keyboard_key(key, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        let (events, mut event_stream) = unbounded();
        cx.spawn(async move |this, cx| {
            while let Some(event) = event_stream.next().await {
                if this.update(cx, |this, cx| this.on_event(event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        // Phones casting to YouTube.
        let (casts, mut cast_stream) = unbounded();
        crate::dial::serve(casts);
        let cast_events = events.clone();
        cx.spawn(async move |_, _| {
            while let Some(cast) = cast_stream.next().await {
                if cast_events.unbounded_send(Event::Cast(cast)).is_err() {
                    break;
                }
            }
        })
        .detach();

        // Controllers feed the same moves as the keyboard.
        let keyboard_open = Arc::new(AtomicBool::new(false));
        let own_pads = Arc::new(AtomicBool::new(false));
        let browser = Arc::new(AtomicBool::new(false));
        let controllers = input::controllers(keyboard_open.clone(), own_pads.clone(), browser.clone());
        let mut pads = controllers.nav;
        let mut browse = controllers.browse;
        cx.spawn(async move |this, cx| {
            while let Some(news) = browse.next().await {
                if this.update(cx, |this, cx| this.on_browse(news, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Some((nav, repeat)) = pads.next().await {
                let sent = this.update(cx, |this, cx| {
                    this.repeating = repeat;
                    // In the sleep timer's last minute, a press where it
                    // can be seen only keeps the machine up, the home
                    // button included.
                    if (this.screen.home_in_front() || this.screen.player_in_front()) && this.snooze(cx) {
                        return;
                    }
                    // The B presses that stopped a video (mashed while it was
                    // slow to go) must not also back out of what is under it,
                    // or cancel a video started right after.
                    if this.back_guarded(nav) {
                        return;
                    }
                    // Steam borrows the controllers while it is in front:
                    // Big Picture and Steam games handle the home button
                    // themselves. Select + Start always comes back.
                    let go_home = match nav {
                        Nav::Home => true,
                        Nav::HomeButton => !this.screen.steam_in_front(),
                        _ => false,
                    };
                    if nav == Nav::Keyboard {
                        // Steam has its own keyboard (Steam + X).
                        if !this.screen.steam_in_front() {
                            this.open_keyboard(cx);
                        }
                    } else if nav == Nav::HomeButton && this.home_in_front() {
                        // Already home: the home button opens quick settings.
                        this.toggle_quick(cx);
                    } else if go_home {
                        // A video mpv says is playing counts as in front even
                        // before the watcher has seen it.
                        let video = this.video_takes_presses(cx);
                        if !this.screen.home_in_front() || video {
                            launch(&windows::Match::app(windows::HOME_APP_ID).wlrctl("focus"));
                            // Take the pads back now rather than at the next
                            // look at the screen.
                            this.handed_over = None;
                            this.own_pads.store(true, Ordering::Relaxed);
                            this.stay_home = Some(Instant::now() + STAY_HOME);
                        }
                        if video {
                            this.player_behind(cx);
                        }
                    } else {
                        let video = this.video_takes_presses(cx);
                        let front = Front {
                            home: this.home_in_front(),
                            player: this.screen.player_in_front(),
                            youtube: this.screen.youtube_in_front(),
                        };
                        match press_for(nav, front, video) {
                            PressFor::Home => this.nav(nav, cx),
                            PressFor::Video => this.player_nav(nav, cx),
                            PressFor::Remote => this.remote(nav),
                            PressFor::Nobody => {}
                        }
                    }
                });
                if sent.is_err() {
                    break;
                }
            }
        })
        .detach();

        let mut updates = update::watch();
        cx.spawn(async move |this, cx| {
            while let Some(status) = updates.next().await {
                if this.update(cx, |this, cx| this.on_update(status, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        // Repaint twice a second (a few times while the idle pan runs):
        // moves the drift along, keeps the clock right and checks whether a
        // pending update can restart now.
        cx.spawn(async move |this, cx| {
            let mut every = Duration::from_millis(500);
            loop {
                cx.background_executor().timer(every).await;
                let quit = this.update(cx, |this, cx| {
                    cx.notify();
                    this.player_tick(cx);
                    this.sleep_tick(cx);
                    this.keep_home();
                    this.sync_pads();
                    this.sync_browser(cx);
                    every = this.tick();
                    this.restart_pending
                        // Not with Settings open: a picture being tried
                        // would lose its way back.
                        && this.settings.is_none()
                        && this.quick.is_none()
                        && this.screen.home_in_front()
                        // Not while something just started is on its way:
                        // the new copy would take the TV from it.
                        && !windows::handoff_pending()
                        && this.last_input.elapsed() >= RESTART_AFTER_IDLE
                        && this.notice.as_ref().is_none_or(|notice| notice.since.elapsed() >= Duration::from_secs(3))
                });
                match quit {
                    // The session starts the new version straight away.
                    Ok(true) => {
                        windows::quitting();
                        cx.update(|cx| cx.quit());
                        break;
                    }
                    Ok(false) => {}
                    Err(_) => break,
                }
            }
        })
        .detach();

        let mut home = Home {
            pictures: Pictures::new(cx, crate::pictures::HOME_BUDGET),
            item: vec![0; shelves.len()],
            shelves,
            shelf: 0,
            started: Instant::now(),
            focus,
            screen: Snapshot::default(),
            notice: None,
            notices_shown: 0,
            last_input: Instant::now(),
            opening: Vec::new(),
            repeating: false,
            full_screen: None,
            restart_pending: false,
            keyboard: None,
            home_active: window.is_window_active(),
            back_at: None,
            keyboard_open,
            own_pads,
            browser,
            cursor: None,
            handed_over: None,
            stay_home,
            leave_steam: None,
            game_from_home: None,
            keys,
            typist: None,
            jellyfin: None,
            connect_code: None,
            connect_link: None,
            connect_shown: None,
            events,
            moved_at: Instant::now(),
            previous: None,
            backdrop: backdrop::Backdrop::new(),
            ribbon: ribbon::Ribbon::new(),
            idle_turn: 0,
            idle_picture: None,
            woke_pan: backdrop::Pan::default(),
            woke_at: Instant::now(),
            was_idle: false,
            player: None,
            playback: None,
            left_video: None,
            shelves_asked: 0,
            search: None,
            search_leaving: None,
            preview_library: None,
            dim: Tween::new(0., MOVE_TIME),
            detail: None,
            names_scroll: Tween::new(0., MOVE_TIME),
            settings: None,
            quick: None,
            sleep: sleep::SleepTimer::default(),
            status: status::Status::default(),
            low_batteries: status::LowWatch::default(),
            sleep_after_stop: None,
        };
        home.start_jellyfin();
        games::watch(home.events.clone());
        let events = home.events.clone();
        status::watch(move |status| events.unbounded_send(Event::Status(status)).is_ok());
        // For screenshots: the quick settings panel open at a row ("sleep").
        if let Ok(what) = std::env::var("MOLCAJETE_PREVIEW_QUICK") {
            let handle = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = handle.update(cx, |home, cx| home.preview_quick(&what, cx));
            });
        }
        // For screenshots: the sleep timer running with this many seconds left.
        // Only in a test copy, which never really sleeps.
        if let Some(left) = std::env::var("MOLCAJETE_PREVIEW_SLEEP").ok().and_then(|secs| secs.parse().ok())
            && crate::dry_launch()
        {
            home.sleep.set_left(Duration::from_secs(left), Instant::now());
        }
        // For screenshots: open the keyboard at start. Use with
        // MOLCAJETE_NO_CONTROLLERS so the real pads are left alone.
        if std::env::var_os("MOLCAJETE_PREVIEW_KEYBOARD").is_some() {
            let handle = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = handle.update(cx, |home, cx| home.open_keyboard(cx));
            });
        }
        // For screenshots: the player's controls over a made-up episode, with
        // no mpv and nothing sent to Jellyfin. The value picks the scene.
        if let Ok(scene) = std::env::var("MOLCAJETE_PREVIEW_PLAYER") {
            let handle = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = handle.update(cx, |home, cx| home.preview_player(&scene, cx));
            });
        }
        // For screenshots: open a search page at start, so a test never
        // has to press Enter on the home shelf (a dropped key there could
        // start an app). The value names the scope: "apps", "games",
        // "jellyfin" or a Jellyfin library's name, which opens once the
        // libraries are read; anything else is all of Jellyfin.
        if let Ok(scope) = std::env::var("MOLCAJETE_PREVIEW_SEARCH") {
            let handle = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = handle.update(cx, |home, cx| home.preview_search(&scope, cx));
            });
        }
        // For screenshots: controller presses for the keyboard opened above,
        // by name ("right,down,shift"), as if from a pad.
        // Only in a test copy, which types nothing for real.
        if let Ok(names) = std::env::var("MOLCAJETE_PREVIEW_KEYS")
            && crate::dry_launch()
        {
            let handle = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = handle.update(cx, |home, cx| {
                    for key in names.split(',').filter_map(grab::preview_key) {
                        home.keyboard_key(key, cx);
                    }
                });
            });
        }
        // For screenshots: the Settings page at a section, such as
        // "network", "sound:2" or "network:password" (settings/mod.rs).
        if let Ok(what) = std::env::var("MOLCAJETE_PREVIEW_SETTINGS") {
            let handle = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = handle.update(cx, |home, cx| home.preview_settings(&what, cx));
            });
        }
        home
    }

    fn focused(&self) -> &Item {
        &self.shelves[self.shelf].items[self.item[self.shelf]]
    }

    /// The screen's size in layout pixels, for sizing the overlays: the home
    /// window's once it fills the screen, else (before that, or in a
    /// `--windowed` test window) GPUI's.
    fn screen(&self, cx: &gpui::App) -> Size<Pixels> {
        self.full_screen.unwrap_or_else(|| display_size(cx))
    }

    fn open_keyboard(&mut self, cx: &mut Context<Self>) {
        self.open_keyboard_at(false, None, cx);
    }

    /// The overlay's edge is fixed when it is created, so moving it means
    /// closing it and opening it again at the other end, with the same
    /// `board` (focus and layer).
    fn open_keyboard_at(&mut self, at_top: bool, board: Option<Board>, cx: &mut Context<Self>) {
        if self.keyboard.is_some() {
            return;
        }
        // On the search page the keyboard edits the home screen's own
        // field; anywhere else it types through a virtual keyboard.
        let searching = self.search_in_front() && self.screen.home_in_front();
        if !searching && self.typist.is_none() {
            match Typist::new() {
                Ok(typist) => self.typist = Some(typist),
                Err(error) => {
                    self.notify("Keyboard unavailable", error.to_string(), RED);
                    return;
                }
            }
        }
        let options = WindowOptions {
            titlebar: None,
            focus: false,
            app_id: Some("molcajete-keyboard".into()),
            window_background: WindowBackgroundAppearance::Transparent,
            // Laid out for 1920 wide and scaled to the screen, like the
            // controls: a fixed 1920 left it half size on a 4K TV at scale 1.
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: keyboard_size(self.screen(cx)),
            })),
            // An overlay along the bottom that never takes keyboard focus, so
            // what it types goes to the app underneath.
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "molcajete-keyboard".into(),
                layer: Layer::Overlay,
                anchor: Anchor::LEFT | Anchor::RIGHT | if at_top { Anchor::TOP } else { Anchor::BOTTOM },
                keyboard_interactivity: KeyboardInteractivity::None,
                ..Default::default()
            }),
            ..Default::default()
        };
        let already_grabbed = self.keyboard_open.load(Ordering::Relaxed);
        if searching {
            self.search_to_field();
        }
        let board = board.unwrap_or_else(|| Board::new(searching));
        let view = |cx: &mut gpui::App| {
            cx.new(|cx| {
                let mut view = KeyboardView::new(board, cx);
                view.at_top = at_top;
                view
            })
        };
        match cx.open_window(options, |_, cx| view(cx)) {
            Ok(handle) => {
                if !already_grabbed {
                    sound::play(Sound::Open);
                }
                self.keyboard = Some(handle);
                if !already_grabbed && std::env::var_os("MOLCAJETE_NO_CONTROLLERS").is_none() {
                    self.keyboard_open.store(true, Ordering::Relaxed);
                    grab::grab(self.keyboard_open.clone(), self.keys.clone());
                }
            }
            Err(error) => self.notify("Keyboard unavailable", error.to_string(), RED),
        }
    }

    fn close_keyboard(&mut self, cx: &mut Context<Self>) {
        if self.keyboard.is_some() {
            sound::play(Sound::Close);
        }
        self.keyboard_open.store(false, Ordering::Relaxed);
        if let Some(handle) = self.keyboard.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    fn keyboard_key(&mut self, key: Key, cx: &mut Context<Self>) {
        let Some(handle) = self.keyboard else {
            // The pads must never stay grabbed with no keyboard to show for it.
            self.close_keyboard(cx);
            return;
        };
        let Ok((action, at_top, board)) =
            handle.update(cx, |view, _, cx| (view.key(key, cx), view.at_top, view.board.clone()))
        else {
            // The window went away underneath us.
            self.keyboard = None;
            self.close_keyboard(cx);
            return;
        };
        // On the search page the keyboard stays at the bottom: at the top it
        // would cover the field.
        if key == Key::Flip && !board.direct {
            // Keep the grab and the board; only the window moves.
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            self.keyboard = None;
            self.open_keyboard_at(!at_top, Some(board), cx);
            if self.keyboard.is_none() {
                self.close_keyboard(cx);
            }
            return;
        }
        if board.direct {
            // Another app came to the front: the field being edited is no
            // longer the one on screen.
            if !self.home_active && !self.screen.home_in_front() {
                self.close_keyboard(cx);
                return;
            }
            self.search_keyboard(action, cx);
            return;
        }
        match action {
            Action::Close => self.close_keyboard(cx),
            // OK: Enter, and done with the keyboard. Not over the home screen
            // itself, which would take that Enter, arriving after the
            // keyboard is gone, as a press on the focused tile.
            Action::Accept => {
                if !self.home_active && !self.screen.home_in_front() {
                    self.type_out(action);
                }
                self.close_keyboard(cx);
            }
            _ => self.type_out(action),
        }
    }

    fn type_out(&mut self, action: Action) {
        if let Some(typist) = self.typist.as_mut() {
            typist.act(action);
        }
    }

    /// Signs in with a saved session, or offers the Connect tile.
    fn start_jellyfin(&mut self) {
        let events = self.events.clone();
        match Session::load() {
            // A server that is not answering yet (still starting after a
            // boot, or paged out to disk) is asked again, more slowly each
            // time, rather than taken for a sign-in that expired.
            Some(session) => {
                std::thread::spawn(move || {
                    // The shelves as they were last time, at once: after an
                    // update the server may take seconds to answer. They
                    // go before anything read now, which replaces them.
                    if let Some(lists) = jellyfin::kept_shelves(&session, KEPT_LISTS) {
                        let _ = events.unbounded_send(Event::Shelves(0, lists));
                    }
                    if let Some(libraries) = jellyfin::kept_shelves(&session, KEPT_LIBRARIES) {
                        let _ = events.unbounded_send(Event::Library(libraries));
                    }
                    let mut wait = Duration::from_secs(2);
                    let mut told = false;
                    while !events.is_closed() {
                        let event = match session.check() {
                            jellyfin::SignIn::Valid => Event::SignedIn(session),
                            jellyfin::SignIn::Expired => Event::Failed("Jellyfin sign-in expired".into()),
                            jellyfin::SignIn::Unreachable => {
                                if !std::mem::replace(&mut told, true)
                                    && events.unbounded_send(Event::Waiting("Jellyfin is not answering yet".into())).is_err()
                                {
                                    return;
                                }
                                std::thread::sleep(wait);
                                wait = (wait * 2).min(Duration::from_secs(30));
                                continue;
                            }
                        };
                        let _ = events.unbounded_send(event);
                        return;
                    }
                });
            }
            None => library::add_to_home(&mut self.shelves[0].items, library::connect_jellyfin()),
        }
    }

    fn connect_jellyfin(&mut self) {
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = jellyfin::quick_connect_start().and_then(|(code, secret)| {
                let link = format!("{}/web/#/quickconnect", jellyfin::phone_address());
                let _ = events.unbounded_send(Event::Code(code, link));
                jellyfin::quick_connect_finish(&secret)
            });
            let _ = events.unbounded_send(match result {
                Ok(session) => Event::SignedIn(session),
                Err(error) => Event::Failed(error),
            });
        });
    }

    /// Reads the media shelves in the background, now and every two minutes:
    /// the short lists first, then every library (browse.rs).
    fn load_library(&self, session: Session) {
        let events = self.events.clone();
        std::thread::spawn(move || {
            let mut libraries_at = Instant::now();
            while !events.is_closed() {
                let asked = ask_number();
                let read = match jellyfin::shelves(&session) {
                    Ok(shelves) => events.unbounded_send(Event::Shelves(asked, shelves)).is_ok(),
                    Err(error) => {
                        eprintln!("molcajete: could not read Jellyfin: {error}");
                        false
                    }
                };
                // The libraries keep their own two minutes, whatever the
                // short lists did.
                if Instant::now() >= libraries_at {
                    if !browse::load(&session, &events) {
                        return;
                    }
                    libraries_at = Instant::now() + Duration::from_secs(120);
                }
                // A failed read is tried again soon rather than in two minutes.
                std::thread::sleep(Duration::from_secs(if read { 120 } else { 10 }));
            }
        });
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Cast(cast) => self.cast(cast),
            Event::Code(code, link) => {
                self.connect_code = Some(code);
                self.connect_link = Some(link);
            }
            Event::SignedIn(session) => {
                crate::timing::note(|| "signed in".into());
                self.connect_link = None;
                let fresh = self.connect_code.take().is_some();
                self.shelves[0].items.retain(|item| !item.connects_jellyfin);
                self.item[0] = self.item[0].min(self.shelves[0].items.len() - 1);
                if fresh {
                    self.notify("Jellyfin connected", "Your shows and movies are on the way", GREEN);
                }
                self.load_library(session.clone());
                self.jellyfin = Some(session);
                // A video chosen from here starts in an mpv already open.
                jellyfin::keep_spare_player();
            }
            // A read that started earlier but finished later is stale.
            // Reads are numbered from 1; 0 is the shelves remembered from
            // last time, taken only before any read.
            Event::Shelves(asked, media) => {
                crate::timing::note(|| "media shelves in".into());
                if asked >= self.shelves_asked {
                    self.shelves_asked = asked;
                    // Remembered in the order they are shown, so an older
                    // read can never replace a newer one.
                    if asked > 0
                        && let Some(session) = &self.jellyfin
                    {
                        jellyfin::keep_shelves(session, KEPT_LISTS, media.clone());
                    }
                    self.set_media_shelves(media, false);
                    // A remembered tile had no way to fetch its background.
                    self.want_hero();
                }
            }
            Event::Library(media) => {
                crate::timing::note(|| "libraries in".into());
                self.set_media_shelves(media, true);
                self.want_hero();
                self.on_libraries(cx);
            }
            Event::Pictures(pictures) => self.apply_pictures(pictures),
            Event::Found(asked, result) => self.on_found(asked, result),
            // Reloading watch data is right whichever playback stopped.
            Event::Player(playback, PlayerEvent::Stopped) => {
                // The stopped video's last position has reached Jellyfin:
                // now it can sleep. An earlier video's late stop does not count.
                if self.sleep_after_stop.is_some_and(|(waiting, _)| waiting == Some(playback)) {
                    self.sleep_after_stop = None;
                    quick::suspend();
                }
                self.reload_watch_data()
            }
            Event::Player(playback, _) if self.playback != Some(playback) => {}
            Event::Player(_, PlayerEvent::Exited { finished }) => {
                // A file played to its end goes on to the next episode,
                // unless its card was dismissed, in the same mpv window.
                let next = self.player.and_then(|handle| handle.read(cx).ok().and_then(|view| view.next_after_end(finished)));
                match (next, self.jellyfin.clone()) {
                    (Some(media), Some(session)) => self.play(session, media, cx),
                    // mpv waits for a next file: close it, and come back
                    // here at once if it was in front.
                    _ if self.screen.player_in_front() => self.leave_video(cx),
                    _ => {
                        jellyfin::stop_player();
                        self.close_player(cx);
                    }
                }
            }
            Event::Player(_, PlayerEvent::Tracks(tracks)) => {
                if let Some(handle) = self.player {
                    let _ = handle.update(cx, |view, _, cx| {
                        view.tracks = tracks;
                        cx.notify();
                    });
                }
            }
            Event::Player(_, PlayerEvent::Position { position, duration, paused }) => {
                if let Some(handle) = self.player {
                    let _ = handle.update(cx, |view, _, cx| {
                        view.report(position, duration, paused);
                        cx.notify();
                    });
                }
            }
            Event::Player(_, PlayerEvent::Failed(error)) => {
                self.close_player(cx);
                self.notify("Could not play", error, RED);
            }
            Event::Preview(id, at, path) => {
                if let Some(handle) = self.player {
                    let _ = handle.update(cx, |view, _, cx| {
                        // Only the frame for this video and the scrub still shown.
                        if view.media.id == id && view.scrub == Some(at) {
                            view.preview = Some((at, path));
                            cx.notify();
                        }
                    });
                }
            }
            Event::Detail(update) => {
                if let Some(page) = &mut self.detail {
                    page.update(update);
                }
            }
            Event::Games(shelves, finished) => self.set_game_shelves(shelves, finished),
            Event::Settings(page, update) => self.on_settings_update(page, update),
            Event::Status(status) => self.on_status(status),
            Event::QuickAudio(audio) => self.on_quick_audio(audio),
            Event::Waiting(what) => self.notify("Jellyfin", format!("{what}; trying again"), YELLOW),
            Event::Failed(error) => {
                self.connect_code = None;
                // Shelves remembered from last time are no use signed out.
                if self.jellyfin.is_none() {
                    self.replace_shelves(|kind| matches!(kind, library::Kind::Lists | library::Kind::Library), Vec::new());
                }
                if self.jellyfin.is_none() && !self.shelves[0].items.iter().any(|item| item.connects_jellyfin) {
                    library::add_to_home(&mut self.shelves[0].items, library::connect_jellyfin());
                }
                self.notify("Jellyfin", error, RED);
            }
        }
        cx.notify();
    }

    /// Starts playing, with the controls window over the picture.
    fn play(&mut self, session: Session, media: jellyfin::Media, cx: &mut Context<Self>) {
        // The mpv already open plays it, and may be behind the home screen
        // (the home button was pressed during the last video): forward.
        if jellyfin::player_open() && !self.screen.player_in_front() {
            launch(&windows::Match::app(jellyfin::PLAYER_APP_ID).wlrctl("focus"));
        }
        // mpv first: it starts on its own thread while the controls window
        // opens here, rather than after it.
        let events = self.events.clone();
        let playback = jellyfin::play(session.clone(), media.clone(), move |playback, event| {
            let _ = events.unbounded_send(Event::Player(playback, event));
        });
        self.playback = Some(playback);
        if let Some(old) = self.player.take() {
            let _ = old.update(cx, |_, window, _| window.remove_window());
        }
        let options = player_window_options(self.screen(cx));
        let view_media = media.clone();
        // An mpv already in front (one video replacing another) keeps the
        // controls; otherwise they appear when mpv takes the focus or first
        // reports. Until then the "Starting" card answers the press, and
        // presses are the video's (see `video_takes_presses`).
        let in_front = self.screen.player_in_front();
        let view = move |cx: &mut gpui::App| {
            cx.new(|cx| {
                let mut view = PlayerView::new(view_media, cx);
                view.in_front = in_front;
                view.starting_now();
                view
            })
        };
        if let Ok(handle) = cx.open_window(options, |_, cx| view(cx)) {
            self.player = Some(handle);
            // The episode after this one, asked for once per playback, off
            // this thread. It goes to this playback's own controls window.
            if media.kind == "Episode" {
                let (send, receive) = futures::channel::oneshot::channel();
                let (session, current) = (session.clone(), media.clone());
                std::thread::spawn(move || {
                    let _ = send.send(jellyfin::next_episode(&session, &current));
                });
                cx.spawn(async move |_, cx| {
                    if let Ok(Some(next)) = receive.await {
                        let _ = handle.update(cx, |view, _, cx| {
                            view.up_next = Some(next);
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
        }
    }

    /// Continue watching, Next up and an open details page change after
    /// something has been watched.
    fn reload_watch_data(&mut self) {
        // Pages kept from earlier would offer the old position for a moment.
        jellyfin::forget_details();
        if let Some(page) = &self.detail {
            page.refresh();
        }
        if let Some(session) = self.jellyfin.clone() {
            let events = self.events.clone();
            std::thread::spawn(move || {
                let asked = ask_number();
                if let Ok(shelves) = jellyfin::shelves(&session) {
                    let _ = events.unbounded_send(Event::Shelves(asked, shelves));
                }
            });
        }
    }

    /// Takes the controls away.
    fn close_player(&mut self, cx: &mut Context<Self>) {
        self.playback = None;
        if let Some(handle) = self.player.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    /// Whether controller presses are for the video playing (or starting)
    /// rather than the home screen. From the press that starts a video the
    /// home screen is still in front for a while, so without this a second A
    /// would start the video over.
    fn video_takes_presses(&self, cx: &gpui::App) -> bool {
        self.playback.is_some() && self.player.is_some_and(|handle| handle.read(cx).is_ok_and(PlayerView::takes_presses))
    }

    /// B stops the video: the controls go and the home screen comes to the
    /// front now, while mpv is ended and Jellyfin told behind it. Waiting
    /// for mpv to close its full-screen window first took a second or more
    /// at 4K.
    fn leave_video(&mut self, cx: &mut Context<Self>) {
        jellyfin::stop_player();
        self.close_player(cx);
        launch(&windows::Match::app(windows::HOME_APP_ID).wlrctl("focus"));
        self.handed_over = None;
        self.own_pads.store(true, Ordering::Relaxed);
        self.left_video = Some(Instant::now());
    }

    /// Whether B stopped a video less than `BACK_GUARD` ago: more B presses
    /// then do nothing.
    fn back_guarded(&self, nav: Nav) -> bool {
        nav == Nav::Back && self.left_video.is_some_and(|at| at.elapsed() < BACK_GUARD)
    }

    /// Whether a video B stopped is still on its way out (see
    /// `LEFT_VIDEO_FOR`), and no other has been started since.
    fn leaving_video(&self) -> bool {
        self.playback.is_none() && self.left_video.is_some_and(|at| at.elapsed() < LEFT_VIDEO_FOR)
    }

    /// Whether the home screen has the presses: in front as the watcher saw
    /// it, or in front of a video B stopped that the watcher still sees.
    fn home_in_front(&self) -> bool {
        self.screen.home_in_front() || (self.leaving_video() && self.screen.player_in_front())
    }

    /// The home screen was asked for over the video: its controls hide now
    /// rather than when the watcher next looks.
    fn player_behind(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.player {
            let _ = handle.update(cx, |view, _, cx| {
                view.in_front = false;
                cx.notify();
            });
        }
    }

    /// Opens the details page for something picked from a library shelf or
    /// from search; an episode opens its show with that season chosen.
    fn open_details(&mut self, media: jellyfin::Media, _cx: &mut Context<Self>) {
        if let Some(session) = self.jellyfin.clone() {
            self.open_detail(session, media);
        }
    }

    /// The controller while a video plays. Any press shows the controls,
    /// except A and B on "Skip opening" or the next episode card.
    fn player_nav(&mut self, nav: Nav, cx: &mut Context<Self>) {
        use serde_json::json;
        if self.snooze(cx) {
            return;
        }
        let Some(handle) = self.player else {
            // Not ours (mpv started some other way): just pause and stop.
            match nav {
                Nav::Select => jellyfin::player_command(json!(["cycle", "pause"])),
                Nav::Back => jellyfin::stop_player(),
                _ => {}
            }
            return;
        };
        let session = self.jellyfin.clone();
        let events = self.events.clone();
        let mut play_next = None;
        let mut close = false;
        let mut leave = false;
        let _ = handle.update(cx, |view, _, cx| {
            view.tick();
            cx.notify();
            // The made-up playback for screenshots has no mpv to update it.
            let demo = view.demo.is_some();
            let seek = |view: &mut PlayerView, to: f64| {
                jellyfin::player_command(json!(["seek", to, "absolute"]));
                view.seeked(to);
            };

            // While it starts, B gives up on it; nothing else does anything.
            if view.starting() {
                if view.start_nav(nav) == player::StartPress::Cancel {
                    sound::play(Sound::Back);
                    if demo {
                        close = true;
                    } else {
                        leave = true;
                    }
                }
                return;
            }

            // The tracks panel takes every press while it is open.
            if view.tracks_open() {
                match view.tracks_nav(nav) {
                    Some(pick) => {
                        jellyfin::player_command(pick.command());
                        // The show's next episodes start with it too.
                        if !demo
                            && view.media.kind == "Episode"
                            && let Some(series) = &view.media.series_id
                        {
                            crate::choices::remember(series, &pick);
                        }
                        sound::play(Sound::Select);
                    }
                    None if matches!(nav, Nav::Back | Nav::Secondary) => sound::play(Sound::Back),
                    None if matches!(nav, Nav::Up | Nav::Down | Nav::Left | Nav::Right) => sound::play(Sound::Move),
                    None => {}
                }
                return;
            }

            // A and B answer a pop-up first, unless a scrub is waiting.
            if view.scrub.is_none() {
                match nav {
                    Nav::Select if view.skip_up() => {
                        if let Some(to) = view.close_skip(true) {
                            seek(view, to);
                        }
                        return sound::play(Sound::Select);
                    }
                    Nav::Back if view.skip_up() => {
                        view.close_skip(false);
                        return sound::play(Sound::Back);
                    }
                    Nav::Select if view.next_up() => {
                        play_next = view.close_next(true);
                        if demo && play_next.take().is_some() {
                            view.say("The next episode would start now");
                            view.show();
                        }
                        return sound::play(Sound::Select);
                    }
                    Nav::Back if view.next_up() => {
                        view.close_next(false);
                        return sound::play(Sound::Back);
                    }
                    _ => {}
                }
            }

            let was_visible = view.visible();
            view.show();
            match nav {
                Nav::Select => match view.scrub.take() {
                    Some(at) => seek(view, at),
                    None => {
                        jellyfin::player_command(json!(["cycle", "pause"]));
                        if demo {
                            view.paused = !view.paused;
                        }
                    }
                },
                Nav::Left | Nav::Right => {
                    let at = view.scrub_by(if nav == Nav::Left { -1. } else { 1. });
                    sound::play(Sound::Move);
                    if let (Some(session), Some(trickplay)) = (session, view.media.trickplay.clone()) {
                        let id = view.media.id.clone();
                        std::thread::spawn(move || {
                            if let Some(path) = jellyfin::preview(&session, &id, &trickplay, at) {
                                let _ = events.unbounded_send(Event::Preview(id, at, path));
                            }
                        });
                    }
                }
                Nav::Up => {
                    view.scrub = None;
                    let to = view.next_chapter().unwrap_or(view.position + 60.);
                    seek(view, to);
                    sound::play(Sound::Shelf);
                }
                Nav::Down => {
                    view.scrub = None;
                    let to = view.previous_chapter().unwrap_or((view.position - 60.).max(0.));
                    seek(view, to);
                    sound::play(Sound::Shelf);
                }
                Nav::Secondary => {
                    if view.tracks.is_empty() {
                        // mpv has not said what the file holds yet.
                        jellyfin::player_command(json!(["cycle", "sub"]));
                        view.say("Subtitles changed");
                    } else {
                        view.open_tracks();
                        sound::play(Sound::Select);
                    }
                }
                Nav::Back => {
                    if view.scrub.take().is_some() {
                        sound::play(Sound::Back);
                    } else if was_visible {
                        view.hide();
                    } else {
                        sound::play(Sound::Back);
                        if demo {
                            close = true;
                        } else {
                            leave = true;
                        }
                    }
                }
                _ => {}
            }
        });
        if let (Some(media), Some(session)) = (play_next, self.jellyfin.clone()) {
            self.play(session, media, cx);
        } else if leave {
            self.leave_video(cx);
        } else if close {
            self.close_player(cx);
        }
    }

    /// Twice a second while something plays: applies a settled scrub and
    /// starts the next episode when its countdown has run out.
    fn player_tick(&mut self, cx: &mut Context<Self>) {
        self.settle_scrub(cx);
        let Some(handle) = self.player else { return };
        let due = handle.update(cx, |view, _, cx| {
            view.tick();
            let due = view.next_due()?;
            if view.demo.is_some() {
                view.say("The next episode would start now");
                view.show();
                cx.notify();
                return None;
            }
            Some(due)
        });
        if let (Ok(Some(media)), Some(session)) = (due, self.jellyfin.clone()) {
            self.play(session, media, cx);
        }
    }

    /// For screenshots (`MOLCAJETE_PREVIEW_PLAYER`): the controls over a
    /// made-up episode, with no mpv and nothing sent to Jellyfin. The scene
    /// is `opening` (in the opening), `next` (as the credits start),
    /// `tracks` (the tracks panel open), `starting` (the card shown while
    /// mpv starts), or anything else for the middle of the episode. Pictures
    /// come from the cache, when there are any.
    fn preview_player(&mut self, scene: &str, cx: &mut Context<Self>) {
        let mut pictures: Vec<std::path::PathBuf> = std::env::var_os("HOME")
            .and_then(|home| std::fs::read_dir(std::path::PathBuf::from(home).join(".cache/molcajete/jellyfin")).ok())
            .into_iter()
            .flatten()
            .filter_map(|entry| Some(entry.ok()?.path()))
            .collect();
        pictures.sort();
        let named = |end: &str| -> Vec<std::path::PathBuf> {
            pictures.iter().filter(|path| path.to_string_lossy().ends_with(end)).cloned().collect()
        };
        let frame = named("-Backdrop-1920.jpg").into_iter().next();
        let still = named("-Thumb-720.jpg").into_iter().nth(1);
        let chapters = [(0., "Prologue"), (95., "Opening"), (185., "Part A"), (760., "Part B"), (1290., "Ending"), (1380., "Preview")];
        let media = jellyfin::Media {
            id: "preview".into(),
            kind: "Episode".into(),
            series_id: None,
            season_id: None,
            title: "Harbor Lights".into(),
            line: "Season 1, episode 7  ·  The Lighthouse Keeper".into(),
            tile: None,
            hero: None,
            path: None,
            resume_ticks: 0,
            progress: None,
            chapters: chapters.iter().map(|(start, name)| (*start, name.to_string())).collect(),
            trickplay: None,
            art: Default::default(),
        };
        let next = jellyfin::Episode {
            media: jellyfin::Media { id: "preview-next".into(), line: "Season 1, episode 8  ·  Fog Over the Bay".into(), ..media.clone() },
            season_number: Some(1),
            number: Some(8),
            name: "Fog Over the Bay".into(),
            overview: String::new(),
            runtime_ticks: 0,
            played: false,
            still,
        };
        let track = |id: i64, audio: bool, lang: &str, title: Option<&str>, channels: Option<u64>, forced: bool, selected: bool| {
            jellyfin::Track { id, audio, title: title.map(String::from), lang: Some(lang.into()), channels, forced, selected }
        };
        let tracks = vec![
            track(1, true, "jpn", None, Some(2), false, true),
            track(2, true, "eng", None, Some(6), false, false),
            track(1, false, "eng", Some("Full"), None, false, true),
            track(2, false, "eng", Some("Signs and songs"), None, true, false),
            track(3, false, "spa", Some("Latin America"), None, false, false),
        ];
        let position = match scene {
            "opening" => 96.,
            "next" => 1289.,
            _ => 312.,
        };
        let tracks_open = scene == "tracks";
        let starting = scene == "starting";
        if let Some(old) = self.player.take() {
            let _ = old.update(cx, |_, window, _| window.remove_window());
        }
        let options = player_window_options(self.screen(cx));
        let opened = cx.open_window(options, move |_, cx| {
            cx.new(|cx| {
                let mut view = PlayerView::new(media, cx);
                view.position = position;
                view.duration = 1420.;
                view.tracks = tracks;
                view.up_next = Some(next);
                view.demo = Some(player::Demo::new(frame));
                if tracks_open {
                    view.open_tracks();
                }
                if starting {
                    view.starting_now();
                }
                view
            })
        });
        if let Ok(handle) = opened {
            self.player = Some(handle);
        }
    }

    /// Applies a scrub once the stick has been still for a moment.
    fn settle_scrub(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.player {
            let _ = handle.update(cx, |view, _, cx| {
                if let Some(at) = view.scrub
                    && view.scrubbed_at.elapsed() >= player::SCRUB_SETTLE
                {
                    jellyfin::player_command(serde_json::json!(["seek", at, "absolute"]));
                    view.seeked(at);
                    view.scrub = None;
                    cx.notify();
                }
            });
        }
    }

    fn connect_view(&mut self, window: &mut Window, k: f32) -> Option<gpui::AnyElement> {
        // The code comes up over the shelves, and fades away once approved
        // or put away.
        let now = Instant::now();
        match (&self.connect_code, &mut self.connect_shown) {
            (Some(code), Some(drawn)) => {
                drawn.code = code.clone();
                drawn.link = self.connect_link.clone();
                drawn.shown.show_at(now);
            }
            (Some(code), None) => {
                let shown = Presence::entering_at(motion::ENTER, motion::LEAVE, now);
                self.connect_shown = Some(ConnectShown { code: code.clone(), link: self.connect_link.clone(), shown });
            }
            (None, Some(drawn)) => {
                drawn.shown.hide_at(now);
                if drawn.shown.gone_at(now) {
                    self.connect_shown = None;
                }
            }
            (None, None) => {}
        }
        let drawn = self.connect_shown.as_ref()?;
        let shown = drawn.shown.value_at(now);
        if drawn.shown.moving_at(now) {
            window.request_animation_frame();
        }
        let code = &drawn.code;
        let link = &drawn.link;
        let u = |x: f32| px(x * k);
        let spaced: String = code.chars().flat_map(|c| [c, ' ']).collect();
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(hsla(0., 0., 0., 0.75))
                .opacity(shown)
                .child(
                    div()
                        .relative()
                        .top(u(24. * (1. - shown)))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(u(18.))
                        .p(u(48.))
                        .rounded(u(28.))
                        .bg(hsla(0., 0., 0., 0.95))
                        .border_2()
                        .border_color(rgb(LAVENDER))
                        .child(div().text_size(u(40.)).text_color(rgb(TEXT)).child("Connect Jellyfin"))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(u(56.))
                                .children(link.as_deref().and_then(|link| qr_view(link, 300., k)))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(u(14.))
                                        .max_w(u(620.))
                                        .child(div().text_size(u(24.)).text_color(rgb(SUBTEXT)).child("Scan with your phone, sign in, and enter"))
                                        .child(div().text_size(u(110.)).text_color(rgb(TEXT)).child(spaced.trim().to_string()))
                                        .child(
                                            div()
                                                .text_size(u(22.))
                                                .text_color(rgb(SUBTEXT))
                                                .child("Or in any Jellyfin app: your profile, then Quick Connect."),
                                        )
                                        .children(link.clone().map(|link| {
                                            div().text_size(u(20.)).text_color(rgb(OVERLAY)).child(link)
                                        })),
                                ),
                        )
                        .child(icons::line([Button::B.into(), "to put this away".into()], u(22.), rgb(OVERLAY))),
                )
                .into_any_element(),
        )
    }

    fn notify(&mut self, title: impl Into<String>, detail: impl Into<String>, color: u32) {
        sound::play(if color == RED { Sound::Error } else { Sound::Notice });
        self.show_notice(title, detail, color);
    }

    /// A notice without its sound, for news the press already made one for.
    fn show_notice(&mut self, title: impl Into<String>, detail: impl Into<String>, color: u32) {
        // A notice that is still on screen changes in place instead of
        // sliding in again; one on its way out comes back from where it is.
        let now = Instant::now();
        let (nudge, shown) = match self.notice.take() {
            Some(mut old) if !old.shown.gone_at(now) => {
                old.shown.show_at(now);
                (old.nudge, old.shown)
            }
            _ => {
                self.notices_shown += 1;
                // Spread over a few spots without anything random.
                let n = self.notices_shown as f32;
                (((n * 2.399).sin() * 36., (n * 1.731).cos() * 22.), Presence::entering_at(motion::ENTER, motion::LEAVE, now))
            }
        };
        self.notice = Some(Notice { title: title.into(), detail: detail.into(), color, nudge, since: now, shown });
    }

    /// The corner's news, and a notice for a controller running low.
    fn on_status(&mut self, status: status::Status) {
        // One notice for every controller that ran low since the last read.
        let low = self.low_batteries.check(&status.pads);
        if !low.is_empty() {
            let critical = low.iter().any(|(_, band)| *band == status::Band::Critical);
            let detail = low.iter().map(|(pad, _)| format!("{} · {}% left", pad.name, pad.percent)).collect::<Vec<_>>().join(", ");
            let title = match (low.len(), critical) {
                (1, true) => "Controller nearly empty",
                (1, false) => "Controller battery low",
                (_, true) => "Controllers nearly empty",
                (_, false) => "Controller batteries low",
            };
            self.notify(title, detail, if critical { RED } else { YELLOW });
        }
        self.status = status;
    }

    /// The sleep timer, a few times a second: the last minute's notice,
    /// then sleep.
    fn sleep_tick(&mut self, cx: &mut Context<Self>) {
        // The video's stop never came back: sleep anyway.
        if self.sleep_after_stop.is_some_and(|(_, until)| Instant::now() >= until) {
            self.sleep_after_stop = None;
            quick::suspend();
        }
        match self.sleep.tick(Instant::now()) {
            sleep::Step::Nothing => {}
            sleep::Step::Warn => {
                self.notify("Going to sleep in a minute", "Press any button for 15 more minutes", LAVENDER);
                if let Some(handle) = self.player {
                    let _ = handle.update(cx, |view, _, cx| {
                        view.say("Going to sleep in a minute · any button for 15 more");
                        view.show();
                        cx.notify();
                    });
                }
            }
            sleep::Step::Sleep => {
                self.notify("Going to sleep", "", LAVENDER);
                self.go_to_sleep(cx);
            }
        }
    }

    /// A press in the sleep timer's last minute: a quarter of an hour more,
    /// and the press does nothing else. True when it did that.
    fn snooze(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.sleep.snooze(Instant::now()) {
            return false;
        }
        self.last_input = Instant::now();
        self.notify("Sleep timer", "15 more minutes", LAVENDER);
        if let Some(handle) = self.player {
            let _ = handle.update(cx, |view, _, cx| {
                view.say("Sleep timer: 15 more minutes");
                view.show();
                cx.notify();
            });
        }
        cx.notify();
        true
    }

    fn on_update(&mut self, status: Status, cx: &mut Context<Self>) {
        let running = update::running_version();
        if running.as_deref() == Some(status.version.as_str()) {
            return; // Already running this one.
        }
        let version = status.short_version().to_string();
        if !status.fresh {
            // Old news: no notice, but a newer installed version still counts.
            self.restart_pending = status.state == State::Ready && running.is_some();
            return;
        }
        match status.state {
            State::Downloading => self.notify(format!("Updating to {version}"), status.message, LAVENDER),
            State::Ready => {
                // Test builds and runs outside the TV session do not restart.
                self.restart_pending = running.is_some();
                let when = if self.restart_pending { "Restarting in a moment" } else { "Installed" };
                self.notify(format!("Updated to {version}"), format!("{when}  ·  {}", status.message), GREEN);
            }
            State::Failed => self.notify("Update failed", status.message, RED),
        }
        cx.notify();
    }

    /// Lets the app being opened have the controllers. It must not get the
    /// press that opened it, so input.rs lets go once that press is over.
    ///
    /// YouTube is the exception: it never reads the pads itself (the home
    /// screen presses its remote's keys), so they stay grabbed; let go, its
    /// Chrome would see them too while it opens.
    fn hand_over(&mut self, find: Option<&windows::Match>) {
        windows::handing_over();
        self.stay_home = None;
        self.leave_steam = None;
        self.game_from_home = None;
        if find.is_some_and(|find| find.app_id == youtube::APP_ID) {
            self.handed_over = None;
        } else {
            self.handed_over = Some(Instant::now());
            self.own_pads.store(false, Ordering::Relaxed);
        }
    }

    /// The controllers are the home screen's while it (or its video player,
    /// or YouTube, which they drive as a remote) is in front, and everyone
    /// else's otherwise.
    fn sync_pads(&self) {
        let ours = self.screen.home_in_front() || self.screen.player_in_front() || self.screen.youtube_in_front();
        let handing = self.handed_over.is_some_and(|at| at.elapsed() < HAND_OVER);
        self.own_pads.store(ours && !handing, Ordering::Relaxed);
    }

    /// The controller's pointer is on while the web browser is in front, and
    /// its cursor is drawn over the browser; both go when anything else
    /// comes forward, so the pointer never fights Steam or the home screen.
    fn sync_browser(&mut self, cx: &mut Context<Self>) {
        let front = self.screen.browser_in_front();
        self.browser.store(front, Ordering::Relaxed);
        if front && self.cursor.is_none() {
            let hint = cursor::take_hint();
            let (x, y) = (crate::pointer::WIDTH / 2., crate::pointer::HEIGHT / 2.);
            match cx.open_window(cursor::window_options(), |window, cx| {
                cursor::click_through(window);
                cx.new(|_| CursorView::new(x, y, hint))
            }) {
                Ok(handle) => self.cursor = Some(handle),
                Err(error) => eprintln!("molcajete: no pointer window: {error}"),
            }
            // The keys the browser buttons press are typed as by the
            // on-screen keyboard; the device is made now so the compositor
            // has it before the first press.
            self.typist();
        } else if !front {
            // YouTube's remote keys too.
            if self.screen.youtube_in_front() && self.typist.is_none() {
                self.typist();
            }
            if let Some(handle) = self.cursor.take() {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
            // Full screen again when it next comes forward (windows.rs).
            windows::BROWSER_BARS.store(false, Ordering::Relaxed);
        } else if let Some(handle) = self.cursor {
            // Lets the pointer fade once it rests.
            let _ = handle.update(cx, |_, _, cx| cx.notify());
        }
    }

    /// A controller press while YouTube is in front: the key its remote
    /// would press (youtube.rs).
    fn remote(&mut self, nav: Nav) {
        if let Some(key) = youtube::remote_key(nav)
            && let Some(typist) = self.typist()
        {
            typist.chord(&[], key);
        }
    }

    /// A phone cast to YouTube (dial.rs): YouTube's TV interface opens with
    /// the phone's pairing code, in front of whatever was showing. One that
    /// is already open is started again, since the code is only read when
    /// the page loads.
    fn cast(&mut self, cast: crate::dial::Cast) {
        let command = match cast {
            crate::dial::Cast::Launch(query) => match youtube::cast_url(&query) {
                Some(url) => Some(youtube::command(&url)),
                None => return eprintln!("molcajete: casting: refused {query:?}"),
            },
            crate::dial::Cast::Stop => None,
        };
        if command.is_some() {
            self.notify("Casting", "YouTube is opening for your phone", GREEN);
            // Coming home a moment ago must not pull the home screen back
            // over the cast.
            self.stay_home = None;
            self.leave_steam = None;
        }
        if crate::dry_launch() {
            return eprintln!("molcajete: would restart YouTube for a cast: {command:?}");
        }
        // Waiting for the old one to close takes a moment: not on this thread.
        std::thread::spawn(move || {
            youtube::stop_and_wait();
            if let Some(command) = command {
                launch(&command);
            }
        });
    }

    /// The virtual keyboard, made the first time it is needed.
    fn typist(&mut self) -> Option<&mut Typist> {
        if self.typist.is_none() {
            match Typist::new() {
                Ok(typist) => self.typist = Some(typist),
                Err(error) => eprintln!("molcajete: no virtual keyboard: {error}"),
            }
        }
        self.typist.as_mut()
    }

    /// The pointer moved, or a browser button was pressed (input.rs).
    fn on_browse(&mut self, news: Browse, cx: &mut Context<Self>) {
        use evdev::KeyCode as K;
        // News from just before something else came forward.
        if !self.screen.browser_in_front() {
            return;
        }
        if let Some(handle) = self.cursor {
            let _ = handle.update(cx, |view, _, cx| {
                match news {
                    Browse::Cursor { x, y, pressed } => {
                        view.moved(x, y, pressed);
                        if pressed {
                            view.dismiss_hint();
                        }
                    }
                    _ => view.dismiss_hint(),
                }
                cx.notify();
            });
        }
        match news {
            Browse::Cursor { .. } => {}
            Browse::Back => {
                if let Some(typist) = self.typist() {
                    typist.chord(&[K::KEY_LEFTALT], K::KEY_LEFT);
                }
            }
            Browse::Tab { next } => {
                let held: &[K] = if next { &[K::KEY_LEFTCTRL] } else { &[K::KEY_LEFTCTRL, K::KEY_LEFTSHIFT] };
                if let Some(typist) = self.typist() {
                    typist.chord(held, K::KEY_TAB);
                }
            }
            Browse::Bars => {
                // Out of full screen and filling the screen, which shows the
                // browser's own tabs and address bar; again to go back.
                let bars = !windows::BROWSER_BARS.load(Ordering::Relaxed);
                windows::BROWSER_BARS.store(bars, Ordering::Relaxed);
                crate::toplevel::set_fullscreen(windows::BROWSER_APP_ID, !bars);
            }
        }
    }

    /// Puts the home screen back in front if something else (Steam, mostly)
    /// has pulled itself forward since the home screen was asked for (see
    /// `STAY_HOME`). Its own video player is left alone.
    fn keep_home(&mut self) {
        let now = Instant::now();
        self.stay_home = self.stay_home.filter(|&until| now < until);
        self.leave_steam = self.leave_steam.filter(|&until| now < until);
        let big_picture = self.screen.active.as_ref().is_some_and(|window| window.app_id == "steamwebhelper");
        let away = !self.screen.home_in_front() && !self.screen.player_in_front();
        // A video B stopped can still take the focus as it goes (its window
        // was only just opening): the home screen takes it back.
        let video_back = self.screen.player_in_front() && self.leaving_video();
        if video_back || (away && (self.stay_home.is_some() || (self.leave_steam.is_some() && big_picture))) {
            launch(&windows::Match::app(windows::HOME_APP_ID).wlrctl("focus"));
        }
    }

    /// A game started from here that ends (quit from its own menu, say)
    /// should leave the person where they started it, not in Big Picture.
    fn watch_game_from_home(&mut self) {
        let Some((game, seen)) = &mut self.game_from_home else { return };
        if self.screen.windows.iter().any(|window| game.finds(window)) {
            *seen = true;
        } else if *seen {
            self.game_from_home = None;
            self.leave_steam = Some(Instant::now() + LEAVE_STEAM);
        }
    }

    /// Running Steam games get tiles at the front of the first shelf, so they
    /// can be returned to or closed even though games live in Big Picture.
    fn place_running_games(&mut self, unseen: bool) {
        let name = |id: &str| {
            let mut games = self.shelves.iter().flat_map(|shelf| &shelf.items).filter_map(|item| item.game.as_ref());
            games.find(|game| game.id == id).map(|game| game.name.clone())
        };
        let running: Vec<Item> = self.screen.windows.iter().filter_map(|window| library::running_game(window, name)).collect();
        let shelf = &mut self.shelves[0];
        let focused_title = shelf.items.get(self.item[0]).map(|item| item.title.clone());
        let before = shelf.items.iter().take_while(|item| item.is_running_game).count();
        shelf.items.retain(|item| !item.is_running_game);
        let after = running.len();
        for (index, mut game) in running.into_iter().enumerate() {
            game.is_running_game = true;
            shelf.items.insert(index, game);
        }
        // The other tiles slide over for them rather than jumping. Behind a
        // game nobody sees them slide, and the slide would only start on the
        // first frame back: there they are put straight in place.
        self.ribbon.shift(0, before, after as isize - before as isize, Instant::now());
        // Keep the focus on the same tile when tiles appear or disappear.
        self.item[0] = focused_title
            .and_then(|title| shelf.items.iter().position(|item| item.title == title))
            .unwrap_or(0)
            .min(shelf.items.len().saturating_sub(1));
        if unseen && after != before {
            self.ribbon.settle(self.shelf, self.item[self.shelf], self.shelves[self.shelf].items.len());
        }
    }

    /// Starts a game or an app, or brings it back to the front when it is
    /// already running.
    fn open_item(&mut self, item: &Item) {
        match &item.window {
            Some(find) if self.running(item) => {
                self.hand_over(Some(find));
                self.game_from_home = find.app_id.starts_with("steam_app_").then(|| (find.clone(), false));
                launch(&find.focus(&self.screen.windows))
            }
            // Already on its way: a second press would start it twice.
            _ if self.opening_now(item) => {}
            _ if !item.command.is_empty() => {
                // Only an app with a window to wait for (not, say, Steam's
                // downloads page) is shown as opening.
                if let Some(find) = &item.window {
                    self.opening.retain(|(_, _, at)| at.elapsed() < OPENING_WAIT);
                    self.opening.push((find.clone(), item.command.clone(), Instant::now()));
                }
                self.hand_over(item.window.as_ref());
                self.game_from_home =
                    item.window.clone().filter(|find| find.app_id.starts_with("steam_app_")).map(|find| (find, false));
                launch(&item.command)
            }
            _ => {}
        }
    }

    /// Whether `item`'s app was started a moment ago and its window has not
    /// appeared yet.
    pub(super) fn opening_now(&self, item: &Item) -> bool {
        item.window.as_ref().is_some_and(|find| {
            self.opening
                .iter()
                .any(|(opening, command, at)| opening == find && *command == item.command && at.elapsed() < OPENING_WAIT)
        })
    }

    /// Gives up on `item`'s app opening (it may never open), so A can start
    /// it again. Whether it was opening.
    pub(super) fn give_up_opening(&mut self, item: &Item) -> bool {
        let opening = self.opening_now(item);
        self.opening.retain(|(find, command, _)| Some(find) != item.window.as_ref() || *command != item.command);
        opening
    }

    /// Forgets the apps whose window has appeared, or that took too long.
    fn settle_opening(&mut self) {
        let windows = &self.screen.windows;
        self.opening
            .retain(|(find, _, at)| at.elapsed() < OPENING_WAIT && !windows.iter().any(|window| find.finds(window)));
    }

    /// Whether the item's app or game has a window open.
    fn running(&self, item: &Item) -> bool {
        item.window.as_ref().is_some_and(|find| self.screen.windows.iter().any(|window| find.finds(window)))
    }

    /// Opens the details page for a Jellyfin tile.
    fn open_detail(&mut self, session: Session, media: jellyfin::Media) {
        let events = self.events.clone();
        self.detail = Some(Detail::open(session, media, move |update| {
            let _ = events.unbounded_send(Event::Detail(update));
        }));
    }

    /// Whether the search page is what is on screen (no details page over it).
    fn search_in_front(&self) -> bool {
        self.search.is_some() && self.detail.is_none()
    }

    /// A press from a keyboard: a real one, or the on-screen keyboard, which
    /// types into whichever window has focus, this one while the home screen
    /// is in front (except on the search page, which it edits directly).
    /// What it types is text, not commands: only the search page takes it.
    /// Escape exists only on a real keyboard; it puts the on-screen one away.
    fn key_nav(&mut self, nav: Nav, cx: &mut Context<Self>) {
        self.repeating = false;
        // Enter (Start on the keyboard) finishes a Settings text box.
        if self.keyboard.is_some() && self.settings_typing() && nav == Nav::Select {
            return self.settings_nav(nav, cx);
        }
        if self.keyboard.is_some() && !self.search_in_front() {
            if nav == Nav::Back {
                self.close_keyboard(cx);
                cx.notify();
            }
            return;
        }
        self.nav(nav, cx);
    }

    fn nav(&mut self, nav: Nav, cx: &mut Context<Self>) {
        crate::timing::note(|| format!("nav {nav:?}"));
        // Mashed B after stopping a video (see the controllers' loop).
        if self.back_guarded(nav) {
            return;
        }
        // The made-up playback for screenshots takes the keys, and so does a
        // video starting from here (the keyboard reaches this window while
        // the home screen is still in front).
        let demo = self.player.is_some_and(|handle| handle.read(cx).is_ok_and(|view| view.demo.is_some()));
        if demo || self.video_takes_presses(cx) {
            return self.player_nav(nav, cx);
        }
        // In the sleep timer's last minute, any press keeps the machine up.
        if self.snooze(cx) {
            return;
        }
        // Quick settings is above everything and takes every press.
        if self.quick_in_front() {
            return self.quick_nav(nav, cx);
        }
        // A details page takes every press until B closes it, also when it
        // was opened from search (B then returns to the results), and goes
        // on taking them while it fades away.
        // Settings covers everything and takes every press while it is up.
        if self.settings_in_front() {
            return self.settings_nav(nav, cx);
        }
        if self.detail.as_ref().is_some_and(Detail::is_gone) {
            self.detail = None;
        }
        if self.detail.as_ref().is_some_and(|page| !page.is_open()) {
            return;
        }
        if self.search_in_front() {
            return self.search_nav(nav, cx);
        }
        self.last_input = Instant::now();
        if let Some(action) = self.detail.as_mut().filter(|page| page.is_open()).map(|page| page.nav(nav)) {
            if let detail::Action::Play(media) = action
                && let Some(session) = self.jellyfin.clone()
            {
                sound::play(Sound::Select);
                self.play(session, media, cx);
            }
            cx.notify();
            return;
        }
        let before = (self.shelf, self.item[self.shelf]);
        let count = self.shelves[self.shelf].items.len();
        let item = &mut self.item[self.shelf];
        match nav {
            Nav::Left => *item = item.saturating_sub(1),
            Nav::Right => *item = (*item + 1).min(count - 1),
            // Up from the top row goes round to the bottom one and down from
            // the bottom back to the top, on a fresh press; a held direction
            // stops at the end.
            Nav::Up | Nav::Down => self.shelf = next_shelf(self.shelf, self.shelves.len(), nav == Nav::Up, !self.repeating),
            // A running item comes back to the front instead of starting again.
            Nav::Select => {
                let item = self.focused().clone();
                let shelf_name = self.shelves[self.shelf].name.clone();
                let whole_library = self.shelves[self.shelf].kind == library::Kind::Library;
                match (&item.media, &item.window, &self.jellyfin) {
                    // Library shelves list series and movies to look into first.
                    (Some(media), _, Some(session)) if whole_library || detail::opens_on_select(media, &shelf_name) => {
                        self.open_detail(session.clone(), media.clone())
                    }
                    (Some(media), _, Some(session)) => self.play(session.clone(), media.clone(), cx),
                    _ if item.opens_search => {
                        if let Some(scope) = self.scope_of(self.shelf) {
                            self.open_search(scope, true, cx);
                        }
                    }
                    _ if item.opens_apps => self.open_search(search::Scope::Apps, false, cx),
                    _ if item.opens_settings => self.open_settings(cx),
                    _ if item.connects_jellyfin => self.connect_jellyfin(),
                    _ => self.open_item(&item),
                }
            }
            Nav::Secondary => {
                // X on a tile still opening gives up on it (it may never
                // open), so A can try again.
                let focused = self.focused().clone();
                if self.give_up_opening(&focused) {
                    sound::play(Sound::Back);
                }
                if let Some(find) = &self.focused().window
                    && self.running(self.focused())
                {
                    launch(&find.stop());
                    if find.app_id.starts_with("steam_app_") {
                        self.leave_steam = Some(Instant::now() + LEAVE_STEAM);
                    }
                }
            }
            // B puts away the Quick Connect code.
            Nav::Back => {
                if self.connect_code.take().is_some() {
                    sound::play(Sound::Back);
                }
            }
            // Y: the details page of any Jellyfin tile.
            Nav::Details => {
                if let (Some(media), Some(session)) = (self.focused().media.clone(), self.jellyfin.clone()) {
                    sound::play(Sound::Select);
                    self.open_detail(session, media);
                }
            }
            // The menu button: the search of the shelf focus is on (Search
            // Games on the game shelves, Search Shows on Shows...). On the
            // Home row it is the All apps page.
            Nav::Search => match self.scope_of(self.shelf) {
                Some(search::Scope::Apps) => {
                    sound::play(Sound::Select);
                    self.open_search(search::Scope::Apps, false, cx);
                }
                Some(scope) => {
                    sound::play(Sound::Select);
                    self.open_search(scope, true, cx);
                }
                None => {}
            },
            Nav::Home | Nav::HomeButton | Nav::Keyboard => {}
        }
        let after = (self.shelf, self.item[self.shelf]);
        if after != before {
            sound::play(if after.0 != before.0 { Sound::Shelf } else { Sound::Move });
            self.previous = Some(before);
            self.moved_at = Instant::now();
            self.want_hero();
            self.read_ahead_later(cx);
        } else if matches!(nav, Nav::Left | Nav::Right | Nav::Up | Nav::Down) {
            sound::play(Sound::Bump);
        }
        match nav {
            Nav::Select => sound::play(Sound::Select),
            Nav::Secondary if self.running(self.focused()) => sound::play(Sound::Back),
            _ => {}
        }
        cx.notify();
    }
}

impl Home {
    fn notice_view(&mut self, window: &mut Window, k: f32, dx: f32, dy: f32) -> Option<gpui::AnyElement> {
        let now = Instant::now();
        // With quick settings open, notices sit beside it rather than over it.
        let beside = if self.quick_in_front() { quick::WIDTH + 24. } else { 0. };
        let notice = self.notice.as_mut()?;
        if notice.since.elapsed() >= NOTICE_TIME {
            notice.shown.hide_at(now);
        }
        if notice.shown.gone_at(now) {
            self.notice = None;
            return None;
        }
        // 0 while hidden, 1 while fully shown: eases out on the way in, in
        // on the way out.
        let shown = notice.shown.value_at(now);
        if notice.shown.moving_at(now) {
            window.request_animation_frame();
        }
        let u = |x: f32| px(x * k);
        // Always top right, under the clock; slides in from the right edge.
        let right = 72. + beside + notice.nudge.0 - dx - (1. - shown) * 140.;
        let top = 150. + notice.nudge.1 + dy;

        let card = div()
            .absolute()
            .w(u(560.))
            .flex()
            .gap(u(18.))
            .items_center()
            .px(u(26.))
            .py(u(18.))
            .rounded(u(22.))
            // True black inside, a thin coloured line around: nothing bright
            // and solid for the panel to remember.
            .bg(hsla(0., 0., 0., 0.92))
            .border_2()
            .border_color(rgb(notice.color))
            .opacity(shown)
            .child(div().size(u(14.)).flex_none().rounded_full().bg(rgb(notice.color)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(div().text_size(u(32.)).text_color(rgb(TEXT)).child(notice.title.clone()))
                    .children((!notice.detail.is_empty()).then(|| {
                        div().text_size(u(24.)).text_color(rgb(SUBTEXT)).truncate().child(notice.detail.clone())
                    })),
            );
        Some(card.top(u(top)).right(u(right)).into_any_element())
    }
}

impl Render for Home {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _frame = crate::timing::frame();
        if let Some(back) = self.back_at.take()
            && std::env::var_os("MOLCAJETE_DEBUG").is_some()
        {
            eprintln!("molcajete: back in front, first frame after {:.0} ms", back.elapsed().as_secs_f64() * 1000.);
        }
        self.pictures.update(cx, |pictures, cx| pictures.trim(window, cx));
        // Everything is laid out for 1920x1080 and scaled to the real screen.
        let view = window.viewport_size();
        self.full_screen = window.is_fullscreen().then_some(view);
        let k = f32::from(view.width) / 1920.0;
        let u = |x: f32| px(x * k);

        // Slow loop that shifts the whole interface, so no bright pixel stays put.
        let phase = self.started.elapsed().as_secs_f32() / DRIFT_PERIOD * std::f32::consts::TAU;
        let (dx, dy) = (phase.sin() * DRIFT_REACH, (phase * 2.0).sin() * DRIFT_REACH * 0.6);
        let notice = self.notice_view(window, k, dx, dy);
        let quick = self.quick_view(window, k, dx, dy);
        let detail = self.detail.as_mut().and_then(|page| page.view(window, k, dx, dy));
        if detail.is_none() {
            self.detail = None;
        }

        // Settings covers the whole screen, over everything else.
        if let Some(page) = self.settings_view(window, k, dx, dy) {
            return self.root(cx).child(page).children(quick).children(notice);
        }
        // The search page covers the whole screen once it is fully up; on
        // its way in or out it is drawn on black over the shelves.
        let search = match self.search_view(window, k, dx, dy) {
            Some((page, shown)) if shown >= 1. => return self.root(cx).child(page).children(detail).children(quick).children(notice),
            Some((page, shown)) => {
                Some(div().absolute().top_0().left_0().size_full().bg(hsla(0., 0., 0., shown)).child(page))
            }
            None => None,
        };
        let connect = self.connect_view(window, k);

        let moved = ease(self.moved_at, MOVE_TIME);

        // Idle care (idle.rs): a slow pan after a while, then dimming and
        // other pictures. The first frame after input puts it all back.
        let waits = idle::waits();
        let idle_for = self.idle_for();
        let panning = idle_for >= waits.pan;
        let dimmed_for = idle_for.checked_sub(waits.dim);
        if self.was_idle && !panning {
            self.woke_at = Instant::now();
            if self.idle_picture.take().is_some() {
                let hero = self.focused().hero.clone();
                self.backdrop.show(hero, backdrop::FADE);
            }
            self.idle_turn = 0;
        }
        self.was_idle = panning;
        let pan = if panning {
            self.woke_pan = idle::pan(idle_for - waits.pan);
            self.woke_pan
        } else {
            self.woke_pan.scaled(1. - ease(self.woke_at, FADE_TIME))
        };
        if let Some(dimmed_for) = dimmed_for {
            let turn = (dimmed_for.as_secs_f32() / waits.turn.as_secs_f32()) as usize;
            if turn == 0 && self.idle_turn == 0 {
                // Something to turn to: pictures that were not fetched yet.
                self.idle_turn = usize::MAX;
                self.fetch_heroes(12);
            } else if turn > 0 && turn != self.idle_turn {
                self.idle_turn = turn;
                let showing = self.idle_picture.clone().or_else(|| self.focused().hero.clone());
                if let Some(picture) = self.turn_picture(turn, showing.as_ref()) {
                    self.idle_picture = Some(picture);
                }
            }
        }

        // The picture changes once focus has rested on a tile (backdrop.rs).
        let wanted = self.idle_picture.clone().or_else(|| self.focused().hero.clone());
        self.backdrop.want(wanted.as_ref());
        let fade = if self.idle_picture.is_some() { idle::TURN_FADE } else { backdrop::FADE };
        let waiting = self.backdrop.settle(backdrop::SETTLE, fade);

        let now = Instant::now();
        self.ribbon.follow(self.shelf, self.item[self.shelf], self.shelves[self.shelf].items.len(), now);
        // A new shelf comes in from the side it was moved to, and the one
        // left goes out the other way (ribbon.rs).
        let place = self.ribbon.place(now);
        let leaving = self.ribbon.leaving(now);
        // The list of shelf names scrolls past `NAMES_SHOWN`, keeping the
        // focused one in the middle.
        let shown = NAMES_SHOWN.min(self.shelves.len());
        let first = self.shelf.saturating_sub(NAMES_SHOWN / 2).min(self.shelves.len() - shown);
        self.names_scroll.set(first as f32 * NAME_ROW);
        match dimmed_for {
            Some(dimmed_for) => self.dim.jump(idle::dimmed(dimmed_for)),
            None => self.dim.set(0.),
        }
        let dim = self.dim.now();
        if moved < 1.
            || self.dim.moving()
            || waiting
            || self.backdrop.moving()
            || self.ribbon.moving(now)
            || self.names_scroll.moving()
            || dimmed_for.is_some_and(idle::dimming)
            || (!panning && self.woke_at.elapsed() < FADE_TIME)
        {
            window.request_animation_frame();
        }

        let focused = self.focused();
        let focused_running = self.running(focused);
        let focused_opening = !focused_running && self.opening_now(focused);
        let black = hsla(0., 0., 0., 1.);
        let clear = hsla(0., 0., 0., 0.);

        let art = div()
            .absolute()
            .top(u(dy * 0.5))
            .right(u(-dx * 0.5))
            .w(u(1400.))
            .h(u(1080.))
            .child(self.backdrop.view(k, 1400., 1080., pan))
            // Grade the picture into black on the left and along the bottom.
            .child(div().absolute().top_0().left_0().w(u(760.)).h_full().bg(linear_gradient(
                90.,
                linear_color_stop(black, 0.),
                linear_color_stop(clear, 1.),
            )))
            .child(div().absolute().bottom_0().left_0().w_full().h(u(560.)).bg(linear_gradient(
                0.,
                linear_color_stop(black, 0.12),
                linear_color_stop(clear, 1.),
            )));
        // Soft shade behind the clock and behind the title, so they read over
        // bright pictures: a blurred shadow of an empty box has no edges.
        // Wider when the clock has the network and controllers beside it.
        let corner_w = 560. + 150. * self.status.pads.len() as f32 + if self.sleep.left(Instant::now()).is_some() { 240. } else { 0. };
        let shade = |alpha: f32, blur: f32| vec![gpui::BoxShadow::new(px(0.), px(0.), black.opacity(alpha)).blur_radius(u(blur))];
        let readable = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            // The shadow only reaches full strength where its box is wider
            // than the blur, so the clock's box is well past the clock.
            .child(div().absolute().top(u(-60. + dy)).right(u(-80. - dx)).w(u(corner_w)).h(u(240.)).shadow(shade(0.85, 80.)))
            .child(div().absolute().top(u(600. + dy)).left(u(60. + dx)).w(u(1000.)).h(u(170.)).shadow(shade(0.55, 130.)));

        // The shelf names grow and shrink into place rather than jumping.
        // Names sliding out at either end of the list fade as they go.
        let scroll = self.names_scroll.now();
        let names_h = shown as f32 * NAME_ROW;
        let shelf_names = div().relative().w(u(900.)).h(u(names_h)).overflow_hidden().children(self.shelves.iter().enumerate().map(|(index, other)| {
            let on = if index == self.shelf {
                place.opacity
            } else {
                leaving.iter().find(|(left, _, _)| *left == index).map_or(0., |(_, _, place)| place.opacity)
            };
            let top = index as f32 * NAME_ROW - scroll;
            let outside = (-top).max(top - (names_h - NAME_ROW)).max(0.);
            div()
                .absolute()
                .left_0()
                .top(u(top))
                .h(u(NAME_ROW))
                .flex()
                .items_center()
                .opacity((1. - outside / NAME_ROW).clamp(0., 1.))
                .text_size(u(34. + 12. * on))
                .text_color(mix(OVERLAY, TEXT, on))
                .child(other.name.clone())
        }));

        // A game shows its own logo, when it has one that reads. Long
        // titles wrap onto two smaller lines rather than running across
        // the picture.
        let long_title = focused.title.chars().count() > 22;
        let title = match focused.game.as_ref().and_then(|game| logo::shown(&game.id)) {
            Some(logo) => logo.view(k),
            None => div()
                .max_w(u(1000.))
                .line_height(gpui::relative(1.05))
                .text_size(u(if long_title { 66. } else { 92. }))
                .text_color(rgb(TEXT))
                .child(focused.title.clone())
                .into_any_element(),
        };

        self.root(cx)
            .child(art)
            .child(readable)
            .children(connect)
            .child(
                div()
                    .absolute()
                    .left(u(96. + dx))
                    .top(u(64. + dy))
                    .w(u(1728.))
                    .h(u(952.))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .child(self.corner_view(k))
                    // One shelf needs no list of shelves.
                    .children((self.shelves.len() > 1).then_some(shelf_names))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(u(22.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    // The title and its line rise into place.
                                    .relative()
                                    .top(u((1. - moved) * 16.))
                                    .opacity(if self.previous.is_some() { 0.25 + 0.75 * moved } else { 1. })
                                    .child(title)
                                    .child(if focused_opening {
                                        div().text_size(u(32.)).text_color(rgb(LAVENDER)).child("Opening…")
                                    } else if focused_running {
                                        icons::line(
                                            ["Running  · ".into(), Button::A.into(), "to go back  · ".into(), Button::X.into(), "to close".into()],
                                            u(32.),
                                            rgb(GREEN),
                                        )
                                    } else {
                                        div().text_size(u(32.)).text_color(rgb(SUBTEXT)).child(focused.line.clone())
                                    }
                                    ),
                            )
                            // A new shelf's tiles slide into place as the
                            // old one's slide away.
                            .child(
                                div()
                                    .relative()
                                    // Under the new row, so it never covers it.
                                    .children(leaving.iter().map(|(shelf, row, place)| {
                                        div()
                                            .absolute()
                                            .left_0()
                                            .top(u(place.top))
                                            .opacity(place.opacity)
                                            .child(self.row_view(*shelf, row, k))
                                    }))
                                    .child(
                                        div()
                                            .relative()
                                            .top(u(place.top))
                                            .opacity(place.opacity)
                                            .child(self.ribbon_view(k)),
                                    ),
                            ),
                    ),
            )
            // Dimmed for being idle: black over everything but the notices.
            .children((dim > 0.).then(|| div().absolute().top_0().left_0().size_full().bg(black.opacity((1. - idle::DIM_TO) * dim))))
            .children(search)
            // The details page covers the shelves; notices stay on top of both.
            .children(detail)
            .children(quick)
            .children(notice)
    }
}

impl Home {
    /// The outermost element, which has the keyboard focus: arrow keys and
    /// the rest arrive here as actions, and typed text for the search page.
    fn root(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        div()
            .image_cache(self.pictures.clone())
            .id("home")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Left, _, cx| this.key_nav(Nav::Left, cx)))
            .on_action(cx.listener(|this, _: &Right, _, cx| this.key_nav(Nav::Right, cx)))
            .on_action(cx.listener(|this, _: &Up, _, cx| this.key_nav(Nav::Up, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.key_nav(Nav::Down, cx)))
            .on_action(cx.listener(|this, _: &Select, _, cx| this.key_nav(Nav::Select, cx)))
            .on_action(cx.listener(|this, _: &Back, _, cx| this.key_nav(Nav::Back, cx)))
            .on_action(cx.listener(|this, _: &Find, _, cx| {
                // "/" is bound to Find, the keyboard's Start; on the search
                // page it is a character.
                if this.search_in_front() || this.settings_typing() {
                    cx.propagate();
                } else {
                    this.key_nav(Nav::Search, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Details, _, cx| {
                // Y is bound to Details; on the search page it is a letter.
                if this.search_in_front() || this.settings_typing() {
                    cx.propagate();
                } else {
                    this.key_nav(Nav::Details, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Secondary, _, cx| {
                // X is bound to Secondary; on the search page it is a letter,
                // so let the key press go on to `search_key`.
                if this.search_in_front() || this.settings_typing() {
                    cx.propagate();
                } else {
                    this.key_nav(Nav::Secondary, cx);
                }
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if !this.settings_key(event, cx) {
                    this.search_key(event, cx);
                }
            }))
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(hsla(0., 0., 0., 1.))
            .font_family("Patrick Hand")
    }
}

/// The controls window: a see-through layer above every other window, mpv
/// included, that never takes the keyboard. It is as big as the screen in
/// layout pixels, so it covers it at any resolution and scale: 3840x2160 for
/// 4K at scale 1, 1920x1080 at scale 2. (A fixed 1920x1080 sat as a small
/// box in the middle of a 4K screen at scale 1.)
/// The biggest screen's size in layout pixels as GPUI gives it: right at
/// whole-number scales, wrong at fractional ones (see `Home::screen`).
fn display_size(cx: &gpui::App) -> Size<Pixels> {
    cx.displays()
        .iter()
        .map(|display| display.bounds().size)
        .max_by(|a, b| (f32::from(a.width) * f32::from(a.height)).total_cmp(&(f32::from(b.width) * f32::from(b.height))))
        .filter(|size| f32::from(size.width) > 0. && f32::from(size.height) > 0.)
        .unwrap_or(size(px(1920.), px(1080.)))
}

fn player_window_options(screen: Size<Pixels>) -> WindowOptions {
    WindowOptions {
        titlebar: None,
        focus: false,
        app_id: Some("molcajete-player".into()),
        window_background: WindowBackgroundAppearance::Transparent,
        window_bounds: Some(WindowBounds::Windowed(Bounds { origin: point(px(0.), px(0.)), size: screen })),
        kind: WindowKind::LayerShell(LayerShellOptions {
            namespace: "molcajete-player".into(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            keyboard_interactivity: KeyboardInteractivity::None,
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// The keyboard overlay across a screen this big: the full width, and its
/// 1080p height scaled by the same amount, so it keeps its shape.
fn keyboard_size(screen: Size<Pixels>) -> Size<Pixels> {
    let k = f32::from(screen.width) / 1920.;
    size(screen.width, px(keyboard::HEIGHT * k))
}

/// Local wall-clock time as `7:42`.
fn clock() -> String {
    clock_at(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0))
}

/// The time of day at `seconds` after 1970 in the local zone, 12-hour. The C
/// library applies the zone's rules to each moment, so a change to or from
/// daylight saving time shows at once; `tzset` once a minute also picks up
/// a new zone.
fn clock_at(seconds: i64) -> String {
    use std::sync::atomic::{AtomicI64, Ordering};
    static ZONE_READ: AtomicI64 = AtomicI64::new(i64::MIN);
    let minute = seconds.div_euclid(60);
    if ZONE_READ.swap(minute, Ordering::Relaxed) != minute {
        unsafe extern "C" {
            fn tzset();
        }
        // Safe: glibc's tzset takes its own lock.
        unsafe { tzset() };
    }
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    let time = seconds as libc::time_t;
    // Safe: localtime_r only writes the `tm` it is given.
    let (hour, minute) = if unsafe { libc::localtime_r(&time, &mut local) }.is_null() {
        (seconds.div_euclid(3600).rem_euclid(24), minute.rem_euclid(60))
    } else {
        (local.tm_hour as i64, local.tm_min as i64)
    };
    format!("{}:{minute:02}", if hour % 12 == 0 { 12 } else { hour % 12 })
}

/// A QR code drawn from squares: dark modules on a light card, since some
/// phone cameras will not read light-on-dark codes. It is only up while
/// signing in, so the light square is no burn-in risk.
fn qr_view(text: &str, size: f32, k: f32) -> Option<gpui::AnyElement> {
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let width = code.width();
    let colors = code.to_colors();
    let quiet = 2;
    let cells = width + quiet * 2;
    let cell = size / cells as f32;
    let u = |x: f32| px(x * k);
    let rows = (0..width).map(|y| {
        div().flex().children((0..width).map(|x| {
            let dark = colors[y * width + x] == qrcode::Color::Dark;
            div().w(u(cell)).h(u(cell)).bg(rgb(if dark { 0x11111b } else { TEXT }))
        }))
    });
    Some(
        div()
            .flex_none()
            .p(u(cell * quiet as f32))
            .rounded(u(12.))
            .bg(rgb(TEXT))
            .child(div().flex().flex_col().children(rows))
            .into_any_element(),
    )
}

/// Numbers each read of the short lists in the order they start.
fn ask_number() -> u64 {
    static ASKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    ASKED.fetch_add(1, Ordering::Relaxed) + 1
}

/// Starts a command and forgets about it. A thread waits so it leaves no zombie.
/// What a starting home screen does about the window in front.
#[derive(Debug, PartialEq)]
enum AtStart {
    /// The copy before was in front: keep the screen for a few seconds, also
    /// against a window the compositor focuses after this one starts.
    TakeTheScreen,
    /// Something else was in front (a game, Big Picture): give it back.
    StepBack,
    /// Nothing else is open.
    Stay,
}

fn at_start(home_was_in_front: bool, other_in_front: bool) -> AtStart {
    match (home_was_in_front, other_in_front) {
        (true, _) => AtStart::TakeTheScreen,
        (false, true) => AtStart::StepBack,
        (false, false) => AtStart::Stay,
    }
}

/// The shelf a move up or down lands on, out of `count`, wrapping around the
/// ends when `wrap` is set.
fn next_shelf(shelf: usize, count: usize, up: bool, wrap: bool) -> usize {
    let last = count.saturating_sub(1);
    match (up, wrap) {
        (true, _) if shelf > 0 => shelf - 1,
        (true, true) => last,
        (true, false) => 0,
        (false, _) if shelf < last => shelf + 1,
        (false, true) => 0,
        (false, false) => last,
    }
}

fn launch(command: &str) {
    // Window commands only reach the compositor this copy runs in, so a test
    // copy keeps them; anything else is only logged.
    if crate::dry_launch() && !command.starts_with("wlrctl toplevel ") {
        return eprintln!("molcajete: would run: {command}");
    }
    match std::process::Command::new("sh").arg("-c").arg(command).spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(error) => eprintln!("molcajete: could not start `{command}`: {error}"),
    }
}

#[cfg(test)]
mod clock_tests {
    #[test]
    fn a_restarted_home_screen_keeps_the_screen_even_before_anything_has_focus() {
        use super::{AtStart, at_start};
        assert_eq!(at_start(true, true), AtStart::TakeTheScreen);
        assert_eq!(at_start(true, false), AtStart::TakeTheScreen);
        assert_eq!(at_start(false, true), AtStart::StepBack);
        assert_eq!(at_start(false, false), AtStart::Stay);
    }

    #[test]
    fn shelves_wrap_on_a_fresh_press_only() {
        use super::next_shelf;
        assert_eq!(next_shelf(0, 5, true, true), 4);
        assert_eq!(next_shelf(0, 5, true, false), 0);
        assert_eq!(next_shelf(4, 5, false, true), 0);
        assert_eq!(next_shelf(4, 5, false, false), 4);
        assert_eq!(next_shelf(2, 5, true, true), 1);
        assert_eq!(next_shelf(2, 5, false, false), 3);
        assert_eq!(next_shelf(0, 1, true, true), 0);
    }

    #[test]
    fn follows_daylight_saving() {
        // US Pacific as a rule, so no zone files are needed. No other test
        // reads the zone.
        unsafe { std::env::set_var("TZ", "PST8PDT,M3.2.0,M11.1.0") };
        // 2026-03-08 09:59 UTC is 1:59 standard time; a minute later the
        // clocks have gone forward to 3:00.
        assert_eq!(super::clock_at(1_772_963_940), "1:59");
        assert_eq!(super::clock_at(1_772_964_000), "3:00");
        // 2026-11-01 08:59 UTC is 1:59 daylight time; then back to 1:00.
        assert_eq!(super::clock_at(1_793_523_540), "1:59");
        assert_eq!(super::clock_at(1_793_523_600), "1:00");
        // Noon and midnight read 12.
        assert_eq!(super::clock_at(1_793_563_200), "12:00");
        assert_eq!(super::clock_at(1_793_606_400 - 60), "11:59");
    }
}

#[cfg(test)]
mod keyboard_size_tests {
    use gpui::{px, size};

    #[test]
    fn fills_the_width_and_keeps_its_shape() {
        let height = crate::keyboard::HEIGHT;
        // 4K at scale 1: twice the 1080p size, so the keys are not half size.
        assert_eq!(super::keyboard_size(size(px(3840.), px(2160.))), size(px(3840.), px(height * 2.)));
        // 1080p, or 4K at scale 2: as laid out.
        assert_eq!(super::keyboard_size(size(px(1920.), px(1080.))), size(px(1920.), px(height)));
    }
}

/// Who a controller press is for, once the home button and the on-screen
/// keyboard have had theirs.
#[derive(Debug, PartialEq)]
enum PressFor {
    Home,
    Video,
    /// YouTube's: pressed as its remote's keys.
    Remote,
    Nobody,
}

/// What the window watcher sees in front.
#[derive(Clone, Copy, Default)]
struct Front {
    home: bool,
    player: bool,
    youtube: bool,
}

/// `video` is whether this app's video is starting or known to be in front
/// (`Home::video_takes_presses`). It wins over the home screen, which the
/// window watcher can go on seeing in front for a second or more after A.
/// The home button only gets this far while Steam is in front: it is Steam's.
fn press_for(nav: Nav, front: Front, video: bool) -> PressFor {
    if nav == Nav::HomeButton {
        PressFor::Nobody
    } else if video {
        PressFor::Video
    } else if front.home {
        PressFor::Home
    } else if front.player {
        PressFor::Video
    } else if front.youtube {
        PressFor::Remote
    } else {
        PressFor::Nobody
    }
}

#[cfg(test)]
mod press_tests {
    use super::{Front, Nav, PressFor, press_for};

    const HOME: Front = Front { home: true, player: false, youtube: false };
    const PLAYER: Front = Front { home: false, player: true, youtube: false };
    const YOUTUBE: Front = Front { home: false, player: false, youtube: true };
    const GAME: Front = Front { home: false, player: false, youtube: false };

    #[test]
    fn presses_while_a_video_starts_never_reach_the_tiles() {
        // A pressed: the watcher still sees the home screen in front, and
        // will for a while. A second A, and B, are the video's.
        for nav in [Nav::Select, Nav::Back, Nav::Left, Nav::Details] {
            assert_eq!(press_for(nav, HOME, true), PressFor::Video, "{nav:?}");
        }
        // mpv in front.
        assert_eq!(press_for(Nav::Select, PLAYER, true), PressFor::Video);
        assert_eq!(press_for(Nav::Select, PLAYER, false), PressFor::Video);
    }

    #[test]
    fn the_home_screen_gets_its_presses_back_when_the_video_ends() {
        // The controls have closed (no video), and the home screen is back.
        assert_eq!(press_for(Nav::Select, HOME, false), PressFor::Home);
        // A game in front: not ours.
        assert_eq!(press_for(Nav::Select, GAME, false), PressFor::Nobody);
        assert_eq!(press_for(Nav::HomeButton, GAME, true), PressFor::Nobody);
    }

    #[test]
    fn youtube_in_front_takes_presses_as_its_remote() {
        for nav in [Nav::Select, Nav::Back, Nav::Up, Nav::Secondary] {
            assert_eq!(press_for(nav, YOUTUBE, false), PressFor::Remote, "{nav:?}");
        }
        // The home button is handled before this, and goes home.
        assert_eq!(press_for(Nav::HomeButton, YOUTUBE, false), PressFor::Nobody);
        // A Jellyfin video started over it is the video's.
        assert_eq!(press_for(Nav::Select, YOUTUBE, true), PressFor::Video);
    }
}
