//! The search page: a text field at the top and the matches underneath as a
//! grid of 16:9 tiles. Each part of the home screen has a search of its own
//! (`Scope`): the Games shelves search the installed games, a Jellyfin
//! library's shelf searches that library, Jellyfin's short lists search all
//! of Jellyfin, and the Home row's is the All apps page, every app with the
//! text narrowing it down. Jellyfin's matches come shows and movies first,
//! then episodes on rows of their own.
//!
//! Before anything is typed, a show-and-movie search shows everything it
//! can find, as one big grid to browse (the libraries' own shelves, by
//! name). Once something is typed it also asks Jellyseerr, and the shows
//! and movies that are not in the library come after, under "Not in your
//! library": A on one opens its page to stream it or ask for it.
//!
//! The Add page (`Scope::Add`, its tile after All apps) is Jellyseerr's
//! alone: a row of filters under the field (everything, shows, movies or
//! anime; popular, top rated, newest or coming soon) and the grid of what
//! they find, or of what the typed text finds within them. More pages come
//! as focus nears the end. A on one opens its page to stream it, download
//! it or ask for it; one already in the library opens its details page.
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

use super::{Event, Home, LAVENDER, MOVE_TIME, OVERLAY, RED, SUBTEXT, TEXT, browse};
use crate::{
    grab::Dir,
    icons::{self, Button, Part},
    input::Nav,
    motion::{self, Highlight, Presence, Tween, ease, mix},
    jellyfin::{self, Media},
    keyboard::{self, Action},
    library::{self, Item, Kind},
    sound::{self, Sound},
    spot::Spot,
};

mod view;

/// Tiles in a row of results; the Add page's are smaller, so three rows
/// fit under its filters.
const COLUMNS: usize = 5;
const ADD_COLUMNS: usize = 6;
/// As many of them would be under a small video in the corner (labwc's
/// region "corner", from 65% of the way across).
const UNDER_VIDEO: usize = 2;
/// How wide the title and the field are beside it.
const BESIDE_VIDEO: f32 = 1124.;
/// A row of the Add page's smaller tiles.
const ADD_ROW_H: f32 = 224.;
/// A row of results: a 190 tall tile and two lines of text under it.
const ROW_H: f32 = 256.;
const ROW_GAP: f32 = 16.;
/// How many rows LB and RB go: as many as fit.
const JUMP: usize = 3;
/// The name of a group of results, over its first row.
const HEADING_H: f32 = 50.;
/// Where the results start, under the field, and how far down they may go.
/// With the keyboard up they stop above it, so none is hidden behind it.
const RESULTS_TOP: f32 = 200.;
const RESULTS_BOTTOM: f32 = 1016.;
const ABOVE_KEYBOARD: f32 = 1080. - keyboard::HEIGHT - 16.;
/// How long the text has to be still before Jellyfin is asked.
const DEBOUNCE: Duration = Duration::from_millis(300);
/// How long after a question that failed it is asked again.
const AGAIN: Duration = Duration::from_secs(5);
/// Longer than any title; keeps the field from overflowing.
const MAX_QUERY: usize = 48;
/// Shows and movies offered from Jellyseerr, at most: three rows.
const MORE_SHOWN: usize = COLUMNS * 3;
/// The heading over them.
const NOT_HERE: &str = "Not in your library";
/// The Add page's row of filters, under the field: its height with the
/// gap under it.
const CHIPS_H: f32 = 92.;
/// Rows left below focus when the Add page asks for its next page.
const MORE_WITHIN: usize = 2;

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
    /// The Add page: Jellyseerr's lists and search, with filters.
    Add,
}

impl Scope {
    /// The page's title.
    fn title(&self) -> String {
        match self {
            Scope::Apps => "All apps".into(),
            Scope::Games => "Search Games".into(),
            Scope::Jellyfin => "Search Jellyfin".into(),
            Scope::Library { name, .. } => format!("Search {name}"),
            Scope::Add => "Add".into(),
        }
    }

    /// What the empty field says.
    fn placeholder(&self) -> String {
        match self {
            Scope::Apps => "Type to narrow them down".into(),
            Scope::Games => "A game's name".into(),
            Scope::Jellyfin => "Shows, movies and episodes".into(),
            Scope::Library { name, .. } => format!("Anything in {name}"),
            Scope::Add => "Search shows and movies to add".into(),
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
            Scope::Add => "add".into(),
        }
    }
}

/// The Add page's filters, as indexes into `discover::ONLY` and `ORDER`;
/// kept for the next time it opens.
static FILTERS: Mutex<(usize, usize)> = Mutex::new((0, 0));

/// The filter chips in order: the kinds, then the orders.
fn chip_words() -> Vec<&'static str> {
    use crate::requests::discover::{ONLY, ORDER};
    ONLY.iter().map(|only| only.word()).chain(ORDER.iter().map(|order| order.word())).collect()
}

/// How many chips the first group (the kinds) has.
const KINDS: usize = crate::requests::discover::ONLY.len();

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
    /// The Add page: its filters (`FILTERS`), the chip focus is on (then
    /// `focus` is `None` and the field is not focused), its ring, the last
    /// page read and how many there are, whether the next is being read,
    /// and whether focus has gone to the first result yet.
    filters: (usize, usize),
    chip: Option<usize>,
    chip_ring: Highlight<Option<usize>>,
    page: u32,
    pages: u32,
    reading_more: bool,
    placed: bool,
    /// A small video is in the corner: the rows are shorter, clear of it.
    narrow: bool,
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
    /// The height of its tiles and their words.
    tiles: f32,
}

impl Line {
    fn height(&self) -> f32 {
        self.tiles + if self.heading.is_some() { HEADING_H } else { 0. }
    }
}

