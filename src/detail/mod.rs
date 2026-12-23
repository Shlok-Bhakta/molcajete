//! The details page for a show or a movie, opened from a Jellyfin tile: the
//! backdrop across the TV graded into black, the logo (or the title), a line
//! of facts, the overview and the play buttons. A show also gets a row of
//! seasons and a row of episodes for the chosen season.
//!
//! Everything is read from Jellyfin on background threads; the page shows at
//! once with what the tile already knew and fills in as answers arrive.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use gpui::{AnyElement, ObjectFit, Window, div, hsla, img, linear_color_stop, linear_gradient, prelude::*, px, rgb};

use crate::{
    input::Nav,
    motion::{self, Curve, Fading, Highlight, Presence, Tween, ease},
    jellyfin::{self, Details, Episode, Media, Session},
    sound::{self, Sound},
    spot::{self, Spot},
};

mod ahead;
mod coming;
mod missing;
mod marking;
mod trashing;
mod versions;
mod view;

pub use missing::is_missing;
use missing::is_sonarr_season;
pub use versions::Swap;
pub use view::View;
pub(crate) use versions::{PANEL_W, ROW, panel_row, side_panel};

pub use ahead::{READ_AHEAD_AFTER, read_ahead};

// Catppuccin Mocha, as on the home screen.
const TEXT: u32 = 0xcdd6f4;
const SUBTEXT: u32 = 0xa6adc8;
const OVERLAY: u32 = 0x6c7086;
const SURFACE: u32 = 0x45475a;
const LAVENDER: u32 = 0xb4befe;
const GREEN: u32 = 0xa6e3a1;

/// The page opens and closes through black, in two steps each. Opening:
/// a black layer fades in over whatever was behind, then the page fades up
/// out of the black. Closing runs the other way. Fading the whole page at
/// once would show the layers through each other (the home screen's words
/// through the page, and the edge of the backdrop as a vertical seam).
/// The black comes and goes quickly; the page itself takes a panel's time.
///
/// Where the picture behind the shelves is the page's own, as it is for most,
/// going to black and back to the same picture is a blink. It stays up
/// instead, and moves to its place on the page while the words on it change
/// over in the same two steps.
const BLACK_IN: Duration = Duration::from_millis(120);
const BLACK_OUT: Duration = Duration::from_millis(120);
/// The focused episode's name and overview fade in when it changes.
const MOVE_INFO: Duration = motion::QUICK;

/// Episode tiles: the picture inside is exactly 16:9, like the home tiles
/// (6 padding and 4 ring on each side around it).
const STILL_W: f32 = 360.;
const STILL_H: f32 = STILL_W * 9. / 16.;
const TILE_GAP: f32 = 24.;
const TILE_STEP: f32 = STILL_W + 20. + TILE_GAP;
/// Season tabs all have one width, so the row scrolls by whole tabs.
const TAB_W: f32 = 184.;
const TAB_STEP: f32 = TAB_W + 12.;
/// Tabs shown in full; the next one is dimmed to say there are more.
const TABS_SHOWN: usize = 8;

/// How long after a read that failed the page reads again.
const AGAIN: Duration = Duration::from_secs(5);

/// How many episode pictures download at once.
const STILL_FETCHERS: usize = 4;

/// Where the seasons row sits with the buttons focused (0) and with the
/// episodes focused (1), and how far below it the episode tiles start.
const SEASONS_TOP: (f32, f32) = (636., 318.);
const TILES_BELOW: (f32, f32) = (72., 262.);

/// News for an open page from its background threads. Each carries the
/// page number it was asked for, so answers for a closed page are dropped.
pub enum Update {
    /// The words and buttons, without the pictures. Boxed: the details
    /// are large and the other news small.
    Details(u64, Box<Details>),
    /// The logo and the backdrop, which come after the words.
    Art(u64, Option<(PathBuf, f32)>, Option<PathBuf>),
    /// The season whose episodes the details' own thread has asked for,
    /// as soon as it knew which.
    Season(u64, String),
    Episodes(u64, String, Vec<Episode>),
    Still(u64, String, Option<String>, PathBuf),
    Failed(u64, String),
    /// A season's episodes could not be read.
    SeasonFailed(u64, String, String),
    /// Time to read again what could not be read.
    Again(u64),
    /// The other versions of the item with this id, or why not.
    Versions(u64, String, Result<Box<crate::versions::Found>, String>),
    /// How the version on its way for this episode is doing.
    Coming(u64, String, crate::versions::Coming),
    /// What Sonarr has of the show (missing.rs), or why not.
    Schedule(u64, Result<Box<crate::schedule::Schedule>, String>),
}

