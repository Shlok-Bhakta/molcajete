//! Whole-library shelves: one per Jellyfin library, after the short lists
//! (Continue watching and the rest). They are read without pictures so they
//! show at once; tile pictures are then fetched in the background and the
//! tiles refresh as they arrive. A tile's background picture is fetched when
//! the tile first gets focus.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use futures::channel::mpsc::UnboundedSender;

use super::{Event, Home};
use crate::{
    jellyfin::{self, Media, MediaShelf, Session},
    library::{self, Kind, Shelf},
};

/// Pictures fetched at once, as a browser asks one server: on the same
/// machine it makes little odds, from another on the network it halves the
/// wait over four.
const FETCHERS: usize = 6;
/// Fetched pictures are sent in batches at most this often, so the screen
/// redraws a few times a second rather than once per picture.
const BATCH_EVERY: Duration = Duration::from_millis(400);

/// The tiles a shelf shows at once, for `MOLCAJETE_TIMING`'s count of
/// pictures still to come there.
const FIRST_SCREEN: usize = 6;
/// How long after a failed background download the next focus tries again.
const HERO_RETRY: Duration = Duration::from_secs(30);

/// Background pictures being downloaded, and ones whose download failed
/// (with when), by item and picture (`hero_key`). One that got its picture is left out: its
/// tile has the picture from then on.
#[derive(Default)]
struct HeroAsks(HashMap<String, Option<Instant>>);

impl HeroAsks {
    /// Whether to start a download for `id` now; notes it if so.
    fn ask(&mut self, id: &str, now: Instant) -> bool {
        match self.0.get(id) {
            // Already downloading.
            Some(None) => false,
            Some(Some(failed)) if now.saturating_duration_since(*failed) < HERO_RETRY => false,
            _ => {
                self.0.insert(id.to_string(), None);
                true
            }
        }
    }

    fn finish(&mut self, id: &str, worked: bool, now: Instant) {
        if worked {
            self.0.remove(id);
        } else {
            self.0.insert(id.to_string(), Some(now));
        }
    }
}

/// What a background fetch is for: the item and the picture it wants, so a
/// changed picture (a new tag) is fetched even while the old one still is.
fn hero_key(media: &Media) -> String {
    match &media.art.hero {
        Some((owner, kind, tag)) => format!("{} {owner} {kind} {}", media.id, tag.as_deref().unwrap_or("")),
        None => media.id.clone(),
    }
}