#[derive(Clone)]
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
            filters: FILTERS.lock().map(|filters| *filters).unwrap_or((0, 0)),
            chip: None,
            chip_ring: Highlight::at(None, MOVE_TIME),
            page: 0,
            pages: 0,
            reading_more: false,
            placed: false,
            narrow: false,
        }
    }

    /// Tiles in a row across the whole page, which is what they are sized by.
    fn across(&self) -> usize {
        if self.scope == Scope::Add { ADD_COLUMNS } else { COLUMNS }
    }

    /// Tiles in a row.
    fn columns(&self) -> usize {
        self.across() - if self.narrow { UNDER_VIDEO } else { 0 }
    }

    /// Keeps clear of a small video in the corner, which is over everything
    /// here, or takes its place again.
    pub(super) fn beside_video(&mut self, narrow: bool) {
        if self.narrow != narrow {
            self.narrow = narrow;
            self.keep_in_view();
        }
    }

    /// Where the rows start: under the field, and under the Add page's filters.
    fn results_top(&self) -> f32 {
        RESULTS_TOP + if self.scope == Scope::Add { CHIPS_H } else { 0. }
    }

    /// Focus to a filter chip (`None` back to nowhere: the field or a
    /// result takes it).
    fn focus_chip(&mut self, chip: usize) {
        if self.chip != Some(chip) {
            sound::play(if self.chip.is_none() { Sound::Shelf } else { Sound::Move });
        }
        self.chip = Some(chip);
        self.focus = None;
        self.chip_ring.focus_at(Some(chip), Instant::now());
    }

    /// The chip that stands for the filter in use of the group `chip` is in
    /// (the kind's, or the order's): where focus lands on the row.
    fn chosen_chip(&self) -> usize {
        self.filters.0
    }

    /// Whether the Add page should read its next page: focus within a few
    /// rows of the end and more to read.
    fn wants_more(&self) -> bool {
        let Some(focus) = self.focus else { return false };
        if self.scope != Scope::Add || self.reading_more || self.page >= self.pages {
            return false;
        }
        let lines = self.lines();
        let (row, _) = self.place(&lines, focus);
        row + MORE_WITHIN + 1 >= lines.len()
    }

    /// What it has found, to change what a result says.
    pub(super) fn results_mut(&mut self) -> impl Iterator<Item = &mut Item> {
        self.results.iter_mut()
    }

    /// Leaves out the results `gone` picks (put in the trash meanwhile);
    /// focus stays where it was, or on the last that is left.
    pub(super) fn drop_results(&mut self, gone: impl Fn(&Item) -> bool) {
        let before = self.results.len();
        self.results.retain(|item| !gone(item));
        if self.results.len() != before {
            self.changed = Instant::now();
            self.focus = self.focus.map(|at| at.min(self.results.len().saturating_sub(1))).filter(|_| !self.results.is_empty());
        }
    }

    /// Moves focus, remembering where it was for the animations.
    fn move_to(&mut self, focus: Option<usize>) {
        if focus == self.focus && self.chip.is_none() {
            return;
        }
        sound::play(if focus.is_none() || self.focus.is_none() { Sound::Shelf } else { Sound::Move });
        self.focus = focus;
        self.chip = None;
        self.chip_ring.focus_at(None::<usize>, Instant::now());
        self.keep_in_view();
    }

    /// Keeps the focused row on screen, with the row after it when there is
    /// one. Focus is only in the results with the keyboard down.
    fn keep_in_view(&mut self) {
        let lines = self.lines();
        let row = self.focus.map_or(0, |index| self.place(&lines, index).0);
        let end = (row + 1).min(lines.len().saturating_sub(1));
        let mut top = self.top_row.min(row);
        let room = RESULTS_BOTTOM - self.results_top();
        while top < row && height(&lines[top..=end]) > room {
            top += 1;
        }
        // Rows that have grown longer can all fit further up.
        while top > 0 && height(&lines[top - 1..]) <= room {
            top -= 1;
        }
        self.top_row = top;
        let to = if top == 0 { 0. } else { height(&lines[..top]) + ROW_GAP };
        // A long way (back to the field from deep in a whole library) is
        // jumped: gliding would draw every row on the way.
        if (to - self.scroll.value_at(Instant::now())).abs() > 3. * (ROW_H + ROW_GAP) {
            self.scroll.jump(to);
        } else {
            self.scroll.set(to);
        }
    }

    /// The rows of the grid: shows and movies first, then the episodes
    /// starting on a row of their own. Each group is named when both are there.
    fn lines(&self) -> Vec<Line> {
        fn kind(item: &Item) -> &str {
            item.media.as_ref().map_or("", |media| media.kind.as_str())
        }
        let columns = self.columns();
        // The Add page's results are one group, unnamed.
        if self.scope == Scope::Add {
            let all = 0..self.results.len();
            return all.step_by(columns).map(|start| Line { items: start..(start + columns).min(self.results.len()), heading: None, tiles: ADD_ROW_H }).collect();
        }
        let more = self.more_at();
        let here = &self.results[..more];
        let split = here.iter().position(|item| kind(item) == "Episode").unwrap_or(more);
        let both = split > 0 && split < more;
        let first = &self.results[..split];
        let shows = first.iter().any(|item| kind(item) == "Series");
        let movies = first.iter().any(|item| kind(item) == "Movie");
        let name = match (shows, movies) {
            (true, false) => "Shows",
            (false, true) => "Movies",
            _ => "Shows and movies",
        };
        let mut lines = Vec::new();
        for (group, name, named) in [(0..split, name, both), (split..more, "Episodes", true), (more..self.results.len(), NOT_HERE, true)] {
            for start in group.clone().step_by(columns) {
                lines.push(Line {
                    tiles: ROW_H,
                    items: start..(start + columns).min(group.end),
                    heading: (named && start == group.start).then_some(name),
                });
            }
        }
        lines
    }

    /// Where the shows and movies not in the library start (after
    /// everything that is).
    fn more_at(&self) -> usize {
        self.results.iter().position(|item| item.request.is_some()).unwrap_or(self.results.len())
    }

    /// Nothing typed in a show-and-movie search: everything it can find.
    fn show_everything(&mut self) {
        self.results = self.pool.clone();
        self.looking = if self.results.is_empty() { Looking::Idle } else { Looking::Found };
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
        // No rows (results cleared under the focus): nowhere to go.
        let line = &lines.get(row)?.items;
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
            // LB and RB: a screenful of rows.
            Nav::Jump { on: false } if row > 0 => in_row(row.saturating_sub(JUMP)),
            Nav::Jump { on: true } if row + 1 < lines.len() => in_row((row + JUMP).min(lines.len() - 1)),
            _ => None,
        }
    }

    pub(super) fn apply_pictures(&mut self, pictures: &[browse::Picture]) {
        for item in &mut self.results {
            let Some(media) = item.media.as_mut() else { continue };
            for picture in pictures.iter().filter(|picture| picture.id == media.id && media.art.tile == picture.from) {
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
            // Nothing is called punctuation alone; only an empty field asks
            // for a name.
            self.results.clear();
            self.looking = if query.is_empty() { Looking::Idle } else { Looking::Found };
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
/// word of the name, 2 when every typed word is somewhere in it. Case,
/// punctuation and the common Latin accents do not count ("baldurs" finds
/// "Baldur's Gate 3", "pokemon" finds "Pokémon").
fn rank(name: &str, typed: &str) -> Option<u8> {
    let plain = |text: &str| -> String {
        let kept: String = text
            .chars()
            .flat_map(|c| c.to_lowercase())
            .flat_map(unaccented)
            .filter_map(|c| if c.is_alphanumeric() { Some(c) } else if c.is_whitespace() || c == '-' || c == ':' { Some(' ') } else { None })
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

/// A lower-case letter without its accent, as someone typing a name without
/// accents would write it: é is e, ō is o, ß is ss, æ is ae. Others as they
/// are.
fn unaccented(c: char) -> impl Iterator<Item = char> {
    let plain: &str = match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'ç' | 'ć' | 'č' => "c",
        'ď' | 'đ' | 'ð' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => "e",
        'ğ' => "g",
        'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' | 'ı' => "i",
        'ł' => "l",
        'ñ' | 'ń' | 'ň' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => "o",
        'ř' => "r",
        'ś' | 'š' | 'ş' | 'ș' => "s",
        'ť' | 'ţ' | 'ț' => "t",
        'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' | 'ų' => "u",
        'ý' | 'ÿ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        'ß' => "ss",
        'æ' => "ae",
        'œ' => "oe",
        'þ' => "th",
        _ => "",
    };
    let one = plain.is_empty().then_some(c);
    one.into_iter().chain(plain.chars())
}

/// A title as it sorts: without case or a leading "The" or "A".
fn sort_name(title: &str) -> String {
    let lower = title.trim().to_lowercase();
    ["the ", "a ", "an "].iter().find_map(|article| lower.strip_prefix(article)).map_or(lower.clone(), str::to_string)
}

/// A TMDB backdrop already in the picture cache, without downloading it.
pub(super) fn cached_backdrop(path: &str) -> Option<std::path::PathBuf> {
    use crate::requests::api::{Size, cache_dir};
    let name: String = path.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '.').collect();
    let file = cache_dir()?.join(format!("{}-{name}", Size::Backdrop.name()));
    file.exists().then_some(file)
}

/// Asks Jellyseerr about the text once it has been still for `DEBOUNCE`:
/// the shows and movies that are not in the library, then their pictures.
/// Nothing when Jellyseerr is not set up.
fn ask_jellyseerr(query: &str, asked: u64, latest: Arc<AtomicU64>, here: std::collections::HashSet<String>, events: futures::channel::mpsc::UnboundedSender<Event>) {
    use crate::requests::{api, servers};
    let query = query.to_string();
    std::thread::spawn(move || {
        std::thread::sleep(DEBOUNCE);
        let current = || latest.load(Ordering::Relaxed) == asked;
        if !current() {
            return;
        }
        let server = servers::load().resolve(servers::Service::Jellyseerr);
        if server.key.is_empty() {
            return;
        }
        let Ok(found) = api::search(&server, &query) else { return };
        let found = not_here(found, &here);
        if found.is_empty() || !current() || events.unbounded_send(Event::FoundMore(asked, found.clone())).is_err() {
            return;
        }
        // Their pictures, a few at a time, sent together.
        let wanted: Vec<(u64, String)> = found
            .iter()
            .filter_map(|found| Some((found.tmdb_id, found.backdrop.clone()?)))
            .filter(|(_, path)| cached_backdrop(path).is_none())
            .collect();
        let pictures = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for chunk in wanted.chunks(wanted.len().div_ceil(4).max(1)) {
                let pictures = &pictures;
                let current = &current;
                scope.spawn(move || {
                    for (id, path) in chunk {
                        if !current() {
                            return;
                        }
                        if let Some(file) = api::picture(api::Size::Backdrop, path) {
                            pictures.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push((*id, file));
                        }
                    }
                });
            }
        });
        let pictures = pictures.into_inner().unwrap_or_else(|poisoned| poisoned.into_inner());
        if !pictures.is_empty() && current() {
            let _ = events.unbounded_send(Event::MorePictures(asked, pictures));
        }
    });
}

/// Asks Jellyseerr for page `page` of the Add page: its lists for the
/// filters, or what the text finds within them (after `DEBOUNCE` when it
/// was just typed), then the pictures. Nothing when Jellyseerr is not set up.
fn ask_add(query: String, filters: (usize, usize), page: u32, typed: bool, asked: u64, latest: Arc<AtomicU64>, events: futures::channel::mpsc::UnboundedSender<Event>) {
    use crate::requests::{api, discover, servers};
    std::thread::spawn(move || {
        if typed {
            std::thread::sleep(DEBOUNCE);
        }
        let current = || latest.load(Ordering::Relaxed) == asked;
        if !current() {
            return;
        }
        let server = servers::load().resolve(servers::Service::Jellyseerr);
        if server.key.is_empty() {
            let _ = events.unbounded_send(Event::AddFound(asked, page, Err("Jellyseerr is not set up: Downloads > Servers".into())));
            return;
        }
        let (only, order) = (discover::ONLY[filters.0.min(discover::ONLY.len() - 1)], discover::ORDER[filters.1.min(discover::ORDER.len() - 1)]);
        let found = if query.is_empty() { discover::browse(&server, only, order, page) } else { discover::search(&server, &query, only, order, page) };
        let found = found.map_err(|error| format!("Jellyseerr: {error}"));
        let wanted: Vec<(u64, String)> = match &found {
            Ok(found) => found.items.iter().filter_map(|found| Some((found.tmdb_id, found.backdrop.clone()?))).filter(|(_, path)| cached_backdrop(path).is_none()).collect(),
            Err(_) => Vec::new(),
        };
        if !current() || events.unbounded_send(Event::AddFound(asked, page, found)).is_err() {
            return;
        }
        // Their pictures, a few at a time, sent together.
        let pictures = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for chunk in wanted.chunks(wanted.len().div_ceil(4).max(1)) {
                let (pictures, current) = (&pictures, &current);
                scope.spawn(move || {
                    for (id, path) in chunk {
                        if !current() {
                            return;
                        }
                        if let Some(file) = api::picture(api::Size::Backdrop, path) {
                            pictures.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push((*id, file));
                        }
                    }
                });
            }
        });
        let pictures = pictures.into_inner().unwrap_or_else(|poisoned| poisoned.into_inner());
        if !pictures.is_empty() && current() {
            let _ = events.unbounded_send(Event::MorePictures(asked, pictures));
        }
    });
}

