//! The search page: a text field at the top and the matches underneath as a
//! grid of 16:9 tiles. Each part of the home screen has a search of its own
//! (`Scope`): the Games shelves search the installed games, a Jellyfin
//! library's shelf searches that library, Jellyfin's short lists search all
//! of Jellyfin, and the Home row's is the All apps page, every app with the
//! text narrowing it down. Jellyfin's matches come shows and movies first,
//! then episodes on rows of their own.
//!
//! Text arrives from the on-screen keyboard, which edits the field directly
//! (`search_keyboard`), or as ordinary key presses from a real keyboard
//! (`search_key`). Games and apps are matched on the spot; Jellyfin is asked
//! once the text has been still for a moment, off the interface thread.

use std::{
    cell::Cell,
    collections::BTreeMap,
    ops::Range,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use gpui::{AnyElement, Context, KeyDownEvent, ObjectFit, Window, div, img, linear_color_stop, linear_gradient, prelude::*, px, rgb};

use super::{Event, Home, LAVENDER, MOVE_TIME, OVERLAY, RED, SUBTEXT, TEXT, browse, clock};
use crate::{
    grab::Dir,
    icons::{self, Button, Part},
    input::Nav,
    motion::{self, Highlight, Presence, Tween, ease, mix},
    jellyfin::{self, Media},
    keyboard::{self, Action},
    library::{self, Item, Kind},
    sound::{self, Sound},
};

/// Tiles in a row of results.
const COLUMNS: usize = 5;
/// A row of results: a 190 tall tile and two lines of text under it.
const ROW_H: f32 = 256.;
const ROW_GAP: f32 = 16.;
/// The name of a group of results, over its first row.
const HEADING_H: f32 = 50.;
/// Where the results start, under the field, and how far down they may go.
/// With the keyboard up they stop above it, so none is hidden behind it.
const RESULTS_TOP: f32 = 200.;
const RESULTS_BOTTOM: f32 = 1016.;
const ABOVE_KEYBOARD: f32 = 1080. - keyboard::HEIGHT - 16.;
/// How long the text has to be still before Jellyfin is asked.
const DEBOUNCE: Duration = Duration::from_millis(300);
/// Longer than any title; keeps the field from overflowing.
const MAX_QUERY: usize = 48;

/// What a search page looks through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Every app, all shown until something is typed: the All apps page.
    Apps,
    /// The installed Steam games.
    Games,
    /// Everything in Jellyfin, from its short lists (Continue watching...).
    Jellyfin,
    /// One Jellyfin library, by its id.
    Library { id: String, name: String },
}

impl Scope {
    /// The page's title.
    fn title(&self) -> String {
        match self {
            Scope::Apps => "All apps".into(),
            Scope::Games => "Search Games".into(),
            Scope::Jellyfin => "Search Jellyfin".into(),
            Scope::Library { name, .. } => format!("Search {name}"),
        }
    }

    /// What the empty field says.
    fn placeholder(&self) -> String {
        match self {
            Scope::Apps => "Type to narrow them down".into(),
            Scope::Games => "A game's name".into(),
            Scope::Jellyfin => "Shows, movies and episodes".into(),
            Scope::Library { name, .. } => format!("Anything in {name}"),
        }
    }

    /// Matched here, from what the home screen already has, rather than by
    /// asking Jellyfin.
    fn local(&self) -> bool {
        matches!(self, Scope::Apps | Scope::Games)
    }

    /// The key its last search is kept under.
    fn key(&self) -> String {
        match self {
            Scope::Apps => "apps".into(),
            Scope::Games => "games".into(),
            Scope::Jellyfin => "jellyfin".into(),
            Scope::Library { id, .. } => format!("library:{id}"),
        }
    }
}

pub struct Search {
    scope: Scope,
    /// For a scope matched here, everything that can be found.
    pool: Vec<Item>,
    query: String,
    results: Vec<Item>,
    looking: Looking,
    /// `None` while the text field has focus, else the focused result.
    focus: Option<usize>,
    /// The focus ring, fading from the field or tile to the next.
    ring: Highlight<Option<usize>>,
    /// The first row of results on screen, and how far the rows are
    /// scrolled (1080p units), gliding to that row's top.
    top_row: usize,
    scroll: Tween,
    /// When the results last changed, for their fade.
    changed: Instant,
    /// How many rows were drawn last frame, and since when the rows from
    /// `grew_from` on have been drawn: rows that come into view (the
    /// keyboard put away) fade in.
    drawn: Cell<usize>,
    grew: Cell<(usize, Instant)>,
    /// Bumped on every change to the text. Answers to older questions, and
    /// picture downloads for them, are dropped.
    asked: Arc<AtomicU64>,
    /// The page coming up over the home screen, and going.
    shown: Presence,
}