/// What the home screen should do after a press on the page.
pub enum Action {
    None,
    Play(Box<Media>),
    /// Play it from the start, also if it is open and waiting.
    Again(Box<Media>),
    /// Nothing to go to: say why (no episodes, or not read yet).
    Say(&'static str),
    /// The same, in words made on the spot ("Comes out on Friday").
    Tell(String),
    /// Switch the show to English when it's out, or stop (english.rs):
    /// the home screen says so and has it looked at now.
    English { series: String, title: String, on: bool },
    /// Put this in the trash (asked and answered on the page).
    Trash(Box<crate::trash::Ask>),
    /// Mark this watched, or not (marking.rs).
    Mark(Box<jellyfin::Mark>),
    /// Take another version instead (chosen on the page).
    Swap(Box<versions::Swap>),
    /// Stream an episode not in the library and play it (watch.rs).
    Watch(crate::watch::What),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Row {
    Buttons,
    Seasons,
    Episodes,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Button {
    Resume,
    Play,
    FromStart,
    Episodes,
    Versions,
    Trash,
}

static PAGES: AtomicU64 = AtomicU64::new(1);

/// Whether A on this tile opens its page instead of playing it: shows and
/// seasons cannot be played as one thing, and a movie that is only "recently
/// added" is more likely to be looked at first.
pub fn opens_on_select(media: &Media, shelf: &str) -> bool {
    match media.kind.as_str() {
        "Series" | "Season" => true,
        "Movie" => shelf == "Recently added",
        _ => false,
    }
}

pub struct Detail {
    page: u64,
    /// When A or Y opened it, for `MOLCAJETE_TIMING`.
    opened_at: Instant,
    session: Session,
    send: Arc<dyn Fn(Update) + Send + Sync>,
    opened: Media,
    details: Option<Details>,
    /// When the details arrived, and when their logo and backdrop did, for
    /// fading them in.
    arrived_at: Option<Instant>,
    art_at: Option<Instant>,
    /// The season whose episodes were asked for as the page opened, before
    /// the details said which season to show.
    early_season: Option<String>,
    /// How far the episode row has faded in after it changed (episodes
    /// arriving, another season chosen), and the season row it replaced
    /// (its id, scroll and focused episode) fading out underneath.
    row_shown: Tween,
    leaving_row: Option<(String, f32, usize, Tween)>,
    /// The episode whose name and overview are shown above the row, and
    /// since when, for fading them in when it changes.
    info_key: Option<String>,
    info_at: Instant,
    failed: Option<String>,
    /// Seasons whose episodes could not be read (until read again).
    season_failed: RefCell<HashSet<String>>,
    /// Whether what could not be read is about to be read again.
    trying: bool,
    /// The chosen season, as an index into `details.seasons`.
    season: usize,
    /// Episodes by season id, kept as they arrive so going back to a season
    /// shows it at once.
    episodes: HashMap<String, Vec<Episode>>,
    /// The seasons read on this page, pictures and all (a season read ahead
    /// has only its list, from the cache).
    loaded: RefCell<HashSet<String>>,
    row: Row,
    button: usize,
    episode: usize,
    /// Whether focus in the episode row has been placed for this season yet.
    placed: bool,
    /// The black under the page, and the page coming up out of it.
    under: Presence,
    shown: Presence,
    closing: bool,
    /// The picture stays up while the page opens or closes; and whether that
    /// is still to be decided, on the first frame of either.
    stays: bool,
    deciding: bool,
    /// Where that picture is: 0 as behind the shelves, 1 as on the page.
    place: Tween,
    /// The focus ring, fading from spot to spot.
    ring: Highlight<(Row, usize)>,
    /// 0 with the buttons focused, 1 with the seasons or episodes focused:
    /// the episodes rise up and the overview steps aside.
    lift: Tween,
    tiles_scroll: Tween,
    tabs_scroll: Tween,
    /// "Move it to the trash?", while it is asked.
    asking: Fading<trashing::Asking>,
    /// X's menu, and the list of other versions, while up.
    menu: Fading<versions::Menu>,
    versions: Fading<versions::Panel>,
    /// Episodes swapped for another version, until it is in (coming.rs);
    /// what the watcher asks about; whether it is running; and whether the
    /// page is still there, for the watcher to stop.
    coming: Vec<coming::OnTheWay>,
    /// Where each swap's version is, until the swap has started.
    places: Vec<(String, crate::versions::Place)>,
    watched: Arc<std::sync::Mutex<Vec<(String, crate::versions::Place)>>>,
    watching: Arc<std::sync::atomic::AtomicBool>,
    alive: Arc<std::sync::atomic::AtomicBool>,
    /// What Sonarr has of the show: its missing episodes (missing.rs).
    schedule: Option<crate::schedule::Schedule>,
}

/// Whether two files hold the same. Jellyfin gives one picture other tags in
/// other lists, so it is kept under two names.
fn same_file(a: &Path, b: &Path) -> bool {
    let size = |path: &Path| std::fs::metadata(path).map(|file| file.len()).ok();
    a == b || (size(a).is_some() && size(a) == size(b) && matches!((std::fs::read(a), std::fs::read(b)), (Ok(a), Ok(b)) if a == b))
}

impl Drop for Detail {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
    }
}

impl Detail {
    pub fn open(session: Session, opened: Media, send: impl Fn(Update) + Send + Sync + 'static) -> Detail {
        let now = Instant::now();
        let cached = jellyfin::cached_details(&session, &opened);
        let mut place = Tween::new(0., BLACK_IN + motion::ENTER);
        place.glide_at(1., now, BLACK_IN + motion::ENTER, Curve::EASE_OUT);
        let mut page = Detail {
            page: PAGES.fetch_add(1, Ordering::Relaxed),
            opened_at: now,
            session,
            send: Arc::new(send),
            opened,
            details: None,
            arrived_at: None,
            art_at: None,
            early_season: None,
            row_shown: Tween::new(1., motion::ENTER),
            leaving_row: None,
            info_key: None,
            info_at: now,
            failed: None,
            season_failed: RefCell::default(),
            trying: false,
            season: 0,
            episodes: HashMap::new(),
            loaded: RefCell::default(),
            row: Row::Buttons,
            button: 0,
            episode: 0,
            placed: false,
            under: Presence::entering_at(BLACK_IN, BLACK_OUT, now),
            // Up out of the black once the black is solid.
            shown: Presence::entering_at(motion::ENTER, motion::LEAVE, now + BLACK_IN),
            closing: false,
            stays: false,
            deciding: true,
            place,
            ring: Highlight::at((Row::Buttons, 0), motion::QUICK),
            lift: Tween::new(0., motion::SLIDE),
            tiles_scroll: Tween::new(0., motion::SLIDE),
            tabs_scroll: Tween::new(0., motion::SLIDE),
            asking: Fading::default(),
            menu: Fading::default(),
            versions: Fading::default(),
            coming: Vec::new(),
            places: Vec::new(),
            watched: Arc::default(),
            watching: Arc::default(),
            alive: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            schedule: None,
        };
        match cached {
            // Opened before: shown at once as it was, and read again behind it.
            Some(details) => {
                let (logo, backdrop) = (details.logo.clone(), details.backdrop.clone());
                page.update(Update::Details(page.page, Box::new(details)));
                page.update(Update::Art(page.page, logo, backdrop));
            }
            // An episode or a season says which season to show, so its
            // episodes are asked for alongside the details.
            None => {
                let season = match page.opened.kind.as_str() {
                    "Season" => Some(page.opened.id.clone()),
                    "Episode" => page.opened.season_id.clone(),
                    _ => None,
                };
                if let Some(season) = season {
                    page.show_cached_season(&season);
                    page.load_season(season.clone(), Duration::ZERO);
                    page.early_season = Some(season);
                }
            }
        }
        // A show's own tile does not say which season to show: the details'
        // thread asks for its episodes as soon as it knows.
        let ask_season = page.details.is_none() && page.early_season.is_none();
        page.load_details(Duration::ZERO, ask_season);
        if page.is_series() {
            page.load_schedule(Duration::ZERO);
        }
        page
    }

    /// False once B has been pressed and the page is fading away.
    pub fn is_open(&self) -> bool {
        !self.closing
    }

    /// True once the page has finished fading away after B. Until then it
    /// still covers the screen and takes the presses, so a quick B then A
    /// cannot reach the shelf underneath.
    pub fn is_gone(&self) -> bool {
        self.closing && self.under.gone_at(Instant::now())
    }

    /// Closes the page as B on its buttons would.
    pub fn close_now(&mut self) {
        self.close(Instant::now());
    }

    /// Starts closing: the page goes back into the black from wherever it
    /// has got to, then the black goes. B halfway through opening turns
    /// it around.
    fn close(&mut self, now: Instant) {
        self.closing = true;
        // Turned around halfway, it goes back the way it came.
        self.deciding |= !self.under.moving_at(now) && !self.shown.moving_at(now);
        self.place.glide_at(0., now, motion::LEAVE + BLACK_OUT, Curve::EASE_OUT);
        let page_gone = self.shown.hide_at(now);
        // While the black is still coming, the page has not started: the
        // black turns around at once.
        let black_from = if self.under.moving_at(now) { now } else { page_gone };
        self.under.hide_at(black_from);
    }

    /// How opaque the black under the page is, and how opaque the black laid
    /// over the page is: (1, 0) while the page is fully shown.
    fn blacks(&self, now: Instant) -> (f32, f32) {
        (self.under.value_at(now), 1. - self.shown.value_at(now))
    }

    /// Reads everything again, after something was watched from the page.
    /// Jellyfin takes a moment to settle the new position.
    pub fn refresh(&self) {
        self.load_details(Duration::from_secs(2), false);
        if let Some(season) = self.season_id() {
            self.load_season(season, Duration::from_secs(2));
        }
        if self.is_series() {
            self.load_schedule(Duration::from_secs(2));
        }
    }

    /// What it was opened for, as its tile had it.
    pub fn opened(&self) -> &Media {
        &self.opened
    }

    /// An episode starts over the page, the next one after another among
    /// them: focus goes along to it, into the next season too, so that is
    /// where the page is once the video is left. Nobody sees it move.
    pub fn follow(&mut self, media: &Media) {
        let Some(details) = self.details.as_ref().filter(|_| media.series_id.is_some() && media.series_id == self.series_id()) else { return };
        // By the lists it is in, the one shown first: a folder's episodes can
        // be of several seasons.
        let listed = |season: &jellyfin::Season| self.episodes.get(&season.id).is_some_and(|list| list.iter().any(|episode| episode.media.id == media.id));
        let shown = details.seasons.get(self.season).filter(|season| listed(season)).map(|_| self.season);
        let found = shown.or_else(|| details.seasons.iter().position(listed));
        // A list not read yet: by its season's folder, and of several in one
        // folder by the number.
        let number = season_in(media.which());
        let of = |season: &&jellyfin::Season| media.season_id.as_deref().is_some_and(|id| season.is(id));
        let numbered = || details.seasons.iter().position(|season| of(&season) && season.number == number);
        let Some(season) = found.or_else(numbered).or_else(|| details.seasons.iter().position(|season| of(&season))) else { return };
        if season != self.season {
            self.season = season;
            (self.episode, self.placed, self.leaving_row) = (0, false, None);
            if let Some(season) = self.season_id() {
                self.show_cached_season(&season);
                if !self.loaded.borrow().contains(&season) {
                    self.load_season(season, Duration::ZERO);
                }
            }
            self.read_next_seasons();
        }
        if let Some(at) = self.current_episodes().iter().position(|episode| episode.media.id == media.id) {
            (self.episode, self.placed) = (at, true);
        }
        self.tiles_scroll.jump(self.tiles_offset());
        self.tabs_scroll.jump(self.tabs_offset());
    }

    /// Reads the details. With `ask_season`, the season the details choose
    /// has its episodes asked for as soon as it is known (`Update::Season`).
    fn load_details(&self, delay: Duration, ask_season: bool) {
        let (page, session, opened, send) = (self.page, self.session.clone(), self.opened.clone(), self.send.clone());
        let series = self.series_id();
        std::thread::spawn(move || {
            std::thread::sleep(delay);
            // The words first, so Play works while the pictures download.
            let words = |details: &Details| send(Update::Details(page, Box::new(details.clone())));
            let season = |season: &str| {
                if let (true, Some(series)) = (ask_season, series) {
                    send(Update::Season(page, season.to_string()));
                    fetch_season(page, session.clone(), series, season.to_string(), Duration::ZERO, send.clone());
                }
            };
            send(match jellyfin::details(&session, &opened, words, season) {
                Ok(details) => Update::Art(page, details.logo, details.backdrop),
                Err(error) => Update::Failed(page, error),
            });
        });
    }

    /// After a read that failed: again in a moment, for as long as it does
    /// and the page is up, so a Jellyfin that starts late or a network that
    /// was gone for a minute fills it in by itself.
    fn try_again(&mut self) {
        if std::mem::replace(&mut self.trying, true) {
            return;
        }
        let (page, send) = (self.page, self.send.clone());
        std::thread::spawn(move || {
            std::thread::sleep(AGAIN);
            send(Update::Again(page));
        });
    }

    /// What failed and is on the page, read again. It goes on saying that it
    /// failed until there is something to show.
    fn read_failed_again(&mut self) {
        self.trying = false;
        if self.failed.is_some() && self.details.is_none() {
            self.load_details(Duration::ZERO, self.early_season.is_none());
        }
        let season = self.season_id().or_else(|| self.early_season.clone());
        if let (Some(season), Some(series)) = (season.filter(|season| self.season_failed.borrow().contains(season)), self.series_id()) {
            fetch_season(self.page, self.session.clone(), series, season, Duration::ZERO, self.send.clone());
        }
    }

    fn load_season(&self, season: String, delay: Duration) {
        // Only Sonarr has it: its episodes are made from Sonarr's list.
        if is_sonarr_season(&season) {
            return;
        }
        let Some(series) = self.series_id() else { return };
        self.loaded.borrow_mut().insert(season.clone());
        self.season_failed.borrow_mut().remove(&season);
        fetch_season(self.page, self.session.clone(), series, season, delay, self.send.clone());
    }

    /// Puts in a season's episodes as last read, if they were and the page
    /// has none for it yet: shown at once while they are read again.
    fn show_cached_season(&mut self, season: &str) {
        if !self.episodes.contains_key(season)
            && let Some(list) = jellyfin::cached_episodes(&self.session, season)
        {
            // A list from before is no answer to a read that just failed.
            let failed = self.season_failed.borrow().contains(season);
            self.update(Update::Episodes(self.page, season.to_string(), list));
            if failed {
                self.season_failed.borrow_mut().insert(season.to_string());
            }
        }
    }

    /// Reads ahead the episodes of the seasons on either side of the chosen
    /// one, so moving to them shows their episodes at once.
    fn read_next_seasons(&self) {
        let (Some(details), Some(series)) = (&self.details, self.series_id()) else { return };
        let around = [self.season.checked_sub(1), Some(self.season + 1)];
        for season in around.into_iter().flatten().filter_map(|index| details.seasons.get(index)) {
            if self.episodes.contains_key(&season.id) || is_sonarr_season(&season.id) || jellyfin::has_cached_episodes(&self.session, &season.id) {
                continue;
            }
            let (session, series, season) = (self.session.clone(), series.clone(), season.id.clone());
            std::thread::spawn(move || {
                let _ = jellyfin::episodes(&session, &series, &season);
            });
        }
    }

    fn series_id(&self) -> Option<String> {
        series_of(&self.opened)
    }

    fn season_id(&self) -> Option<String> {
        self.details.as_ref()?.seasons.get(self.season).map(|season| season.id.clone())
    }

    fn is_series(&self) -> bool {
        match &self.details {
            Some(details) => details.series,
            None => matches!(self.opened.kind.as_str(), "Series" | "Season" | "Episode"),
        }
    }

    /// What the episode row says while it has no tiles.
    fn empty_row_note(&self) -> &'static str {
        let season = self.season_id();
        let season = season.as_deref();
        row_note(self.details.is_some(), self.failed.is_some(), season.is_some_and(|id| self.season_failed.borrow().contains(id)), season.map(|id| self.episodes.contains_key(id)))
    }

    fn current_episodes(&self) -> &[Episode] {
        self.season_id().and_then(|id| self.episodes.get(&id)).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn update(&mut self, update: Update) {
        crate::timing::note(|| {
            let what = match &update {
                Update::Details(..) => "details".to_string(),
                Update::Art(..) => "art".to_string(),
                Update::Season(_, season) => format!("season {season} asked"),
                Update::Episodes(_, season, list) => format!("episodes {season} ({})", list.len()),
                Update::Still(_, id, ..) => format!("still {id}"),
                Update::Failed(_, error) => format!("failed {error}"),
                Update::SeasonFailed(_, season, error) => format!("season {season} failed {error}"),
                Update::Again(_) => "again".to_string(),
                Update::Versions(_, id, found) => format!("versions {id} {}", if found.is_ok() { "found" } else { "failed" }),
                Update::Coming(_, id, state) => format!("coming {id} {state:?}"),
                Update::Schedule(_, schedule) => format!("schedule {}", if schedule.is_ok() { "read" } else { "failed" }),
            };
            format!("page +{:.0} ms {what}", crate::timing::ms(self.opened_at))
        });
        match update {
            Update::Details(page, mut details) if page == self.page => {
                let first = self.details.is_none();
                // The pictures come separately (`Art`); keep those shown.
                if let Some(old) = &self.details {
                    details.logo = old.logo.clone();
                    details.backdrop = old.backdrop.clone();
                }
                if first {
                    self.arrived_at = Some(Instant::now());
                    self.season = details
                        .season_id
                        .as_ref()
                        .and_then(|id| details.seasons.iter().position(|season| &season.id == id))
                        .unwrap_or(0);
                } else {
                    // Keep the season being looked at, found by id.
                    let current = self.season_id();
                    self.season = current
                        .and_then(|id| details.seasons.iter().position(|season| season.id == id))
                        .unwrap_or(0);
                }
                self.failed = None;
                self.details = Some(*details);
                // Read again: Sonarr's own seasons go back in.
                self.add_sonarr_seasons();
                if first && let Some(season) = self.season_id() {
                    if self.episodes.contains_key(&season) {
                        // Asked for as the page opened, and already in.
                        self.show_episodes(true);
                    } else {
                        self.show_cached_season(&season);
                    }
                    if self.early_season.as_ref() != Some(&season) {
                        self.load_season(season, Duration::ZERO);
                    }
                    self.read_next_seasons();
                }
                self.button = self.button.min(self.buttons().len().saturating_sub(1));
                self.tabs_scroll.set(self.tabs_offset());
            }
            Update::Art(page, logo, backdrop) if page == self.page => {
                // The tile's copy, if it is the same picture: it is decoded
                // already, and stays up while the page comes and goes.
                let tiles = self.opened.hero.clone();
                let backdrop = backdrop.map(|path| tiles.filter(|tiles| same_file(tiles, &path)).unwrap_or(path));
                if let Some(details) = &mut self.details {
                    if details.logo != logo || details.backdrop != backdrop {
                        self.art_at = Some(Instant::now());
                    }
                    details.logo = logo;
                    details.backdrop = backdrop;
                }
            }
            Update::Season(page, season) if page == self.page && self.details.is_none() => {
                self.loaded.borrow_mut().insert(season.clone());
                self.early_season = Some(season);
            }
            Update::Episodes(page, season, mut list) if page == self.page => {
                self.keep_coming(&season, &mut list);
                self.fill_in(&season, &mut list);
                // Keep pictures already fetched for these episodes.
                if let Some(old) = self.episodes.get(&season) {
                    for episode in &mut list {
                        // Not one replaced on the server since (another tag).
                        if let Some(same) = old.iter().find(|other| other.media.id == episode.media.id)
                            && same.still.is_some()
                            && episode.still.is_none()
                            && same.media.still_tag == episode.media.still_tag
                        {
                            episode.still = same.still.clone();
                        }
                    }
                }
                let current = self.season_id().as_deref() == Some(season.as_str());
                let fresh = !self.episodes.contains_key(&season);
                self.season_failed.borrow_mut().remove(&season);
                self.episodes.insert(season, list);
                if current {
                    self.show_episodes(fresh);
                }
            }
            Update::Still(page, id, tag, path) if page == self.page => {
                for list in self.episodes.values_mut() {
                    if let Some(episode) = list.iter_mut().find(|episode| episode.media.id == id && episode.media.still_tag == tag) {
                        episode.still = Some(path.clone());
                    }
                }
            }
            Update::Failed(page, error) if page == self.page => {
                self.failed = Some(error);
                if self.details.is_none() {
                    self.try_again();
                }
            }
            Update::SeasonFailed(page, season, _) if page == self.page => {
                self.season_failed.borrow_mut().insert(season);
                self.try_again();
            }
            Update::Again(page) if page == self.page => self.read_failed_again(),
            Update::Versions(page, id, found) if page == self.page => self.versions_arrived(&id, found),
            Update::Coming(page, id, state) if page == self.page => self.coming_news(&id, state),
            Update::Schedule(page, schedule) if page == self.page => self.schedule_arrived(schedule),
            _ => {}
        }
    }

    /// Puts in the chosen season's episodes once they are in: the row fades
    /// in when they are `fresh`, and focus is placed the first time.
    fn show_episodes(&mut self, fresh: bool) {
        if fresh {
            self.row_shown.jump(0.);
            self.row_shown.set(1.);
        }
        if !self.placed {
            self.episode = self.start_episode();
            self.placed = true;
        }
        self.episode = self.episode.min(self.current_episodes().len().saturating_sub(1));
        self.tiles_scroll.set(self.tiles_offset());
    }

    /// Where focus starts in a season's episodes: the one Play would start,
    /// else the first not yet watched, else the first.
    fn start_episode(&self) -> usize {
        start_at(self.current_episodes(), self.details.as_ref())
    }

    /// What Play and Resume start, with how much of it is left when known.
    /// Before the details are in, a movie or episode tile plays itself, but
    /// only when it came with its chapters or preview pictures: library and
    /// search tiles are read without them (they are slow to list), and the
    /// details' own reading of the item, a moment later, has them.
    fn up_next(&self) -> Option<(Media, Option<&Episode>)> {
        match &self.details {
            Some(details) => details.up_next.as_ref().map(|next| (next.media.clone(), Some(next))),
            None => (matches!(self.opened.kind.as_str(), "Movie" | "Episode")
                && (!self.opened.chapters.is_empty() || self.opened.trickplay.is_some()))
            .then(|| (self.opened.clone(), None)),
        }
    }

    fn buttons(&self) -> Vec<Button> {
        let mut buttons = Vec::new();
        if let Some((media, _)) = self.up_next() {
            if media.resume_ticks > 0 {
                buttons.extend([Button::Resume, Button::FromStart]);
            } else {
                buttons.push(Button::Play);
            }
        }
        if self.is_series() && self.details.is_some() {
            buttons.push(Button::Episodes);
        }
        if self.details.as_ref().is_some_and(|details| !details.series) {
            buttons.push(Button::Versions);
        }
        if self.details.is_some() {
            buttons.push(Button::Trash);
        }
        buttons
    }

    /// The rows focus can move through, top to bottom.
    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        if !self.buttons().is_empty() {
            rows.push(Row::Buttons);
        }
        if self.details.as_ref().is_some_and(|details| details.seasons.len() > 1) {
            rows.push(Row::Seasons);
        }
        if !self.current_episodes().is_empty() {
            rows.push(Row::Episodes);
        }
        rows
    }

    fn index(&self) -> usize {
        match self.row {
            Row::Buttons => self.button,
            Row::Seasons => self.season,
            Row::Episodes => self.episode,
        }
    }

    pub fn nav(&mut self, nav: Nav) -> Action {
        if self.closing {
            return Action::None;
        }
        if self.menu.is_some() {
            return self.menu_nav(nav);
        }
        if self.versions.is_some() {
            return self.versions_nav(nav);
        }
        if self.asking.is_some() {
            return self.asking_nav(nav);
        }
        let rows = self.rows();
        // The row focus is in can disappear (a season with no episodes).
        if !rows.contains(&self.row)
            && let Some(first) = rows.first()
        {
            self.row = *first;
        }
        let before = (self.row, self.index());
        let season_before = self.season;
        let at = rows.iter().position(|row| *row == self.row).unwrap_or(0);
        match nav {
            Nav::Left | Nav::Right => {
                let step = |index: usize, count: usize| {
                    if nav == Nav::Left { index.saturating_sub(1) } else { (index + 1).min(count.saturating_sub(1)) }
                };
                match self.row {
                    Row::Buttons => self.button = step(self.button, self.buttons().len()),
                    Row::Seasons => {
                        let count = self.details.as_ref().map_or(0, |details| details.seasons.len());
                        self.season = step(self.season, count);
                    }
                    Row::Episodes => self.episode = step(self.episode, self.current_episodes().len()),
                }
            }
            // LB and RB: the season before or after, from any row.
            Nav::Jump { on } => {
                let count = self.details.as_ref().map_or(0, |details| details.seasons.len());
                self.season = if on { (self.season + 1).min(count.saturating_sub(1)) } else { self.season.saturating_sub(1) };
            }
            Nav::Up => {
                if let Some(row) = rows.get(at.saturating_sub(1)) {
                    self.row = *row;
                }
            }
            Nav::Down => {
                if let Some(row) = rows.get(at + 1) {
                    self.row = *row;
                }
            }
            Nav::Select => match self.row {
                Row::Buttons => match self.buttons().get(self.button) {
                    Some(Button::Resume | Button::Play) => {
                        if let Some((media, _)) = self.up_next() {
                            return Action::Play(Box::new(media));
                        }
                    }
                    Some(Button::FromStart) => {
                        if let Some((mut media, _)) = self.up_next() {
                            media.resume_ticks = 0;
                            return Action::Again(Box::new(media));
                        }
                    }
                    Some(Button::Episodes) if rows.contains(&Row::Episodes) => {
                        self.row = Row::Episodes;
                        sound::play(Sound::Select);
                    }
                    // No episodes to go to: says why rather than nothing.
                    Some(Button::Episodes) => {
                        sound::play(Sound::Bump);
                        return Action::Say(self.empty_row_note());
                    }
                    Some(Button::Trash) => return self.ask_to_trash(self.trash_target()),
                    Some(Button::Versions) => {
                        if let Some(ask) = self.trash_target() {
                            return self.open_versions(ask);
                        }
                    }
                    None => {}
                },
                Row::Seasons => {
                    if rows.contains(&Row::Episodes) {
                        self.row = Row::Episodes;
                        sound::play(Sound::Select);
                    } else {
                        sound::play(Sound::Bump);
                        return Action::Say(self.empty_row_note());
                    }
                }
                Row::Episodes => {
                    if let Some(episode) = self.current_episodes().get(self.episode) {
                        if self.on_the_way(&episode.media.id).is_some() {
                            sound::play(Sound::Bump);
                            return Action::Say("Still on its way: it plays here once it is in");
                        }
                        if let Some(missing) = episode.missing {
                            return self.missing_pressed(missing);
                        }
                        return Action::Play(Box::new(episode.media.clone()));
                    }
                }
            },
            // B from the seasons or the episodes goes back up to the buttons;
            // B on the buttons closes the page.
            Nav::Back if self.row != Row::Buttons && rows.contains(&Row::Buttons) => {
                sound::play(Sound::Back);
                self.row = Row::Buttons;
            }
            Nav::Back => {
                sound::play(Sound::Back);
                self.close(Instant::now());
                return Action::None;
            }
            Nav::Secondary => return self.open_menu(),
            _ => {}
        }

        self.moved(before, season_before, Some(nav));
        Action::None
    }

    /// The focus went from `before` to where it is now, or the season chosen
    /// is another, by `nav` or a click: shows it.
    fn moved(&mut self, before: (Row, usize), season_before: usize, nav: Option<Nav>) {
        if self.season != season_before {
            let now = Instant::now();
            let old = self.details.as_ref().and_then(|details| details.seasons.get(season_before)).map(|season| season.id.clone());
            let (old_scroll, old_episode) = (self.tiles_scroll.value_at(now), self.episode);
            self.placed = false;
            self.episode = 0;
            if let Some(season) = self.season_id() {
                self.show_cached_season(&season);
                // Read again (and its pictures fetched) unless it was read
                // on this page already.
                if self.current_episodes().is_empty() || !self.loaded.borrow().contains(&season) {
                    self.load_season(season, Duration::ZERO);
                }
            }
            self.read_next_seasons();
            if !self.current_episodes().is_empty() {
                self.episode = self.start_episode();
                self.placed = true;
            }
            // The new season's row fades in in place over the old one fading
            // out, rather than sliding across from where the old one was.
            // Going back to the season still fading out turns it around.
            self.tiles_scroll.jump(self.tiles_offset());
            let showing = self.row_shown.value_at(now);
            let back = self
                .leaving_row
                .take()
                .filter(|(id, _, _, shown)| Some(id) == self.season_id().as_ref() && shown.moving_at(now));
            let from = match back {
                Some((_, scroll, episode, shown)) if !self.current_episodes().is_empty() => {
                    self.episode = episode.min(self.current_episodes().len() - 1);
                    self.placed = true;
                    self.tiles_scroll.jump(scroll);
                    self.tiles_scroll.set_at(self.tiles_offset(), now);
                    shown.value_at(now)
                }
                _ => 0.,
            };
            self.leaving_row = old.map(|id| {
                let mut shown = Tween::new(showing, motion::LEAVE);
                shown.glide_at(0., now, motion::LEAVE.mul_f32(showing), Curve::EASE_IN);
                (id, old_scroll, old_episode, shown)
            });
            self.row_shown = Tween::new(from, motion::ENTER);
            self.row_shown.glide_at(1., now, motion::ENTER.mul_f32(1. - from), Curve::EASE_OUT);
        }
        let after = (self.row, self.index());
        if after != before && nav != Some(Nav::Back) {
            sound::play(if after.0 != before.0 { Sound::Shelf } else { Sound::Move });
        } else if self.season != season_before {
            // LB or RB, with focus somewhere else.
            sound::play(Sound::Move);
        } else if after == before && matches!(nav, Some(Nav::Left | Nav::Right | Nav::Up | Nav::Down | Nav::Jump { .. })) {
            // An end: it says so, as everywhere else.
            sound::play(Sound::Bump);
        }
        self.lift.set(if self.row == Row::Buttons { 0. } else { 1. });
        self.tiles_scroll.set(self.tiles_offset());
        self.tabs_scroll.set(self.tabs_offset());
    }

    /// Puts the focus on what the mouse clicked: whether A is to be pressed
    /// on it then.
    pub fn point(&mut self, spot: Spot) -> bool {
        if let Some(menu) = self.menu.as_mut() {
            return matches!(spot, Spot::Row(row) if menu.point(row));
        }
        if let Some(panel) = self.versions.as_mut() {
            return matches!(spot, Spot::Row(row) if panel.point(row));
        }
        if let Some(asking) = self.asking.as_mut() {
            return matches!(spot, Spot::Row(row) if asking.point(row));
        }
        let (before, season_before) = ((self.row, self.index()), self.season);
        match spot {
            Spot::Button(at) if at < self.buttons().len() => (self.row, self.button) = (Row::Buttons, at),
            Spot::Season(at) if at < self.details.as_ref().map_or(0, |details| details.seasons.len()) => (self.row, self.season) = (Row::Seasons, at),
            Spot::Episode(at) if at < self.current_episodes().len() => (self.row, self.episode) = (Row::Episodes, at),
            _ => return false,
        }
        self.moved(before, season_before, None);
        // A season chosen shows its episodes; that is all there is to it.
        !matches!(spot, Spot::Season(_))
    }

    /// The wheel over the seasons or the episodes: the focus goes there.
    pub fn point_row(&mut self, spot: Spot) {
        let row = match spot {
            Spot::Season(_) => Row::Seasons,
            Spot::Episode(_) => Row::Episodes,
            _ => return,
        };
        if self.panel().is_none() && self.row != row && self.rows().contains(&row) {
            let before = (self.row, self.index());
            self.row = row;
            self.moved(before, self.season, None);
        }
    }

    /// How far the episode row is scrolled: the focused tile stays second
    /// from the left once there are tiles before it.
    fn tiles_offset(&self) -> f32 {
        let count = self.current_episodes().len();
        let first = self.episode.saturating_sub(1).min(count.saturating_sub(4));
        first as f32 * TILE_STEP
    }

    fn tabs_offset(&self) -> f32 {
        let count = self.details.as_ref().map_or(0, |details| details.seasons.len());
        let first = self.season.saturating_sub(3).min(count.saturating_sub(TABS_SHOWN));
        first as f32 * TAB_STEP
    }

    /// How focused one spot is, 0 to 1: the new one rings in while the old
    /// one fades out.
    fn focus(&self, row: Row, index: usize) -> f32 {
        self.ring.now((row, index))
    }
}

/// Where focus starts in a season's episodes: the one Play would start,
/// else the first not yet watched (of those in the library), else the first.
fn start_at(list: &[Episode], details: Option<&Details>) -> usize {
    let next = details.and_then(|details| details.up_next.as_ref()).map(|next| next.media.id.as_str());
    list.iter()
        .position(|episode| Some(episode.media.id.as_str()) == next)
        .or_else(|| list.iter().position(|episode| !episode.played && episode.missing.is_none()))
        .unwrap_or(0)
}

/// What an empty episode row says: whether the details are in or failed,
/// whether the chosen season failed, and whether its episodes are in (`None`
/// for a show without seasons).
fn row_note(details: bool, details_failed: bool, season_failed: bool, read: Option<bool>) -> &'static str {
    match read {
        _ if !details && details_failed => "Could not read the episodes",
        None if details => "No episodes",
        _ if season_failed => "Could not read the episodes",
        Some(true) => "No episodes in this season",
        _ => "Loading episodes",
    }
}

