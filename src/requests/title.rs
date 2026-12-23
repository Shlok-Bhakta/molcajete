//! A title's own page, opened over the tabs with A on any poster or
//! request: what it is, where it stands, watching it (a show episode by
//! episode, streamed in a minute: watch.rs), downloading it (a show by its
//! seasons), saying yes or no to a request that is waiting, its download as
//! it goes, and a row of what is like it, each of which opens the same way.
//! B goes back to where it was opened from.

use std::collections::HashMap;

use super::*;
use crate::watch::{self, What};
use discover::{Episode, Season};

pub const OPEN: Duration = motion::ENTER;
pub const CLOSE: Duration = motion::LEAVE;
/// Seasons and similar posters that fit across the page.
pub const SEASONS_ACROSS: usize = 9;
pub const LIKE_ACROSS: usize = 10;
pub const EPISODES_ACROSS: usize = 5;
/// How often Jellyseerr is asked to look at Jellyfin again while a title's
/// page waits for it to arrive.
const LOOK_EVERY: Duration = Duration::from_secs(10);
/// How long after a page that could not be read it is read again.
pub(super) const AGAIN: Duration = Duration::from_secs(5);
/// Title pages open over one another (a similar title's, then one like
/// that): past this many the oldest goes.
const DEEPEST: usize = 12;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Row {
    Buttons,
    Seasons,
    Episodes,
    Like,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Button {
    /// Streams it and plays it: a movie, or a show's first episode out in
    /// the season chosen. There in a minute, nothing kept on disk.
    Watch,
    Request,
    Open,
    Approve,
    Decline,
    Downloads,
}

pub struct TitlePage {
    pub id: u64,
    /// What the list it was opened from knew, drawn until the rest comes.
    pub brief: Found,
    pub info: Option<Info>,
    pub failed: Option<String>,
    pub similar: Vec<Found>,
    pub row: Row,
    pub button: usize,
    pub season: usize,
    pub seasons_first: usize,
    pub seasons_scroll: Tween,
    pub like: usize,
    pub like_first: usize,
    pub like_scroll: Tween,
    /// The seasons ticked to be asked for.
    pub chosen: Vec<u64>,
    /// Each season's episodes, as they are read.
    pub episodes: HashMap<u64, Result<Vec<Episode>, String>>,
    pub episode: usize,
    pub episodes_first: usize,
    pub episodes_scroll: Tween,
    /// A request or a decision is on its way.
    pub busy: bool,
    /// The tag that has this kind of title streamed, where there is one.
    pub stream: Option<u64>,
    /// When Jellyseerr was last asked to look at Jellyfin for it.
    looked_at: Instant,
    pub opened: Instant,
    pub closing: Option<Instant>,
    pub moved_at: Instant,
    /// When its wide picture arrived, to fade it in.
    pub art_at: Option<Instant>,
    /// When it was last read, so a waiting one is not read too often.
    read_at: Instant,
}

/// A title known only by its id (a request whose details are not read yet).
pub fn unknown(kind: MediaType, tmdb_id: u64) -> Found {
    Found { tmdb_id, kind, title: String::new(), year: None, overview: String::new(), poster: None, backdrop: None, rating: None, genres: Vec::new(), state: State::New, jellyfin_id: None }
}

impl TitlePage {
    fn new(id: u64, brief: Found) -> TitlePage {
        let now = Instant::now();
        TitlePage {
            id,
            brief,
            info: None,
            failed: None,
            similar: Vec::new(),
            row: Row::Buttons,
            button: 0,
            season: 0,
            seasons_first: 0,
            seasons_scroll: Tween::new(0., motion::SLIDE),
            like: 0,
            like_first: 0,
            like_scroll: Tween::new(0., motion::SLIDE),
            chosen: Vec::new(),
            episodes: HashMap::new(),
            episode: 0,
            episodes_first: 0,
            episodes_scroll: Tween::new(0., motion::SLIDE),
            busy: false,
            stream: None,
            looked_at: now,
            opened: now,
            closing: None,
            moved_at: now - MOVE_TIME,
            art_at: None,
            read_at: now,
        }
    }

    pub fn key(&self) -> Key {
        self.brief.key()
    }

    pub fn is_gone(&self) -> bool {
        self.closing.is_some_and(|at| at.elapsed() >= CLOSE)
    }

    pub fn animating(&self) -> bool {
        self.opened.elapsed() < OPEN
            || self.closing.is_some()
            || self.moved_at.elapsed() < MOVE_TIME
            || self.art_at.is_some_and(|at| at.elapsed() < motion::CROSSFADE)
            || self.seasons_scroll.moving()
            || self.like_scroll.moving()
            || self.episodes_scroll.moving()
    }

    /// Where it stands: as its own page read it, else as the list said.
    pub fn state(&self) -> State {
        self.info.as_ref().map_or(self.brief.state, |info| info.details.state)
    }

    pub fn title(&self) -> &str {
        match &self.info {
            Some(info) if !info.details.title.is_empty() => &info.details.title,
            _ => &self.brief.title,
        }
    }

    /// TMDB's path of the wide picture behind it.
    pub fn backdrop(&self) -> Option<&String> {
        self.info.as_ref().and_then(|info| info.backdrop.as_ref()).or(self.brief.backdrop.as_ref())
    }

    pub fn seasons(&self) -> &[Season] {
        self.info.as_ref().map_or(&[], |info| info.seasons.as_slice())
    }

    /// The season focused in the row of seasons, whose episodes show.
    pub fn season_number(&self) -> Option<u64> {
        self.seasons().get(self.season).map(|season| season.number)
    }

    /// The focused season's episodes: None while they are read.
    pub fn season_episodes(&self) -> Option<&Result<Vec<Episode>, String>> {
        self.episodes.get(&self.season_number()?)
    }

    pub fn episode_list(&self) -> &[Episode] {
        match self.season_episodes() {
            Some(Ok(list)) => list,
            _ => &[],
        }
    }

    pub fn is_show(&self) -> bool {
        self.key().0 == MediaType::Tv
    }

    /// What Watch plays: the movie, or the first episode out in the season
    /// focused (the first season's first, until its episodes are read).
    fn to_watch(&self) -> Option<What> {
        let info = self.info.as_ref()?;
        match info.details.kind {
            MediaType::Movie => Some(What::Movie { title: info.details.title.clone(), tmdb: info.details.tmdb_id, year: info.year.as_ref().and_then(|year| year.parse().ok()) }),
            MediaType::Tv => {
                let today = discover::today();
                match self.season_episodes() {
                    Some(Ok(list)) => list.iter().find(|episode| episode.out(&today)).map(|episode| self.episode_what(episode)),
                    _ => Some(self.episode_what(&Episode { season: self.season_number()?, number: 1, name: String::new(), overview: String::new(), aired: None, still: None })),
                }
            }
        }
    }

    fn episode_what(&self, episode: &Episode) -> What {
        let info = self.info.as_ref();
        let show = watch::Show {
            title: self.title().to_string(),
            tvdb: info.and_then(|info| info.tvdb),
            tmdb: Some(self.key().1),
            anime: info.is_some_and(|info| info.anime),
        };
        What::Episode { show, season: episode.season, number: episode.number, aired: episode.aired.clone() }
    }

    /// What Watch says: "Watch now", "Watch S1:E1".
    pub fn watch_words(&self) -> String {
        match self.to_watch() {
            Some(What::Episode { season, number, .. }) => format!("Watch S{season}:E{number}"),
            _ => "Watch now".into(),
        }
    }

    /// The buttons, the one A most likely wants first.
    pub fn buttons(&self) -> Vec<Button> {
        let Some(info) = &self.info else { return Vec::new() };
        let mut buttons = Vec::new();
        if info.details.state.playable() && info.details.jellyfin_id.is_some() {
            buttons.push(Button::Open);
        }
        // Streaming is there (a client with the stream tag), and there is
        // something out to watch: a movie not in the library, or a show.
        let movie_out = info.details.kind == MediaType::Movie && info.release.is_none() && !info.details.state.playable();
        if self.stream.is_some() && (movie_out || info.details.kind == MediaType::Tv) {
            buttons.push(Button::Watch);
        }
        if info.requestable() {
            buttons.push(Button::Request);
        }
        if !info.waiting.is_empty() {
            buttons.extend([Button::Approve, Button::Decline]);
        }
        let downloading = info.details.state == State::Processing || info.seasons.iter().any(|season| season.state == State::Processing);
        if downloading {
            buttons.push(Button::Downloads);
        }
        buttons
    }

    /// What the button that asks for it says, by what is ticked: Download
    /// where it could also be watched streamed, else Request.
    pub fn request_words(&self) -> String {
        let verb = if self.stream.is_some() { "Download" } else { "Request" };
        let Some(info) = &self.info else { return verb.into() };
        let again = if info.details.state == State::Declined { " again" } else { "" };
        if info.details.kind == MediaType::Movie || info.seasons.is_empty() {
            return format!("{verb}{again}");
        }
        match self.chosen.as_slice() {
            // A goes down to them.
            [] => format!("{verb}…"),
            [one] => format!("{verb} season {one}"),
            all if all.len() == info.seasons.len() => format!("{verb} all {} seasons", all.len()),
            some => format!("{verb} {} seasons", some.len()),
        }
    }

    /// The rows that can take focus, top to bottom.
    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        if !self.buttons().is_empty() {
            rows.push(Row::Buttons);
        }
        if !self.seasons().is_empty() {
            rows.push(Row::Seasons);
        }
        if !self.episode_list().is_empty() {
            rows.push(Row::Episodes);
        }
        if !self.similar.is_empty() {
            rows.push(Row::Like);
        }
        rows
    }

    /// Keeps focus on something that exists after the page changed.
    pub(super) fn settle(&mut self) {
        let rows = self.rows();
        if !rows.contains(&self.row) {
            self.row = rows.first().copied().unwrap_or(Row::Buttons);
        }
        self.button = self.button.min(self.buttons().len().saturating_sub(1));
        self.season = self.season.min(self.seasons().len().saturating_sub(1));
        self.like = self.like.min(self.similar.len().saturating_sub(1));
        self.episode = self.episode.min(self.episode_list().len().saturating_sub(1));
        self.episodes_first = self.episodes_first.min(self.episode).max((self.episode + 1).saturating_sub(EPISODES_ACROSS));
        self.episodes_scroll.set(self.episodes_first as f32);
        self.seasons_first = self.seasons_first.min(self.season).max((self.season + 1).saturating_sub(SEASONS_ACROSS));
        self.seasons_scroll.set(self.seasons_first as f32);
        self.like_first = self.like_first.min(self.like).max((self.like + 1).saturating_sub(LIKE_ACROSS));
        self.like_scroll.set(self.like_first as f32);
    }

    /// The request to send for what is ticked.
    fn request(&self) -> Option<Details> {
        let info = self.info.as_ref()?;
        let mut details = info.details.clone();
        if info.details.kind == MediaType::Tv && !info.seasons.is_empty() {
            if self.chosen.is_empty() {
                return None;
            }
            details.seasons = self.chosen.clone();
        }
        Some(details)
    }
}

