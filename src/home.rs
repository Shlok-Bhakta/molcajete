//! The home screen: the focused item's art across the whole TV, graded into
//! black, with the shelf names on the left and one ribbon of tiles at the bottom.

mod apps;
mod aside;
pub(crate) mod backdrop;
mod browse;
mod browser;
mod english;
mod cast_watch;
mod connect;
mod corner;
pub(crate) mod desktop;
mod events;
mod games;
mod idle;
mod keys;
mod listen;
mod logo;
mod mouse;
mod nav;
pub mod on_row;
mod over;
mod previews;
mod quick;
mod requests;
pub(crate) mod rest;
mod ribbon;
mod search;
mod settings;
mod sharp;
pub mod sleep;
mod small;
mod small_video;
pub(crate) mod talking;
mod tile_menu;
mod told;
mod trashing;
mod tv_off;
mod video;
mod view;
mod watching;

pub(crate) use connect::qr_view;
pub(crate) use corner::{CLOCK_TOP, clock_over_art};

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
    Back, Details, Down, Find, JumpBack, JumpOn, Left, Right, Secondary, Select, Up,
    cursor::{self, CursorView},
    detail::{self, Detail},
    grab::{self, Key},
    icons::{self, Button},
    input::{self, Nav},
    keyboard::{self, Action, Board, KeyboardView, Typist},
    jellyfin::{self, Ended, MediaShelf, PlayerEvent, Session},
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
const NAME_ROW: f32 = 58.;
/// Where the list of shelf names ends, clear of the tallest logo under it:
/// it stays there whatever the title is, or it would jump from tile to tile.
const NAMES_BOTTOM: f32 = 526.;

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
/// How soon an app's command must fail to count as an app that did not start
/// (`launch_app`).
const CLOSED_AT_ONCE: Duration = Duration::from_secs(10);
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
    /// `since` on the clock that counts sleep, so one put up before the
    /// machine slept can be told from one put up after (`sleep_tick`).
    since_boot: Duration,
    shown: Presence,
    /// Said while a game or an app was in front: shown over it (over.rs).
    over: bool,
    /// The number of the app's message it is (told.rs), if it is one.
    from: Option<u32>,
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
    /// Something streamed starting now (watching.rs).
    watching: Option<watching::Watching>,
    /// The watch whose item is being read, to play.
    watch_ready: Option<u64>,
    last_input: Instant,
    /// When a tick last drew the screen (idle.rs).
    drawn_at: Instant,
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
    /// Games in the TV's own size (sharp.rs).
    sharp: sharp::Sharp,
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
    /// Set while the web browser or Discord is in front: the controllers
    /// then drive a pointer (input.rs, pointer.rs).
    browser: Arc<AtomicBool>,
    /// Set while the controller is a mouse over anything on screen (Select +
    /// B): the controllers are grabbed for it and drive the pointer
    /// (input.rs). Only this thread changes it; a pad that goes away sends
    /// `Nav::MouseOff`.
    mouse: Arc<AtomicBool>,
    /// The pointer drawn over the browser or Discord, while it is in front,
    /// and over everything while the controller is a mouse (cursor.rs).
    cursor: Option<WindowHandle<CursorView>>,
    /// The layer over a game or an app, while it has something on it: quick
    /// settings, the volume as it changes (over.rs).
    over: Option<WindowHandle<over::OverView>>,
    over_opening: bool,
    level: Option<over::Level>,
    /// Desktop mode, while it is on (desktop.rs).
    desktop: Option<desktop::Desktop>,
    /// The shade over a screen nobody is at (rest.rs).
    rest: rest::Rest,
    /// The Discord call and the window that shows it (talking.rs).
    talking: talking::Talking,
    /// Other apps' messages (told.rs).
    told: told::Told,
    /// YouTube's video in the corner (small.rs).
    small: small::Small,
    /// When the screen was last handed to an app or game from here.
    handed_over: Option<Instant>,
    /// Until when anything coming forward is undone (see `STAY_HOME`).
    stay_home: Option<Instant>,
    /// Until when Big Picture coming forward is undone (see `LEAVE_STEAM`).
    leave_steam: Option<Instant>,
    /// X was pressed on the tile of this open game, and when: pressed again
    /// it closes it.
    closing_asked: Option<(String, Instant)>,
    /// The app launch (`launches`) made from a search page that waits for its
    /// window: the page goes once that is in front.
    search_waits: Option<u64>,
    /// Where the controllers' pointer is.
    cursor_at: (f32, f32),
    /// The Settings page (its id) opened over something with quick settings,
    /// and what: an app's tile, or none for the video.
    settings_from: Option<(u64, Option<Item>)>,
    /// The game last started or returned to from here, and whether its
    /// window has been seen yet. When it closes, the home screen comes back.
    game_from_home: Option<apps::FromHome>,
    /// The window last in front that was not the home screen's own, until
    /// the home screen is back (`focus_left`).
    left: Option<windows::Window>,
    /// The tiles of open windows that have none of their own on the row, by
    /// their app id (`open_without_a_tile`).
    open_tiles: Vec<(String, Item)>,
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
    /// Asks for the logos of shows and movies (logo.rs).
    logos: std::sync::mpsc::Sender<logo::Wanted>,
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
    /// The video that was left for something else, paused (aside.rs).
    aside: Option<aside::Aside>,
    /// It is in the corner, or on its way there or back (small_video.rs).
    corner: Option<small_video::Corner>,
    /// The session can put it there, as far as is known.
    corner_here: bool,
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
    /// A mouse over it (mouse.rs).
    pointed: mouse::Mouse,
    /// X's menu on a show, movie or episode, or an app (tile_menu.rs).
    tile_menu: motion::Fading<tile_menu::TileMenu>,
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
    /// Whether the TV was on when last looked at (tv_off.rs).
    tv_on: bool,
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
    /// `launches` as the video was asked for: with none since, a window that
    /// opens over it was asked for before (aside.rs). None after a phone's
    /// cast, which is for in front.
    video_asked: Option<u64>,
    /// The timeline's pictures (video.rs).
    scenes: Arc<video::Scenes>,
    /// A Steam game's start waiting on its last run (apps.rs).
    steam: apps::SteamPending,
    /// Whether the press being handled came from a keyboard; whether Enter
    /// is down, as its Select binding and key-up last saw it; and whether
    /// the Select being handled is a held Enter repeating (apps.rs
    /// `fresh_select`).
    from_keys: bool,
    enter_down: bool,
    enter_held: bool,
    /// The cast still waiting for YouTube's window (cast_watch.rs).
    cast_watch: cast_watch::CastWatch,
    /// How many times that has been asked.
    sleep_asks: Arc<AtomicU64>,
    /// Since when something else has been in front of the home screen, and
    /// whether its unseen pictures have been let go of since (listen.rs).
    away: Option<(Instant, bool)>,
    /// The thread that switches shows to English when it's out, and the
    /// show (id, name) whose episode just did, for Y (english.rs).
    english: Option<crate::english::Watcher>,
    english_ready: Option<(String, String)>,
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
    /// A show's or movie's logo is ready (logo.rs).
    Logo,
    /// Search results for the question with this number (search.rs).
    Found(u64, Result<Vec<jellyfin::Media>, String>),
    /// Shows and movies for that question that are not in the library
    /// (Jellyseerr), and later their pictures by TMDB id.
    FoundMore(u64, Vec<crate::requests::api::Found>),
    /// Time to ask question number so and so again: it failed.
    SearchAgain(u64),
    MorePictures(u64, Vec<(u64, std::path::PathBuf)>),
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
    /// Switching shows to English when it's out (english.rs).
    English(crate::english::News),
    /// Fresh game shelves from Steam's files, and the games that just
    /// finished downloading (games.rs).
    Games(Vec<Shelf>, Vec<(String, bool)>),
    /// A page of the Add page's results for the question with this
    /// number (search.rs, `Scope::Add`): its number, and the results with
    /// how many pages there are, or why not.
    AddFound(u64, u32, Result<crate::requests::discover::Page, String>),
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
    /// Whether anything but the home screen can be heard (rest.rs).
    Sounding(bool),
    /// The screen's scale was changed for a game, or back (sharp.rs).
    Scaled(Result<Option<f64>, String>),
    /// The volume, for the level shown over anything, by its `alive` flag
    /// (over.rs).
    Level(Arc<AtomicBool>, Result<crate::settings::audio::Audio, String>),
    /// The session has put the video in the corner, or back, if it could
    /// (small_video.rs).
    VideoPlaced { small: bool, worked: bool },
    /// An app has something to say, or takes back what it said (told.rs).
    Message(Result<crate::messages::Message, u32>),
    /// The session would not switch to the desktop (desktop.rs).
    NoDesktop,
    /// The session was told to draw the pointer, or not to, and whether it
    /// could.
    PointerShown(bool, bool),
    /// An app started from the desktop's menu did not start, and why.
    NotOnDesktop(String, &'static str),
    /// The volume and mute, for the desktop's bar (desktop.rs).
    DesktopSound(Option<u32>, f32, bool),
    /// The call Discord is in, as it changes (discord/voice.rs).
    Voice(Option<crate::discord::voice::Call>),
    /// A phone casting to YouTube, or stopping it (dial.rs).
    Cast(crate::dial::Cast),
    /// Cast number `u64`'s YouTube (its helper, so its Chrome) has ended,
    /// with this exit code.
    CastEnded(u64, cast_watch::Ended),
    /// The machine did not go to sleep, and why (quick.rs).
    SleepFailed(String),
    /// App launch number `u64` did not start: its title, its command, and why.
    NotStarted(u64, String, String, String),
    /// App launch number `u64` (its title, command and the window it waits
    /// for) ended in failure within moments: it did not start, if that window
    /// never showed.
    ClosedAtOnce(u64, String, String, Option<windows::Match>),
    /// What look number `u64` found of a game's last run, before its tile
    /// starts it (apps.rs).
    Leftovers(u64, Box<Item>, crate::leftovers::Found),
    /// Its last run was ended, for start number `u64`, with when its tile's
    /// "Opening" mark was made.
    LeftoversEnded(u64, Box<Item>, Instant),
    /// What a details page asked to put in the trash, and how it went: its
    /// name, or why not (trashing.rs).
    Trashed(Box<crate::trash::Ask>, Result<String, String>),
    /// Something asked for that takes its time (`do_apart`): what to say.
    Slow(&'static str, String),
    /// Something was marked watched or not, or why it could not be
    /// (tile_menu.rs).
    Marked(Box<jellyfin::Mark>, Result<(), String>),
    /// Another version was asked for in place of this: what is happening,
    /// or why not (trashing.rs).
    Swapped(Box<crate::trash::Ask>, Result<String, String>),
    /// How watch number `u64` is getting on (watching.rs).
    WatchStep(u64, crate::watch::Step),
    /// Watch number `u64` is in the library (the Jellyfin id) or could not be.
    Watched(u64, Result<String, String>),
    /// Watch number `u64`'s item, read: play it. The hold keeps an update's
    /// restart back until it has started.
    WatchReady(u64, Box<jellyfin::Media>, crate::update::Hold),
}

impl Home {
    pub fn new(shelves: Vec<Shelf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        cx.observe_window_activation(window, |this, window, cx| {
            this.home_active = window.is_window_active();
            // Its key-up may go to another window: not stuck down.
            if !this.home_active {
                this.enter_down = false;
            }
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
        cx.observe_window_bounds(window, |this, window, cx| this.on_bounds(window, cx)).detach();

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
        follow(event_stream, cx, |this, event, cx| {
            this.on_event(event, cx);
            // A notice over a game comes up as it is heard.
            this.sync_over(cx);
        });

        // Downloads slow down while a game runs or a video streams.
        crate::requests::giving_way::start();
        crate::trash::start_sweeping();
        // The TV over the network: on with a controller, off with sleep.
        crate::tv::start();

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
        let mouse = Arc::new(AtomicBool::new(false));
        let controllers = input::controllers(keyboard_open.clone(), own_pads.clone(), browser.clone(), mouse.clone());
        follow(controllers.browse, cx, Home::on_browse);
        follow(controllers.nav, cx, |this, (nav, repeat), cx| this.on_pad(nav, repeat, cx));

        follow(crate::seat::watch(rest::SEAT_AFTER), cx, Home::on_seat);
        // Not by a copy being tried out: the TV's hears the same keys.
        if !crate::test_copy() {
            follow(crate::plugged::watch(), cx, Home::on_plugged);
        }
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
                    if restart {
                        this.leave_word();
                    }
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

        let since = rest::word_left();
        let mut home = Home {
            pictures: Pictures::new(cx, crate::pictures::HOME_BUDGET),
            item: vec![0; shelves.len()],
            shelves,
            shelf: 0,
            started: Instant::now(),
            focus,
            screen: Snapshot::default(),
            notice: None,
            watching: None,
            watch_ready: None,
            notices_shown: 0,
            last_input: since.unwrap_or_else(Instant::now),
            drawn_at: Instant::now(),
            opening: Vec::new(),
            repeating: false,
            full_screen: None,
            sharp: sharp::Sharp::load(),
            restart_pending: false,
            keyboard: None,
            home_active: window.is_window_active(),
            back_at: None,
            keyboard_open,
            keyboard_session: Arc::new(AtomicBool::new(false)),
            own_pads,
            browser,
            mouse,
            cursor: None,
            over: None,
            over_opening: false,
            level: None,
            desktop: None,
            talking: talking::Talking::saved(),
            told: told::Told::default(),
            rest: rest::Rest::since(since),
            small: small::Small::default(),
            handed_over: None,
            stay_home,
            leave_steam: None,
            closing_asked: None,
            search_waits: None,
            cursor_at: (crate::pointer::WIDTH / 2., crate::pointer::HEIGHT / 2.),
            settings_from: None,
            game_from_home: None,
            left: None,
            open_tiles: Vec::new(),
            keys,
            typist: None,
            jellyfin: None,
            connect_code: None,
            connect_link: None,
            connect_attempt: 0,
            connect_asking: false,
            jellyfin_poke: None,
            connect_shown: None,
            logos: logo::follow(events.clone()),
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
            aside: None,
            corner: None,
            corner_here: desktop::offered(),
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
            tv_on: false,
            reports_pending: None,
            sleep_answer: Arc::new(AtomicU8::new(quick::SLEEP_ASKING)),
            launches: 0,
            video_asked: None,
            scenes: Arc::default(),
            steam: Default::default(),
            from_keys: false,
            enter_down: false,
            enter_held: false,
            cast_watch: cast_watch::CastWatch::default(),
            away: None,
            sleep_asks: Arc::new(AtomicU64::new(0)),
            english: None,
            english_ready: None,
            pointed: Default::default(),
            tile_menu: Default::default(),
        };
        home.start_jellyfin();
        home.start_english();
        desktop::start_on_tv();
        games::watch(home.events.clone());
        let events = home.events.clone();
        status::watch(move |status| events.unbounded_send(Event::Status(status)).is_ok());
        let events = home.events.clone();
        crate::discord::voice::listen(move |call| events.unbounded_send(Event::Voice(call)).is_ok());
        let events = home.events.clone();
        home.told.closer = Some(crate::messages::serve(move |message| _ = events.unbounded_send(Event::Message(message))));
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
        // To a screen black for the night it says nothing.
        if !self.rest.dark() {
            sound::play(if color == RED { Sound::Error } else { Sound::Notice });
        }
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
                // Spread over a few spots without anything random, none
                // nearer the edge, or a panel's, than the clock is.
                let n = self.notices_shown as f32;
                ((((n * 2.399).sin() + 1.) * 24., (n * 1.731).cos() * 22.), Presence::entering_at(motion::ENTER, motion::LEAVE, now))
            }
        };
        let over = !self.screen.home_in_front();
        self.notice = Some(Notice { title: title.into(), detail: detail.into(), color, nudge, since: now, since_boot: sleep::since_boot(), shown, over, from: None });
    }

    /// The corner's news, and a notice for a controller running low.
    fn on_status(&mut self, status: status::Status, cx: &mut Context<Self>) {
        // Said only where it can be seen: on the home screen, over a game or
        // an app (over.rs), or in a video's controls. (Not before the window
        // watcher has looked.)
        let home_shown = self.screen.active.as_ref().is_some_and(|_| !self.screen.player_in_front());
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

    /// A controller went away in the middle of being used (away.rs).
    fn pad_gone(&mut self, cx: &mut Context<Self>) {
        const TITLE: &str = "Controller disconnected";
        if let Some(handle) = self.player.filter(|_| self.screen.player_in_front()) {
            let _ = handle.update(cx, |view, _, cx| {
                view.say(TITLE);
                view.show();
                cx.notify();
            });
        }
        self.notify(TITLE, format!("{} may need charging", crate::away::last()), YELLOW);
        cx.notify();
    }

    /// What the sleep timer does at its end here.
    fn timer_ends(&self) -> sleep::Ends {
        sleep::Ends::when(self.sleep_answer.load(Ordering::Relaxed) == quick::SLEEP_OFF, crate::tv::paired())
    }

    /// The sleep timer, a few times a second: the last minute's notice,
    /// then sleep.
    fn sleep_tick(&mut self, cx: &mut Context<Self>) {
        // The video's stop never came back: sleep anyway.
        if self.sleep_after_stop.is_some_and(|(_, until)| Instant::now() >= until) {
            self.sleep_after_stop = None;
            self.suspend();
        }
        // Waking the machine is someone at the TV: the screen comes back
        // from dim (idle.rs), and what was said as it went to sleep ("Going
        // to sleep") is not said again. `Instant` stopped while it slept,
        // so both would have carried on where they were.
        if let Some(asleep) = self.sleep.woke(Instant::now(), sleep::since_boot()) {
            self.last_input = Instant::now();
            if self.notice.as_ref().is_some_and(|notice| sleep::from_before(notice.since_boot, asleep)) {
                self.notice = None;
            }
            cx.notify();
        }
        // Set before logind said this machine may not sleep: at its end it
        // would only stop the video. It is called off as soon as that is
        // known, unless there is a TV to turn off instead.
        let ends = self.timer_ends();
        if ends == sleep::Ends::Nothing && self.sleep.left(Instant::now()).is_some() {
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
                let what = if ends == sleep::Ends::TvOff { "The TV goes off in a minute" } else { "Going to sleep in a minute" };
                let (more, short) = if self.sleep.left_alone() { ("Press any button to keep it on", "any button keeps it on") } else { ("Press any button for 15 more minutes", "any button for 15 more") };
                self.notify(what, more, LAVENDER);
                if let Some(handle) = self.player {
                    let _ = handle.update(cx, |view, _, cx| {
                        view.say(format!("{what} · {short}"));
                        view.show();
                        cx.notify();
                    });
                }
            }
            sleep::Step::Sleep => {
                self.notify(if ends == sleep::Ends::TvOff { "Turning the TV off" } else { "Going to sleep" }, "", LAVENDER);
                self.go_to_sleep(cx);
            }
        }
    }

    /// A press in the sleep timer's last minute: a quarter of an hour more.
    /// True when it did that (`goes_on_after_snooze` decides whether the
    /// press does anything else, for `on_pad` and `keyboard_key`).
    fn snooze(&mut self, cx: &mut Context<Self>) -> bool {
        let alone = self.sleep.left_alone();
        if !self.sleep.snooze(Instant::now()) {
            return false;
        }
        self.last_input = Instant::now();
        if alone {
            self.notify("Staying on", "", LAVENDER);
        } else {
            self.notify("Sleep timer", "15 more minutes", LAVENDER);
        }
        if let Some(handle) = self.player {
            let _ = handle.update(cx, |view, _, cx| {
                view.say(if alone { "Staying on" } else { "Sleep timer: 15 more minutes" });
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
        let news = status.news().to_string();
        // Old news is not said again, nor any in the middle of a game, nor out
        // loud at night to nobody.
        if !status.fresh || !self.screen.home_in_front() || self.unpressed() >= idle::waits().dim {
            // No notice, but a newer installed version still counts.
            self.restart_pending = status.state == State::Ready && running.is_some();
            return;
        }
        match status.state {
            State::Downloading => self.notify("Updating the home screen", news, LAVENDER),
            State::Ready => {
                // Test builds and runs outside the TV session do not restart.
                self.restart_pending = running.is_some();
                self.notify(if self.restart_pending { "Updated, restarting in a moment" } else { "Updated" }, news, GREEN);
            }
            State::Failed => self.notify("Update failed", status.message, RED),
        }
        cx.notify();
    }

    /// Opens the details page for something picked from a library shelf or
    /// from search; an episode opens its show with that season chosen.
    fn open_details(&mut self, media: jellyfin::Media, _cx: &mut Context<Self>) {
        match self.jellyfin.clone() {
            Some(session) => self.open_detail(session, media),
            None => self.jellyfin_not_yet(),
        }
    }

    /// Opens the details page for a Jellyfin tile.
    fn open_detail(&mut self, session: Session, media: jellyfin::Media) {
        let events = self.events.clone();
        self.detail = Some(Detail::open(session, media, move |update| {
            let _ = events.unbounded_send(Event::Detail(Box::new(update)));
        }));
    }

    /// Whether the search page is what is on screen: no other page, menu or
    /// panel over it, to which the presses and what is typed go.
    fn search_in_front(&self) -> bool {
        let covered = self.settings_in_front() || self.requests_in_front() || self.quick_in_front();
        self.search.is_some() && self.detail.is_none() && self.tile_menu.is_none() && !covered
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
}