/// The last search of each scope, kept when the page is closed so it comes
/// back as it was when that search is opened again. The results are `None`
/// when no answer had come yet, and Jellyfin is asked again. Games and apps
/// are matched again instead, against what is installed now.
static LAST: Mutex<BTreeMap<String, LastSearch>> = Mutex::new(BTreeMap::new());

/// A scope's last search: what was typed and what it found.
type LastSearch = (String, Option<Vec<Item>>);

/// How many search pages have been opened, for their question numbers.
static PAGES: AtomicU64 = AtomicU64::new(0);

/// One row of the grid: the results in it, and the heading over it when it
/// starts a group.
struct Line {
    items: Range<usize>,
    heading: Option<&'static str>,
}

impl Line {
    fn height(&self) -> f32 {
        ROW_H + if self.heading.is_some() { HEADING_H } else { 0. }
    }
}

enum Looking {
    /// Nothing typed yet.
    Idle,
    /// Asked; no results until the answer comes.
    Waiting,
    Found,
    Failed(String),
}

impl Search {
    fn new(scope: Scope, pool: Vec<Item>) -> Self {
        Search {
            scope,
            pool,
            query: String::new(),
            results: Vec::new(),
            looking: Looking::Idle,
            focus: None,
            ring: Highlight::at(None, MOVE_TIME),
            top_row: 0,
            scroll: Tween::new(0., motion::SLIDE),
            changed: Instant::now(),
            drawn: Cell::new(0),
            grew: Cell::new((0, Instant::now())),
            // Numbered apart from every earlier page's questions, so a late
            // answer to one can never pass for an answer on another.
            asked: Arc::new(AtomicU64::new(PAGES.fetch_add(1, Ordering::Relaxed) << 32)),
            shown: Presence::entering_at(motion::ENTER, motion::LEAVE, Instant::now()),
        }
    }

    /// Moves focus, remembering where it was for the animations.
    fn move_to(&mut self, focus: Option<usize>) {
        if focus == self.focus {
            return;
        }
        sound::play(if focus.is_none() || self.focus.is_none() { Sound::Shelf } else { Sound::Move });
        self.focus = focus;
        // Keep the focused row on screen, with the row after it when there
        // is one. Focus is only in the results with the keyboard down.
        let lines = self.lines();
        let row = focus.map_or(0, |index| self.place(&lines, index).0);
        let end = (row + 1).min(lines.len().saturating_sub(1));
        let mut top = self.top_row.min(row);
        while top < row && height(&lines[top..=end]) > RESULTS_BOTTOM - RESULTS_TOP {
            top += 1;
        }
        self.top_row = top;
        self.scroll.set(if top == 0 { 0. } else { height(&lines[..top]) + ROW_GAP });
    }

    /// The rows of the grid: shows and movies first, then the episodes
    /// starting on a row of their own. Each group is named when both are there.
    fn lines(&self) -> Vec<Line> {
        fn kind(item: &Item) -> &str {
            item.media.as_ref().map_or("", |media| media.kind.as_str())
        }
        let split = self.results.iter().position(|item| kind(item) == "Episode").unwrap_or(self.results.len());
        let both = split > 0 && split < self.results.len();
        let first = &self.results[..split];
        let shows = first.iter().any(|item| kind(item) == "Series");
        let movies = first.iter().any(|item| kind(item) == "Movie");
        let name = match (shows, movies) {
            (true, false) => "Shows",
            (false, true) => "Movies",
            _ => "Shows and movies",
        };
        let mut lines = Vec::new();
        for (group, name) in [(0..split, name), (split..self.results.len(), "Episodes")] {
            for start in group.clone().step_by(COLUMNS) {
                lines.push(Line {
                    items: start..(start + COLUMNS).min(group.end),
                    heading: (both && start == group.start).then_some(name),
                });
            }
        }
        lines
    }

    /// The row and column a result is at.
    fn place(&self, lines: &[Line], index: usize) -> (usize, usize) {
        lines
            .iter()
            .position(|line| line.items.contains(&index))
            .map_or((0, 0), |row| (row, index - lines[row].items.start))
    }