impl Requests {
    /// The title page presses go to: the newest that is not on its way out.
    pub(super) fn title(&self) -> Option<&TitlePage> {
        self.pages.iter().rev().find(|page| page.closing.is_none())
    }

    pub(super) fn title_mut(&mut self) -> Option<&mut TitlePage> {
        self.pages.iter_mut().rev().find(|page| page.closing.is_none())
    }

    pub(super) fn open_title(&mut self, brief: Found) {
        sound::play(Sound::Open);
        self.page_ids += 1;
        let (id, key) = (self.page_ids, brief.key());
        for (size, path) in [(Size::Backdrop, &brief.backdrop), (Size::Poster, &brief.poster)] {
            if let Some(path) = path {
                self.fetcher.want(size, path, true);
            }
        }
        let mut page = TitlePage::new(id, brief);
        page.stream = self.stream.of(key.0);
        // A picture here already comes up with the page.
        if self.picture(Size::Backdrop, page.backdrop()).is_some() {
            page.art_at = Some(page.opened - motion::CROSSFADE);
        }
        self.pages.push(page);
        if self.pages.len() > DEEPEST {
            self.pages.remove(0);
        }
        self.read_title(id, key, true, Duration::ZERO);
    }

    fn read_title(&mut self, id: u64, (kind, tmdb_id): Key, similar: bool, after: Duration) {
        let (server, send) = (self.jellyseerr(), self.send.clone());
        std::thread::spawn(move || {
            std::thread::sleep(after);
            send(Update::Info(id, discover::info(&server, kind, tmdb_id).map(Box::new)));
            if similar && let Ok(list) = discover::similar(&server, kind, tmdb_id) {
                send(Update::Similar(id, list));
            }
        });
    }

