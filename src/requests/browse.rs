//! The Discover tab: shelves of posters read a page at a time as focus
//! nears them, moving among them, and the wide picture of whatever focus
//! rests on.

use super::*;

/// Posters of a shelf that fit across the page.
pub const ACROSS: usize = 7;
/// Shelves on screen at once.
pub const SHELVES_SHOWN: usize = 2;
/// A shelf's next page is read when focus is this near its end.
const READ_AHEAD: usize = 10;
/// How long focus rests on a poster before its wide picture is fetched.
const REST: Duration = Duration::from_millis(180);

pub struct Shelf {
    pub items: Vec<Found>,
    /// Pages read so far, and how many there are (0 until the first came).
    pub pages: u32,
    pub total: u32,
    pub loading: bool,
    pub failed: Option<String>,
    /// The focused poster, the first one shown, and the glide between.
    pub at: usize,
    pub first: usize,
    pub scroll: Tween,
}

impl Shelf {
    pub fn new() -> Shelf {
        Shelf { items: Vec::new(), pages: 0, total: 0, loading: false, failed: None, at: 0, first: 0, scroll: Tween::new(0., motion::SLIDE) }
    }

    /// Read, and nothing on it: never focused or drawn.
    pub fn empty(&self) -> bool {
        self.items.is_empty() && !self.loading && (self.pages > 0 || self.failed.is_some())
    }

    fn more(&self) -> bool {
        !self.loading && self.failed.is_none() && (self.pages == 0 || self.pages < self.total)
    }

    /// Keeps the focused poster among those shown.
    fn follow(&mut self) {
        self.first = self.first.min(self.at).max((self.at + 1).saturating_sub(ACROSS));
        self.scroll.set(self.first as f32);
    }
}

impl Requests {
    /// The poster focus is on, on the Discover tab.
    pub fn focused(&self) -> Option<&Found> {
        let shelf = self.shelves.get(self.shelf)?;
        shelf.items.get(shelf.at)
    }

    /// The shelves that are drawn and can take focus, by index.
    pub fn shelves_shown(&self) -> Vec<usize> {
        (0..self.shelves.len()).filter(|index| !self.shelves[*index].empty()).collect()
    }

    fn read_shelf(&mut self, index: usize) {
        let Some(shelf) = self.shelves.get_mut(index).filter(|shelf| shelf.more()) else { return };
        shelf.loading = true;
        let (page, spec) = (shelf.pages + 1, discover::SHELVES[index]);
        let (server, send) = (self.jellyseerr(), self.send.clone());
        std::thread::spawn(move || send(Update::Shelf(index, page, discover::page(&server, &spec, page))));
    }

    /// Reads what focus is near: the shelves on screen and the one after,
    /// and the focused shelf's next page towards its end.
    pub(super) fn near_focus(&mut self) {
        if self.tab() != Tab::Discover {
            return;
        }
        let shown = self.shelves_shown();
        let place = shown.iter().position(|index| *index == self.shelf).unwrap_or(0);
        for index in shown.into_iter().skip(place).take(SHELVES_SHOWN + 1) {
            if self.shelves[index].pages == 0 {
                self.read_shelf(index);
            }
        }
        if let Some(shelf) = self.shelves.get(self.shelf)
            && shelf.pages > 0
            && shelf.at + READ_AHEAD >= shelf.items.len()
        {
            self.read_shelf(self.shelf);
        }
        self.want_posters(self.shelf);
    }

    /// Asks for the posters around a shelf's focus: those on screen first.
    fn want_posters(&mut self, index: usize) {
        let Some(shelf) = self.shelves.get(index) else { return };
        let posters: Vec<(String, bool)> = shelf
            .items
            .iter()
            .enumerate()
            .skip(shelf.first)
            .take(ACROSS * 3)
            .filter_map(|(at, found)| Some((found.poster.clone()?, at <= shelf.first + ACROSS)))
            .collect();
        for (poster, now) in posters {
            self.fetcher.want(Size::Poster, &poster, now);
        }
    }

