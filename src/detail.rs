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
    path::PathBuf,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use gpui::{AnyElement, ObjectFit, Window, div, hsla, img, linear_color_stop, linear_gradient, prelude::*, px, rgb};

use crate::{
    input::Nav,
    motion::{self, Curve, Highlight, Presence, Tween, ease},
    jellyfin::{self, Details, Episode, Media, Session},
    sound::{self, Sound},
};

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
const TABS_SHOWN: usize = 7;

/// How many episode pictures download at once.
const STILL_FETCHERS: usize = 4;

/// How long focus rests on a tile before its page is read ahead.
pub const READ_AHEAD_AFTER: Duration = Duration::from_millis(400);
/// How many episode pictures are read ahead, from the episode focus starts
/// on: about a screen's width of the row.
const STILLS_AHEAD: usize = 5;

/// Where the seasons row sits with the buttons focused (0) and with the
/// episodes focused (1), and how far below it the episode tiles start.
const SEASONS_TOP: (f32, f32) = (668., 318.);
const TILES_BELOW: (f32, f32) = (72., 262.);

/// News for an open page from its background threads. Each carries the
/// page number it was asked for, so answers for a closed page are dropped.
pub enum Update {
    /// The words and buttons, without the pictures.
    Details(u64, Details),
    /// The logo and the backdrop, which come after the words.
    Art(u64, Option<(PathBuf, f32)>, Option<PathBuf>),
    /// The season whose episodes the details' own thread has asked for,
    /// as soon as it knew which.
    Season(u64, String),
    Episodes(u64, String, Vec<Episode>),
    Still(u64, String, PathBuf),
    Failed(u64, String),
}

/// What the home screen should do after a press on the page.
pub enum Action {
    None,
    Play(Media),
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
    /// The focus ring, fading from spot to spot.
    ring: Highlight<(Row, usize)>,
    /// 0 with the buttons focused, 1 with the seasons or episodes focused:
    /// the episodes rise up and the overview steps aside.
    lift: Tween,
    tiles_scroll: Tween,
    tabs_scroll: Tween,
}