    /// Reads the open pages of a title again (after asking for it).
    pub(super) fn refresh_title(&mut self, key: Key) {
        let pages: Vec<u64> = self.pages.iter().filter(|page| page.key() == key && page.closing.is_none()).map(|page| page.id).collect();
        for id in pages {
            self.read_title(id, key, false, Duration::ZERO);
        }
    }

    /// Reads the page in front again while it is waiting on something: an
    /// approval, a download. Called as each round of requests comes in.
    pub(super) fn refresh_open_title(&mut self) {
        let Some(page) = self.title_mut() else { return };
        let waiting = matches!(page.state(), State::Pending | State::Processing | State::Partial) || page.seasons().iter().any(|season| matches!(season.state, State::Pending | State::Processing));
        if !waiting || page.info.is_none() || page.read_at.elapsed() < Duration::from_secs(4) {
            return;
        }
        page.read_at = Instant::now();
        let (id, key) = (page.id, page.key());
        // Approved and not there yet: Jellyseerr only looks at Jellyfin every
        // five minutes by itself, and a streamed title is there much sooner.
        if matches!(page.state(), State::Processing | State::Partial) && page.looked_at.elapsed() >= LOOK_EVERY {
            page.looked_at = Instant::now();
            let server = self.jellyseerr();
            std::thread::spawn(move || discover::look_again(&server));
        }
        self.read_title(id, key, false, Duration::ZERO);
    }

