//! The Requests page: find a show or movie that is not in the library yet
//! and ask for it, follow what was asked for, and watch it download.
//!
//! A full-screen page like Settings, with its tabs down the left:
//! - Search: a query, Type and Genre filters (shows and movies only), and
//!   the results as posters. A asks for one, or plays it once it is there.
//! - Requests: what was asked for, Pending, Processing or Available, read
//!   again every few seconds while the page is open.
//! - Downloads: progress, speed and time left for each download, and the
//!   services that know about it (downloads.rs).
//! - Servers: each service's address and API key (servers.rs).
//!
//! Everything talks to the services off the interface thread; news comes
//! back as `Update`s through the home screen's event channel.

pub mod api;
pub mod downloads;
pub mod servers;
mod moving;
mod poll;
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

use api::{Counts, Details, Found, MediaType, State, Tracked};
use downloads::Download;
use servers::{Service, Servers};
use poll::poll_loop;

use crate::{
    input::Nav,
    motion,
    sound::{self, Sound},
};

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
    Search,
    Requests,
    Downloads,
    Servers,
}

pub const TABS: [Tab; 4] = [Tab::Search, Tab::Requests, Tab::Downloads, Tab::Servers];

impl Tab {
    pub fn name(self) -> &'static str {
        match self {
            Tab::Search => "Search",
            Tab::Requests => "Requests",
            Tab::Downloads => "Downloads",
            Tab::Servers => "Servers",
        }
    }

    pub fn color(self) -> u32 {
        match self {
            Tab::Search => 0x89b4fa,
            Tab::Requests => 0xf9e2af,
            Tab::Downloads => 0xa6e3a1,
            Tab::Servers => 0xb4befe,
        }
    }

    fn named(name: &str) -> Option<Tab> {
        TABS.iter().copied().find(|tab| tab.name().eq_ignore_ascii_case(name))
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
pub enum Act {
    Cancel,
    Request(Details),
    Play(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Popup {
    Text { purpose: TextFor, text: String },
    Ask { title: String, body: Vec<String>, buttons: Vec<(String, Act)>, at: usize },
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
    Poster(u64, PathBuf),
    /// What A on a result or a request found out, for ask number `u64`.
    Details(u64, Result<Details, String>),
    Requested(String, Result<(), String>),
    /// The requests for filter number `usize`, with the counts.
    Tracked(usize, Result<(Counts, Vec<Tracked>), String>),
    /// Every request, for telling when one becomes available.
    Snapshot(Vec<Tracked>),
    /// Titles were added to the shared map: draw again.
    Titles,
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
    /// Numbers each details lookup; answers to older ones, or from before
    /// focus moved, are dropped.
    details_asked: u64,
    // Downloads.
    downloads: Option<Vec<Download>>,
    download_errors: Vec<String>,
    download_row: usize,
    // Servers.
    servers: Arc<Mutex<Servers>>,
    server_row: usize,
    checks: HashMap<Service, Result<String, String>>,
    /// Titles of what was requested, which the request list leaves out.
    titles: Arc<Mutex<HashMap<(MediaType, u64), String>>>,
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
            details_asked: 0,
            downloads: None,
            download_errors: Vec::new(),
            download_row: 0,
            servers: Arc::new(Mutex::new(servers::load())),
            server_row: 0,
            checks: HashMap::new(),
            titles: Arc::new(Mutex::new(HashMap::new())),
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
        let (send, alive, poll_now, servers, filter, titles) =
            (page.send.clone(), page.alive.clone(), page.poll_now.clone(), page.servers.clone(), page.filter.clone(), page.titles.clone());
        let _ = std::thread::Builder::new().name("requests-poll".into()).spawn(move || poll_loop(send, alive, poll_now, servers, filter, titles));
        page
    }

    /// For screenshots: "downloads", or "search:fog" with that searched for
    /// and the first result focused.
    pub fn preview(&mut self, what: &str) {
        let (name, query) = what.split_once(':').unwrap_or((what, ""));
        if let Some(tab) = Tab::named(name) {
            self.tab = TABS.iter().position(|t| *t == tab).unwrap_or(0);
        }
        self.in_tab = true;
        if !query.is_empty() {
            self.query = query.to_string();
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
    }

    /// Returns true when the page should be drawn again (a note ran out).
    pub fn tick(&mut self) -> bool {
        if self.note.as_ref().is_some_and(|(_, _, at)| at.elapsed() >= NOTE_TIME) {
            self.note = None;
            return true;
        }
        self.animating()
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
        self.titles.lock().ok()?.get(&(kind, tmdb_id)).cloned()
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
                        if let Ok(mut titles) = self.titles.lock() {
                            for found in &results {
                                titles.insert((found.kind, found.tmdb_id), found.title.clone());
                            }
                        }
                        self.fetch_posters(asked, &results);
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
            Update::Poster(tmdb_id, path) => {
                for found in self.results.iter_mut().filter(|found| found.tmdb_id == tmdb_id) {
                    found.picture = Some(path.clone());
                }
            }
            // Only the answer to the last A, with focus still there and
            // no box open.
            Update::Details(asked, _) if asked != self.details_asked || self.popup.is_some() => {}
            Update::Details(_, Ok(details)) => self.on_details(details),
            Update::Details(_, Err(error)) => self.say(error, true),
            Update::Requested(title, Ok(())) => {
                sound::play(Sound::Select);
                self.say(format!("Asked for {title}"), false);
                self.poll_now.store(true, Ordering::Relaxed);
                // It shows as asked for straight away.
                for found in self.results.iter_mut().filter(|found| found.title == title && found.state.requestable()) {
                    found.state = State::Pending;
                }
            }
            Update::Requested(title, Err(error)) => self.say(format!("Could not ask for {title}: {error}"), true),
            Update::Tracked(filter, result) => {
                if filter != self.filter.load(Ordering::Relaxed) {
                    return Outcome::Stay;
                }
                match result {
                    Ok((counts, tracked)) => {
                        self.counts = Some(counts);
                        self.request_row = self.request_row.min(tracked.len());
                        self.tracked = Some(Ok(tracked));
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
            }
            // The poll has put them in the shared map already: only drawn again.
            Update::Titles => {}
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

    fn on_details(&mut self, details: Details) {
        if details.adult {
            return self.say("That one is not offered here", false);
        }
        // The grid shows what is true now.
        for found in self.results.iter_mut().filter(|found| found.tmdb_id == details.tmdb_id && found.kind == details.kind) {
            found.state = details.state;
            found.jellyfin_id = details.jellyfin_id.clone().or(found.jellyfin_id.take());
        }
        let title = details.title.clone();
        if details.state.requestable() {
            let what = match details.kind {
                MediaType::Movie => "The movie".to_string(),
                MediaType::Tv if details.seasons.is_empty() => "The whole show".to_string(),
                MediaType::Tv if details.seasons.len() == 1 => "Its one season".to_string(),
                MediaType::Tv => format!("All {} seasons", details.seasons.len()),
            };
            let mut body = vec![what];
            if details.state == State::Declined {
                body.push("It was turned down before.".into());
            }
            self.open_popup(Popup::Ask {
                title: format!("Ask for {title}?"),
                body,
                buttons: vec![("Request it".into(), Act::Request(details)), ("Cancel".into(), Act::Cancel)],
                at: 0,
            });
        } else if details.state.playable() {
            match details.jellyfin_id.clone() {
                Some(id) => self.open_popup(Popup::Ask {
                    title: title.clone(),
                    body: vec![if details.state == State::Partial { "Some of it is in Jellyfin." } else { "It is in Jellyfin." }.into()],
                    buttons: vec![("Open in Jellyfin".into(), Act::Play(id)), ("Cancel".into(), Act::Cancel)],
                    at: 0,
                }),
                None => self.say(format!("{title} is available, but Jellyseerr does not know where in Jellyfin"), false),
            }
        } else {
            let words = match details.state {
                State::Pending => "has been asked for and is waiting for approval",
                State::Processing => "is on its way: see Downloads",
                _ => "cannot be requested",
            };
            self.say(format!("{title} {words}"), false);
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

    fn fetch_posters(&self, asked: u64, results: &[Found]) {
        let wanted: Vec<(u64, String)> = results.iter().filter_map(|found| Some((found.tmdb_id, found.poster.clone()?))).collect();
        let (send, current) = (self.send.clone(), self.asked.clone());
        std::thread::spawn(move || {
            for (tmdb_id, path) in wanted {
                if current.load(Ordering::Relaxed) != asked {
                    return;
                }
                if let Some(file) = api::poster(&path) {
                    send(Update::Poster(tmdb_id, file));
                }
            }
        });
    }

    fn ask_details(&mut self, kind: MediaType, tmdb_id: u64) {
        self.details_asked += 1;
        let (server, send, asked) = (self.jellyseerr(), self.send.clone(), self.details_asked);
        std::thread::spawn(move || send(Update::Details(asked, api::details(&server, kind, tmdb_id))));
    }

    fn request(&mut self, details: Details) {
        let (server, send) = (self.jellyseerr(), self.send.clone());
        self.say(format!("Asking for {}…", details.title), false);
        std::thread::spawn(move || send(Update::Requested(details.title.clone(), api::request(&server, &details))));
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
    fn details_decide_between_request_and_play() {
        let mut page = page();
        let movie: serde_json::Value = serde_json::from_str(include_str!("fixtures/movie.json")).unwrap();
        let tv: serde_json::Value = serde_json::from_str(include_str!("fixtures/tv.json")).unwrap();
        // A new show: asked whether to request every season.
        page.update(Update::Details(0, Ok(api::parse_details(MediaType::Tv, &tv).unwrap())));
        let Some(Popup::Ask { title, body, buttons, .. }) = page.popup.clone() else { panic!("no question") };
        assert_eq!(title, "Ask for Fog Over the Bay?");
        assert_eq!(body, ["All 3 seasons"]);
        assert!(matches!(&buttons[0].1, Act::Request(details) if details.seasons == [1, 2, 3]));
        page.nav(Nav::Back, false);
        assert!(page.popup.is_none());
        // Downloading: no question, a note.
        page.update(Update::Details(0, Ok(api::parse_details(MediaType::Movie, &movie).unwrap())));
        assert!(page.popup.is_none());
        assert!(page.note.as_ref().is_some_and(|(text, _, _)| text == "Night Ferry is on its way: see Downloads"));
        // Available with a Jellyfin id: Open in Jellyfin plays it.
        let mut available = api::parse_details(MediaType::Movie, &movie).unwrap();
        available.state = State::Available;
        available.jellyfin_id = Some("aa11bb22cc33".into());
        page.update(Update::Details(0, Ok(available.clone())));
        assert_eq!(page.nav(Nav::Select, false), Outcome::Play("aa11bb22cc33".into()));
        // An answer to an older A, or one arriving over an open box, is dropped.
        let mut page = super::tests::page();
        page.details_asked = 2;
        page.update(Update::Details(1, Ok(available.clone())));
        assert!(page.popup.is_none());
        page.popup = Some(Popup::Text { purpose: TextFor::Query, text: "fog".into() });
        page.update(Update::Details(2, Ok(available.clone())));
        assert!(matches!(page.popup, Some(Popup::Text { .. })));
        // Adult-flagged: never offered.
        let mut page = super::tests::page();
        let mut adult = available;
        adult.adult = true;
        page.update(Update::Details(0, Ok(adult)));
        assert!(page.popup.is_none());
    }

    #[test]
    fn ready_requests_raise_one_notice() {
        let mut page = page();
        let list = api::parse_requests(&serde_json::from_str(include_str!("fixtures/requests.json")).unwrap());
        page.titles.lock().unwrap().insert((MediaType::Movie, 707), "Night Ferry".into());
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
        page.tab = 3;
        page.in_tab = true;
        page.server_row = 1; // Jellyseerr's key.
        assert_eq!(page.nav(Nav::Select, false), Outcome::OpenKeyboard);
        assert_eq!(page.popup, Some(Popup::Text { purpose: TextFor::Key(Service::Jellyseerr), text: String::new() }));
        page.type_text(Some("abc"));
        page.type_text(None);
        assert_eq!(page.popup, Some(Popup::Text { purpose: TextFor::Key(Service::Jellyseerr), text: "ab".into() }));
    }
}