    pub(super) fn on_shelf(&mut self, index: usize, page: u32, result: Result<Page, String>) {
        let Some(shelf) = self.shelves.get_mut(index) else { return };
        shelf.loading = false;
        match result {
            // Pages overlap now and then: nothing is listed twice.
            Ok(read) if page == shelf.pages + 1 => {
                shelf.pages = page;
                shelf.total = read.pages;
                for found in read.items {
                    if !shelf.items.iter().any(|known| known.key() == found.key()) {
                        shelf.items.push(found);
                    }
                }
                shelf.failed = None;
            }
            Ok(_) => {}
            // A later page that fails leaves the shelf as long as it is.
            Err(error) if shelf.items.is_empty() => shelf.failed = Some(error),
            Err(_) => shelf.total = shelf.pages,
        }
        self.want_posters(index);
        // Focus never stays on a shelf that turned out to have nothing.
        if self.shelves[self.shelf].empty()
            && let Some(next) = self.shelves_shown().first().copied()
        {
            self.shelf = next;
        }
        self.settle_shelves();
        self.near_focus();
    }

    /// Scrolls so the focused shelf is the first one shown (the last ones
    /// stay a full screen).
    fn settle_shelves(&mut self) {
        let shown = self.shelves_shown();
        let place = shown.iter().position(|index| *index == self.shelf).unwrap_or(0);
        self.shelves_scroll.set(place.min(shown.len().saturating_sub(SHELVES_SHOWN)) as f32);
    }

    pub(super) fn discover_nav(&mut self, nav: Nav) -> Outcome {
        let shown = self.shelves_shown();
        let place = shown.iter().position(|index| *index == self.shelf);
        let count = self.shelves.get(self.shelf).map_or(0, |shelf| shelf.items.len());
        let at = self.shelves.get(self.shelf).map_or(0, |shelf| shelf.at);
        match nav {
            Nav::Up => match place.filter(|place| *place > 0) {
                Some(place) => self.shelf = shown[place - 1],
                None => sound::play(Sound::Bump),
            },
            Nav::Down => match place.and_then(|place| shown.get(place + 1)) {
                Some(next) => self.shelf = *next,
                None => sound::play(Sound::Bump),
            },
            Nav::Left if at > 0 => self.shelves[self.shelf].at -= 1,
            Nav::Right if at + 1 < count => self.shelves[self.shelf].at += 1,
            Nav::Right => sound::play(Sound::Bump),
            Nav::Select => {
                if let Some(found) = self.focused().cloned() {
                    self.open_title(found);
                }
            }
            Nav::Back | Nav::Left => self.in_tab = false,
            _ => {}
        }
        if let Some(shelf) = self.shelves.get_mut(self.shelf) {
            shelf.follow();
        }
        self.rested = Instant::now();
        self.settle_shelves();
        self.near_focus();
        Outcome::Stay
    }