/// Under an Add page tile: the kind, year and score. Where it stands takes
/// the kind's place unless it is simply not here yet (everything on the page
/// can be asked for): last, it was cut to "In y…" on every one.
fn add_line(found: &crate::requests::api::Found) -> String {
    use crate::requests::api::State;
    let state = match found.state {
        State::New | State::Declined | State::Failed | State::Gone => None,
        State::Pending => Some("Asked for"),
        State::Processing => Some("On its way"),
        State::Partial => Some("Partly here"),
        State::Available => Some("In library"),
        State::Blocked => Some("Can't be asked for"),
    };
    let mut line = vec![state.unwrap_or(found.kind.word()).to_string()];
    line.extend(found.year.clone());
    line.extend(found.rating.map(|rating| format!("★ {rating:.1}")));
    line.join("  ·  ")
}

/// A show or movie Jellyseerr says is in the library, as Jellyfin's item:
/// its details page opens instead of asking for it.
fn library_media(found: &crate::requests::api::Found) -> Option<Media> {
    use crate::requests::api::{MediaType, State};
    if found.state != State::Available {
        return None;
    }
    let kind = match found.kind {
        MediaType::Tv => "Series",
        MediaType::Movie => "Movie",
    };
    jellyfin::media(&serde_json::json!({ "Id": found.jellyfin_id.as_deref()?, "Type": kind, "Name": found.title }), None, false)
}