fn hero_asks() -> std::sync::MutexGuard<'static, HeroAsks> {
    static ASKS: OnceLock<Mutex<HeroAsks>> = OnceLock::new();
    ASKS.get_or_init(Mutex::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A picture that arrived for a Jellyfin item.
pub struct Picture {
    pub id: String,
    /// The picture on the server it is: only a tile or background that
    /// asked for that same one takes it. (The same item can show another
    /// picture elsewhere, an episode its own still in search and its show's
    /// on a shelf, and a newer read may have moved on to a changed one.)
    pub from: Option<jellyfin::ImageRef>,
    pub tile: Option<PathBuf>,
    pub hero: Option<PathBuf>,
}

/// Reads the library shelves and sends them, then fetches the tile pictures
/// that were not cached yet. Runs on the loader thread. Returns false once
/// the home screen is gone.
pub(super) fn load(session: &Session, events: &UnboundedSender<Event>) -> bool {
    let shelves = match jellyfin::library_shelves(session) {
        Ok(shelves) => shelves,
        Err(error) => {
            eprintln!("molcajete: could not read the Jellyfin libraries: {error}");
            return true;
        }
    };
    jellyfin::keep_shelves(session, super::KEPT_LIBRARIES, shelves.clone());
    // The first screen of every shelf before anything further along.
    let missing = missing_tiles(&shelves);
    if events.unbounded_send(Event::Library(shelves)).is_err() {
        return false;
    }
    fetch_tiles(session, missing, events, || true)
}

/// The tiles of `shelves` with no picture kept yet, in the order to fetch
/// them: every shelf's first tile, then every shelf's second, and so on, so
/// what shows first on each shelf comes first, whichever shelf is opened.
pub(super) fn missing_tiles(shelves: &[MediaShelf]) -> Vec<Media> {
    let longest = shelves.iter().map(|shelf| shelf.items.len()).max().unwrap_or(0);
    (0..longest)
        .flat_map(|place| shelves.iter().filter_map(move |shelf| shelf.items.get(place)))
        .filter(|media| media.tile.is_none() && media.art.tile.is_some())
        .cloned()
        .collect()
}

/// Fetches tile pictures for `items` on a few threads and sends them in
/// batches. Stops early when `wanted` turns false (a search that has been
/// typed over). Returns false once the home screen is gone.
pub(super) fn fetch_tiles(
    session: &Session,
    items: Vec<Media>,
    events: &UnboundedSender<Event>,
    wanted: impl Fn() -> bool + Sync,
) -> bool {
    let queue = Mutex::new(items.into_iter());
    let batch = Mutex::new((Vec::new(), Instant::now()));
    let send = |pictures: Vec<Picture>| pictures.is_empty() || events.unbounded_send(Event::Pictures(pictures)).is_ok();
    let alive = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..FETCHERS)
            .map(|_| {
                scope.spawn(|| {
                    loop {
                        if !wanted() {
                            return true;
                        }
                        let Some(media) = queue.lock().ok().and_then(|mut queue| queue.next()) else { return true };
                        let Some(tile) = jellyfin::fetch_tile(session, &media) else { continue };
                        let Ok(mut batch) = batch.lock() else { return true };
                        batch.0.push(Picture { id: media.id, from: media.art.tile, tile: Some(tile), hero: None });
                        if batch.1.elapsed() >= BATCH_EVERY {
                            batch.1 = Instant::now();
                            if !send(std::mem::take(&mut batch.0)) {
                                return false;
                            }
                        }
                    }
                })
            })
            .collect();
        workers.into_iter().all(|worker| worker.join().unwrap_or(true))
    });
    let rest = batch.into_inner().map(|batch| batch.0).unwrap_or_default();
    alive && (!wanted() || send(rest))
}

impl Home {
    /// Puts in new Jellyfin shelves: the short lists (`whole_library`
    /// false) or the libraries.
    pub(super) fn set_media_shelves(&mut self, media: Vec<MediaShelf>, whole_library: bool) {
        let kind = if whole_library { Kind::Library } else { Kind::Lists };
        let new = media.into_iter().map(|shelf| library::media_shelf(shelf, kind)).collect();
        self.replace_shelves(|other| other == kind, new);
    }

    /// Swaps the shelves of the kinds `replaced` picks for `new`, keeping
    /// every shelf in the order of its kind (`swap_shelves`).
    pub(super) fn replace_shelves(&mut self, replaced: impl Fn(Kind) -> bool, new: Vec<Shelf>) {
        let shelves = std::mem::take(&mut self.shelves);
        (self.shelves, self.item, self.shelf) = swap_shelves(shelves, &self.item, self.shelf, replaced, new);
    }

    /// Puts arrived pictures on every tile and search result for that item.
    pub(super) fn apply_pictures(&mut self, pictures: Vec<Picture>) {
        let shelved = self.shelves.iter_mut().flat_map(|shelf| shelf.items.iter_mut());
        for item in shelved {
            let Some(media) = item.media.as_mut() else { continue };
            for picture in pictures.iter().filter(|picture| picture.id == media.id) {
                if let Some(tile) = &picture.tile
                    && media.art.tile == picture.from
                {
                    item.tile = Some(tile.clone());
                    media.tile = Some(tile.clone());
                }
                if let Some(hero) = &picture.hero
                    && media.art.hero == picture.from
                {
                    item.hero = Some(hero.clone());
                    media.hero = Some(hero.clone());
                }
            }
        }
        if let Some(search) = self.search.as_mut() {
            search.apply_pictures(&pictures);
        }
        self.aside_picture(&pictures);
        crate::timing::note(|| {
            let missing = self
                .shelves
                .iter()
                .filter(|shelf| matches!(shelf.kind, Kind::Lists | Kind::Library))
                .flat_map(|shelf| shelf.items.iter().take(FIRST_SCREEN))
                .filter(|item| item.media.is_some() && item.tile.is_none())
                .count();
            format!("pictures in: {}, first screens still without {missing}", pictures.len())
        });
    }