    /// Where focus goes from result `index` on a move, or `None` for the field.
    fn step(&self, index: usize, nav: Nav) -> Option<Option<usize>> {
        let lines = self.lines();
        let (row, column) = self.place(&lines, index);
        let line = &lines[row].items;
        // Up and down keep the column, or take the last tile of a short row.
        let in_row = |row: usize| {
            let items: &Range<usize> = &lines[row].items;
            Some(Some((items.start + column).min(items.end - 1)))
        };
        match nav {
            Nav::Left if column > 0 => Some(Some(index - 1)),
            Nav::Right if index + 1 < line.end => Some(Some(index + 1)),
            Nav::Up if row == 0 => Some(None),
            Nav::Up => in_row(row - 1),
            Nav::Down if row + 1 < lines.len() => in_row(row + 1),
            _ => None,
        }
    }

    pub(super) fn apply_pictures(&mut self, pictures: &[browse::Picture]) {
        for item in &mut self.results {
            let Some(media) = item.media.as_mut() else { continue };
            for picture in pictures.iter().filter(|picture| picture.id == media.id) {
                if picture.tile.is_some() {
                    media.tile = picture.tile.clone();
                    item.tile = picture.tile.clone();
                }
            }
        }
    }

    /// Matches the text against the pool, for a scope matched here. Apps
    /// are all shown while nothing is typed.
    fn match_here(&mut self) {
        let query = self.query.trim();
        if query.is_empty() && self.scope == Scope::Apps {
            self.results = self.pool.clone();
            self.looking = Looking::Found;
        } else if !jellyfin::searchable(query) {
            self.results.clear();
            self.looking = Looking::Idle;
        } else {
            let mut found: Vec<(u8, &Item)> =
                self.pool.iter().filter_map(|item| Some((rank(&item.title, query)?, item))).collect();
            found.sort_by_key(|(rank, item)| (*rank, item.title.to_lowercase()));
            self.results = found.into_iter().map(|(_, item)| item.clone()).collect();
            self.looking = Looking::Found;
        }
    }
}

