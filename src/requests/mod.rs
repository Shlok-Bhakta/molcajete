//! The Requests page: find a show or movie that is not in the library yet
//! and ask for it, follow what was asked for, and watch it download.
//!
//! A full-screen page like Settings, with its tabs down the left:
//! - Discover: shelves of posters to browse (trending, popular, coming
//!   soon, a few genres), with the focused one's picture and words above
//!   them (browse.rs, discover.rs).
//! - Search: a query, Type and Genre filters (shows and movies only), and
//!   the results as posters.
//! - Requests: what was asked for, each with its poster, where it stands
//!   and how far its download is, read again every few seconds while the
//!   page is open.
//! - Downloads: progress, speed and time left for each download, and the
//!   services that know about it (downloads.rs).
//! - Trash: what was put in the trash from a details page, to put back or
//!   delete now (trash_tab.rs, trash_view.rs; the trash itself is trash/).
//! - Servers: each service's address and API key (servers.rs).
//!
//! A on any poster or request opens that title's own page over the tabs
//! (title.rs): what it is, each season, asking for it, its download as it
//! goes, and what is like it.
//!
//! Everything talks to the services off the interface thread; news comes
//! back as `Update`s through the home screen's event channel (news.rs).

pub mod api;
pub mod discover;
pub mod downloads;
pub mod servers;
mod browse;
mod browse_view;
mod download_choice;
mod fetch;
pub mod giving_way;
mod moving;
mod news;
mod poll;
mod quality;
mod stopping;
mod title;
mod title_view;
mod trash_tab;
mod trash_view;
mod view;

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use api::{Counts, Details, Found, MediaType, Size, State, Tracked};
use browse::Shelf;
use discover::{Info, Page, StreamTags};
use downloads::Download;
use fetch::Fetcher;
use poll::poll_loop;
use servers::{Service, Servers};
use title::TitlePage;
pub use trash_tab::TrashWhat;

use crate::{
    home::backdrop::Backdrop,
    input::Nav,
    motion::{self, Tween},
    sound::{self, Sound},
};

/// A show or movie: its kind and TMDB id.
pub type Key = (MediaType, u64);

pub const OPEN_TIME: Duration = motion::ENTER;
pub const CLOSE_TIME: Duration = motion::LEAVE;
pub const POPUP_TIME: Duration = Duration::from_millis(160);
pub const MOVE_TIME: Duration = motion::QUICK;
/// How often requests and downloads are read again while the page is open.
const POLL_EVERY: Duration = Duration::from_secs(5);
const NOTE_TIME: Duration = Duration::from_secs(4);
/// Longer than any address or key.
const MAX_TEXT: usize = 200;
/// Posters in a row of results, and rows on screen at once.
pub const COLUMNS: usize = 8;
pub const ROWS_SHOWN: usize = 2;

static PAGES: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Discover,
    Search,
    Requests,
    Downloads,
    Trash,
    Servers,
}

pub const TABS: [Tab; 6] = [Tab::Discover, Tab::Search, Tab::Requests, Tab::Downloads, Tab::Trash, Tab::Servers];

impl Tab {
    pub fn name(self) -> &'static str {
        match self {
            Tab::Discover => "Discover",
            Tab::Search => "Search",
            Tab::Requests => "Requests",
            Tab::Downloads => "Downloads",
            Tab::Trash => "Trash",
            Tab::Servers => "Servers",
        }
    }

    pub fn color(self) -> u32 {
        match self {
            Tab::Discover => 0xcba6f7,
            Tab::Search => 0x89b4fa,
            Tab::Requests => 0xf9e2af,
            Tab::Downloads => 0xa6e3a1,
            Tab::Trash => 0xeba0ac,
            Tab::Servers => 0xb4befe,
        }
    }

    fn named(name: &str) -> Option<Tab> {
        TABS.iter().copied().find(|tab| tab.name().eq_ignore_ascii_case(name))
    }

    fn index(self) -> usize {
        TABS.iter().position(|tab| *tab == self).unwrap_or(0)
    }
}