    /// Fetches up to `count` background pictures that were left out, for
    /// the dimmed screen to turn through (idle.rs). One at a time, off the
    /// interface thread; each is claimed through the same bookkeeping as
    /// `want_hero` only as its download starts, so the two never fetch one
    /// picture twice at once, and a slow download here never stops focus
    /// fetching a later one.
    pub(super) fn fetch_heroes(&mut self, count: usize) {
        let Some(session) = self.jellyfin.clone() else { return };
        let mut asked: Vec<jellyfin::Media> = Vec::new();
        for media in self.shelves.iter().flat_map(|shelf| shelf.items.iter()).filter_map(|item| item.media.as_ref()) {
            // The same item can sit on several shelves.
            if media.hero.is_none() && media.art.hero.is_some() && !asked.iter().any(|one| one.id == media.id && one.art.hero == media.art.hero) {
                asked.push(media.clone());
            }
        }
        if asked.is_empty() {
            return;
        }
        let events = self.events.clone();
        std::thread::spawn(move || {
            // Only downloads count: ones skipped below leave room for later shelves.
            let mut fetched = 0;
            for media in asked {
                if fetched >= count {
                    return;
                }
                // Focus may have fetched it, or be fetching it, meanwhile.
                if !hero_asks().ask(&hero_key(&media), Instant::now()) {
                    continue;
                }
                fetched += 1;
                let hero = jellyfin::fetch_hero(&session, &media);
                hero_asks().finish(&hero_key(&media), hero.is_some(), Instant::now());
                if let Some(hero) = hero
                    && events.unbounded_send(Event::Pictures(vec![Picture { id: media.id, from: media.art.hero, tile: None, hero: Some(hero) }])).is_err()
                {
                    return;
                }
            }
        });
    }

    /// Fetches the focused tile's background picture if it was left out
    /// when the shelf was read. Asked once per item at a time; a download
    /// that failed is tried again when the tile gets focus after
    /// `HERO_RETRY`.
    pub(super) fn want_hero(&mut self) {
        let Some(session) = self.jellyfin.clone() else { return };
        let Some(item) = self.shelves.get(self.shelf).and_then(|shelf| shelf.items.get(self.item[self.shelf])) else {
            return;
        };
        let Some(media) = item.media.as_ref().filter(|media| media.hero.is_none() && media.art.hero.is_some()) else {
            return;
        };
        if !hero_asks().ask(&hero_key(media), Instant::now()) {
            return;
        }
        let asked = media.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let hero = jellyfin::fetch_hero(&session, &asked);
            hero_asks().finish(&hero_key(&asked), hero.is_some(), Instant::now());
            if let Some(hero) = hero {
                let _ = events.unbounded_send(Event::Pictures(vec![Picture { id: asked.id, from: asked.art.hero, tile: None, hero: Some(hero) }]));
            }
        });
    }
}

impl Home {
    /// Reads the focused tile's details page ahead once focus has rested on
    /// it for a moment, so Y or A shows it whole at once.
    pub(super) fn read_ahead_later(&mut self, cx: &mut gpui::Context<Self>) {
        if self.jellyfin.is_none() || self.focused().media.is_none() {
            return;
        }
        let moved_at = self.moved_at;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(crate::detail::READ_AHEAD_AFTER).await;
            let _ = this.update(cx, |this, _| {
                if this.moved_at != moved_at || this.detail.is_some() {
                    return;
                }
                if let (Some(session), Some(media)) = (&this.jellyfin, &this.focused().media) {
                    crate::detail::read_ahead(session, media);
                }
            });
        })
        .detach();
    }
}

