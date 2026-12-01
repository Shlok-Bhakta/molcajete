//! The home screen: the focused item's art across the whole TV, graded into
//! black, with the shelf names on the left and one ribbon of tiles at the bottom.

mod backdrop;
mod browse;
mod browser;
mod connect;
mod corner;
mod events;
mod games;
mod idle;
mod keys;
mod listen;
mod logo;
mod nav;
mod previews;
mod quick;
mod requests;
mod ribbon;
mod search;
mod settings;
mod sleep;
mod video;
mod view;

use corner::{clock, clock_at};

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use futures::{
    StreamExt,
    channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded},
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
/// How long an update's restart waits, at most, for a closed video's last
/// reports to reach Jellyfin: the stop's four tries of 30 s and the pauses
/// between (a report still going ahead of it can use some of this).
const REPORTS_WAIT: Duration = Duration::from_secs(150);
/// After handing the screen to an app, the pads are left to it for this long
/// even if the app's window has not come up yet.
const HAND_OVER: Duration = Duration::from_secs(2);
/// Steam pulls itself forward again after the home screen has been asked for:
/// Start (of Select + Start) opens a menu in Big Picture, which raises it.
/// For this long after going home, that is undone.
const STAY_HOME: Duration = Duration::from_secs(2);

/// How long something else (a game, a video, an app) must be in front
/// before the home screen lets go of the pictures it is not showing.
const LET_GO_AWAY: Duration = Duration::from_secs(60);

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
    /// Set while this opening of the keyboard has the pads (grab.rs).
    keyboard_session: Arc<AtomicBool>,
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
    /// The Quick Connect attempt whose code is (or was last) shown. An
    /// earlier one, given up on with B or replaced by a new code, still runs
    /// out after five minutes: it must not then put away the code on screen
    /// or say it failed.
    connect_attempt: u64,
    /// A code asked for that has not come yet: B gives up on it too, so it
    /// does not come up after.
    connect_asking: bool,
    /// Wakes the sign-in at start, which asks a server that is not answering
    /// again more and more slowly: a press on a Jellyfin tile asks at once.
    jellyfin_poke: Option<std::sync::mpsc::SyncSender<()>>,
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
    /// A playback whose mpv may wait minimized (it went to the spare), and
    /// whether to bring it forward on its first report: not if the home
    /// screen was chosen while it started, which can be before the spare
    /// has taken it.
    hidden: Option<(u64, bool)>,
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
    /// The Requests page, while it is open (src/requests, home/requests.rs).
    requests: Option<crate::requests::Requests>,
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
    /// The last video closed, until its final reports (with the position
    /// "Continue watching" is made from) have gone, and until when to wait
    /// for them: an update's restart would cut them off.
    reports_pending: Option<(u64, Instant)>,
    /// What logind last said about sleeping (`quick::SLEEP_ASKING`...),
    /// asked when quick settings open.
    sleep_answer: Arc<AtomicU8>,
    /// How many handoffs there have been (`hand_over`): an app's failure to
    /// start only undoes the latest.
    launches: u64,
    /// How many casts there have been, and the one still waiting for
    /// YouTube's window: if its helper ends before that, it did not start.
    casts: u64,
    cast_waiting: Option<u64>,
    /// How many times that has been asked.
    sleep_asks: Arc<AtomicU64>,
    /// Since when something else has been in front of the home screen, and
    /// whether its unseen pictures have been let go of since (listen.rs).
    away: Option<(Instant, bool)>,
}