    pub(super) fn on_info(&mut self, id: u64, result: Result<Box<Info>, String>) {
        let Some(at) = self.pages.iter().position(|page| page.id == id) else { return };
        let info = match result {
            Ok(info) => *info,
            Err(error) => {
                // A page that has been read keeps what it shows.
                if self.pages[at].info.is_none() {
                    self.pages[at].failed = Some(error);
                    // For as long as the page is there with nothing on it.
                    let key = self.pages[at].key();
                    self.read_title(id, key, true, AGAIN);
                }
                return;
            }
        };
        if info.details.adult {
            self.pages.remove(at);
            return self.say("That one is not offered here", false);
        }
        let key = (info.details.kind, info.details.tmdb_id);
        self.learn(key, info.details.state, info.details.jellyfin_id.as_ref());
        if let Ok(mut known) = self.known.lock()
            && known.contains_key(&key)
        {
            known.insert(key, info.brief());
        }
        for (size, path) in [(Size::Backdrop, &info.backdrop), (Size::Poster, &info.poster)] {
            if let Some(path) = path {
                self.fetcher.want(size, path, true);
            }
        }
        let here = self.picture(Size::Backdrop, info.backdrop.as_ref()).is_some();
        let page = &mut self.pages[at];
        if here && page.art_at.is_none() {
            page.art_at = Some(Instant::now());
        }
        let first = page.info.is_none();
        let open = info.open_seasons();
        // Every season still open starts ticked, unless its episodes can be
        // watched streamed and there are several (then none is downloaded
        // unless ticked); later reads keep the ticks, less what can no
        // longer be asked for.
        if first {
            page.chosen = if page.stream.is_some() && open.len() > 1 { Vec::new() } else { open };
        } else {
            page.chosen.retain(|season| open.contains(season));
        }
        page.brief = Found { genres: std::mem::take(&mut page.brief.genres), ..info.brief() };
        page.info = Some(info);
        page.failed = None;
        page.settle();
        self.want_episodes();
    }

    /// Reads the focused season's episodes on the page in front, once.
    fn want_episodes(&mut self) {
        let Some(page) = self.title_mut() else { return };
        let Some(season) = page.season_number().filter(|_| page.is_show()) else { return };
        if page.episodes.contains_key(&season) {
            return;
        }
        // Asked for: the entry is filled in when they come.
        page.episodes.insert(season, Err(String::new()));
        let (id, tmdb) = (page.id, page.key().1);
        let (server, send) = (self.jellyseerr(), self.send.clone());
        std::thread::spawn(move || send(Update::Episodes(id, season, discover::season(&server, tmdb, season))));
    }

    pub(super) fn on_episodes(&mut self, id: u64, season: u64, result: Result<Vec<Episode>, String>) {
        let Some(page) = self.pages.iter_mut().find(|page| page.id == id) else { return };
        let stills: Vec<String> = result.as_ref().map(|list| list.iter().filter_map(|episode| episode.still.clone()).collect()).unwrap_or_default();
        page.episodes.insert(season, result.map_err(|error| if error.is_empty() { "Could not read them".into() } else { error }));
        page.settle();
        for (index, still) in stills.iter().enumerate() {
            self.fetcher.want(Size::Still, still, index < EPISODES_ACROSS);
        }
    }

    pub(super) fn on_similar(&mut self, id: u64, similar: Vec<Found>) {
        for (index, found) in similar.iter().enumerate() {
            if let Some(poster) = &found.poster {
                self.fetcher.want(Size::Poster, poster, index < LIKE_ACROSS);
            }
        }
        if let Some(page) = self.pages.iter_mut().find(|page| page.id == id) {
            page.similar = similar;
            page.settle();
        }
    }

    pub(super) fn title_nav(&mut self, nav: Nav) -> Outcome {
        let Some(page) = self.title_mut() else { return Outcome::Stay };
        let before = (page.row, page.button, page.season, page.like, page.episode);
        let rows = page.rows();
        let place = rows.iter().position(|row| *row == page.row);
        let mut outcome = Outcome::Stay;
        match nav {
            Nav::Back => {
                sound::play(Sound::Back);
                page.closing = Some(Instant::now());
                // What was said of it goes with it; what went wrong stays.
                self.note.take_if(|(_, error, _)| !*error);
                return Outcome::Stay;
            }
            Nav::Up => match place.filter(|place| *place > 0) {
                Some(place) => page.row = rows[place - 1],
                None => sound::play(Sound::Bump),
            },
            Nav::Down => match place.and_then(|place| rows.get(place + 1)) {
                Some(row) => page.row = *row,
                None => sound::play(Sound::Bump),
            },
            Nav::Left | Nav::Right => {
                let count = match page.row {
                    Row::Buttons => page.buttons().len(),
                    Row::Seasons => page.seasons().len(),
                    Row::Episodes => page.episode_list().len(),
                    Row::Like => page.similar.len(),
                };
                let at = match page.row {
                    Row::Buttons => &mut page.button,
                    Row::Seasons => &mut page.season,
                    Row::Episodes => &mut page.episode,
                    Row::Like => &mut page.like,
                };
                if nav == Nav::Left && *at > 0 {
                    *at -= 1;
                } else if nav == Nav::Right && *at + 1 < count {
                    *at += 1;
                } else {
                    sound::play(Sound::Bump);
                }
            }
            Nav::Select => outcome = self.title_select(),
            _ => {}
        }
        self.title_moved(before);
        outcome
    }