/// The shelves of the kinds `replaced` picks swapped for `new`, keeping
/// every shelf in the order of its kind, with each shelf's focused item
/// (`item`) and the focused shelf (`shelf`) carried over. Focus stays on the
/// same shelf and item where it can, and every shelf keeps its place. When
/// the focused shelf goes away (Downloads, once they are done), focus moves
/// to the shelf above it.
fn swap_shelves(mut shelves: Vec<Shelf>, item: &[usize], shelf: usize, replaced: impl Fn(Kind) -> bool, new: Vec<Shelf>) -> (Vec<Shelf>, Vec<usize>, usize) {
    // A shelf is known by its name and kind (a library may be called
    // "Next up" too), an item by its Jellyfin or Steam id (episodes of
    // one show share a title).
    let shelf_key = |shelf: &Shelf| (shelf.name.clone(), shelf.kind);
    let item_key = |item: &library::Item| match (&item.media, &item.game) {
        (Some(media), _) => media.id.clone(),
        (None, Some(game)) => game.id.clone(),
        (None, None) => item.title.clone(),
    };
    let focused_shelf = shelves.get(shelf).map(shelf_key);
    let focused_item = shelves.get(shelf).and_then(|focused| focused.items.get(*item.get(shelf)?)).map(item_key);
    let places: Vec<((String, Kind), usize)> = shelves.iter().zip(item).map(|(shelf, &item)| (shelf_key(shelf), item)).collect();

    shelves.retain(|shelf| !replaced(shelf.kind));
    // A shelf with nothing on it has nothing to focus (the home screen
    // reads `items[item]` of the focused shelf): never shown, wherever it
    // came from (a damaged or newer version's kept file, say).
    shelves.extend(new.into_iter().filter(|shelf| !shelf.items.is_empty()));
    // Stable, so shelves of one kind keep the order they came in.
    shelves.sort_by_key(|shelf| shelf.kind);

    let mut items: Vec<usize> = shelves
        .iter()
        .map(|shelf| {
            let place = places.iter().find(|(key, _)| *key == shelf_key(shelf)).map_or(0, |(_, item)| *item);
            place.min(shelf.items.len().saturating_sub(1))
        })
        .collect();
    let to = focused_shelf
        .and_then(|key| shelves.iter().position(|shelf| shelf_key(shelf) == key))
        .unwrap_or_else(|| shelf.saturating_sub(1).min(shelves.len() - 1));
    if let Some(index) = focused_item.and_then(|key| shelves[to].items.iter().position(|item| item_key(item) == key)) {
        items[to] = index;
    }
    (shelves, items, to)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_background_is_tried_again_later() {
        let start = Instant::now();
        let mut asks = HeroAsks::default();
        assert!(asks.ask("a", start));
        // Not twice while the first download runs.
        assert!(!asks.ask("a", start + Duration::from_secs(1)));
        asks.finish("a", false, start + Duration::from_secs(2));
        assert!(!asks.ask("a", start + Duration::from_secs(20)));
        assert!(asks.ask("a", start + Duration::from_secs(32)));
        asks.finish("a", true, start + Duration::from_secs(33));
        assert!(asks.0.is_empty());
        // Other items are not held up.
        assert!(asks.ask("b", start));
    }

    fn shelf(name: &str, kind: Kind, titles: &[&str]) -> Shelf {
        let items = titles
            .iter()
            .map(|title| library::Item { title: title.to_string(), ..library::search_tile("x") })
            .collect();
        Shelf { name: name.into(), items, kind, library: None }
    }

    fn names(shelves: &[Shelf]) -> Vec<&str> {
        shelves.iter().map(|shelf| shelf.name.as_str()).collect()
    }

    #[test]
    fn new_shelves_go_in_their_kinds_place_and_focus_stays_on_its_tile() {
        let shelves = vec![shelf("Home", Kind::Home, &["a", "b", "c"]), shelf("Games", Kind::GameLibrary, &["g1", "g2"])];
        // Focus on Home's "c"; Games on "g2".
        let lists = vec![shelf("Continue watching", Kind::Lists, &["e1", "e2"])];
        let (shelves, items, at) = swap_shelves(shelves, &[2, 1], 0, |kind| kind == Kind::Lists, lists);
        assert_eq!(names(&shelves), ["Home", "Continue watching", "Games"]);
        assert_eq!((at, items), (0, vec![2, 0, 1]));
    }

    #[test]
    fn a_refreshed_shelf_keeps_focus_on_the_same_tile_where_it_moved() {
        let shelves = vec![shelf("Home", Kind::Home, &["a"]), shelf("Next up", Kind::Lists, &["x", "y", "z"])];
        // "y" focused; the refresh puts a new episode in front of it.
        let fresh = vec![shelf("Next up", Kind::Lists, &["new", "x", "y", "z"])];
        let (shelves, items, at) = swap_shelves(shelves, &[0, 1], 1, |kind| kind == Kind::Lists, fresh);
        assert_eq!((at, shelves[at].items[items[at]].title.as_str()), (1, "y"));
        // Its tile gone, focus keeps its place, within the shelf.
        let fresh = vec![shelf("Next up", Kind::Lists, &["x"])];
        let (_, items, at) = swap_shelves(shelves, &items, at, |kind| kind == Kind::Lists, fresh);
        assert_eq!((at, items[at]), (1, 0));
    }

    #[test]
    fn when_the_focused_shelf_goes_focus_moves_to_the_one_above() {
        let shelves = vec![
            shelf("Home", Kind::Home, &["a", "b"]),
            shelf("Downloads", Kind::Games, &["d"]),
            shelf("Movies", Kind::Library, &["m"]),
        ];
        let (shelves, items, at) = swap_shelves(shelves, &[1, 0, 0], 1, |kind| kind == Kind::Games, Vec::new());
        assert_eq!(names(&shelves), ["Home", "Movies"]);
        assert_eq!((at, items[at]), (0, 1), "Home, still on its own tile");
    }

    #[test]
    fn a_shelf_with_nothing_on_it_is_never_shown() {
        // As a damaged or newer kept file could give: the focused shelf's
        // item is read at once, and an empty one would have none.
        let shelves = vec![shelf("Home", Kind::Home, &["a"]), shelf("Next up", Kind::Lists, &["n"])];
        let fresh = vec![shelf("Continue watching", Kind::Lists, &[]), shelf("Next up", Kind::Lists, &["n", "o"])];
        let (shelves, items, at) = swap_shelves(shelves, &[0, 1], 1, |kind| kind == Kind::Lists, fresh);
        assert_eq!(names(&shelves), ["Home", "Next up"]);
        assert_eq!((at, items[at]), (1, 1));
        for (shelf, item) in shelves.iter().zip(&items) {
            assert!(shelf.items.get(*item).is_some(), "{}", shelf.name);
        }
    }

    #[test]
    fn the_first_tiles_of_every_shelf_are_fetched_before_any_further_along() {
        let item = |id: &str| crate::jellyfin::media(&serde_json::json!({"Id": id, "Type": "Movie", "ImageTags": {"Primary": "tag"}}), None, false).unwrap();
        let shelf = |name: &str, ids: &[&str]| MediaShelf { name: name.into(), items: ids.iter().map(|id| item(id)).collect(), library: None };
        let mut kept = item("kept");
        kept.tile = Some("/kept.jpg".into());
        let mut shelves = vec![shelf("Anime", &["a1", "a2", "a3", "a4"]), shelf("Movies", &["m1"]), shelf("Shows", &["s1", "s2"])];
        shelves[0].items.insert(1, kept);
        let order: Vec<String> = missing_tiles(&shelves).into_iter().map(|media| media.id).collect();
        assert_eq!(order, ["a1", "m1", "s1", "s2", "a2", "a3", "a4"], "the kept one is left out");
        assert!(missing_tiles(&[]).is_empty());
    }
}