/// Where focus is on the Search tab.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SearchFocus {
    Field,
    Kind,
    Genre,
    /// A result, by its place among those the filters let through.
    Result(usize),
}

/// The rows of the Servers tab, in order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ServerRow {
    Url(Service),
    Key(Service),
    Check,
}

pub fn server_rows() -> Vec<ServerRow> {
    let mut rows: Vec<ServerRow> = servers::SERVICES.iter().flat_map(|service| [ServerRow::Url(*service), ServerRow::Key(*service)]).collect();
    rows.push(ServerRow::Check);
    rows
}

#[derive(Clone, Debug, PartialEq)]
pub enum TextFor {
    Query,
    Url(Service),
    Key(Service),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Popup {
    Text { purpose: TextFor, text: String },
    /// What to do with something in the trash (or all of it): the choice
    /// focused, from `TrashWhat::choices`.
    Trash { what: TrashWhat, choice: usize },
    /// What to do with the download with this id.
    Download { id: String, choice: usize },
    /// Which size to ask for this in (`api::QUALITIES`), streamed or not.
    Quality { details: Box<Details>, stream: bool, choice: usize },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Looking {
    Idle,
    Waiting,
    Found,
    Failed(String),
}

/// News from the page's background threads.
pub enum Update {
    /// Results for search number `u64`.
    Found(u64, Result<Vec<Found>, String>),
    /// A picture is in the cache: its key (`Size::key`) and file.
    Picture(String, PathBuf),
    /// Page `u32` of Discover shelf `usize`.
    Shelf(usize, u32, Result<Page, String>),
    /// Everything about the title on page number `u64`.
    Info(u64, Result<Box<Info>, String>),
    /// What is like the title on page number `u64`.
    Similar(u64, Vec<Found>),
    /// A request for this title was sent: to be streamed (true) or downloaded.
    Requested(Key, String, bool, Result<(), String>),
    /// Which of Sonarr and Radarr can stream.
    Streaming(StreamTags),
    /// A waiting request for this title was approved (true) or declined.
    Decided(Key, String, bool, Result<(), String>),
    /// The requests for filter number `usize`, with the counts.
    Tracked(usize, Result<(Counts, Vec<Tracked>), String>),
    /// Every request, for telling when one becomes available.
    Snapshot(Vec<Tracked>),
    /// More is known about what was asked for (titles, posters): draw again.
    Known,
    /// The downloads, and what could not be read.
    Downloads(Vec<Download>, Vec<String>),
    Checked(Service, Result<String, String>),
    /// What is in the trash, read again.
    Trash(Vec<crate::trash::Entry>),
    /// A trash job is done: what to say, and whether it went wrong.
    TrashDone(String, bool),
}

/// What the home screen should do after a press or a piece of news.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Stay,
    Close,
    OpenKeyboard,
    CloseKeyboard,
    /// Open this Jellyfin item's page.
    Play(String),
}

pub struct Requests {
    tab: usize,
    in_tab: bool,
    // Discover.
    shelves: Vec<Shelf>,
    shelf: usize,
    /// How far the shelves are scrolled, in shelves.
    shelves_scroll: Tween,
    /// The wide picture behind the focused poster.
    art: Backdrop,
    /// When focus last moved on the shelves: its picture is fetched once
    /// it has rested.
    rested: Instant,
    // Search.
    query: String,
    kind: usize,
    genre: usize,
    results: Vec<Found>,
    looking: Looking,
    search_focus: SearchFocus,
    asked: Arc<AtomicU64>,
    top_row: usize,
    /// For screenshots: focus the first result when they come.
    preview_focus: bool,
    // Requests.
    filter: Arc<AtomicUsize>,
    counts: Option<Counts>,
    tracked: Option<Result<Vec<Tracked>, String>>,
    request_row: usize,
    /// The last unfiltered list read, to tell what became available since.
    seen: Option<Vec<Tracked>>,
    /// Title pages, the newest on top (title.rs), and the number of the
    /// last one opened.
    pages: Vec<TitlePage>,
    page_ids: u64,
    /// The tags that send a request to be streamed, where there are any.
    stream: StreamTags,
    /// Pictures in the cache, by `Size::key`.
    pictures: HashMap<String, PathBuf>,
    fetcher: Fetcher,
    // Downloads.
    downloads: Option<Vec<Download>>,
    download_errors: Vec<String>,
    download_row: usize,
    // Trash.
    trash: Option<Vec<crate::trash::Entry>>,
    trash_row: usize,
    // Servers.
    servers: Arc<Mutex<Servers>>,
    server_row: usize,
    checks: HashMap<Service, Result<String, String>>,
    /// What was requested, which the request list only gives by id: its
    /// title, poster and year.
    known: Arc<Mutex<HashMap<Key, Found>>>,
    popup: Option<Popup>,
    popup_at: Instant,
    note: Option<(String, bool, Instant)>,
    /// What a notice should say on the home screen (taken by `notice`).
    notices: Vec<(String, String)>,
    opened: Instant,
    closing: Option<Instant>,
    moved_at: Instant,
    tab_at: Instant,
    send: Arc<dyn Fn(Update) + Send + Sync>,
    alive: Arc<AtomicBool>,
    /// Set to read requests and downloads again now.
    poll_now: Arc<AtomicBool>,
    /// Opened for one title only (from the home screen's search): no tabs
    /// under it, and the page goes when its last title page does.
    alone: bool,
    /// The press being handled is a held direction repeating (set by the
    /// home screen): a filter stops at its end instead of going round.
    pub repeating: bool,
    pub id: u64,
}

impl Requests {
    pub fn new(send: impl Fn(Update) + Send + Sync + 'static) -> Requests {
        Requests {
            tab: 0,
            in_tab: false,
            shelves: discover::SHELVES.iter().map(|_| Shelf::new()).collect(),
            shelf: 0,
            shelves_scroll: Tween::new(0., motion::SLIDE),
            art: Backdrop::new(),
            rested: Instant::now(),
            query: String::new(),
            kind: 0,
            genre: 0,
            results: Vec::new(),
            looking: Looking::Idle,
            search_focus: SearchFocus::Field,
            asked: Arc::new(AtomicU64::new(0)),
            top_row: 0,
            preview_focus: false,
            filter: Arc::new(AtomicUsize::new(0)),
            counts: None,
            tracked: None,
            request_row: 0,
            seen: None,
            pages: Vec::new(),
            page_ids: 0,
            stream: StreamTags::default(),
            pictures: HashMap::new(),
            fetcher: Fetcher::idle(),
            downloads: None,
            download_errors: Vec::new(),
            download_row: 0,
            trash: None,
            trash_row: 0,
            servers: Arc::new(Mutex::new(servers::load())),
            server_row: 0,
            checks: HashMap::new(),
            known: Arc::new(Mutex::new(HashMap::new())),
            popup: None,
            popup_at: Instant::now(),
            note: None,
            notices: Vec::new(),
            opened: Instant::now(),
            closing: None,
            moved_at: Instant::now() - MOVE_TIME,
            tab_at: Instant::now() - MOVE_TIME,
            send: Arc::new(send),
            alive: Arc::new(AtomicBool::new(true)),
            poll_now: Arc::new(AtomicBool::new(false)),
            alone: false,
            repeating: false,
            id: Self::next_id(),
        }
    }