/// How well a name matches typed text, best first, or `None` when it does
/// not: 0 when the name starts with it, 1 when every typed word starts a
/// word of the name, 2 when every typed word is somewhere in it. Case and
/// punctuation do not count ("baldurs" finds "Baldur's Gate 3").
fn rank(name: &str, typed: &str) -> Option<u8> {
    let plain = |text: &str| -> String {
        let kept: String = text
            .chars()
            .filter_map(|c| if c.is_alphanumeric() { Some(c.to_lowercase().next().unwrap_or(c)) } else if c.is_whitespace() || c == '-' || c == ':' { Some(' ') } else { None })
            .collect();
        kept.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let (name, typed) = (plain(name), plain(typed));
    if typed.is_empty() {
        return None;
    }
    let words: Vec<&str> = name.split(' ').collect();
    let asked: Vec<&str> = typed.split(' ').collect();
    if name.starts_with(&typed) {
        Some(0)
    } else if asked.iter().all(|part| words.iter().any(|word| word.starts_with(part))) {
        Some(1)
    } else if asked.iter().all(|part| name.contains(part)) {
        Some(2)
    } else {
        None
    }
}

/// Adds typed text to the query, unless it would make it too long.
fn append(query: &mut String, text: &str) -> bool {
    let fits = query.chars().count() + text.chars().count() <= MAX_QUERY;
    if fits {
        query.push_str(text);
    }
    fits
}

/// The total height of some rows, with the gaps between them.
fn height(lines: &[Line]) -> f32 {
    lines.iter().map(Line::height).sum::<f32>() + ROW_GAP * lines.len().saturating_sub(1) as f32
}

impl Home {
    /// The search for shelf `shelf`: see `Scope`. `None` for Jellyfin's
    /// shelves before it is signed in.
    pub(super) fn scope_of(&self, shelf: usize) -> Option<Scope> {
        let shelf = self.shelves.get(shelf)?;
        match shelf.kind {
            Kind::Home => Some(Scope::Apps),
            Kind::Games | Kind::GameLibrary => Some(Scope::Games),
            Kind::Lists => self.jellyfin.is_some().then_some(Scope::Jellyfin),
            Kind::Library => match (&shelf.library, &self.jellyfin) {
                (Some(id), Some(_)) => Some(Scope::Library { id: id.clone(), name: shelf.name.clone() }),
                (None, Some(_)) => Some(Scope::Jellyfin),
                _ => None,
            },
        }
    }

    /// Opens the search named by `MOLCAJETE_PREVIEW_SEARCH`, for screenshots.
    /// A library's search waits for the libraries (see `on_libraries`).
    pub(super) fn preview_search(&mut self, name: &str, cx: &mut Context<Self>) {
        let scope = match name.to_lowercase().as_str() {
            "apps" => Scope::Apps,
            "games" => Scope::Games,
            "" | "1" | "jellyfin" => Scope::Jellyfin,
            _ => {
                self.preview_library = Some(name.to_string());
                return self.on_libraries(cx);
            }
        };
        let typing = scope != Scope::Apps;
        self.open_search(scope, typing, cx);
    }

    /// The Jellyfin libraries arrived: opens the library search a preview
    /// is waiting for.
    pub(super) fn on_libraries(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.preview_library.clone() else { return };
        let Some(index) = self.shelves.iter().position(|shelf| shelf.kind == Kind::Library && shelf.name.eq_ignore_ascii_case(&name)) else {
            return;
        };
        if let Some(scope) = self.scope_of(index) {
            self.preview_library = None;
            self.open_search(scope, true, cx);
        }
    }

    /// What a scope matched here can find: every app, or the installed games.
    fn pool(&self, scope: &Scope) -> Vec<Item> {
        match scope {
            Scope::Apps => library::all_apps(),
            Scope::Games => self
                .shelves
                .iter()
                .filter(|shelf| shelf.kind == Kind::GameLibrary)
                .flat_map(|shelf| &shelf.items)
                .filter(|item| item.game.is_some())
                .cloned()
                .collect(),
            Scope::Jellyfin | Scope::Library { .. } => Vec::new(),
        }
    }

    /// Opens the search page of `scope` with the last search of that scope
    /// in this session, if there was one. With `typing`, the keyboard comes
    /// up ready to type; without, focus starts on the first result (the
    /// All apps page, opened to pick an app).
    pub(super) fn open_search(&mut self, scope: Scope, typing: bool, cx: &mut Context<Self>) {
        let pool = self.pool(&scope);
        let mut search = Search::new(scope.clone(), pool);
        let last = LAST.lock().ok().and_then(|mut last| last.remove(&scope.key()));
        let mut ask = false;
        if let Some((query, results)) = last {
            search.query = query;
            match results {
                _ if scope.local() => {}
                Some(results) => {
                    search.results = results;
                    if jellyfin::searchable(&search.query) {
                        search.looking = Looking::Found;
                    }
                }
                None => ask = true,
            }
        }
        if scope.local() {
            search.match_here();
        }
        // Opened again while still fading away: it comes back from there,
        // scrolling back to the top if it was scrolled.
        if let Some(leaving) = self.search_leaving.take().filter(|leaving| leaving.scope == scope) {
            let now = Instant::now();
            search.shown = leaving.shown;
            search.shown.show_at(now);
            search.changed = leaving.changed;
            search.ring = leaving.ring;
            search.drawn = leaving.drawn;
            search.grew = leaving.grew;
            search.scroll = leaving.scroll;
            search.scroll.set_at(0., now);
        }
        if !typing && !search.results.is_empty() {
            search.focus = Some(0);
        }
        self.search = Some(search);
        if ask {
            self.ask();
        } else {
            self.fetch_missing_tiles();
        }
        if typing {
            self.open_keyboard(cx);
        }
    }

    fn close_search(&mut self, cx: &mut Context<Self>) {
        if let Some(mut search) = self.search.take() {
            // Downloads for its results stop.
            search.asked.fetch_add(1, Ordering::Relaxed);
            sound::play(Sound::Back);
            let results = matches!(search.looking, Looking::Found | Looking::Idle).then(|| search.results.clone());
            if let Ok(mut last) = LAST.lock() {
                last.insert(search.scope.key(), (search.query.clone(), results));
            }
            // It fades away over the home screen.
            search.shown.hide_at(Instant::now());
            self.search_leaving = Some(search);
        }
        self.close_keyboard(cx);
    }

    /// Typing belongs to the field: called when the keyboard comes up.
    pub(super) fn search_to_field(&mut self) {
        if let Some(search) = self.search.as_mut() {
            search.move_to(None);
        }
    }

    /// A controller move or arrow key while the search page is open.
    pub(super) fn search_nav(&mut self, nav: Nav, cx: &mut Context<Self>) {
        self.last_input = Instant::now();
        let keyboard = self.keyboard.is_some();
        let Some(search) = self.search.as_mut() else { return };
        let count = search.results.len();
        match (search.focus, nav) {
            // B puts the keyboard away first, then goes from the results back
            // to the field (the text and results stay), then leaves the page.
            (_, Nav::Back) if keyboard => self.close_keyboard(cx),
            (Some(_), Nav::Back) => {
                sound::play(Sound::Back);
                search.move_to(None);
            }
            (None, Nav::Back) => self.close_search(cx),
            // A on the field brings the keyboard back. Enter (Start on the
            // keyboard) or down puts it away and goes to the results.
            (None, Nav::Select) if !keyboard => self.open_keyboard(cx),
            (None, Nav::Select | Nav::Down) => {
                if count > 0 {
                    search.move_to(Some(0));
                    self.close_keyboard(cx);
                } else if nav == Nav::Select {
                    self.close_keyboard(cx);
                }
            }
            (Some(index), Nav::Left | Nav::Right | Nav::Up | Nav::Down) => {
                if let Some(to) = search.step(index, nav) {
                    search.move_to(to);
                }
            }
            // X on a result still opening gives up on it, so A can retry.
            (Some(index), Nav::Secondary) => {
                if let Some(item) = search.results.get(index).cloned()
                    && self.give_up_opening(&item)
                {
                    sound::play(Sound::Back);
                }
            }
            (Some(index), Nav::Select) => {
                let Some(item) = search.results.get(index).cloned() else { return };
                sound::play(Sound::Select);
                match item.media.clone() {
                    Some(media) => self.open_details(media, cx),
                    // A game or an app starts, and the page goes: coming
                    // back finds the home screen, with the search kept.
                    // Already on its way (a second press): nothing to do.
                    None if self.opening_now(&item) => {}
                    // The page goes, so a notice says it is on its way.
                    None => {
                        self.close_search(cx);
                        self.open_item(&item);
                        if self.opening_now(&item) {
                            self.show_notice(format!("Opening {}", item.title), "One moment", LAVENDER);
                        }
                    }
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// What the on-screen keyboard did, on the search page: it edits the
    /// field directly, so any character on it can be typed (accents too),
    /// and Clear empties the field.
    pub(super) fn search_keyboard(&mut self, action: Action, cx: &mut Context<Self>) {
        match action {
            Action::Type(text) => self.edit_query(|query| append(query, text)),
            Action::Backspace => self.edit_query(|query| query.pop().is_some()),
            Action::Clear => self.edit_query(|query| {
                let had = !query.is_empty();
                query.clear();
                had
            }),
            // OK and Start go to the results, as Enter does.
            Action::Accept | Action::Enter => self.search_nav(Nav::Select, cx),
            Action::Cursor(Dir::Down) => self.search_nav(Nav::Down, cx),
            Action::Close => self.close_keyboard(cx),
            // No other fields here, and the text cursor is always at the end.
            _ => {}
        }
        cx.notify();
    }

    /// Typed text: letters, space and Backspace from a real keyboard.
    /// Arrows, Enter and Escape arrive as the usual actions and go through
    /// `search_nav`.
    pub(super) fn search_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        // A details page opened from the results is on top and takes the
        // keys, also while it fades away.
        if self.detail.is_some() || self.search.is_none() {
            return;
        }
        let stroke = &event.keystroke;
        if stroke.modifiers.control || stroke.modifiers.alt || stroke.modifiers.platform {
            return;
        }
        match (stroke.key.as_str(), &stroke.key_char) {
            ("backspace", _) => self.edit_query(|query| query.pop().is_some()),
            (_, Some(text)) if !text.is_empty() && !text.chars().any(char::is_control) => {
                self.edit_query(|query| append(query, text))
            }
            _ => return,
        }
        cx.notify();
    }

    /// Changes the text; when `change` says it changed, focus goes to the
    /// field and Jellyfin is asked again.
    fn edit_query(&mut self, change: impl FnOnce(&mut String) -> bool) {
        let Some(search) = self.search.as_mut() else { return };
        if !change(&mut search.query) {
            return;
        }
        self.last_input = Instant::now();
        // Typing always belongs to the field.
        search.move_to(None);
        self.ask();
    }

    /// Asks Jellyfin about the text once it has been still for `DEBOUNCE`,
    /// or matches games and apps at once.
    fn ask(&mut self) {
        let Some(search) = self.search.as_mut() else { return };
        let asked = search.asked.fetch_add(1, Ordering::Relaxed) + 1;
        if search.scope.local() {
            search.match_here();
            search.focus = None;
            search.changed = Instant::now();
            search.top_row = 0;
            search.scroll.jump(0.);
            return;
        }
        let query = search.query.trim().to_string();
        // Punctuation alone would match everything.
        if !jellyfin::searchable(&query) {
            search.results.clear();
            search.looking = Looking::Idle;
            search.focus = None;
            search.top_row = 0;
            search.scroll.jump(0.);
            return;
        }
        search.looking = Looking::Waiting;
        // Old results would stay selectable and open something from the
        // previous text.
        if !search.results.is_empty() {
            search.changed = Instant::now();
        }
        search.results.clear();
        search.focus = None;
        search.top_row = 0;
        search.scroll.jump(0.);
        let Some(session) = self.jellyfin.clone() else {
            search.looking = Looking::Failed("Not signed in to Jellyfin".into());
            return;
        };
        let events = self.events.clone();
        let latest = search.asked.clone();
        let library = match &search.scope {
            Scope::Library { id, .. } => Some(id.clone()),
            _ => None,
        };
        std::thread::spawn(move || {
            std::thread::sleep(DEBOUNCE);
            let current = || latest.load(Ordering::Relaxed) == asked;
            if !current() {
                return;
            }
            let result = jellyfin::search(&session, &query, library.as_deref());
            if !current() {
                return;
            }
            let missing: Vec<Media> = match &result {
                Ok(found) => found.iter().filter(|media| media.tile.is_none()).cloned().collect(),
                Err(_) => Vec::new(),
            };
            if events.unbounded_send(Event::Found(asked, result)).is_ok() {
                browse::fetch_tiles(&session, missing, &events, current);
            }
        });
    }

    /// Fetches the pictures that results kept from an earlier visit are missing.
    fn fetch_missing_tiles(&self) {
        let (Some(search), Some(session)) = (self.search.as_ref(), self.jellyfin.clone()) else { return };
        let missing: Vec<Media> = search
            .results
            .iter()
            .filter_map(|item| item.media.clone())
            .filter(|media| media.tile.is_none() && media.art.tile.is_some())
            .collect();
        if missing.is_empty() {
            return;
        }
        let (events, latest) = (self.events.clone(), search.asked.clone());
        let asked = latest.load(Ordering::Relaxed);
        std::thread::spawn(move || {
            browse::fetch_tiles(&session, missing, &events, || latest.load(Ordering::Relaxed) == asked);
        });
    }

    /// Results for question number `asked`; dropped when the text has changed since.
    pub(super) fn on_found(&mut self, asked: u64, result: Result<Vec<Media>, String>) {
        let Some(search) = self.search.as_mut() else { return };
        if search.asked.load(Ordering::Relaxed) != asked {
            return;
        }
        match result {
            Ok(found) => {
                search.results = found.into_iter().map(library::media_item).collect();
                search.looking = Looking::Found;
            }
            Err(error) => {
                search.results.clear();
                search.looking = Looking::Failed(error);
            }
        }
        search.focus = None;
        search.changed = Instant::now();
        search.top_row = 0;
        search.scroll.jump(0.);
    }

    /// The search page, open or fading away, and how far it is shown (it is
    /// drawn over the home screen until it is fully up).
    pub(super) fn search_view(&mut self, window: &mut Window, k: f32, dx: f32, dy: f32) -> Option<(AnyElement, f32)> {
        let now = Instant::now();
        if let Some(search) = self.search.as_mut() {
            search.ring.focus_at(Some(search.focus), now);
        }
        if self.search_leaving.as_ref().is_some_and(|search| search.shown.gone_at(now)) {
            self.search_leaving = None;
        }
        let search = self.search.as_ref().or(self.search_leaving.as_ref())?;
        let u = |x: f32| px(x * k);
        let arrived = search.shown.value_at(now);
        let fresh = ease(search.changed, motion::ENTER);
        if search.shown.moving_at(now) || search.ring.moving_at(now) || search.scroll.moving_at(now) || fresh < 1. {
            window.request_animation_frame();
        }
        let ring = |focus: f32| -> gpui::Hsla {
            let lavender: gpui::Hsla = rgb(LAVENDER).into();
            lavender.opacity(focus)
        };
        // How focused something is, 0 to 1: the new focus fades in while
        // the old one fades out.
        let focus_of = |at: Option<usize>| -> f32 { search.ring.value_at(at, now) };

        // The field: a thin ring around true black, never a filled box.
        let field_focus = focus_of(None);
        let caret_on = search.focus.is_none() && (self.started.elapsed().as_millis() / 530).is_multiple_of(2);
        let status = match &search.looking {
            Looking::Idle => String::new(),
            Looking::Waiting => "Looking…".into(),
            // The page itself says "No matches".
            Looking::Found if search.results.is_empty() => String::new(),
            Looking::Found if search.scope == Scope::Apps && search.results.len() == 1 => "1 app".into(),
            Looking::Found if search.scope == Scope::Apps => format!("{} apps", search.results.len()),
            Looking::Found if search.results.len() == 1 => "1 found".into(),
            Looking::Found => format!("{} found", search.results.len()),
            Looking::Failed(_) => "Search failed".into(),
        };
        let field = div()
            .flex_1()
            .min_w_0()
            .h(u(104.))
            .flex()
            .items_center()
            .gap(u(22.))
            .px(u(30.))
            .rounded(u(26.))
            .border_4()
            .border_color(if field_focus > 0.01 { ring(field_focus) } else { rgb(0x313244).into() })
            .children(crate::library::magnifier().map(|icon| {
                img(icon).size(u(46.)).flex_none().object_fit(ObjectFit::Contain)
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .text_size(u(52.))
                    .children((!search.query.is_empty()).then(|| {
                        div().text_color(rgb(TEXT)).whitespace_nowrap().child(search.query.clone())
                    }))
                    // The caret blinks with the twice-a-second repaint. Its
                    // place is kept while it is off, so nothing shifts.
                    .child(div().flex_none().mx(u(3.)).w(u(3.)).h(u(56.)).when(caret_on, |caret| caret.bg(rgb(LAVENDER))))
                    .children(search.query.is_empty().then(|| {
                        div().text_color(rgb(OVERLAY)).truncate().child(search.scope.placeholder())
                    })),
            )
            .child(div().flex_none().text_size(u(28.)).text_color(rgb(SUBTEXT)).child(status));

        // What it searches, before the field.
        let header = div()
            .flex()
            .items_center()
            .gap(u(40.))
            .child(div().flex_none().text_size(u(56.)).text_color(rgb(TEXT)).child(search.scope.title()))
            .child(field)
            .child(div().flex_none().text_size(u(40.)).text_color(rgb(SUBTEXT)).child(clock()));

        // Each tile is 16:9 inside its 6 padding and 4 ring, like on the home screen.
        let gap = 28.;
        let w = (1728. - gap * (COLUMNS as f32 - 1.)) / COLUMNS as f32;
        let h = (w - 20.) * 9. / 16. + 20.;
        let tile = |index: usize, item: &Item| {
            let focus = focus_of(Some(index));
            let face = match (&item.tile, &item.brand) {
                (Some(tile), _) => div()
                    .size_full()
                    .overflow_hidden()
                    .rounded(u(14.))
                    .child(img(tile.clone()).size_full().rounded(u(14.)).object_fit(ObjectFit::Fill)),
                // An app: its icon on its banner colours, as on the Home row.
                (None, Some(brand)) => div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(u(14.))
                    .bg(linear_gradient(120., linear_color_stop(rgb(brand.from), 0.), linear_color_stop(rgb(brand.to), 1.)))
                    .children(brand.icon.clone().map(|icon| img(icon).size(u(92.)).object_fit(ObjectFit::Contain)))
                    .when(brand.icon.is_none(), |face| face.text_size(u(30.)).text_color(rgb(SUBTEXT)).child(item.title.clone())),
                // No picture yet: the name on black, inside a dim outline.
                (None, None) => div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(u(16.))
                    .rounded(u(14.))
                    .border_2()
                    .border_color(rgb(OVERLAY))
                    .overflow_hidden()
                    .text_size(u(30.))
                    .text_color(rgb(SUBTEXT))
                    .child(item.title.clone()),
            };
            div()
                .flex_none()
                .w(u(w))
                .flex()
                .flex_col()
                .gap(u(6.))
                .opacity(0.55 + 0.45 * focus)
                .child(
                    div()
                        .w(u(w))
                        .h(u(h))
                        .p(u(6.))
                        .rounded(u(20.))
                        .border_4()
                        .border_color(ring(focus))
                        .child(face),
                )
                .child(
                    div()
                        .px(u(8.))
                        .flex()
                        .flex_col()
                        .line_height(gpui::relative(1.25))
                        .child(
                            div()
                                .text_size(u(26.))
                                .text_color(mix(SUBTEXT, TEXT, focus))
                                .truncate()
                                .child(item.title.clone()),
                        )
                        .child(div().text_size(u(20.)).text_color(rgb(OVERLAY)).truncate().child(item.line.clone())),
                )
        };

        let body = if search.results.is_empty() {
            search.drawn.set(0);
            let what = match &search.scope {
                Scope::Apps => "An app.".to_string(),
                Scope::Games => "A game on this machine.".to_string(),
                Scope::Jellyfin => "A show, a movie or an episode.".to_string(),
                Scope::Library { name, .. } => format!("A show, a movie or an episode in {name}."),
            };
            let (title, hint): (&str, Vec<Part>) = match &search.looking {
                Looking::Idle => (
                    "Type a name",
                    vec![
                        what.into(),
                        Button::Start.into(),
                        "or Enter goes to the results,".into(),
                        Button::B.into(),
                        "goes back.".into(),
                    ],
                ),
                Looking::Waiting => ("Looking…", Vec::new()),
                Looking::Found if search.scope == Scope::Apps && search.query.trim().is_empty() => {
                    ("No apps", vec!["Nothing that opens in a window is installed.".into()])
                }
                Looking::Found => (
                    "No matches",
                    vec![format!("Nothing is called “{}”. Try fewer letters or another spelling.", search.query.trim()).into()],
                ),
                Looking::Failed(error) => ("Search did not work", vec![error.clone().into()]),
            };
            div()
                .flex()
                .flex_col()
                .gap(u(12.))
                .pt(u(24.))
                .pl(u(10.))
                .opacity(fresh)
                .child(div().text_size(u(56.)).text_color(rgb(TEXT)).child(title))
                .child(icons::line(hint, u(30.), rgb(if matches!(search.looking, Looking::Failed(_)) { RED } else { SUBTEXT })).max_w(u(1400.)))
                .into_any_element()
        } else {

            // Only the rows that fit in full: above the keyboard while it is up.
            let room = if self.keyboard.is_some() { ABOVE_KEYBOARD } else { RESULTS_BOTTOM } - RESULTS_TOP;
            let lines = search.lines();
            let start = search.top_row.min(lines.len().saturating_sub(1));
            let shown = (start + 1..=lines.len()).take_while(|&end| height(&lines[start..end]) <= room).last().unwrap_or(start + 1);
            // The rows above scroll away out of sight; the ones below are
            // drawn once they fit, and stay while they scroll out below.
            let scroll = search.scroll.value_at(now);
            let mut top = 0.;
            let still_in_view = lines
                .iter()
                .take_while(|line| {
                    let inside = top < scroll + room;
                    top += line.height() + ROW_GAP;
                    inside
                })
                .count();
            // Partly shown rows only while scrolling, fading out as it lands:
            // at rest only whole ones.
            let count = if search.scroll.moving_at(now) { shown.max(still_in_view) } else { shown };
            let partial = search.scroll.left_at(now);
            if count > search.drawn.get() {
                search.grew.set((search.drawn.get(), now));
            }
            search.drawn.set(count);
            let (grew_from, grew_at) = search.grew.get();
            let grown = ease(grew_at, MOVE_TIME);
            if grown < 1. {
                window.request_animation_frame();
            }
            let rows = lines[..count].iter().enumerate().map(|(index, line)| {
                div()
                    .flex_none()
                    .opacity(if index >= shown { partial } else if index >= grew_from { grown } else { 1. })
                    .h(u(line.height()))
                    .flex()
                    .flex_col()
                    .children(line.heading.map(|heading| {
                        div().h(u(HEADING_H)).pl(u(8.)).text_size(u(32.)).text_color(rgb(SUBTEXT)).child(heading)
                    }))
                    .child(div().flex().gap(u(gap)).children(line.items.clone().map(|index| tile(index, &search.results[index]))))
            });
            div()
                .relative()
                .top(u(-scroll))
                .opacity(fresh)
                .flex()
                .flex_col()
                .gap(u(ROW_GAP))
                .children(rows)
                .into_any_element()
        };

        Some((
            div()
                .absolute()
                .left(u(96. + dx))
                .top(u(64. + dy + (1. - arrived) * 30.))
                .w(u(1728.))
                .h(u(952.))
                .opacity(arrived)
                .flex()
                .flex_col()
                .gap(u(32.))
                .child(header)
                .child(div().flex_1().min_h_0().overflow_hidden().child(body))
                .into_any_element(),
            arrived,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::rank;

    #[test]
    fn names_match_typed_text_best_first() {
        assert_eq!(rank("Hollow Knight", "hollow"), Some(0));
        assert_eq!(rank("Hollow Knight", "HOLLOW KN"), Some(0));
        assert_eq!(rank("Hollow Knight", "knight"), Some(1));
        assert_eq!(rank("Baldur's Gate 3", "baldurs"), Some(0));
        assert_eq!(rank("Overcooked! All You Can Eat", "overcooked all"), Some(0));
        assert_eq!(rank("Mini Motorways", "motor mini"), Some(1));
        assert_eq!(rank("Terraria", "rar"), Some(2));
        assert_eq!(rank("Terraria", "celeste"), None);
        assert_eq!(rank("Celeste", "  "), None);
        assert_eq!(rank("Half-Life: Alyx", "life alyx"), Some(1));
    }
}