/// The season in an episode's line, "S2:E1  ·  Its Name".
fn season_in(line: &str) -> Option<u64> {
    line.strip_prefix('S')?.split_once(":E")?.0.parse().ok()
}

/// The show a tile belongs to, or the show itself.
fn series_of(media: &Media) -> Option<String> {
    match media.kind.as_str() {
        "Series" => Some(media.id.clone()),
        _ => media.series_id.clone(),
    }
}

/// Reads a season's episodes for page `page`, then their pictures, a few
/// at a time in order along the row: each picture is a round trip to the
/// server.
fn fetch_season(page: u64, session: Session, series: String, season: String, delay: Duration, send: Arc<dyn Fn(Update) + Send + Sync>) {
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        let episodes = match jellyfin::episodes(&session, &series, &season) {
            Ok(episodes) => episodes,
            Err(error) => return send(Update::SeasonFailed(page, season, error)),
        };
        let wanted: Vec<jellyfin::Media> = episodes.iter().map(|episode| episode.media.clone()).collect();
        send(Update::Episodes(page, season, episodes));
        let queue = std::sync::Mutex::new(wanted.into_iter());
        std::thread::scope(|scope| {
            for _ in 0..STILL_FETCHERS {
                scope.spawn(|| {
                    while let Some(episode) = queue.lock().ok().and_then(|mut queue| queue.next()) {
                        if let Some(path) = jellyfin::still(&session, &episode) {
                            send(Update::Still(page, episode.id, episode.still_tag, path));
                        }
                    }
                });
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::jellyfin::{Details, Episode};

    pub(super) fn media(kind: &str, id: &str, series: Option<&str>) -> Media {
        let mut item = json!({ "Id": id, "Type": kind, "Name": id });
        if let Some(series) = series {
            item["SeriesId"] = json!(series);
        }
        crate::jellyfin::media(&item, None, false).unwrap()
    }

    fn episode(id: &str, played: bool) -> Episode {
        Episode {
            media: media("Episode", id, Some("show")),
            season_number: Some(1),
            number: None,
            name: id.into(),
            overview: String::new(),
            runtime_ticks: 0,
            played,
            still: None,
            audio: Vec::new(),
            missing: None,
        }
    }

    #[test]
    fn an_empty_row_says_why() {
        // Before the details: still loading, unless they failed.
        assert_eq!(row_note(false, false, false, None), "Loading episodes");
        assert_eq!(row_note(false, true, false, None), "Could not read the episodes");
        // A show without seasons, or a season read empty, is not loading.
        assert_eq!(row_note(true, false, false, None), "No episodes");
        assert_eq!(row_note(true, false, false, Some(true)), "No episodes in this season");
        assert_eq!(row_note(true, false, false, Some(false)), "Loading episodes");
        // Only the season that failed says so.
        assert_eq!(row_note(true, false, true, Some(false)), "Could not read the episodes");
    }

    pub(super) fn details(up_next: Option<Episode>) -> Details {
        Details {
            title: "Show".into(),
            series: true,
            overview: String::new(),
            facts: Vec::new(),
            rating: None,
            logo: None,
            backdrop: None,
            seasons: Vec::new(),
            up_next,
            season_id: None,
            seen: Default::default(),
        }
    }

    #[test]
    fn a_press_opens_a_page_for_a_show_or_season_and_plays_anything_else() {
        assert!(opens_on_select(&media("Series", "s", None), "Continue watching"));
        assert!(opens_on_select(&media("Season", "s1", Some("s")), "Shows"));
        assert!(!opens_on_select(&media("Episode", "e", Some("s")), "Continue watching"));
        // A movie only "recently added" is likelier to be looked at first.
        assert!(opens_on_select(&media("Movie", "m", None), "Recently added"));
        assert!(!opens_on_select(&media("Movie", "m", None), "Continue watching"));
    }

    #[test]
    fn focus_starts_on_what_play_starts_else_the_first_unwatched() {
        let list = [episode("e1", true), episode("e2", true), episode("e3", false), episode("e4", false)];
        // What Play would start, even before an unwatched one.
        assert_eq!(start_at(&list, Some(&details(Some(episode("e4", false))))), 3);
        // Play starts something in another season: the first not watched.
        assert_eq!(start_at(&list, Some(&details(Some(episode("x9", false))))), 2);
        assert_eq!(start_at(&list, None), 2);
        // All watched, or nothing yet: the first.
        assert_eq!(start_at(&[episode("e1", true)], None), 0);
        assert_eq!(start_at(&[], None), 0);
    }

    #[test]
    fn the_page_goes_along_as_the_next_episode_starts_by_itself() {
        let session = Session { token: String::new(), user_id: String::new() };
        let mut page = Detail::open(session, media("Series", "show", None), |_| {});
        let season = |id: &str| crate::jellyfin::Season { id: id.into(), name: id.into(), ..Default::default() };
        let mut shown = details(Some(episode("e1", false)));
        shown.seasons = vec![season("s1"), season("s2")];
        let number = page.page;
        page.update(Update::Details(number, Box::new(shown)));
        page.update(Update::Episodes(number, "s1".into(), vec![episode("e1", false), episode("e2", false)]));
        page.update(Update::Episodes(number, "s2".into(), vec![episode("f1", true), episode("f2", false)]));
        let plays = |id: &str, season: &str, series: &str| {
            let mut next = media("Episode", id, Some(series));
            next.season_id = Some(season.into());
            next
        };
        assert_eq!((page.season, page.episode), (0, 0));
        page.follow(&plays("e2", "s1", "show"));
        assert_eq!((page.season, page.episode), (0, 1));
        // Into the next season.
        page.follow(&plays("f1", "s2", "show"));
        assert_eq!((page.season, page.episode), (1, 0));
        // Another show's changes nothing here.
        page.follow(&plays("e2", "s1", "other"));
        assert_eq!((page.season, page.episode), (1, 0));
        // Two seasons in one folder, neither read yet: by the number.
        let mut shown = details(Some(episode("e1", false)));
        shown.seasons = [1, 2].map(|number| jellyfin::Season { number: Some(number), folders: vec!["both".into()], ..season(&format!("n{number}")) }).into();
        page.update(Update::Details(number, Box::new(shown)));
        page.season = 0;
        let mut next = plays("g1", "both", "show");
        next.line = "S2:E1  ·  Again".into();
        page.follow(&next);
        assert_eq!(page.season, 1);
    }

    #[test]
    fn one_picture_under_two_names_is_the_same() {
        let folder = std::env::temp_dir().join(format!("molcajete-same-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = |name: &str, words: &str| {
            let path = folder.join(name);
            std::fs::write(&path, words).unwrap();
            path
        };
        let (tile, page, other) = (file("m-tag1.jpg", "helmet"), file("m-tag2.jpg", "helmet"), file("m-tag3.jpg", "sponge"));
        let found = (same_file(&tile, &tile), same_file(&tile, &page), same_file(&tile, &other), same_file(&tile, &folder.join("gone.jpg")));
        let _ = std::fs::remove_dir_all(&folder);
        assert_eq!(found, (true, true, false, false));
    }

    #[test]
    fn a_tile_belongs_to_its_show() {
        assert_eq!(series_of(&media("Series", "show", None)).as_deref(), Some("show"));
        assert_eq!(series_of(&media("Episode", "e1", Some("show"))).as_deref(), Some("show"));
        assert_eq!(series_of(&media("Movie", "m", None)), None);
    }
}