    pub fn next_id() -> u64 {
        PAGES.fetch_add(1, Ordering::Relaxed)
    }

    /// Opens page number `id` and starts reading requests and downloads.
    pub fn open(id: u64, send: impl Fn(Update) + Send + Sync + 'static) -> Requests {
        let mut page = Requests::new(send);
        page.id = id;
        page.fetcher = Fetcher::start(page.send.clone(), page.alive.clone());
        let (send, alive, poll_now, servers, filter, known) =
            (page.send.clone(), page.alive.clone(), page.poll_now.clone(), page.servers.clone(), page.filter.clone(), page.known.clone());
        let _ = std::thread::Builder::new().name("requests-poll".into()).spawn(move || poll_loop(send, alive, poll_now, servers, filter, known));
        // Straight onto the shelves when there is a server to ask.
        if !page.jellyseerr().key.is_empty() {
            page.in_tab = true;
        }
        let (server, send) = (page.jellyseerr(), page.send.clone());
        std::thread::spawn(move || send(Update::Streaming(discover::stream_tags(&server))));
        page.read_trash();
        page.near_focus();
        page
    }

    /// Opens page number `id` on one title's page alone, found elsewhere
    /// (the home screen's search): B on it closes the whole page.
    pub fn open_alone(id: u64, send: impl Fn(Update) + Send + Sync + 'static, found: Found) -> Requests {
        let mut page = Requests::open(id, send);
        page.alone = true;
        page.open_title(found);
        page
    }