    /// Clicked on the page: whether A is to be pressed on it then.
    pub(super) fn title_point(&mut self, spot: Spot) -> bool {
        let Some(page) = self.title_mut() else { return false };
        let before = (page.row, page.button, page.season, page.like, page.episode);
        match spot {
            Spot::Button(at) if at < page.buttons().len() => (page.row, page.button) = (Row::Buttons, at),
            Spot::Season(at) if at < page.seasons().len() => (page.row, page.season) = (Row::Seasons, at),
            Spot::Episode(at) if at < page.episode_list().len() => (page.row, page.episode) = (Row::Episodes, at),
            Spot::Like(at) if at < page.similar.len() => (page.row, page.like) = (Row::Like, at),
            _ => return false,
        }
        // A season is shown first, and ticked by a click on it then.
        let ticks = (before.0, before.2) == (page.row, page.season);
        self.title_moved(before);
        ticks || !matches!(spot, Spot::Season(_))
    }

    /// The wheel over one of its rows: the focus goes there.
    pub(super) fn title_point_row(&mut self, spot: Spot) {
        let row = match spot {
            Spot::Season(_) => Row::Seasons,
            Spot::Episode(_) => Row::Episodes,
            Spot::Like(_) => Row::Like,
            _ => return,
        };
        let Some(page) = self.title_mut().filter(|page| page.row != row && page.rows().contains(&row)) else { return };
        let before = (page.row, page.button, page.season, page.like, page.episode);
        page.row = row;
        self.title_moved(before);
    }

    /// The focus went from `before` to where it is now: shows it.
    fn title_moved(&mut self, before: (Row, usize, usize, usize, usize)) {
        let Some(page) = self.title_mut() else { return };
        // Another season: its episodes, from the first.
        if page.season != before.2 {
            page.episode = 0;
            page.episodes_first = 0;
        }
        page.settle();
        if (page.row, page.button, page.season, page.like, page.episode) != before {
            page.moved_at = Instant::now();
            sound::play(if page.row != before.0 { Sound::Shelf } else { Sound::Move });
        }
        // The posters coming into view along the row.
        let posters: Vec<String> = page.similar.iter().skip(page.like_first).take(LIKE_ACROSS * 2).filter_map(|found| found.poster.clone()).collect();
        let stills: Vec<String> = page.episode_list().iter().skip(page.episodes_first).take(EPISODES_ACROSS * 2).filter_map(|episode| episode.still.clone()).collect();
        for poster in posters {
            self.fetcher.want(Size::Poster, &poster, false);
        }
        for still in stills {
            self.fetcher.want(Size::Still, &still, false);
        }
        self.want_episodes();
    }