/// News from background work: Jellyfin sign-in and library loading.
enum Event {
    /// A Quick Connect code to show and the page to approve it on, for
    /// attempt number `u64`.
    Code(u64, String, String),
    /// Quick Connect attempt number `u64` did not sign in.
    ConnectFailed(u64, String),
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
    /// The server stopped accepting the sign-in while signed in.
    SignedOut,
    /// Something is not ready yet and is being tried again.
    Waiting(String),
    /// From playback number `u64`; others' events are ignored.
    Player(u64, PlayerEvent),
    /// A preview frame for item `String` at the given second.
    Preview(String, f64, std::path::PathBuf),
    /// News for the details page. Boxed: a page's details are large.
    Detail(Box<detail::Update>),
    /// Fresh game shelves from Steam's files, and the games that just
    /// finished downloading (games.rs).
    Games(Vec<Shelf>, Vec<(String, bool)>),
    /// News for the Settings page from its background threads.
    /// Boxed: Settings' news is large and most events are small.
    Settings(u64, Box<crate::settings::Update>),
    /// News for the Requests page, by page number. Boxed, as Settings'.
    Requests(u64, Box<crate::requests::Update>),
    /// Something the Requests page found in Jellyfin: its details page.
    OpenMedia(Box<jellyfin::Media>),
    /// The network and the controllers' batteries, read again.
    Status(status::Status),
    /// The sound, for the quick settings panel.
    /// From the panel whose `alive` flag this is: a closed panel's reads
    /// do not reach the next one.
    QuickAudio(Arc<AtomicBool>, Result<crate::settings::audio::Audio, String>),
    /// A phone casting to YouTube, or stopping it (dial.rs).
    Cast(crate::dial::Cast),
    /// Cast number `u64`'s YouTube (its helper, so its Chrome) has ended,
    /// with this exit code.
    CastEnded(u64, Option<i32>),
    /// The machine did not go to sleep, and why (quick.rs).
    SleepFailed(String),
    /// App launch number `u64` did not start: its title, its command, and why.
    NotStarted(u64, String, String, String),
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
            let now = window.is_fullscreen().then(|| window.viewport_size());
            // Logged, so a mode or scale change (a TV that renegotiated its
            // link, say) can be checked against what the home screen laid
            // out for.
            if now != this.full_screen && std::env::var_os("MOLCAJETE_DEBUG").is_some() {
                eprintln!("molcajete: screen now {now:?} at scale {}", window.scale_factor());
            }
            this.full_screen = now;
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
                    windows::bring_forward(windows::Match::titled(&other.app_id, &other.title));
                }
            }
            AtStart::Stay => {}
        }

        follow(windows::watch(), cx, Home::on_screen);

        // Moves from the controllers while the on-screen keyboard has them.
        let (keys, key_moves) = unbounded();
        follow(key_moves, cx, Home::keyboard_key);

        let (events, event_stream) = unbounded();
        follow(event_stream, cx, Home::on_event);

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
        follow(controllers.browse, cx, Home::on_browse);
        follow(controllers.nav, cx, |this, (nav, repeat), cx| this.on_pad(nav, repeat, cx));

        follow(update::watch(), cx, Home::on_update);

        // Repaint twice a second (a few times while the idle pan runs):
        // moves the drift along, keeps the clock right and checks whether a
        // pending update can restart now.
        cx.spawn(async move |this, cx| {
            let mut every = Duration::from_millis(500);
            loop {
                cx.background_executor().timer(every).await;
                let quit = this.update(cx, |this, cx| {
                    let (next, restart) = this.on_tick(cx);
                    every = next;
                    restart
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
            keyboard_session: Arc::new(AtomicBool::new(false)),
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
            connect_attempt: 0,
            connect_asking: false,
            jellyfin_poke: None,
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
            hidden: None,
            left_video: None,
            shelves_asked: 0,
            search: None,
            search_leaving: None,
            preview_library: None,
            dim: Tween::new(0., MOVE_TIME),
            detail: None,
            names_scroll: Tween::new(0., MOVE_TIME),
            settings: None,
            requests: None,
            quick: None,
            sleep: sleep::SleepTimer::default(),
            status: status::Status::default(),
            low_batteries: status::LowWatch::kept(),
            sleep_after_stop: None,
            reports_pending: None,
            sleep_answer: Arc::new(AtomicU8::new(quick::SLEEP_ASKING)),
            launches: 0,
            casts: 0,
            cast_waiting: None,
            away: None,
            sleep_asks: Arc::new(AtomicU64::new(0)),
        };
        home.start_jellyfin();
        games::watch(home.events.clone());
        let events = home.events.clone();
        status::watch(move |status| events.unbounded_send(Event::Status(status)).is_ok());
        home.open_previews(cx);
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
    fn on_status(&mut self, status: status::Status, cx: &mut Context<Self>) {
        // Said only where it can be seen: on the home screen, or in a
        // video's controls. Over a game, the browser or YouTube it would be
        // behind them and still count as said; it waits, and is said on
        // coming back. (Not before the window watcher has looked, either.)
        let home_shown = self.screen.active.as_ref().is_some_and(|window| window.app_id == windows::HOME_APP_ID);
        // A video counts once the compositor says mpv is in front, and while
        // its controls can show the message.
        let (video, card) = self
            .player
            .and_then(|handle| {
                handle.read(cx).ok().map(|view| {
                    ((view.demo.is_some() || (view.in_front && self.screen.player_in_front())) && view.sayings_seen(), view.card_up())
                })
            })
            .unwrap_or((false, false));
        // One notice for every controller that ran low since the last read.
        // The card a video starts with covers the home screen too.
        let low = self.low_batteries.check(&status.pads, (home_shown && !card) || video);
        if !low.is_empty() {
            let critical = low.iter().any(|(_, band)| *band == status::Band::Critical);
            let detail = low.iter().map(|(pad, _)| format!("{} · {}% left", pad.name, pad.percent)).collect::<Vec<_>>().join(", ");
            let title = match (low.len(), critical) {
                (1, true) => "Controller nearly empty",
                (1, false) => "Controller battery low",
                (_, true) => "Controllers nearly empty",
                (_, false) => "Controller batteries low",
            };
            if video && let Some(handle) = self.player {
                // Short, across from the video's title: the names would run
                // into it.
                let said = match low.as_slice() {
                    [(pad, _)] => format!("{title} · {}% left", pad.percent),
                    _ => title.to_string(),
                };
                let _ = handle.update(cx, |view, _, cx| {
                    view.say(said);
                    view.show();
                    cx.notify();
                });
            }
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
            self.suspend();
        }
        self.sleep.woke(Instant::now(), sleep::since_boot());
        // Set before logind said this machine may not sleep: at its end it
        // would only stop the video. It is called off as soon as that is known.
        let refused = self.sleep_answer.load(Ordering::Relaxed) == quick::SLEEP_OFF;
        if refused && self.sleep.left(Instant::now()).is_some() {
            self.sleep.choose(0, Instant::now());
            self.notify("Sleep timer off", "This machine's settings don't allow sleep", LAVENDER);
            return;
        }
        // A press in a game with a button that means nothing here (a
        // shoulder button, a trigger) never reached `on_pad`'s snooze: it
        // counts too.
        if self.sleep.pressed_since_warning(crate::input::last_press()) {
            self.snooze(cx);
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

    /// A press in the sleep timer's last minute: a quarter of an hour more.
    /// True when it did that (`goes_on_after_snooze` decides whether the
    /// press does anything else, for `on_pad` and `keyboard_key`).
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
        // Numbered, so a late answer about an older launch leaves this
        // handoff alone (`launch_app`).
        self.launches += 1;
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
            windows::bring_forward(windows::Match::app(windows::HOME_APP_ID));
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
                windows::bring_forward(find.front(&self.screen.windows))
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
                self.launch_app(item);
            }
            _ => {}
        }
    }

    /// Starts an app, and says so if its program is not there: the shell
    /// that runs it ends at once with 127 (not found) or 126 (cannot run).
    /// Without that, the tile only showed "opening" for a while and gave up.
    fn launch_app(&mut self, item: &Item) {
        if crate::dry_launch() {
            return launch(&item.command);
        }
        // The handoff just made for it (`hand_over`).
        let (number, events, title, command) = (self.launches, self.events.clone(), item.title.clone(), item.command.clone());
        match std::process::Command::new("sh").arg("-c").arg(&item.command).spawn() {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let why = match child.wait().ok().and_then(|status| status.code()) {
                        Some(127) => "Its program is not installed here",
                        Some(126) => "Its program cannot be run",
                        _ => return,
                    };
                    let _ = events.unbounded_send(Event::NotStarted(number, title, command, why.into()));
                });
            }
            Err(error) => {
                eprintln!("molcajete: could not start `{}`: {error}", item.command);
                let _ = events.unbounded_send(Event::NotStarted(number, title, command, error.to_string()));
            }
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

    /// Opens the details page for something picked from a library shelf or
    /// from search; an episode opens its show with that season chosen.
    fn open_details(&mut self, media: jellyfin::Media, _cx: &mut Context<Self>) {
        if let Some(session) = self.jellyfin.clone() {
            self.open_detail(session, media);
        }
    }

    /// Opens the details page for a Jellyfin tile.
    fn open_detail(&mut self, session: Session, media: jellyfin::Media) {
        let events = self.events.clone();
        self.detail = Some(Detail::open(session, media, move |update| {
            let _ = events.unbounded_send(Event::Detail(Box::new(update)));
        }));
    }

    /// Whether the search page is what is on screen (no details page over it).
    fn search_in_front(&self) -> bool {
        self.search.is_some() && self.detail.is_none()
    }

}

/// Hands each thing `stream` brings to `each` on the home screen, until the
/// stream ends or the home screen is gone.
fn follow<T: 'static>(mut stream: UnboundedReceiver<T>, cx: &mut Context<Home>, each: impl Fn(&mut Home, T, &mut Context<Home>) + 'static) {
    cx.spawn(async move |this, cx| {
        while let Some(thing) = stream.next().await {
            if this.update(cx, |this, cx| each(this, thing, cx)).is_err() {
                break;
            }
        }
    })
    .detach();
}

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

/// Starts an app or game from its shell command, for as long as it likes. A
/// test copy only says what it would start. (Windows are acted on through
/// `windows`, not from here.)
fn launch(command: &str) {
    if crate::dry_launch() {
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

