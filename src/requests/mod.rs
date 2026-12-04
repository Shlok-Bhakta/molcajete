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
//! - Servers: each service's address and API key (servers.rs).
//!
//! A on any poster or request opens that title's own page over the tabs
//! (title.rs): what it is, each season, asking for it, its download as it
//! goes, and what is like it.
//!
//! Everything talks to the services off the interface thread; news comes
//! back as `Update`s through the home screen's event channel.

pub mod api;
pub mod discover;
pub mod downloads;
pub mod servers;
mod browse;
mod browse_view;
mod fetch;
pub mod giving_way;
mod moving;
mod poll;
mod title;
mod title_view;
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
    Servers,
}

pub const TABS: [Tab; 5] = [Tab::Discover, Tab::Search, Tab::Requests, Tab::Downloads, Tab::Servers];

impl Tab {
    pub fn name(self) -> &'static str {
        match self {
            Tab::Discover => "Discover",
            Tab::Search => "Search",
            Tab::Requests => "Requests",
            Tab::Downloads => "Downloads",
            Tab::Servers => "Servers",
        }
    }

    pub fn color(self) -> u32 {
        match self {
            Tab::Discover => 0xcba6f7,
            Tab::Search => 0x89b4fa,
            Tab::Requests => 0xf9e2af,
            Tab::Downloads => 0xa6e3a1,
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
        page.near_focus();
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

    // --- News --------------------------------------------------------------

    pub fn update(&mut self, update: Update) -> Outcome {
        match update {
            Update::Found(asked, result) => {
                if asked != self.asked.load(Ordering::Relaxed) {
                    return Outcome::Stay;
                }
                match result {
                    Ok(results) => {
                        // The first two rows now, the rest behind them.
                        for (index, found) in results.iter().enumerate() {
                            if let Some(poster) = &found.poster {
                                self.fetcher.want(Size::Poster, poster, index < COLUMNS * ROWS_SHOWN);
                            }
                        }
                        self.results = results;
                        self.looking = Looking::Found;
                        self.top_row = 0;
                        if std::mem::take(&mut self.preview_focus) && !self.visible().is_empty() {
                            self.search_focus = SearchFocus::Result(0);
                        } else if matches!(self.search_focus, SearchFocus::Result(_)) {
                            self.search_focus = SearchFocus::Genre;
                        }
                    }
                    Err(error) => self.looking = Looking::Failed(error),
                }
            }
            Update::Picture(key, file) => {
                // A title's page fades its wide picture in as it arrives.
                for page in self.pages.iter_mut().filter(|page| page.art_at.is_none()) {
                    if page.backdrop().is_some_and(|path| Size::Backdrop.key(path) == key) {
                        page.art_at = Some(Instant::now());
                    }
                }
                self.pictures.insert(key, file);
            }
            Update::Shelf(index, page, result) => self.on_shelf(index, page, result),
            Update::Info(page, result) => self.on_info(page, result),
            Update::Similar(page, similar) => self.on_similar(page, similar),
            Update::Streaming(tags) => {
                self.stream = tags;
                for page in &mut self.pages {
                    page.stream = tags.of(page.key().0);
                    page.settle();
                }
            }
            Update::Requested(key, title, stream, result) => {
                if let Some(page) = self.pages.iter_mut().find(|page| page.key() == key) {
                    page.busy = false;
                }
                match result {
                    Ok(()) => {
                        sound::play(Sound::Select);
                        self.say(if stream { format!("{title} will be ready to play in a minute or so") } else { format!("Asked for {title}") }, false);
                        self.poll_now.store(true, Ordering::Relaxed);
                        // It shows as asked for straight away; its page reads
                        // what became of it.
                        let lists = self.shelves.iter_mut().map(|shelf| &mut shelf.items).chain([&mut self.results]);
                        for found in lists.flatten().filter(|found| found.key() == key && found.state.requestable()) {
                            found.state = State::Pending;
                        }
                        self.refresh_title(key);
                    }
                    Err(error) => self.say(format!("Could not ask for {title}: {error}"), true),
                }
            }
            Update::Decided(key, title, approved, result) => {
                if let Some(page) = self.pages.iter_mut().find(|page| page.key() == key) {
                    page.busy = false;
                }
                match result {
                    Ok(()) => {
                        sound::play(Sound::Select);
                        self.say(if approved { format!("Approved {title}") } else { format!("Declined {title}") }, false);
                        self.poll_now.store(true, Ordering::Relaxed);
                        self.refresh_title(key);
                    }
                    Err(error) => self.say(format!("Could not {} {title}: {error}", if approved { "approve" } else { "decline" }), true),
                }
            }
            Update::Tracked(filter, result) => {
                if filter != self.filter.load(Ordering::Relaxed) {
                    return Outcome::Stay;
                }
                match result {
                    Ok((counts, tracked)) => {
                        self.counts = Some(counts);
                        self.request_row = self.request_row.min(tracked.len());
                        self.tracked = Some(Ok(tracked));
                        self.want_request_posters();
                    }
                    Err(error) => self.tracked = Some(Err(error)),
                }
            }
            Update::Snapshot(all) => {
                for id in api::newly_available(self.seen.as_deref(), &all) {
                    if let Some(request) = all.iter().find(|request| request.id == id) {
                        let title = self.title_of(request.kind, request.tmdb_id).unwrap_or_else(|| request.kind.word().to_string());
                        self.notices.push((format!("{title} is ready"), "Downloaded and in Jellyfin".into()));
                    }
                }
                self.seen = Some(all);
                // A title's page that is waiting on something reads it again.
                self.refresh_open_title();
            }
            // The poll has put them in the shared map already: their posters
            // are fetched, and the page drawn again.
            Update::Known => self.want_request_posters(),
            Update::Downloads(items, errors) => {
                self.download_row = self.download_row.min(items.len().saturating_sub(1));
                self.downloads = Some(items);
                self.download_errors = errors;
            }
            Update::Checked(service, result) => {
                self.checks.insert(service, result);
            }
        }
        Outcome::Stay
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
    pub(super) fn request(&mut self, details: Details, stream: bool) {
        let tag = self.stream.of(details.kind).filter(|_| stream);
        let (server, send) = (self.jellyseerr(), self.send.clone());
        self.say(format!("Asking for {}…", details.title), false);
        std::thread::spawn(move || {
            let result = api::request(&server, &details, tag);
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

    // --- Presses -------------------------------------------------------------

}

#[cfg(test)]
mod tests {
    use super::*;
    use super::poll::without;

    fn page() -> Requests {
        let mut page = Requests::new(|_| {});
        page.servers = Arc::new(Mutex::new(Servers::default()));
        page
    }

    fn results() -> Vec<Found> {
        api::parse_search(&serde_json::from_str(include_str!("fixtures/search.json")).unwrap())
    }

    #[test]
    fn moving_through_the_search_tab() {
        let mut page = page();
        page.tab = Tab::Search.index();
        page.nav(Nav::Right, false);
        assert!(page.in_tab);
        page.results = results();
        page.looking = Looking::Found;
        assert_eq!(page.search_focus, SearchFocus::Field);
        for nav in [Nav::Down, Nav::Down, Nav::Down] {
            page.nav(nav, false);
        }
        assert_eq!(page.search_focus, SearchFocus::Result(0));
        page.nav(Nav::Right, false);
        page.nav(Nav::Right, false);
        page.nav(Nav::Right, false);
        page.nav(Nav::Right, false);
        // Four results: the last one is as far as it goes.
        assert_eq!(page.search_focus, SearchFocus::Result(3));
        // Movies only: two left, so focus goes back up to the filters.
        page.kind = 1;
        page.nav(Nav::Right, false);
        assert_eq!(page.search_focus, SearchFocus::Genre);
        assert_eq!(page.visible(), [0, 3]);
        // Left and right go round the choices.
        page.nav(Nav::Up, false);
        page.nav(Nav::Left, false);
        assert_eq!(page.kind, 0);
        page.nav(Nav::Left, false);
        assert_eq!(page.kind, 2);
    }

    #[test]
    fn the_tabs_start_at_discover_and_a_opens_a_title_from_any_list() {
        let mut page = page();
        assert_eq!((page.tab(), page.in_tab), (Tab::Discover, false));
        // A result's page.
        page.tab = Tab::Search.index();
        page.in_tab = true;
        page.update(Update::Found(0, Ok(results())));
        // Its posters are asked for as the results come.
        assert!(page.fetcher.asked(Size::Poster, "/harbor.jpg"));
        page.search_focus = SearchFocus::Result(1);
        page.nav(Nav::Select, false);
        assert_eq!(page.title().map(|title| (title.key(), title.title().to_string())), Some(((MediaType::Tv, 202), "Fog Over the Bay".into())));
        page.nav(Nav::Back, false);
        // A request's page, with what the list knew of it.
        page.tab = Tab::Requests.index();
        let list = api::parse_requests(&serde_json::from_str(include_str!("fixtures/requests.json")).unwrap());
        page.known.lock().unwrap().insert((MediaType::Movie, 707), Found { title: "Night Ferry".into(), poster: Some("/ferry.jpg".into()), ..title::unknown(MediaType::Movie, 707) });
        page.update(Update::Tracked(0, Ok((Counts::default(), list))));
        assert!(page.fetcher.asked(Size::Poster, "/ferry.jpg"));
        page.request_row = 1;
        page.nav(Nav::Select, false);
        let title = page.title().unwrap();
        assert_eq!((title.key(), title.title(), title.state()), ((MediaType::Movie, 707), "Night Ferry", State::Processing));
        // While a title's page is up, the tabs under it do not move.
        page.nav(Nav::Down, false);
        assert_eq!(page.request_row, 1);
    }

    #[test]
    fn downloads_are_told_apart_by_title() {
        let mut page = page();
        let download = |id: &str, tmdb, left| Download {
            id: id.into(),
            tmdb,
            title: id.into(),
            detail: String::new(),
            sources: vec!["Sonarr"],
            size: 1000,
            left,
            speed: Some(10.),
            time_left: None,
            status: "Downloading".into(),
        };
        page.update(Update::Downloads(
            vec![download("a", Some((MediaType::Tv, 606)), 500), download("b", Some((MediaType::Tv, 606)), 100), download("c", Some((MediaType::Movie, 707)), 900), download("d", None, 0)],
            Vec::new(),
        ));
        let show = page.progress_of((MediaType::Tv, 606)).unwrap();
        assert_eq!((show.count, show.size, show.left, show.speed, show.eta), (2, 2000, 600, Some(20.), Some(50)));
        assert_eq!(show.words(), "2 downloads  ·  70%  ·  0 KB/s  ·  50 s left");
        assert_eq!(page.progress_of((MediaType::Movie, 707)).map(|progress| progress.count), Some(1));
        assert_eq!(page.progress_of((MediaType::Movie, 1)), None);
    }

    #[test]
    fn ready_requests_raise_one_notice() {
        let mut page = page();
        let list = api::parse_requests(&serde_json::from_str(include_str!("fixtures/requests.json")).unwrap());
        page.known.lock().unwrap().insert((MediaType::Movie, 707), Found { title: "Night Ferry".into(), ..title::unknown(MediaType::Movie, 707) });
        page.update(Update::Snapshot(list.clone()));
        assert!(page.notices().is_empty());
        // A failed read and another filter in between keep the comparison.
        page.filter.store(2, Ordering::Relaxed);
        page.update(Update::Tracked(2, Err("offline".into())));
        let mut later = list.clone();
        later[0].state = State::Available;
        page.update(Update::Snapshot(later.clone()));
        assert_eq!(page.notices(), [("Night Ferry is ready".to_string(), "Downloaded and in Jellyfin".to_string())]);
        page.update(Update::Snapshot(later.clone()));
        assert!(page.notices().is_empty());
        // An answer for a filter no longer chosen is dropped.
        page.update(Update::Tracked(2, Ok((Counts::default(), later))));
        page.update(Update::Tracked(0, Err("old".into())));
        assert!(matches!(page.tracked, Some(Ok(_))));
        assert!(page.seen.is_some());
    }

    #[test]
    fn adult_requests_are_left_out_of_the_lists() {
        let list = api::parse_requests(&serde_json::from_str(include_str!("fixtures/requests.json")).unwrap());
        let adult = HashSet::from([(MediaType::Movie, 808)]);
        let kept: Vec<u64> = without(list, &adult).iter().map(|request| request.tmdb_id).collect();
        assert_eq!(kept, [707, 606, 101, 202]);
    }

    #[test]
    fn stale_search_answers_are_dropped() {
        let mut page = page();
        page.asked.store(3, Ordering::Relaxed);
        page.update(Update::Found(2, Ok(results())));
        assert!(page.results.is_empty());
        page.update(Update::Found(3, Ok(results())));
        assert_eq!(page.results.len(), 4);
    }

    #[test]
    fn keys_are_typed_into_a_blank_box() {
        let mut page = page();
        page.tab = Tab::Servers.index();
        page.in_tab = true;
        page.server_row = 1; // Jellyseerr's key.
        assert_eq!(page.nav(Nav::Select, false), Outcome::OpenKeyboard);
        assert_eq!(page.popup, Some(Popup::Text { purpose: TextFor::Key(Service::Jellyseerr), text: String::new() }));
        page.type_text(Some("abc"));
        page.type_text(None);
        assert_eq!(page.popup, Some(Popup::Text { purpose: TextFor::Key(Service::Jellyseerr), text: "ab".into() }));
    }
}