    /// For screenshots: "downloads", "search:fog" with that searched for
    /// and the first result focused, or "title:tv:1396" with that title's
    /// page open.
    pub fn preview(&mut self, what: &str) {
        let (name, rest) = what.split_once(':').unwrap_or((what, ""));
        if name == "title" {
            let (kind, id) = rest.split_once(':').unwrap_or((rest, ""));
            let kind = if kind == "tv" { MediaType::Tv } else { MediaType::Movie };
            if let Ok(tmdb_id) = id.parse() {
                self.open_title(title::unknown(kind, tmdb_id));
            }
            return;
        }
        if let Some(tab) = Tab::named(name) {
            self.tab = tab.index();
        }
        self.in_tab = true;
        if !rest.is_empty() {
            self.query = rest.to_string();
            self.preview_focus = true;
            self.search();
        }
    }

    pub fn tab(&self) -> Tab {
        TABS[self.tab]
    }

    pub fn is_gone(&self) -> bool {
        self.closing.is_some_and(|at| at.elapsed() >= CLOSE_TIME)
    }

    pub fn typing(&self) -> bool {
        matches!(self.popup, Some(Popup::Text { .. }))
    }

    pub fn animating(&self) -> bool {
        self.opened.elapsed() < OPEN_TIME
            || self.closing.is_some()
            || self.popup_at.elapsed() < POPUP_TIME
            || self.moved_at.elapsed() < MOVE_TIME
            || self.tab_at.elapsed() < MOVE_TIME
            || self.shelves_scroll.moving()
            || self.shelves.iter().any(|shelf| shelf.scroll.moving())
            || self.pages.iter().any(TitlePage::animating)
    }

    /// Returns true when the page should be drawn again (a note ran out, a
    /// title's page has faded away). Also fetches the wide picture of a
    /// poster focus has rested on.
    pub fn tick(&mut self) -> bool {
        let mut changed = false;
        if self.note.as_ref().is_some_and(|(_, _, at)| at.elapsed() >= NOTE_TIME) {
            self.note = None;
            changed = true;
        }
        let pages = self.pages.len();
        self.pages.retain(|page| !page.is_gone());
        changed |= self.pages.len() != pages;
        self.rest_on_focus();
        changed || self.animating()
    }

    /// Notices for the home screen to show, taken once.
    pub fn notices(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.notices)
    }

    pub fn stop(&self) {
        self.alive.store(false, Ordering::Relaxed);
        self.asked.fetch_add(1, Ordering::Relaxed);
    }

    fn close(&mut self) -> Outcome {
        if self.closing.is_none() {
            sound::play(Sound::Back);
            self.closing = Some(Instant::now());
            self.stop();
        }
        Outcome::Close
    }

    fn say(&mut self, text: impl Into<String>, error: bool) {
        if error {
            sound::play(Sound::Error);
        }
        self.note = Some((text.into(), error, Instant::now()));
    }