    /// Once focus has rested on a poster, its wide picture is fetched.
    pub(super) fn rest_on_focus(&mut self) {
        if self.tab() != Tab::Discover || !self.in_tab || self.rested.elapsed() < REST {
            return;
        }
        if let Some(backdrop) = self.focused().and_then(|found| found.backdrop.clone()) {
            self.fetcher.want(Size::Backdrop, &backdrop, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(from: u64, count: u64) -> Vec<Found> {
        (from..from + count)
            .map(|id| Found {
                tmdb_id: id,
                kind: MediaType::Movie,
                title: format!("Movie {id}"),
                year: None,
                overview: String::new(),
                poster: Some(format!("/{id}.jpg")),
                backdrop: Some(format!("/{id}-wide.jpg")),
                rating: None,
                genres: Vec::new(),
                state: State::New,
                jellyfin_id: None,
            })
            .collect()
    }

    fn page() -> Requests {
        let mut page = Requests::new(|_| {});
        page.servers = Arc::new(Mutex::new(Servers::default()));
        page.in_tab = true;
        page
    }

    #[test]
    fn shelves_fill_a_page_at_a_time_and_list_nothing_twice() {
        let mut page = page();
        page.update(Update::Shelf(0, 1, Ok(Page { items: items(1, 20), pages: 3 })));
        // The second page repeats the last two of the first.
        page.update(Update::Shelf(0, 2, Ok(Page { items: items(19, 20), pages: 3 })));
        assert_eq!((page.shelves[0].items.len(), page.shelves[0].pages, page.shelves[0].total), (38, 2, 3));
        // An answer out of turn changes nothing; a failed later page ends the shelf there.
        page.update(Update::Shelf(0, 2, Ok(Page { items: items(100, 5), pages: 3 })));
        assert_eq!(page.shelves[0].items.len(), 38);
        page.update(Update::Shelf(0, 3, Err("offline".into())));
        assert_eq!((page.shelves[0].total, page.shelves[0].failed.clone()), (2, None));
        // The first screen of posters is asked for.
        assert!(page.fetcher.asked(Size::Poster, "/1.jpg") && !page.fetcher.asked(Size::Poster, "/38.jpg"));
    }

    #[test]
    fn moving_along_and_between_shelves() {
        let mut page = page();
        page.update(Update::Shelf(0, 1, Ok(Page { items: items(1, 20), pages: 1 })));
        // The second shelf has nothing and the third could not be read: both are skipped.
        page.update(Update::Shelf(1, 1, Ok(Page { items: Vec::new(), pages: 1 })));
        page.update(Update::Shelf(2, 1, Err("offline".into())));
        page.update(Update::Shelf(3, 1, Ok(Page { items: items(50, 3), pages: 1 })));
        assert_eq!(page.shelves_shown()[..2], [0, 3]);
        for _ in 0..9 {
            page.nav(Nav::Right, false);
        }
        assert_eq!(page.focused().map(|found| found.tmdb_id), Some(10));
        // The focused poster stays among the seven shown.
        assert_eq!((page.shelves[0].at, page.shelves[0].first), (9, 3));
        page.nav(Nav::Down, false);
        assert_eq!((page.shelf, page.focused().map(|found| found.tmdb_id)), (3, Some(50)));
        // Each shelf remembers its place.
        page.nav(Nav::Up, false);
        assert_eq!(page.focused().map(|found| found.tmdb_id), Some(10));
        // Left at the first poster, or B anywhere, goes back to the tabs.
        page.nav(Nav::Back, false);
        assert!(!page.in_tab);
        page.nav(Nav::Select, false);
        page.shelves[0].at = 0;
        page.nav(Nav::Left, false);
        assert!(!page.in_tab);
    }

    #[test]
    fn a_poster_opens_its_title_and_takes_what_the_page_learns() {
        let mut page = page();
        page.update(Update::Shelf(0, 1, Ok(Page { items: items(909, 4), pages: 1 })));
        assert_eq!(page.nav(Nav::Select, false), Outcome::Stay);
        assert_eq!(page.pages.len(), 1);
        assert_eq!(page.pages[0].key(), (MediaType::Movie, 909));
        // Its wide picture is wanted at once, ahead of the posters.
        assert!(page.fetcher.asked(Size::Backdrop, "/909-wide.jpg"));
        page.learn((MediaType::Movie, 909), State::Processing, None);
        assert_eq!(page.shelves[0].items[0].state, State::Processing);
    }

    #[test]
    fn a_resting_focus_asks_for_its_wide_picture_once() {
        let mut page = page();
        page.update(Update::Shelf(0, 1, Ok(Page { items: items(1, 5), pages: 1 })));
        page.rested = Instant::now();
        page.tick();
        assert!(!page.fetcher.asked(Size::Backdrop, "/1-wide.jpg"), "not before it has rested");
        page.rested = Instant::now() - REST;
        page.tick();
        assert!(page.fetcher.asked(Size::Backdrop, "/1-wide.jpg"));
        // On another tab nothing is fetched.
        page.shelves[0].at = 1;
        page.tab = Tab::Search.index();
        page.tick();
        assert!(!page.fetcher.asked(Size::Backdrop, "/2-wide.jpg"));
    }
}