impl Detail {
    pub fn open(session: Session, opened: Media, send: impl Fn(Update) + Send + Sync + 'static) -> Detail {
        let now = Instant::now();
        let cached = jellyfin::cached_details(&session, &opened);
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
            ring: Highlight::at((Row::Buttons, 0), motion::QUICK),
            lift: Tween::new(0., motion::SLIDE),
            tiles_scroll: Tween::new(0., motion::SLIDE),
            tabs_scroll: Tween::new(0., motion::SLIDE),
        };
        match cached {
            // Opened before: shown at once as it was, and read again behind it.
            Some(details) => {
                let (logo, backdrop) = (details.logo.clone(), details.backdrop.clone());
                page.update(Update::Details(page.page, details));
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

    /// Starts closing: the page goes back into the black from wherever it
    /// has got to, then the black goes. B halfway through opening turns
    /// it around.
    fn close(&mut self, now: Instant) {
        self.closing = true;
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
    }

    /// Reads the details. With `ask_season`, the season the details choose
    /// has its episodes asked for as soon as it is known (`Update::Season`).
    fn load_details(&self, delay: Duration, ask_season: bool) {
        let (page, session, opened, send) = (self.page, self.session.clone(), self.opened.clone(), self.send.clone());
        let series = self.series_id();
        std::thread::spawn(move || {
            std::thread::sleep(delay);
            // The words first, so Play works while the pictures download.
            let words = |details: &Details| send(Update::Details(page, details.clone()));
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

    fn load_season(&self, season: String, delay: Duration) {
        let Some(series) = self.series_id() else { return };
        self.loaded.borrow_mut().insert(season.clone());
        fetch_season(self.page, self.session.clone(), series, season, delay, self.send.clone());
    }

    /// Puts in a season's episodes as last read, if they were and the page
    /// has none for it yet: shown at once while they are read again.
    fn show_cached_season(&mut self, season: &str) {
        if !self.episodes.contains_key(season)
            && let Some(list) = jellyfin::cached_episodes(&self.session, season)
        {
            self.update(Update::Episodes(self.page, season.to_string(), list));
        }
    }

    /// Reads ahead the episodes of the seasons on either side of the chosen
    /// one, so moving to them shows their episodes at once.
    fn read_next_seasons(&self) {
        let (Some(details), Some(series)) = (&self.details, self.series_id()) else { return };
        let around = [self.season.checked_sub(1), Some(self.season + 1)];
        for season in around.into_iter().flatten().filter_map(|index| details.seasons.get(index)) {
            if self.episodes.contains_key(&season.id) || jellyfin::has_cached_episodes(&self.session, &season.id) {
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
                Update::Still(_, id, _) => format!("still {id}"),
                Update::Failed(_, error) => format!("failed {error}"),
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
                self.details = Some(details);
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
                // Keep pictures already fetched for these episodes.
                if let Some(old) = self.episodes.get(&season) {
                    for episode in &mut list {
                        if let Some(same) = old.iter().find(|other| other.media.id == episode.media.id)
                            && same.still.is_some()
                        {
                            episode.still = same.still.clone();
                        }
                    }
                }
                let current = self.season_id().as_deref() == Some(season.as_str());
                let fresh = !self.episodes.contains_key(&season);
                self.episodes.insert(season, list);
                if current {
                    self.show_episodes(fresh);
                }
            }
            Update::Still(page, id, path) if page == self.page => {
                for list in self.episodes.values_mut() {
                    if let Some(episode) = list.iter_mut().find(|episode| episode.media.id == id) {
                        episode.still = Some(path.clone());
                    }
                }
            }
            Update::Failed(page, error) if page == self.page => self.failed = Some(error),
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
                            return Action::Play(media);
                        }
                    }
                    Some(Button::FromStart) => {
                        if let Some((mut media, _)) = self.up_next() {
                            media.resume_ticks = 0;
                            return Action::Play(media);
                        }
                    }
                    Some(Button::Episodes) => {
                        if rows.contains(&Row::Episodes) {
                            self.row = Row::Episodes;
                            sound::play(Sound::Select);
                        }
                    }
                    None => {}
                },
                Row::Seasons => {
                    if rows.contains(&Row::Episodes) {
                        self.row = Row::Episodes;
                        sound::play(Sound::Select);
                    }
                }
                Row::Episodes => {
                    if let Some(episode) = self.current_episodes().get(self.episode) {
                        return Action::Play(episode.media.clone());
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
            _ => {}
        }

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
        if after != before && nav != Nav::Back {
            sound::play(if after.0 != before.0 { Sound::Shelf } else { Sound::Move });
        }
        self.lift.set(if self.row == Row::Buttons { 0. } else { 1. });
        self.tiles_scroll.set(self.tiles_offset());
        self.tabs_scroll.set(self.tabs_offset());
        Action::None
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

    /// The page, or `None` once it has faded away after B.
    pub fn view(&mut self, window: &mut Window, k: f32, dx: f32, dy: f32) -> Option<AnyElement> {
        if self.is_gone() {
            return None;
        }
        let now = Instant::now();
        // Focus that moved without a press (the episode placed once the
        // episodes arrive) fades there too.
        if !self.closing {
            self.ring.focus_at((self.row, self.index()), now);
        }
        let (under, over) = self.blacks(now);
        let black = hsla(0., 0., 0., 1.);
        let clear = hsla(0., 0., 0., 0.);
        let transition = self.under.moving_at(now) || self.shown.moving_at(now);
        let info_key = self.current_episodes().get(self.episode).map(|episode| episode.media.id.clone());
        if info_key != self.info_key {
            self.info_key = info_key;
            self.info_at = now;
        }
        // Until the black under it is solid, only the black is drawn.
        if under < 1. {
            window.request_animation_frame();
            return Some(div().absolute().top_0().left_0().size_full().bg(black.opacity(under)).into_any_element());
        }
        let arrived = self.arrived_at.map_or(1., |at| ease(at, motion::ENTER));
        let art_shown = self.art_shown();
        let animating = transition
            || arrived < 1.
            || art_shown < 1.
            || self.row_shown.moving()
            || self.info_at.elapsed() < MOVE_INFO
            || self.leaving_row.as_ref().is_some_and(|(_, _, _, shown)| shown.moving())
            || self.ring.moving_at(now)
            || self.lift.moving()
            || self.tiles_scroll.moving()
            || self.tabs_scroll.moving();
        if animating {
            window.request_animation_frame();
        }
        let u = |x: f32| px(x * k);
        let lift = self.lift.now();
        let series = self.is_series();

        let backdrop = self.details.as_ref().and_then(|details| details.backdrop.clone()).or_else(|| self.opened.hero.clone());
        // The picture fills the right of the screen, like the home screen's,
        // and is graded into black towards the words on the left and the
        // episodes along the bottom. It dims further while the episodes are up.
        let art = div()
            .absolute()
            .right(u(-24. - dx * 0.5))
            .top(u(-16. + dy * 0.5))
            .w(u(1560.))
            .h(u(1112.))
            // The page's own picture fades in over the tile's, and one layer
            // of black over both dims them.
            .children(self.opened.hero.clone().filter(|hero| art_shown < 1. && backdrop.as_ref() != Some(hero)).map(|path| {
                img(path).absolute().size_full().object_fit(ObjectFit::Cover)
            }))
            .children(backdrop.map(|path| {
                let fade = if self.opened.hero.as_ref() == Some(&path) { 1. } else { art_shown };
                img(path).absolute().size_full().object_fit(ObjectFit::Cover).opacity(fade)
            }))
            .child(div().absolute().size_full().bg(black.opacity(0.1 + 0.4 * lift)))
            .child(div().absolute().top_0().left_0().w(u(1100.)).h_full().bg(linear_gradient(
                90.,
                linear_color_stop(black, 0.),
                linear_color_stop(clear, 1.),
            )))
            .child(div().absolute().top_0().left_0().w(u(620.)).h_full().bg(linear_gradient(
                90.,
                linear_color_stop(black, 0.),
                linear_color_stop(clear, 1.),
            )))
            .child(div().absolute().bottom_0().left_0().w_full().h(u(if series { 760. } else { 560. })).bg(linear_gradient(
                0.,
                linear_color_stop(black, 0.18),
                linear_color_stop(clear, 1.),
            )));

        let page = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .overflow_hidden()
            .bg(black)
            .child(art)
            .child(self.header(k, dx, dy, lift, arrived));
        let page = if series { page.child(self.lower(k, dx, dy, lift)) } else { page };
        // The page fades up out of black (and back into it) under one even
        // layer of black, so nothing on it shows through anything else.
        let page = page.when(over > 0., |page| {
            page.child(div().absolute().top_0().left_0().size_full().bg(black.opacity(over)))
        });
        Some(page.into_any_element())
    }

    /// How far the logo and backdrop have faded in since they arrived, which
    /// is after the words.
    fn art_shown(&self) -> f32 {
        self.art_at.map_or(1., |at| ease(at, motion::ENTER))
    }

    /// Logo or title, facts, overview and buttons.
    fn header(&self, k: f32, dx: f32, dy: f32, lift: f32, arrived: f32) -> AnyElement {
        let u = |x: f32| px(x * k);
        let details = self.details.as_ref();
        let series = self.is_series();
        // On a show's page the logo shrinks a little when the episodes come up.
        let scale = 1. - 0.38 * lift;
        let title: AnyElement = match details.and_then(|details| details.logo.clone()) {
            Some((logo, aspect)) => {
                let w = (190. * aspect).min(640.) * scale;
                img(logo).w(u(w)).h(u(w / aspect)).object_fit(ObjectFit::Contain).opacity(self.art_shown()).into_any_element()
            }
            None => div()
                .max_w(u(1200.))
                .line_clamp(2)
                .line_height(gpui::relative(1.3))
                .text_size(u(88. * scale))
                .text_color(rgb(TEXT))
                .child(details.map_or(self.opened.title.clone(), |details| details.title.clone()))
                .into_any_element(),
        };

        let dot = || div().text_color(rgb(OVERLAY)).child("·");
        let mut facts = div().flex().items_center().gap(u(16.)).text_size(u(28.)).text_color(rgb(SUBTEXT));
        if let Some(details) = details {
            if let Some(rating) = &details.rating {
                facts = facts.child(
                    div()
                        .px(u(10.))
                        .rounded(u(8.))
                        .border_2()
                        .border_color(rgb(OVERLAY))
                        .text_size(u(22.))
                        .child(rating.clone()),
                );
            }
            for (index, fact) in details.facts.iter().enumerate() {
                if index > 0 {
                    facts = facts.child(dot());
                }
                facts = facts.child(div().whitespace_nowrap().child(fact.clone()));
            }
        }
        let facts = facts.opacity(arrived);

        let overview = details.map(|details| details.overview.clone()).filter(|text| !text.is_empty());
        let message = self.failed.as_ref().filter(|_| self.details.is_none()).map(|error| format!("Could not read the details: {error}"));
        let words = div()
            .max_w(u(900.))
            .line_clamp(4)
            .text_ellipsis()
            .line_height(gpui::relative(1.25))
            .text_size(u(29.))
            .text_color(rgb(TEXT))
            .opacity(arrived * 0.92)
            .children(overview.or(message));

        let buttons = div().flex().gap(u(20.)).children(self.buttons().into_iter().enumerate().map(|(index, button)| {
            self.button_view(button, self.focus(Row::Buttons, index), k)
        }));

        // The overview and buttons step aside when the episodes come up.
        let rest = div()
            .flex()
            .flex_col()
            .gap(u(22.))
            .relative()
            .top(u(-40. * lift))
            .opacity(1. - lift)
            .child(words)
            .child(div().pt(u(12.)).child(buttons));

        let column = div()
            .absolute()
            .left(u(96. + dx))
            .w(u(1500.))
            .flex()
            .flex_col()
            .gap(u(22.))
            .child(title)
            .child(facts)
            .child(rest);
        // A show's page starts at the top, leaving room for its episodes; a
        // movie's sits low on the screen, over the darker part of the picture.
        let column = if series { column.top(u(64. + dy)) } else { column.bottom(u(150. - dy)) };
        column.into_any_element()
    }

    fn button_view(&self, button: Button, focus: f32, k: f32) -> AnyElement {
        let u = |x: f32| px(x * k);
        let next = self.up_next();
        let episode = next.as_ref().and_then(|(_, episode)| *episode);
        let code = episode.map(Episode::code).filter(|code| !code.is_empty());
        let (label, note): (&str, Option<String>) = match button {
            Button::Resume => (
                "Resume",
                match (code, episode.and_then(Episode::left)) {
                    (Some(code), Some(left)) => Some(format!("{code}  ·  {} left", jellyfin::duration(left))),
                    (None, Some(left)) => Some(format!("{} left", jellyfin::duration(left))),
                    (code, None) => code,
                },
            ),
            Button::Play => ("Play", code),
            Button::FromStart => ("Play from the start", None),
            Button::Episodes => ("Episodes", None),
        };
        let lavender: gpui::Hsla = rgb(LAVENDER).into();
        let rest: gpui::Hsla = rgb(SURFACE).into();
        let ring = if focus > 0.01 { lavender.opacity(focus) } else { rest };
        div()
            .flex()
            .items_center()
            .gap(u(14.))
            .h(u(76.))
            .px(u(34.))
            .rounded(u(38.))
            .border_4()
            .border_color(ring)
            .bg(hsla(0., 0., 0., 0.55))
            .opacity(0.7 + 0.3 * focus)
            .children(matches!(button, Button::Resume | Button::Play | Button::FromStart).then(|| {
                img(icon("play")).size(u(26.)).flex_none()
            }))
            .child(div().text_size(u(32.)).text_color(rgb(TEXT)).whitespace_nowrap().child(label))
            .children(note.map(|note| div().text_size(u(25.)).text_color(rgb(SUBTEXT)).whitespace_nowrap().child(note)))
            .into_any_element()
    }

    /// Seasons, the focused episode's words, and the episode row.
    fn lower(&self, k: f32, dx: f32, dy: f32, lift: f32) -> AnyElement {
        let u = |x: f32| px(x * k);
        let top = SEASONS_TOP.0 + (SEASONS_TOP.1 - SEASONS_TOP.0) * lift;
        let tiles_top = TILES_BELOW.0 + (TILES_BELOW.1 - TILES_BELOW.0) * lift;
        let seasons = self.details.as_ref().map(|details| details.seasons.as_slice()).unwrap_or(&[]);
        let lavender: gpui::Hsla = rgb(LAVENDER).into();
        let clear = hsla(0., 0., 0., 0.);

        let tabs_scroll = self.tabs_scroll.now();
        let tabs = div()
            .absolute()
            .top_0()
            .left(u(-tabs_scroll))
            .flex()
            .gap(u(TAB_STEP - TAB_W))
            .children(seasons.iter().enumerate().map(|(index, season)| {
                let chosen = index == self.season;
                let focus = self.focus(Row::Seasons, index);
                // Tabs past either end of the shown ones fade out.
                let place = (index as f32 * TAB_STEP - tabs_scroll) / TAB_STEP;
                let shown = if place < 0. {
                    (1. + place).max(0.)
                } else {
                    (1. - (place - (TABS_SHOWN as f32 - 1.)) * 0.75).clamp(0., 1.)
                };
                div()
                    .flex_none()
                    .opacity(shown)
                    .w(u(TAB_W))
                    .h(u(54.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(u(27.))
                    .border_4()
                    .border_color(if focus > 0.01 { lavender.opacity(focus) } else { clear })
                    .text_size(u(29.))
                    .text_color(rgb(if chosen { TEXT } else { SUBTEXT }))
                    .whitespace_nowrap()
                    .child(season.name.clone())
                    // The chosen season is underlined when focus is elsewhere.
                    .child(
                        div()
                            .absolute()
                            .bottom(u(4.))
                            .w(u(56.))
                            .h(u(3.))
                            .rounded_full()
                            .bg(if chosen { lavender.opacity(1. - focus) } else { clear }),
                    )
            }));
        // A show with one season just names it.
        let tabs = div()
            .absolute()
            .top_0()
            .left_0()
            .w(u(1760.))
            .h(u(60.))
            .overflow_hidden()
            .opacity(if seasons.len() > 1 { 1. } else { 0.8 } * self.arrived_at.map_or(0., |at| ease(at, motion::ENTER)))
            .child(tabs);

        let list = self.current_episodes();
        let focused = list.get(self.episode);
        let info = focused.map(|episode| {
            let mut line = vec![];
            if episode.runtime_ticks > 0 {
                line.push(jellyfin::duration(episode.runtime_ticks / 10_000_000));
            }
            if let Some(left) = episode.left() {
                line.push(format!("{} left", jellyfin::duration(left)));
            } else if episode.played {
                line.push("Watched".into());
            }
            div()
                .absolute()
                .top(u(76.))
                .left_0()
                .w(u(1300.))
                .flex()
                .flex_col()
                .gap(u(6.))
                .opacity(lift * ease(self.info_at, MOVE_INFO))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(u(18.))
                        .child(div().flex_none().text_size(u(30.)).text_color(rgb(LAVENDER)).child(episode.code()))
                        .child(div().min_w_0().truncate().text_size(u(40.)).text_color(rgb(TEXT)).child(episode.name.clone()))
                        .child(div().flex_none().text_size(u(26.)).text_color(rgb(SUBTEXT)).child(line.join("  ·  "))),
                )
                .child(
                    div()
                        .max_w(u(1000.))
                        .line_clamp(3)
                        .text_ellipsis()
                        .line_height(gpui::relative(1.22))
                        .text_size(u(27.))
                        .text_color(rgb(SUBTEXT))
                        .child(episode.overview.clone()),
                )
        });

        let in_row = self.row == Row::Episodes;
        // A row of tiles scrolled to `scroll`; `current` is the season
        // chosen, the other one fading out after a season change.
        let strip = |list: &[Episode], scroll: f32, current: bool| {
            // Only the tiles that can be on screen are drawn.
            let start = ((scroll / TILE_STEP).floor().max(0.) as usize).saturating_sub(1);
            div().absolute().top_0().left(u(start as f32 * TILE_STEP - scroll)).flex().gap(u(TILE_GAP)).children(
                list.iter().enumerate().skip(start).take(7).map(|(index, episode)| {
                    let focus = if current { self.focus(Row::Episodes, index) } else { 0. };
                    // A tile scrolling off the left fades instead of hanging
                    // in the margin.
                    let edge = ((index as f32 * TILE_STEP - scroll) / (TILE_STEP * 0.5) + 1.).clamp(0., 1.);
                    self.tile(episode, focus, in_row && current, edge, k)
                }),
            )
        };
        let tiles = strip(list, self.tiles_scroll.now(), true);
        let old_row = self.leaving_row.as_ref().and_then(|(id, scroll, _, shown)| {
            let shown = shown.now();
            let list = self.episodes.get(id).filter(|_| shown > 0.)?;
            Some(div().absolute().top_0().left_0().size_full().opacity(shown).child(strip(list, *scroll, false)))
        });
        let row: AnyElement = if list.is_empty() {
            let note = if self.failed.is_some() { "Could not read the episodes" } else { "Loading episodes" };
            div().absolute().top(u(20.)).left(u(8.)).text_size(u(28.)).text_color(rgb(OVERLAY)).child(note).into_any_element()
        } else {
            tiles.into_any_element()
        };
        let row = div()
            .absolute()
            .top(u(tiles_top))
            .left_0()
            .w(u(1880.))
            .h(u(STILL_H + 20. + 80.))
            .children(old_row)
            .child(div().absolute().top_0().left_0().size_full().opacity(self.row_shown.now()).child(row));

        div()
            .absolute()
            .left(u(96. + dx))
            .top(u(top + dy))
            .w(u(1824.))
            .h(u(1080. - top))
            .child(tabs)
            .children(info)
            .child(row)
            .into_any_element()
    }

    fn tile(&self, episode: &Episode, focus: f32, in_row: bool, edge: f32, k: f32) -> AnyElement {
        let u = |x: f32| px(x * k);
        let lavender: gpui::Hsla = rgb(LAVENDER).into();
        let face = match &episode.still {
            Some(still) => div()
                .size_full()
                .overflow_hidden()
                .rounded(u(14.))
                .child(img(still.clone()).size_full().rounded(u(14.)).object_fit(ObjectFit::Fill)),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded(u(14.))
                .border_2()
                .border_color(rgb(SURFACE))
                .text_size(u(56.))
                .text_color(rgb(OVERLAY))
                .child(episode.number.map(|n| n.to_string()).unwrap_or_default()),
        };
        let face = div()
            .relative()
            .size_full()
            .child(face)
            .children(episode.progress().map(|done| {
                div()
                    .absolute()
                    .bottom(u(10.))
                    .left(u(12.))
                    .right(u(12.))
                    .h(u(6.))
                    .rounded_full()
                    .bg(hsla(0., 0., 0., 0.7))
                    .child(div().h_full().w(gpui::relative(done.max(0.03))).rounded_full().bg(rgb(LAVENDER)))
            }))
            .children(episode.played.then(|| {
                div()
                    .absolute()
                    .top(u(10.))
                    .right(u(10.))
                    .size(u(36.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(hsla(0., 0., 0., 0.75))
                    .border_2()
                    .border_color(rgb(GREEN))
                    .child(img(icon("tick")).size(u(20.)))
            }));
        let name = match episode.number {
            Some(number) => format!("{number}. {}", episode.name),
            None => episode.name.clone(),
        };
        let brightness = if in_row { 0.55 + 0.45 * focus } else { 0.6 };
        div()
            .flex_none()
            .w(u(STILL_W + 20.))
            .flex()
            .flex_col()
            .gap(u(8.))
            .opacity(brightness * edge)
            .child(
                div()
                    .w(u(STILL_W + 20.))
                    .h(u(STILL_H + 20.))
                    .p(u(6.))
                    .rounded(u(20.))
                    .border_4()
                    .border_color(if focus > 0.01 { lavender.opacity(focus) } else { hsla(0., 0., 0., 0.) })
                    .child(face),
            )
            .child(
                div()
                    .px(u(8.))
                    .truncate()
                    .text_size(u(27.))
                    .text_color(rgb(if focus > 0.5 { TEXT } else { SUBTEXT }))
                    .child(name),
            )
            .into_any_element()
    }
}

/// Small line drawings, written once into the cache as SVG (the font has
/// no tick or play sign, and GPUI draws SVG files like pictures).
/// Where focus starts in a season's episodes: the one Play would start,
/// else the first not yet watched, else the first.
fn start_at(list: &[Episode], details: Option<&Details>) -> usize {
    let next = details.and_then(|details| details.up_next.as_ref()).map(|next| next.media.id.as_str());
    list.iter()
        .position(|episode| Some(episode.media.id.as_str()) == next)
        .or_else(|| list.iter().position(|episode| !episode.played))
        .unwrap_or(0)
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
            Err(error) => return send(Update::Failed(page, error)),
        };
        let ids: Vec<String> = episodes.iter().map(|episode| episode.media.id.clone()).collect();
        send(Update::Episodes(page, season, episodes));
        let queue = std::sync::Mutex::new(ids.into_iter());
        std::thread::scope(|scope| {
            for _ in 0..STILL_FETCHERS {
                scope.spawn(|| {
                    while let Some(id) = queue.lock().ok().and_then(|mut queue| queue.next()) {
                        if let Some(path) = jellyfin::still(&session, &id) {
                            send(Update::Still(page, id, path));
                        }
                    }
                });
            }
        });
    });
}

/// Reads ahead the page `media` would open, a show's chosen season and the
/// first of its episode pictures, so that opening it shows it whole at
/// once (see `jellyfin::cached_details`). Once per tile until something is
/// watched; the page still reads everything again when it opens.
pub fn read_ahead(session: &Session, media: &Media) {
    static READING: OnceLock<std::sync::Mutex<HashSet<String>>> = OnceLock::new();
    let reading = || READING.get_or_init(Default::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let read = jellyfin::cached_details(session, media).is_some_and(|details| {
        details.season_id.as_ref().is_none_or(|season| jellyfin::has_cached_episodes(session, season))
    });
    if read || !reading().insert(media.id.clone()) {
        return;
    }
    let (session, media) = (session.clone(), media.clone());
    std::thread::spawn(move || {
        let started = Instant::now();
        let series = series_of(&media);
        // The season's episodes are read as soon as the season is known
        // (from the tile, or once the details know what Play starts), not
        // after the details' pictures.
        let read_season = |season: &str| {
            let (session, series, id) = (session.clone(), series.clone(), season.to_string());
            (season.to_string(), std::thread::spawn(move || jellyfin::episodes(&session, series.as_deref()?, &id).ok()))
        };
        let mut episodes = match media.kind.as_str() {
            "Season" => Some(read_season(&media.id)),
            "Episode" => media.season_id.as_deref().map(read_season),
            _ => None,
        };
        let details = jellyfin::details(&session, &media, |_| {}, |season| {
            episodes.get_or_insert_with(|| read_season(season));
        });
        if let Ok(details) = details {
            // The season the page will show, should it not be the one the
            // tile said (an episode whose own lookup failed, say).
            let episodes = match (episodes, details.season_id.as_deref()) {
                (Some((season, reading)), Some(chosen)) if season == chosen => reading.join().ok().flatten(),
                (_, Some(chosen)) => read_season(chosen).1.join().ok().flatten(),
                (_, None) => None,
            };
            if let Some(episodes) = episodes {
                let start = start_at(&episodes, Some(&details));
                for episode in episodes.iter().skip(start.saturating_sub(1)).take(STILLS_AHEAD).filter(|episode| episode.still.is_none()) {
                    jellyfin::still(&session, &episode.media.id);
                }
            }
        }
        crate::timing::note(|| format!("read ahead {} in {:.0} ms", media.title, crate::timing::ms(started)));
        reading().remove(&media.id);
    });
}

fn icon(name: &str) -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    let dir = DIR.get_or_init(|| {
        let dir = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join(".cache/molcajete/icons");
        let _ = std::fs::create_dir_all(&dir);
        let icons = [
            (
                "play",
                format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96" viewBox="0 0 24 24"><path d="M7 4.5v15l12-7.5z" fill="#{TEXT:06x}" stroke="#{TEXT:06x}" stroke-width="1.5" stroke-linejoin="round"/></svg>"##),
            ),
            (
                "tick",
                format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96" viewBox="0 0 24 24"><path d="M4.5 12.5l5 5 10-11" fill="none" stroke="#{GREEN:06x}" stroke-width="3" stroke-linecap="round" stroke-linejoin="round"/></svg>"##),
            ),
        ];
        for (name, svg) in icons {
            let path = dir.join(format!("{name}.svg"));
            if std::fs::read_to_string(&path).ok().as_deref() != Some(svg.as_str()) {
                let _ = std::fs::write(&path, svg);
            }
        }
        dir
    });
    dir.join(format!("{name}.svg"))
}