/// Of what Jellyseerr found, what is not in the library already (those are
/// among Jellyfin's own results), at most `MORE_SHOWN`. In the library is
/// what the libraries hold now (`here`, Jellyfin ids): Jellyseerr's own word
/// for it lags, and stays wrong for a while after something is deleted.
/// Before the libraries are read, its word is all there is.
fn not_here(found: Vec<crate::requests::api::Found>, here: &std::collections::HashSet<String>) -> Vec<crate::requests::api::Found> {
    use crate::requests::api::State;
    found
        .into_iter()
        .filter(|found| match &found.jellyfin_id {
            _ if here.is_empty() => found.jellyfin_id.is_none() && !matches!(found.state, State::Available | State::Partial),
            Some(id) => !here.contains(id),
            None => true,
        })
        .take(MORE_SHOWN)
        .collect()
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
            "add" => Scope::Add,
            "" | "1" | "jellyfin" => Scope::Jellyfin,
            _ => {
                self.preview_library = Some(name.to_string());
                return self.on_libraries(cx);
            }
        };
        let typing = !matches!(scope, Scope::Apps | Scope::Add);
        self.open_search(scope, typing, cx);
    }

    /// The games were read (again): an open game search matches against
    /// what is installed now. Opened before they were first read, it had
    /// nothing to match.
    pub(super) fn on_games(&mut self) {
        if self.search.as_ref().is_none_or(|search| search.scope != Scope::Games) {
            return;
        }
        let pool = self.pool(&Scope::Games);
        let Some(search) = self.search.as_mut() else { return };
        if search.pool.len() == pool.len() {
            return;
        }
        search.pool = pool;
        let focus = search.focus;
        search.match_here();
        search.focus = focus.filter(|focus| *focus < search.results.len());
        search.changed = Instant::now();
    }

    /// The Jellyfin libraries arrived: opens the library search a preview
    /// is waiting for.
    pub(super) fn on_libraries(&mut self, cx: &mut Context<Self>) {
        // An open show-and-movie search takes in what the libraries hold
        // now: opened before they were read, it had nothing to show.
        if let Some(scope) = self.search.as_ref().map(|search| search.scope.clone()).filter(|scope| !scope.local()) {
            let pool = self.pool(&scope);
            if let Some(search) = self.search.as_mut() {
                search.pool = pool;
                // Only into an empty grid: one being browsed is not swapped
                // under the focus (the next opening shows what is new).
                if search.scope != Scope::Add && search.query.trim().is_empty() && search.results.is_empty() {
                    search.show_everything();
                    search.changed = Instant::now();
                }
            }
        }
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
            // Jellyseerr's, asked for as it opens.
            Scope::Add => Vec::new(),
            Scope::Apps => library::all_apps(),
            Scope::Games => self
                .shelves
                .iter()
                .filter(|shelf| shelf.kind == Kind::GameLibrary)
                .flat_map(|shelf| &shelf.items)
                .filter(|item| item.game.is_some())
                .cloned()
                .collect(),
            // Everything in the libraries, from their whole-library
            // shelves, by name: browsed before anything is typed.
            Scope::Jellyfin | Scope::Library { .. } => {
                let mut seen = std::collections::HashSet::new();
                let mut all: Vec<Item> = self
                    .shelves
                    .iter()
                    .filter(|shelf| shelf.kind == Kind::Library)
                    .filter(|shelf| match scope {
                        Scope::Library { id, .. } => shelf.library.as_deref() == Some(id.as_str()),
                        _ => true,
                    })
                    .flat_map(|shelf| &shelf.items)
                    .filter(|item| item.media.as_ref().is_some_and(|media| seen.insert(media.id.clone())))
                    .cloned()
                    .collect();
                all.sort_by_cached_key(|item| sort_name(&item.title));
                all
            }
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
                    // Anything typed was a search, even one not sent
                    // (punctuation alone): only an empty field asks for a name.
                    if !search.query.trim().is_empty() {
                        search.looking = Looking::Found;
                    }
                }
                None => ask = true,
            }
        }
        if scope == Scope::Add {
            // Always asked again: the lists change, and a kept answer would
            // not know how many pages it had.
            search.results.clear();
            ask = true;
        } else if scope.local() {
            search.match_here();
        } else if search.query.trim().is_empty() {
            // What the libraries hold now, not what they held last time.
            search.show_everything();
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
        search.beside_video(self.screen.small || self.screen.small_video);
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
        if self.search.is_some() {
            sound::play(Sound::Back);
        }
        self.put_search_away(cx);
    }

    /// Closes the search page without a sound of its own, for when something
    /// else (a notice) says why.
    pub(super) fn put_search_away(&mut self, cx: &mut Context<Self>) {
        self.search_waits = None;
        if let Some(mut search) = self.search.take() {
            // Downloads for its results stop.
            search.asked.fetch_add(1, Ordering::Relaxed);
            let results = matches!(search.looking, Looking::Found | Looking::Idle).then(|| search.results.clone());
            // Not All apps, which would open with most of them missing.
            if search.scope != Scope::Apps
                && let Ok(mut last) = LAST.lock()
            {
                last.insert(search.scope.key(), (search.query.clone(), results));
            }
            if search.scope == Scope::Add
                && let Ok(mut filters) = FILTERS.lock()
            {
                *filters = search.filters;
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
    /// Puts the focus on what the mouse clicked: whether A is to be pressed
    /// on it then.
    pub(super) fn search_point(&mut self, spot: Spot, cx: &mut Context<Self>) -> bool {
        let keyboard = self.keyboard.is_some();
        let Some(search) = self.search.as_mut() else { return false };
        match spot {
            Spot::Field => {
                if search.focus.is_some() || search.chip.is_some() {
                    search.move_to(None);
                }
                // A there with the keyboard up goes on to the results.
                !keyboard
            }
            Spot::Filter(at) if search.scope == Scope::Add && at < chip_words().len() => {
                search.focus_chip(at);
                self.close_keyboard(cx);
                true
            }
            Spot::Tile(at) if at < search.results.len() => {
                if search.focus != Some(at) || search.chip.is_some() {
                    search.move_to(Some(at));
                }
                self.close_keyboard(cx);
                true
            }
            _ => false,
        }
    }

    pub(super) fn search_nav(&mut self, nav: Nav, cx: &mut Context<Self>) {
        self.last_input = Instant::now();
        let keyboard = self.keyboard.is_some();
        let Some(search) = self.search.as_mut() else { return };
        let count = search.results.len();
        // Start: typing, from anywhere on the page. (The keyboard has its own
        // Start, which goes to the results.)
        if nav == Nav::Search && !keyboard {
            search.move_to(None);
            self.open_keyboard(cx);
            return cx.notify();
        }
        // The Add page's filters take the presses while focus is on them.
        if let Some(chip) = search.chip {
            let chips = chip_words().len();
            match nav {
                Nav::Left if chip > 0 => search.focus_chip(chip - 1),
                Nav::Right if chip + 1 < chips => search.focus_chip(chip + 1),
                Nav::Left | Nav::Right => sound::play(Sound::Bump),
                Nav::Up | Nav::Back => {
                    if nav == Nav::Back {
                        sound::play(Sound::Back);
                    }
                    search.move_to(None);
                }
                Nav::Down if count > 0 => search.move_to(Some(0)),
                Nav::Down => sound::play(Sound::Bump),
                Nav::Select => {
                    let before = search.filters;
                    if chip < KINDS {
                        search.filters.0 = chip;
                    } else {
                        search.filters.1 = chip - KINDS;
                    }
                    sound::play(Sound::Select);
                    if search.filters != before {
                        self.ask();
                    }
                }
                _ => {}
            }
            cx.notify();
            return;
        }
        let add = search.scope == Scope::Add;
        match (search.focus, nav) {
            // B puts the keyboard away first, then goes from the results back
            // to the field (the text and results stay), then leaves the page.
            (_, Nav::Back) if keyboard => self.close_keyboard(cx),
            // All apps is for picking an app, its field only for narrowing
            // them down: B from the apps leaves, unless something is typed.
            (Some(_), Nav::Back) if search.scope == Scope::Apps && search.query.is_empty() => self.close_search(cx),
            (Some(_), Nav::Back) => {
                sound::play(Sound::Back);
                search.move_to(None);
            }
            (None, Nav::Back) => self.close_search(cx),
            // A on the field brings the keyboard back. Enter (Start on the
            // keyboard) or down puts it away and goes to the results.
            (None, Nav::Select) if !keyboard => self.open_keyboard(cx),
            // The Add page: down from the field is its filters.
            (None, Nav::Down) if add => {
                let chip = search.chosen_chip();
                search.focus_chip(chip);
                self.close_keyboard(cx);
            }
            (None, Nav::Select | Nav::Down) => {
                if count > 0 {
                    search.move_to(Some(0));
                    self.close_keyboard(cx);
                } else if nav == Nav::Select {
                    self.close_keyboard(cx);
                }
            }
            (Some(index), Nav::Left | Nav::Right | Nav::Up | Nav::Down | Nav::Jump { .. }) => {
                match search.step(index, nav) {
                    // Up from the Add page's first row: its filters.
                    Some(None) if add => {
                        let chip = search.chosen_chip();
                        search.focus_chip(chip);
                    }
                    Some(to) => search.move_to(to),
                    None => {}
                }
                if search.wants_more() {
                    self.ask_more();
                }
            }
            // Y: a result's page, an episode's too, as on the shelves.
            (Some(index), Nav::Details) => {
                if let Some(media) = search.results.get(index).and_then(|item| item.media.clone()) {
                    sound::play(Sound::Select);
                    self.open_details(media, cx);
                } else if let Some(found) = search.results.get(index).and_then(|item| item.request.clone()) {
                    sound::play(Sound::Select);
                    self.open_found(*found, cx);
                }
            }
            // X on a result still opening gives up on it, so A can retry; on
            // a show, movie or episode, or an app, it has a menu, as on the
            // shelves.
            (Some(index), Nav::Secondary) => {
                let item = search.results.get(index).cloned();
                if let Some(media) = item.as_ref().and_then(|item| item.media.clone()) {
                    self.open_tile_menu(media);
                    return cx.notify();
                }
                self.cancel_pending_steam();
                if let Some(item) = item {
                    if self.give_up_opening(&item) {
                        sound::play(Sound::Back);
                    } else {
                        self.open_app_menu(item);
                    }
                }
            }
            (Some(index), Nav::Select) => {
                let Some(item) = search.results.get(index).cloned() else { return };
                sound::play(Sound::Select);
                if let Some(found) = item.request.clone() {
                    self.open_found(*found, cx);
                    cx.notify();
                    return;
                }
                match item.media.clone() {
                    // As on the shelves: an episode plays, a show or movie
                    // opens its page (Y opens an episode's).
                    Some(media) if media.kind == "Episode" => match self.jellyfin.clone() {
                        Some(session) => self.play_or_go_back(session, media, cx),
                        None => self.jellyfin_not_yet(),
                    },
                    Some(media) => self.open_details(media, cx),
                    // A game or an app starts, and the page goes with it in
                    // front: coming back finds the home screen, with the
                    // search kept.
                    // Already on its way (a second press): nothing to do.
                    None if self.opening_now(&item) => {}
                    None => {
                        self.open_item(&item);
                        if self.opening_now(&item) {
                            // The page is there until its window is
                            // (`on_screen`): one that does not start leaves
                            // the place among the others.
                            self.search_waits = Some(self.launches);
                            self.show_notice(format!("Opening {}", item.title), super::apps::ON_ITS_WAY, LAVENDER);
                        } else {
                            self.put_search_away(cx);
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
    /// `search_nav`. True when a search page is in front, whose key it was.
    pub(super) fn search_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        // A details page opened from the results is on top and takes the
        // keys, also while it fades away, and so does a video starting.
        if !self.search_in_front() || self.video_takes_presses(cx) {
            return false;
        }
        let stroke = &event.keystroke;
        if stroke.modifiers.control || stroke.modifiers.alt || stroke.modifiers.platform {
            return true;
        }
        match (stroke.key.as_str(), &stroke.key_char) {
            ("backspace", _) => self.edit_query(|query| query.pop().is_some()),
            (_, Some(text)) if !text.is_empty() && !text.chars().any(char::is_control) => {
                self.edit_query(|query| append(query, text))
            }
            _ => return true,
        }
        cx.notify();
        true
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
    /// or matches games and apps at once. The Add page asks Jellyseerr.
    fn ask(&mut self) {
        let Some(search) = self.search.as_mut() else { return };
        let asked = search.asked.fetch_add(1, Ordering::Relaxed) + 1;
        if search.scope == Scope::Add {
            search.looking = Looking::Waiting;
            if !search.results.is_empty() {
                search.changed = Instant::now();
            }
            search.results.clear();
            search.focus = None;
            search.top_row = 0;
            search.scroll.jump(0.);
            search.page = 0;
            search.pages = 0;
            search.reading_more = true;
            let typed = !search.query.trim().is_empty();
            ask_add(search.query.trim().to_string(), search.filters, 1, typed, asked, search.asked.clone(), self.events.clone());
            return;
        }
        if search.scope.local() {
            search.match_here();
            search.focus = None;
            search.changed = Instant::now();
            search.top_row = 0;
            search.scroll.jump(0.);
            return;
        }
        let query = search.query.trim().to_string();
        if query.is_empty() {
            search.show_everything();
            search.focus = None;
            search.changed = Instant::now();
            search.top_row = 0;
            search.scroll.jump(0.);
            return;
        }
        // Punctuation alone would match everything: not asked, and nothing
        // is called that.
        if !jellyfin::searchable(&query) {
            search.results.clear();
            search.looking = Looking::Found;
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
            // A saved sign-in still waiting for the server is not "signed
            // out": say so, and ask the server again now.
            search.looking = match &self.jellyfin_poke {
                Some(poke) => {
                    let _ = poke.try_send(());
                    Looking::Failed("Jellyfin is not answering yet; trying again".into())
                }
                None => Looking::Failed("Not signed in to Jellyfin".into()),
            };
            self.ask_again_soon();
            return;
        };
        // What is really in the libraries now: Jellyseerr's word ("in
        // Jellyfin") can be minutes old, or wrong for something deleted.
        let here: std::collections::HashSet<String> = self
            .shelves
            .iter()
            .filter(|shelf| shelf.kind == Kind::Library)
            .flat_map(|shelf| &shelf.items)
            .filter_map(|item| item.media.as_ref().map(|media| media.id.clone()))
            .collect();
        ask_jellyseerr(&query, asked, search.asked.clone(), here, self.events.clone());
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

    /// The question that failed is asked again in a moment, for as long as
    /// it fails and nothing else is typed: a server that is only starting
    /// fills the page in by itself.
    fn ask_again_soon(&self) {
        let Some(search) = self.search.as_ref().filter(|search| matches!(search.looking, Looking::Failed(_))) else { return };
        let (asked, events) = (search.asked.load(Ordering::Relaxed), self.events.clone());
        std::thread::spawn(move || {
            std::thread::sleep(AGAIN);
            let _ = events.unbounded_send(Event::SearchAgain(asked));
        });
    }

    pub(super) fn search_again(&mut self, asked: u64) {
        let Some(search) = self.search.as_mut().filter(|search| search.asked.load(Ordering::Relaxed) == asked) else { return };
        let Looking::Failed(error) = search.looking.clone() else { return };
        self.ask();
        // It goes on saying what went wrong until it does not.
        if let Some(search) = self.search.as_mut().filter(|search| matches!(search.looking, Looking::Waiting)) {
            search.looking = Looking::Failed(error);
        }
    }

    /// A title Jellyseerr found, from A or Y: one in the library opens its
    /// own page, to play it; the rest their Jellyseerr page, to get them.
    fn open_found(&mut self, found: crate::requests::api::Found, cx: &mut Context<Self>) {
        match library_media(&found) {
            Some(media) => self.open_details(media, cx),
            None => self.open_request_title(found, cx),
        }
    }

    /// The Add page's next page, as focus nears the end of what it has.
    fn ask_more(&mut self) {
        let Some(search) = self.search.as_mut() else { return };
        search.reading_more = true;
        let asked = search.asked.load(Ordering::Relaxed);
        ask_add(search.query.trim().to_string(), search.filters, search.page + 1, false, asked, search.asked.clone(), self.events.clone());
    }

    /// A page of the Add page's results for question number `asked`: the
    /// first replaces what was there, later ones go after it.
    pub(super) fn on_add_found(&mut self, asked: u64, page: u32, found: Result<crate::requests::discover::Page, String>) {
        let keyboard = self.keyboard.is_some();
        // A page the filters left nothing of: the next is read at once, as
        // focus would not move to ask for it.
        let mut read_on = false;
        let Some(search) = self.search.as_mut().filter(|search| search.scope == Scope::Add) else { return };
        if search.asked.load(Ordering::Relaxed) != asked {
            return;
        }
        search.reading_more = false;
        match found {
            Ok(found) => {
                let seen: std::collections::HashSet<_> = search.results.iter().filter_map(|item| item.request.as_ref().map(|found| found.key())).collect();
                let items: Vec<library::Item> = found
                    .items
                    .into_iter()
                    .filter(|found| !seen.contains(&found.key()))
                    .map(|found| {
                        let tile = found.backdrop.as_deref().and_then(cached_backdrop);
                        let line = add_line(&found);
                        library::Item { line, ..library::request_item(found, tile) }
                    })
                    .collect();
                read_on = items.is_empty() && page < found.pages;
                if page <= 1 {
                    search.results = items;
                    search.changed = Instant::now();
                } else {
                    search.results.extend(items);
                }
                search.page = page;
                search.pages = found.pages;
                // Still looking while pages come back empty.
                search.looking = if read_on && search.results.is_empty() { Looking::Waiting } else { Looking::Found };
                // Opened to look around: focus goes to the first, unless it
                // has moved (or the keyboard is up) meanwhile.
                if !search.placed && !keyboard && search.focus.is_none() && search.chip.is_none() && !search.results.is_empty() {
                    search.focus = Some(0);
                }
                // Placed once there is something to place it on (pages the
                // filters left empty do not count).
                search.placed |= !search.results.is_empty();
            }
            // A later page failing leaves what is there (when there is any).
            Err(error) if page <= 1 || search.results.is_empty() => search.looking = Looking::Failed(error),
            Err(_) => {}
        }
        if read_on {
            self.ask_more();
        }
        self.ask_again_soon();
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
        // What Jellyseerr found first stays, after these.
        let more: Vec<Item> = search.results.drain(search.more_at()..).collect();
        match result {
            Ok(found) => {
                search.results = found.into_iter().map(library::media_item).collect();
                search.looking = Looking::Found;
            }
            // Jellyseerr's answers are still worth showing.
            Err(error) => {
                search.results.clear();
                search.looking = if more.is_empty() { Looking::Failed(error) } else { Looking::Found };
            }
        }
        search.results.extend(more);
        search.focus = None;
        search.changed = Instant::now();
        search.top_row = 0;
        search.scroll.jump(0.);
        self.ask_again_soon();
    }

    /// Shows and movies not in the library for question number `asked`:
    /// after what is, without moving focus (they can come after it moved).
    pub(super) fn on_found_more(&mut self, asked: u64, found: Vec<crate::requests::api::Found>) {
        let Some(search) = self.search.as_mut() else { return };
        if search.asked.load(Ordering::Relaxed) != asked {
            return;
        }
        let at = search.more_at();
        search.results.truncate(at);
        search.results.extend(found.into_iter().map(|found| {
            let tile = found.backdrop.as_deref().and_then(cached_backdrop);
            library::request_item(found, tile)
        }));
        // Jellyfin failed but these came: they are results, not a failure.
        if search.results.len() > at && matches!(search.looking, Looking::Failed(_)) {
            search.looking = Looking::Found;
        }
        if !search.results.is_empty() && matches!(search.looking, Looking::Waiting) && at == 0 {
            // Before Jellyfin's answer: shown, and Jellyfin's go in front.
            search.changed = Instant::now();
        }
        if search.focus.is_some_and(|focus| focus >= search.results.len()) {
            search.focus = None;
        }
    }

    /// Their pictures, by TMDB id, as they download.
    pub(super) fn on_more_pictures(&mut self, asked: u64, pictures: Vec<(u64, std::path::PathBuf)>) {
        let Some(search) = self.search.as_mut() else { return };
        if search.asked.load(Ordering::Relaxed) != asked {
            return;
        }
        for item in &mut search.results {
            let Some(found) = &item.request else { continue };
            if let Some((_, path)) = pictures.iter().find(|(id, _)| *id == found.tmdb_id) {
                item.tile = Some(path.clone());
                item.hero = Some(path.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{COLUMNS, Looking, Nav, Scope, Search, UNDER_VIDEO, append, rank};
    use crate::library::{self, Item};
    use serde_json::json;

    #[test]
    fn punctuation_alone_finds_nothing_rather_than_asking_for_a_name() {
        for scope in [Scope::Games, Scope::Apps] {
            let mut search = Search::new(scope, Vec::new());
            search.query = "!?!".into();
            search.match_here();
            assert!(matches!(search.looking, Looking::Found) && search.results.is_empty());
        }
        // An empty field still asks, except on All apps, which lists them all.
        let mut search = Search::new(Scope::Games, Vec::new());
        search.query = "  ".into();
        search.match_here();
        assert!(matches!(search.looking, Looking::Idle));
    }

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
        // Accents, either way round.
        assert_eq!(rank("Pokémon Legends: Arceus", "pokemon"), Some(0));
        assert_eq!(rank("Ōkami HD", "okami"), Some(0));
        assert_eq!(rank("Pokemon Snap", "pokémon"), Some(0));
        assert_eq!(rank("Brütal Legend", "brutal leg"), Some(0));
        assert_eq!(rank("Die Straße", "strasse"), Some(1));
        assert_eq!(rank("Celeste", "  "), None);
        assert_eq!(rank("Half-Life: Alyx", "life alyx"), Some(1));
    }

    fn titled(title: &str) -> Item {
        Item { title: title.into(), ..library::search_tile("x") }
    }

    fn found(kinds: &[&str]) -> Vec<Item> {
        kinds
            .iter()
            .enumerate()
            .map(|(at, kind)| library::media_item(crate::jellyfin::media(&json!({"Id": format!("{at}"), "Type": kind, "Name": format!("{kind} {at}")}), None, false).unwrap()))
            .collect()
    }

    fn with(results: Vec<Item>) -> Search {
        let mut search = Search::new(Scope::Jellyfin, Vec::new());
        search.results = results;
        search
    }

    #[test]
    fn shows_and_movies_come_first_and_episodes_start_their_own_row() {
        let search = with(found(&["Series", "Movie", "Series", "Episode", "Episode"]));
        let lines = search.lines();
        let rows: Vec<_> = lines.iter().map(|line| (line.items.clone(), line.heading)).collect();
        assert_eq!(rows, [(0..3, Some("Shows and movies")), (3..5, Some("Episodes"))]);
        // One kind alone needs no headings; a full row wraps.
        let search = with(found(&["Series"; 7]));
        let rows: Vec<_> = search.lines().iter().map(|line| (line.items.clone(), line.heading)).collect();
        assert_eq!(rows, [(0..COLUMNS, None), (COLUMNS..7, None)]);
        // Only movies above the episodes: named for what they are.
        assert_eq!(with(found(&["Movie", "Episode"])).lines()[0].heading, Some("Movies"));
        assert!(with(Vec::new()).lines().is_empty());
    }

    #[test]
    fn moving_in_the_grid_keeps_the_column_and_goes_up_to_the_field() {
        // Two full rows and a short third: 0-4, 5-9, 10-11.
        let search = with(found(&["Series"; 12]));
        assert_eq!(search.step(0, Nav::Left), None);
        assert_eq!(search.step(0, Nav::Right), Some(Some(1)));
        assert_eq!(search.step(4, Nav::Right), None, "the end of a row");
        assert_eq!(search.step(2, Nav::Up), Some(None), "the field");
        assert_eq!(search.step(2, Nav::Down), Some(Some(7)));
        assert_eq!(search.step(8, Nav::Down), Some(Some(11)), "the last tile of a short row");
        assert_eq!(search.step(11, Nav::Down), None);
        assert_eq!(search.step(11, Nav::Up), Some(Some(6)));
        // A focus left behind by results that went: nowhere, not a panic.
        assert_eq!(with(Vec::new()).step(3, Nav::Down), None);
        assert_eq!(with(found(&["Series"; 2])).step(9, Nav::Right), None);
    }

    #[test]
    fn the_focused_row_and_the_next_stay_on_screen() {
        let mut search = with(found(&["Series"; 30]));
        search.move_to(Some(0));
        assert_eq!(search.top_row, 0);
        // Rows of 256 with 16 between fit three to the results area.
        search.move_to(Some(10));
        assert_eq!(search.top_row, 1, "row 2 and row 3 on screen");
        // The last row has none after it: it ends at the bottom.
        search.move_to(Some(25));
        assert_eq!(search.top_row, 3);
        // Back up to the first row, and to the field: scrolled back to the top.
        search.move_to(Some(2));
        assert_eq!(search.top_row, 0);
        search.move_to(None);
        assert_eq!((search.top_row, search.focus), (0, None));
    }

    #[test]
    fn games_and_apps_are_matched_here_best_first() {
        let pool = ["Celeste", "Hollow Knight", "Hades", "Hades II", "Knights of Pen & Paper"].map(titled).to_vec();
        let mut search = Search::new(Scope::Games, pool.clone());
        search.query = "hades".into();
        search.match_here();
        let names: Vec<_> = search.results.iter().map(|item| item.title.as_str()).collect();
        assert_eq!(names, ["Hades", "Hades II"]);
        search.query = "knight".into();
        search.match_here();
        let names: Vec<_> = search.results.iter().map(|item| item.title.as_str()).collect();
        assert_eq!(names, ["Knights of Pen & Paper", "Hollow Knight"], "a name starting with it first");
        // All apps lists everything before anything is typed.
        let mut apps = Search::new(Scope::Apps, pool);
        apps.match_here();
        assert_eq!(apps.results.len(), 5);
    }

    fn wanted(title: &str, state: crate::requests::api::State, jellyfin: Option<&str>) -> crate::requests::api::Found {
        crate::requests::api::Found {
            title: title.into(),
            state,
            jellyfin_id: jellyfin.map(String::from),
            tmdb_id: title.len() as u64,
            kind: crate::requests::api::MediaType::Movie,
            year: None,
            overview: String::new(),
            poster: None,
            backdrop: None,
            rating: None,
            genres: Vec::new(),
        }
    }

    #[test]
    fn what_is_not_in_the_library_comes_last_under_its_own_heading() {
        use crate::requests::api::State;
        let mut results = found(&["Series", "Movie", "Episode"]);
        results.extend(["Cosmos", "Sintel"].map(|title| library::request_item(wanted(title, State::New, None), None)));
        let search = with(results);
        assert_eq!(search.more_at(), 3);
        let rows: Vec<_> = search.lines().iter().map(|line| (line.items.clone(), line.heading)).collect();
        assert_eq!(rows, [(0..2, Some("Shows and movies")), (2..3, Some("Episodes")), (3..5, Some(super::NOT_HERE))]);
        // Alone, it is still named: the page has nothing else.
        let alone = with(vec![library::request_item(wanted("Cosmos", State::New, None), None)]);
        assert_eq!(alone.lines()[0].heading, Some(super::NOT_HERE));
        assert_eq!(library::request_item(wanted("Cosmos", State::Pending, None), None).line, "Movie  ·  Asked for, waiting for approval");
    }

    #[test]
    fn only_what_the_library_lacks_is_offered() {
        use crate::requests::api::State;
        let none = std::collections::HashSet::new();
        let all = || vec![
            wanted("New", State::New, None),
            wanted("Here", State::Available, Some("abc")),
            wanted("Some seasons", State::Partial, Some("def")),
            wanted("On its way", State::Processing, None),
            wanted("Deleted since", State::Available, Some("gone")),
        ];
        // Before the libraries are read: Jellyseerr's word.
        let names = |offered: Vec<crate::requests::api::Found>| offered.iter().map(|found| found.title.clone()).collect::<Vec<_>>();
        assert_eq!(names(super::not_here(all(), &none)), ["New", "On its way"]);
        // After: what the libraries hold. One Jellyseerr still calls there
        // but deleted since is offered.
        let here: std::collections::HashSet<String> = ["abc".to_string(), "def".to_string()].into();
        assert_eq!(names(super::not_here(all(), &here)), ["New", "On its way", "Deleted since"]);
        let many = super::not_here((0..40).map(|at| wanted(&format!("{at}"), State::New, None)).collect(), &none);
        assert_eq!(many.len(), super::MORE_SHOWN);
    }

    #[test]
    fn everything_is_listed_by_name_without_the_article() {
        assert_eq!(super::sort_name("The Apothecary Diaries"), "apothecary diaries");
        assert_eq!(super::sort_name("A Minecraft Movie"), "minecraft movie");
        assert_eq!(super::sort_name("Andor"), "andor");
        let mut search = Search::new(Scope::Jellyfin, found(&["Series", "Movie"]));
        search.show_everything();
        assert_eq!(search.results.len(), 2);
        assert!(matches!(search.looking, Looking::Found));
        let mut empty = Search::new(Scope::Jellyfin, Vec::new());
        empty.show_everything();
        assert!(matches!(empty.looking, Looking::Idle), "nothing to show yet: it asks for a name");
    }

    #[test]
    fn a_video_in_the_corner_is_given_room() {
        // Shorter rows while it is there; focus stays on what it was on, in
        // view.
        let mut beside = Search::new(Scope::Jellyfin, found(&["Movie"; 20]));
        beside.show_everything();
        beside.move_to(Some(4));
        let size = beside.across();
        beside.beside_video(true);
        assert_eq!((beside.columns(), beside.across(), beside.focus), (COLUMNS - UNDER_VIDEO, size, Some(4)));
        assert_eq!(beside.place(&beside.lines(), 4), (1, 1));
        beside.move_to(Some(19));
        beside.beside_video(false);
        assert_eq!((beside.columns(), beside.focus, beside.top_row), (COLUMNS, Some(19), 1));
    }

    #[test]
    fn the_query_stops_growing_at_its_limit() {
        let mut query = "a".repeat(super::MAX_QUERY - 1);
        assert!(append(&mut query, "é"));
        assert!(!append(&mut query, "b"), "full, counted in letters, not bytes");
        assert_eq!(query.chars().count(), super::MAX_QUERY);
    }
}