    fn jellyseerr(&self) -> servers::Server {
        self.servers.lock().map(|servers| servers.resolve(Service::Jellyseerr)).unwrap_or_default()
    }

    /// The results the filters let through, as indexes into `results`.
    pub fn visible(&self) -> Vec<usize> {
        api::filter(&self.results, self.kind, self.genre)
    }

    pub fn title_of(&self, kind: MediaType, tmdb_id: u64) -> Option<String> {
        self.known_of((kind, tmdb_id)).map(|found| found.title)
    }

    /// What is known about something that was asked for.
    pub fn known_of(&self, key: Key) -> Option<Found> {
        self.known.lock().ok()?.get(&key).cloned()
    }

    /// The downloaded picture for a TMDB path, if it has come.
    pub fn picture(&self, size: Size, path: Option<&String>) -> Option<PathBuf> {
        self.pictures.get(&size.key(path?)).cloned()
    }

    /// How far along the downloads for a title are, all taken together.
    pub fn progress_of(&self, key: Key) -> Option<downloads::Progress> {
        let items: Vec<&Download> = self.downloads.iter().flatten().filter(|item| item.tmdb == Some(key)).collect();
        downloads::progress(&items)
    }

    /// Puts what is now known of a title on every list that shows it.
    fn learn(&mut self, key: Key, state: State, jellyfin_id: Option<&String>) {
        let lists = self.shelves.iter_mut().map(|shelf| &mut shelf.items).chain([&mut self.results]).chain(self.pages.iter_mut().map(|page| &mut page.similar));
        for found in lists.flatten().filter(|found| found.key() == key) {
            found.state = state;
            if jellyfin_id.is_some() {
                found.jellyfin_id = jellyfin_id.cloned();
            }
        }
    }

    fn open_popup(&mut self, popup: Popup) {
        sound::play(Sound::Open);
        self.popup = Some(popup);
        self.popup_at = Instant::now();
    }

    // --- Background work -----------------------------------------------------

    fn search(&mut self) {
        let asked = self.asked.fetch_add(1, Ordering::Relaxed) + 1;
        if self.query.trim().is_empty() {
            self.results.clear();
            self.looking = Looking::Idle;
            return;
        }
        self.looking = Looking::Waiting;
        let (server, query, send) = (self.jellyseerr(), self.query.clone(), self.send.clone());
        std::thread::spawn(move || send(Update::Found(asked, api::search(&server, &query))));
    }

    /// Asks for the posters of the requests on screen.
    fn want_request_posters(&mut self) {
        let Some(Ok(list)) = &self.tracked else { return };
        let posters: Vec<String> = list.iter().filter_map(|request| self.known_of((request.kind, request.tmdb_id))?.poster).collect();
        for poster in posters {
            self.fetcher.want(Size::Poster, &poster, false);
        }
    }

    /// Asks for it: to be downloaded, or with `stream` to be streamed
    /// (which only a server with the stream tag can do).
    pub(super) fn request(&mut self, details: Details, stream: bool, quality: Option<&'static str>) {
        let tag = self.stream.of(details.kind).filter(|_| stream);
        let (server, send) = (self.jellyseerr(), self.send.clone());
        self.say(format!("Asking for {}…", details.title), false);
        std::thread::spawn(move || {
            let result = api::request(&server, &details, tag, quality);
            send(Update::Requested((details.kind, details.tmdb_id), details.title.clone(), tag.is_some(), result));
        });
    }

    fn check(&mut self) {
        let servers = self.servers.lock().map(|servers| servers.clone()).unwrap_or_default();
        self.checks.clear();
        for service in servers::SERVICES {
            let (server, send) = (servers.resolve(service), self.send.clone());
            std::thread::spawn(move || send(Update::Checked(service, poll::check(service, &server))));
        }
        self.say("Checking…", false);
    }
}

#[cfg(test)]
mod tests;