    fn title_select(&mut self) -> Outcome {
        let Some(page) = self.title() else { return Outcome::Stay };
        let (key, title) = (page.key(), page.title().to_string());
        match page.row {
            Row::Like => {
                if let Some(found) = page.similar.get(page.like).cloned() {
                    self.open_title(found);
                }
            }
            Row::Episodes => {
                let Some(episode) = page.episode_list().get(page.episode).cloned() else { return Outcome::Stay };
                if page.stream.is_none() {
                    sound::play(Sound::Bump);
                    self.say("Streaming is not set up: download the season instead", false);
                } else if episode.out(&discover::today()) {
                    sound::play(Sound::Select);
                    return Outcome::Watch(page.episode_what(&episode));
                } else {
                    sound::play(Sound::Bump);
                    let when = episode.aired.as_deref().map_or("No date yet".to_string(), |date| format!("Comes out {}", discover::date_words(date)));
                    self.say(when, false);
                }
            }
            Row::Seasons => {
                let Some(season) = page.seasons().get(page.season).cloned() else { return Outcome::Stay };
                if season.state.requestable() {
                    sound::play(Sound::Select);
                    if let Some(page) = self.title_mut() {
                        match page.chosen.iter().position(|number| *number == season.number) {
                            Some(at) => drop(page.chosen.remove(at)),
                            None => {
                                page.chosen.push(season.number);
                                page.chosen.sort_unstable();
                            }
                        }
                    }
                } else {
                    let words = match season.state {
                        State::Available => "is in Jellyfin already",
                        State::Partial => "is partly in Jellyfin already",
                        State::Processing => "is on its way",
                        State::Pending => "has been asked for",
                        _ => "cannot be asked for",
                    };
                    self.say(format!("Season {} {words}", season.number), false);
                }
            }
            Row::Buttons => {
                let Some(button) = page.buttons().get(page.button).copied() else { return Outcome::Stay };
                if page.busy {
                    sound::play(Sound::Bump);
                    return Outcome::Stay;
                }
                match button {
                    Button::Watch => match page.to_watch() {
                        Some(what) => {
                            sound::play(Sound::Select);
                            return Outcome::Watch(what);
                        }
                        None => {
                            sound::play(Sound::Bump);
                            self.say("Nothing in this season is out yet", false);
                        }
                    },
                    Button::Request => match page.request() {
                        // Which size first (quality.rs).
                        Some(details) => self.open_popup(Popup::Quality { details: Box::new(details), stream: false, choice: 0 }),
                        // Nothing ticked: down to what can be.
                        None => {
                            if let Some(page) = self.title_mut() {
                                page.season = page.seasons().iter().position(|season| season.state.requestable()).unwrap_or(0);
                                page.row = Row::Seasons;
                            }
                            self.say("Tick the seasons you want", false);
                        }
                    },
                    Button::Open => {
                        if let Some(id) = page.info.as_ref().and_then(|info| info.details.jellyfin_id.clone()) {
                            sound::play(Sound::Select);
                            self.closing = Some(Instant::now());
                            self.stop();
                            return Outcome::Play(id);
                        }
                    }
                    Button::Approve | Button::Decline => {
                        let waiting = page.info.as_ref().map(|info| info.waiting.clone()).unwrap_or_default();
                        let approve = button == Button::Approve;
                        sound::play(Sound::Select);
                        let page = self.title_mut().map(|page| {
                            page.busy = true;
                            page.id
                        });
                        let (server, send) = (self.jellyseerr(), self.send.clone());
                        std::thread::spawn(move || {
                            let result = waiting.iter().try_for_each(|request| discover::decide(&server, *request, approve));
                            send(Update::Decided(page, key, title, approve, result));
                        });
                    }
                    // Its downloads: the tab, with every page over it closed.
                    // Opened for one title, the page stays for its tabs.
                    Button::Downloads => {
                        sound::play(Sound::Select);
                        self.alone = false;
                        let now = Instant::now();
                        for page in &mut self.pages {
                            page.closing.get_or_insert(now);
                        }
                        self.tab = Tab::Downloads.index();
                        self.tab_at = now;
                        self.in_tab = true;
                    }
                }
            }
        }
        Outcome::Stay
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> Requests {
        let mut page = Requests::new(|_| {});
        page.servers = Arc::new(Mutex::new(Servers::default()));
        page
    }

    fn info(name: &str) -> Box<Info> {
        let (kind, text) = match name {
            "tv" => (MediaType::Tv, include_str!("fixtures/tv_info.json")),
            _ => (MediaType::Movie, include_str!("fixtures/movie_info.json")),
        };
        Box::new(discover::parse_info(kind, &serde_json::from_str(text).unwrap(), "2026-12-04").unwrap())
    }

    #[test]
    fn a_new_movie_is_one_press_from_asked_for() {
        let mut page = page();
        page.open_title(unknown(MediaType::Movie, 909));
        let id = page.pages[0].id;
        // Nothing to press until it has been read; B still goes back.
        assert!(page.pages[0].buttons().is_empty());
        page.update(Update::Info(id, Ok(info("movie"))));
        let title = page.title().unwrap();
        assert_eq!((title.buttons(), title.request_words().as_str(), title.title()), (vec![Button::Request], "Request", "Salt Road"));
        // A asks which size, already on 1080p; A again asks for it.
        assert_eq!(page.nav(Nav::Select, false), Outcome::Stay);
        assert!(matches!(page.popup, Some(Popup::Quality { stream: false, choice: 0, .. })));
        assert_eq!(page.nav(Nav::Select, false), Outcome::Stay);
        assert!(page.popup.is_none());
        assert!(page.pages[0].busy);
        // A second press while it is being sent does nothing.
        page.nav(Nav::Select, false);
        let id = page.pages[0].id;
        page.update(Update::Requested(Some(id), (MediaType::Movie, 909), "Salt Road".into(), false, Ok(())));
        assert!(!page.pages[0].busy);
        assert_eq!(page.notices(), [("Salt Road".to_string(), "Asked for".to_string(), false)]);
        // B closes the title's page, not the Requests page.
        assert_eq!(page.nav(Nav::Back, false), Outcome::Stay);
        assert!(page.title().is_none() && page.closing.is_none());
    }

    #[test]
    fn the_same_title_open_twice_is_never_left_asking() {
        let mut page = page();
        // The movie, one like it, then the movie again from that one's row.
        for tmdb_id in [909, 4242, 909] {
            page.open_title(unknown(MediaType::Movie, tmdb_id));
            let id = page.pages.last().unwrap().id;
            if tmdb_id == 909 {
                page.update(Update::Info(id, Ok(info("movie"))));
            }
        }
        assert_eq!(page.pages.len(), 3);
        page.nav(Nav::Select, false);
        page.nav(Nav::Select, false);
        assert!(page.pages[2].busy && !page.pages[0].busy);
        let (first, last) = (page.pages[0].id, page.pages[2].id);
        page.update(Update::Requested(Some(last), (MediaType::Movie, 909), "Salt Road".into(), false, Ok(())));
        assert!(page.pages.iter().all(|page| !page.busy));
        // Both pages waiting: each answer frees only its own page, so the
        // other cannot be sent again meanwhile.
        page.pages[0].busy = true;
        page.pages[2].busy = true;
        page.update(Update::Decided(Some(first), (MediaType::Movie, 909), "Salt Road".into(), true, Err("no".into())));
        assert!(!page.pages[0].busy && page.pages[2].busy);
        page.update(Update::Decided(Some(last), (MediaType::Movie, 909), "Salt Road".into(), true, Err("no".into())));
        assert!(page.pages.iter().all(|page| !page.busy));
    }

    #[test]
    fn a_show_is_asked_for_by_its_seasons() {
        let mut page = page();
        page.open_title(unknown(MediaType::Tv, 606));
        let id = page.pages[0].id;
        page.update(Update::Info(id, Ok(info("tv"))));
        let title = page.title().unwrap();
        // Partly there: play it, ask for the rest, or answer the request that is waiting.
        assert_eq!(title.buttons(), [Button::Open, Button::Request, Button::Approve, Button::Decline, Button::Downloads]);
        // Only season 4 is open, and it starts ticked.
        assert_eq!((title.chosen.clone(), title.request_words().as_str()), (vec![4], "Request season 4"));
        // Down to the seasons: A on one in the library says so, A on the open one unticks it.
        page.nav(Nav::Down, false);
        assert_eq!(page.title().unwrap().row, Row::Seasons);
        page.nav(Nav::Select, false);
        assert!(page.note.as_ref().is_some_and(|(text, _, _)| text == "Season 1 is in Jellyfin already"));
        for _ in 0..3 {
            page.nav(Nav::Right, false);
        }
        page.nav(Nav::Select, false);
        assert_eq!(page.title().unwrap().request_words(), "Request…");
        // Nothing ticked: Request asks for nothing, and goes to the first
        // that can be.
        page.nav(Nav::Up, false);
        page.nav(Nav::Right, false);
        page.nav(Nav::Select, false);
        assert!(!page.pages[0].busy);
        assert_eq!((page.title().unwrap().row, page.title().unwrap().season), (Row::Seasons, 3));
        page.nav(Nav::Up, false);
        // A later read keeps the ticks, less what is no longer open.
        page.pages[0].chosen = vec![3, 4];
        page.update(Update::Info(id, Ok(info("tv"))));
        assert_eq!(page.pages[0].chosen, [4]);
        assert_eq!(page.pages[0].request().map(|details| details.seasons), Some(vec![4]));
        // Open in Jellyfin closes the whole page for the library's.
        page.nav(Nav::Left, false);
        assert_eq!(page.nav(Nav::Select, false), Outcome::Play("dd44ee55ff66".into()));
    }

    #[test]
    fn where_it_can_be_streamed_watch_comes_first() {
        let mut page = page();
        page.open_title(unknown(MediaType::Movie, 909));
        let id = page.pages[0].id;
        // Out already (the recorded one is still to come, and has no Watch).
        let mut out = info("movie");
        out.release = None;
        page.update(Update::Info(id, Ok(out)));
        assert_eq!(page.title().unwrap().buttons(), [Button::Request]);
        // Radarr can stream, Sonarr cannot: the open movie's page gains
        // Watch, in front, and the other button now says what it does.
        page.update(Update::Streaming(StreamTags { movie: Some(7), tv: None }));
        let title = page.title().unwrap();
        assert_eq!(title.buttons(), [Button::Watch, Button::Request]);
        assert_eq!((title.watch_words(), title.request_words()), ("Watch now".to_string(), "Download".to_string()));
        // Watch plays it, streamed: no request, no size to choose.
        assert_eq!(page.nav(Nav::Select, false), Outcome::Watch(What::Movie { title: "Salt Road".into(), tmdb: 909, year: page.pages[0].info.as_ref().unwrap().year.as_ref().and_then(|year| year.parse().ok()) }));
        assert!(page.popup.is_none() && !page.pages[0].busy);
        // A show's page opened after: no streaming there.
        page.open_title(unknown(MediaType::Tv, 606));
        let id = page.pages[1].id;
        page.update(Update::Info(id, Ok(info("tv"))));
        assert!(!page.title().unwrap().buttons().contains(&Button::Watch));
        // With a tag for shows: Watch, and seasons are only downloaded.
        page.update(Update::Streaming(StreamTags { movie: Some(7), tv: Some(3) }));
        let title = page.title().unwrap();
        assert_eq!(title.buttons()[..3], [Button::Open, Button::Watch, Button::Request]);
        // The one season still open starts ticked.
        assert_eq!((title.watch_words(), title.request_words()), ("Watch S1:E1".to_string(), "Download season 4".to_string()));
    }

    #[test]
    fn how_a_request_went_is_told_where_the_page_is_gone() {
        let key = (MediaType::Movie, 909);
        let told = |update: Update| update.told().map(|(title, detail, wrong)| format!("{title} / {detail} / {wrong}"));
        assert_eq!(told(Update::Requested(Some(1), key, "Salt Road".into(), false, Err("No answer".into()))).as_deref(), Some("Salt Road / Could not ask for it: No answer / true"));
        assert_eq!(told(Update::Requested(Some(1), key, "Salt Road".into(), false, Ok(()))).as_deref(), Some("Salt Road / Asked for / false"));
        assert_eq!(told(Update::Decided(None, key, "Salt Road".into(), false, Ok(()))).as_deref(), Some("Salt Road / Declined / false"));
        // Only the page is about these.
        assert_eq!(told(Update::Known), None);
        assert_eq!(told(Update::Info(1, Err("No answer".into()))), None);
    }

    #[test]
    fn a_shows_episodes_are_watched_one_at_a_time() {
        let mut page = page();
        page.update(Update::Streaming(StreamTags { movie: None, tv: Some(3) }));
        page.open_title(unknown(MediaType::Tv, 606));
        let id = page.pages[0].id;
        page.update(Update::Info(id, Ok(info("tv"))));
        // The first season's episodes are asked for; until they come there
        // is no row of them.
        assert!(page.pages[0].episodes.contains_key(&1));
        assert!(!page.pages[0].rows().contains(&Row::Episodes));
        let season = serde_json::json!({ "episodes": [
            { "seasonNumber": 1, "episodeNumber": 1, "name": "Pilot", "airDate": "2020-01-01", "stillPath": "https://image.tmdb.org/t/p/original//one.jpg" },
            { "seasonNumber": 1, "episodeNumber": 2, "name": "Second", "airDate": "2020-01-08", "stillPath": null },
            { "seasonNumber": 1, "episodeNumber": 3, "name": "Later", "airDate": "2099-01-01" },
        ]});
        let episodes = discover::parse_season(&season);
        assert_eq!(episodes[0].still.as_deref(), Some("/one.jpg"));
        page.update(Update::Episodes(id, 1, Ok(episodes)));
        assert_eq!(page.pages[0].rows(), [Row::Buttons, Row::Seasons, Row::Episodes]);
        // Down twice to the episodes, right to the second: A watches it.
        page.nav(Nav::Down, false);
        page.nav(Nav::Down, false);
        page.nav(Nav::Right, false);
        let watched = page.nav(Nav::Select, false);
        assert!(matches!(watched, Outcome::Watch(What::Episode { season: 1, number: 2, ref show, ref aired }) if show.tmdb == Some(606) && aired.as_deref() == Some("2020-01-08")));
        // One not out yet says when instead.
        page.nav(Nav::Right, false);
        assert_eq!(page.nav(Nav::Select, false), Outcome::Stay);
        assert!(page.note.as_ref().is_some_and(|(text, _, _)| text.starts_with("Comes out")));
        // Another season: its episodes are asked for, the row starts at its first.
        page.nav(Nav::Up, false);
        page.nav(Nav::Right, false);
        assert!(page.pages[0].episodes.contains_key(&2));
        assert_eq!(page.pages[0].episode, 0);
    }

    #[test]
    fn pages_open_over_one_another_and_b_goes_back_one() {
        let mut page = page();
        page.open_title(unknown(MediaType::Movie, 909));
        let id = page.pages[0].id;
        page.update(Update::Info(id, Ok(info("movie"))));
        let like = discover::parse_page(&serde_json::from_str(include_str!("fixtures/discover.json")).unwrap(), None).items;
        page.update(Update::Similar(id, like));
        page.nav(Nav::Down, false);
        assert_eq!(page.title().unwrap().row, Row::Like);
        page.nav(Nav::Right, false);
        page.nav(Nav::Select, false);
        assert_eq!(page.pages.len(), 2);
        assert_eq!(page.title().unwrap().key(), (MediaType::Tv, 202));
        page.nav(Nav::Back, false);
        assert_eq!(page.title().unwrap().key(), (MediaType::Movie, 909));
        // An answer for a page that has gone is dropped; an adult title's page never stays.
        page.update(Update::Info(99, Ok(info("tv"))));
        let mut adult = info("movie");
        adult.details.adult = true;
        page.update(Update::Info(id, Ok(adult)));
        assert!(page.title().is_none());
    }

    #[test]
    fn a_failed_read_says_so_but_keeps_a_page_already_read() {
        let mut page = page();
        page.open_title(unknown(MediaType::Movie, 909));
        let id = page.pages[0].id;
        page.update(Update::Info(id, Err("offline".into())));
        assert_eq!(page.pages[0].failed.as_deref(), Some("offline"));
        page.update(Update::Info(id, Ok(info("movie"))));
        page.update(Update::Info(id, Err("offline".into())));
        assert!(page.pages[0].failed.is_none() && page.pages[0].info.is_some());
    }
}
