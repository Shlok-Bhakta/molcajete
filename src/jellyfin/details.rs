//! A show's or a movie's details page: its facts, seasons and episodes,
//! what Play starts, and the pages and episode lists kept for opening again.

use super::*;

/// What the details page shows about a show or a movie.
#[derive(Clone, Debug)]
pub struct Details {
    pub title: String,
    pub series: bool,
    pub overview: String,
    /// Year, seasons or running time, genres: shown on one line.
    pub facts: Vec<String>,
    /// The age rating, such as TV-14.
    pub rating: Option<String>,
    /// The show's logo, with its width over its height so it can be laid
    /// out at its own shape.
    pub logo: Option<(PathBuf, f32)>,
    pub backdrop: Option<PathBuf>,
    pub seasons: Vec<Season>,
    /// What Play starts: the movie itself, or for a show the episode in
    /// progress or the next one to watch.
    pub up_next: Option<Episode>,
    /// The season to show first.
    pub season_id: Option<String>,
    /// How much of it has been watched, all its episodes for a show.
    pub seen: Seen,
}

#[derive(Clone, Debug, Default)]
pub struct Season {
    pub id: String,
    pub name: String,
    pub number: Option<u64>,
    /// Folders the server has as seasons too, whose episodes this one lists.
    pub folders: Vec<String>,
}

impl Season {
    /// Whether an episode's `SeasonId` can mean this one.
    pub fn is(&self, id: &str) -> bool {
        self.id == id || self.folders.iter().any(|folder| folder == id)
    }

    /// Whether this one lists `episode`: a folder can have episodes of
    /// several seasons.
    pub fn holds(&self, episode: &Episode) -> bool {
        let id = episode.media.season_id.as_deref();
        id.is_some_and(|id| self.id == id || self.is(id) && self.number == episode.season_number)
    }
}

#[derive(Clone, Debug)]
pub struct Episode {
    pub media: Media,
    pub season_number: Option<u64>,
    pub number: Option<u64>,
    pub name: String,
    pub overview: String,
    pub runtime_ticks: u64,
    pub played: bool,
    /// The episode's own picture, cut to 16:9. Fetched separately with
    /// `still`, since a season can have dozens.
    pub still: Option<PathBuf>,
    /// The languages of its sound, where read ("English", "Japanese").
    pub audio: Vec<String>,
    /// For an episode Sonarr has and the library does not (schedule.rs):
    /// none for one in the library.
    pub missing: Option<Missing>,
}

/// An episode not in the library, as the details page shows it (dimmed, in
/// its place in the row): no file, so nothing to play.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Missing {
    /// Sonarr's id for it.
    pub sonarr: u64,
    /// When it comes out (or came out), in seconds since 1970; none before
    /// it is announced.
    pub airs: Option<u64>,
}

impl Episode {
    /// `S1:E5`, or empty for a movie.
    pub fn code(&self) -> String {
        match (self.season_number, self.number) {
            (Some(season), Some(number)) => format!("S{season}:E{number}"),
            (None, Some(number)) => format!("E{number}"),
            _ => String::new(),
        }
    }

    /// Seconds left when partly watched.
    pub fn left(&self) -> Option<u64> {
        (self.media.resume_ticks > 0 && self.runtime_ticks > self.media.resume_ticks)
            .then(|| (self.runtime_ticks - self.media.resume_ticks) / 10_000_000)
    }

    /// How far through it is, 0 to 1, when partly watched.
    pub fn progress(&self) -> Option<f32> {
        (self.media.resume_ticks > 0 && self.runtime_ticks > 0)
            .then(|| (self.media.resume_ticks as f32 / self.runtime_ticks as f32).clamp(0., 1.))
    }
}

pub(super) const DETAIL_FIELDS: &str = "Fields=Overview,Path,ParentId,Chapters,Trickplay,Genres";

/// Reads what the details page shows for `opened`, a tile from the home
/// screen. An episode or season opens its show. Call it off the interface
/// thread.
///
/// Everything the words and buttons need is asked for at once (the tile
/// says whether it is a show), and `words` hears them as soon as they are
/// all in, without the logo and backdrop, so Play works before any picture
/// has come. For a show opened from its own tile, `season` hears which
/// season to show as soon as what Play starts is known, before the rest is
/// in, so its episodes can be asked for alongside. The returned details
/// have the pictures too, downloaded the first time, and are kept for
/// `cached_details`.
pub fn details(session: &Session, opened: &Media, words: impl FnOnce(&Details), season: impl FnOnce(&str)) -> Result<Details> {
    let generation = details_cache().generation;
    let user = &session.user_id;
    let token = session.token.as_str();
    let root = match opened.kind.as_str() {
        "Episode" | "Season" => opened.series_id.clone().unwrap_or_else(|| opened.id.clone()),
        _ => opened.id.clone(),
    };
    let item = ask(format!("/Items/{root}?userId={user}"), token);
    let show_asks = || (ask(format!("/Shows/{root}/Seasons?userId={user}&isMissing=false"), token), ask_up_next(session, &root, opened));
    let mut show = matches!(opened.kind.as_str(), "Series" | "Season" | "Episode").then(show_asks);
    // A show's seasons and what Play starts usually come back before the
    // show itself (the slowest of the three when the server is waking up),
    // so they are read first and the season to show is passed on at once.
    let mut early = None;
    if let Some((seasons, up_next)) = show.take() {
        let up_next = first_episode(up_next, token);
        let seasons = read_seasons(seasons, session, &root);
        if opened.kind == "Series"
            && let Some(id) = season_to_show(opened, seasons.as_deref().unwrap_or(&[]), up_next.as_ref())
        {
            season(&id);
        }
        early = Some((seasons, up_next));
    }
    let item = answer(item)?;
    let series = item["Type"] == "Series";
    if series && early.is_none() {
        // The tile did not say it was a show after all.
        let (seasons, up_next) = show_asks();
        early = Some((read_seasons(seasons, session, &root), first_episode(up_next, token)));
    }

    let (seasons, up_next) = match early.filter(|_| series) {
        Some((seasons, up_next)) => (seasons?, up_next),
        None => (Vec::new(), episode(&item, Some(token))),
    };
    let mut details = describe(&item, opened, seasons, up_next);
    words(&details);

    // The logo and the backdrop download side by side.
    let logo_tag = item["ImageTags"]["Logo"].as_str();
    let backdrop_tag = item["BackdropImageTags"][0].as_str();
    let (logo, backdrop) = std::thread::scope(|scope| {
        let logo = scope.spawn(|| {
            let path = logo_tag.and_then(|tag| picture(&root, "Logo", Some(tag), 800, Some(token), true))?;
            let (aspect, light) = logo_look(&path)?;
            // A dark logo all but disappears on the black page; the title
            // is written out instead.
            light.then_some((path, aspect))
        });
        let backdrop = backdrop_tag.and_then(|tag| picture(&root, "Backdrop", Some(tag), 1920, Some(token), true));
        (logo.join().ok().flatten(), backdrop)
    });
    details.logo = logo;
    details.backdrop = backdrop;
    remember_details(generation, session, opened, &details);
    Ok(details)
}

pub(super) fn read_seasons(asked: mpsc::Receiver<Result<Value>>, session: &Session, root: &str) -> Result<Vec<Season>> {
    let reply = answer(asked)?;
    let items = list(&reply["Items"]);
    let seasons: Vec<Season> = items
        .iter()
        .filter_map(|season| {
            Some(Season {
                id: season["Id"].as_str()?.to_string(),
                name: season["Name"].as_str().unwrap_or("Season").to_string(),
                number: season["IndexNumber"].as_u64(),
                folders: Vec::new(),
            })
        })
        .collect();
    // Folders whose files say another season than the folder does: both are
    // seasons to the server, and both list those episodes.
    let made_up = |season: &Value| season["LocationType"] == "Virtual";
    let mixed = items.iter().any(made_up) && !items.iter().all(made_up);
    if !mixed && seasons.iter().all(|season| season.number.is_some()) {
        return Ok(seasons);
    }
    let user = &session.user_id;
    let Ok(reply) = get(&format!("/Shows/{root}/Episodes?userId={user}&isMissing=false&enableUserData=false&enableImages=false"), Some(&session.token)) else {
        return Ok(seasons);
    };
    let episodes = list(&reply["Items"]);
    let held: Vec<(Option<u64>, &str)> = episodes.iter().filter_map(|episode| Some((episode["ParentIndexNumber"].as_u64(), episode["SeasonId"].as_str()?))).collect();
    let tidy = without_folders(seasons.clone(), &held);
    // The server lists a folder's episodes under their season unless it is
    // set to keep specials out of the seasons they aired in. Then the folder
    // is the only place they are.
    if let Some(season) = tidy.iter().find(|season| !season.folders.is_empty()) {
        let there = get(&format!("/Shows/{root}/Episodes?userId={user}&seasonId={}&isMissing=false&enableUserData=false&enableImages=false", season.id), Some(&session.token));
        let there = there.is_ok_and(|reply| list(&reply["Items"]).iter().any(|episode| episode["SeasonId"].as_str().is_some_and(|id| season.folders.iter().any(|folder| folder == id))));
        if !there {
            return Ok(seasons);
        }
    }
    Ok(tidy)
}

/// The seasons without those that are only a folder of another's episodes:
/// "Show S01P01 1080p BluRay" beside Season 1, or a Season 2 folder with
/// Season 1's files in it. `held` is each episode's season number and the
/// season it is filed under.
fn without_folders(seasons: Vec<Season>, held: &[(Option<u64>, &str)]) -> Vec<Season> {
    let numbered = |number: Option<u64>| number.is_some() && seasons.iter().any(|season| season.number == number);
    let folder = |season: &Season| {
        let mut filed = held.iter().filter(|(_, id)| *id == season.id).map(|(number, _)| *number);
        let mut filed_elsewhere = filed.clone();
        let own = season.number.is_some() && held.iter().any(|(number, _)| *number == season.number);
        !own && filed.next().is_some() && filed_elsewhere.all(numbered)
    };
    let (folders, mut kept): (Vec<Season>, Vec<Season>) = seasons.iter().cloned().partition(folder);
    for folder in folders {
        for season in kept.iter_mut().filter(|season| held.iter().any(|(number, id)| *id == folder.id && *number == season.number)) {
            season.folders.push(folder.id.clone());
        }
    }
    kept
}

/// The first of the asks from `ask_up_next`, best first, that found an
/// episode. A better one that comes back empty means waiting for the next;
/// once one is found the slower ones are not waited for.
pub(super) fn first_episode(asks: Vec<(mpsc::Receiver<Result<Value>>, bool)>, token: &str) -> Option<Episode> {
    asks.into_iter().find_map(|(reply, listed)| {
        let reply = answer(reply).ok()?;
        let item = if listed { list(&reply["Items"]).into_iter().next()? } else { reply };
        episode(&item, Some(token))
    })
}

/// The season a show's page shows first: the one opened, else the one with
/// what Play starts, else the first.
pub(super) fn season_to_show(opened: &Media, seasons: &[Season], up_next: Option<&Episode>) -> Option<String> {
    let id = |season: &Season| season.id.clone();
    if opened.kind == "Season" {
        // A folder of several seasons, specials among them: the first season.
        let its = || seasons.iter().filter(|season| season.is(&opened.id));
        return its().find(|season| season.number != Some(0)).or_else(|| its().next()).map(id).or_else(|| Some(opened.id.clone()));
    }
    let next = up_next.and_then(|next| seasons.iter().find(|season| season.holds(next)).map(id).or_else(|| next.media.season_id.clone()));
    next.or_else(|| seasons.first().map(id))
}

/// The requests for what Play starts on a show's page, best first, each
/// with whether its answer is a list (rather than the item itself). All are
/// sent at once; `details` uses the first that finds an episode.
pub(super) fn ask_up_next(session: &Session, root: &str, opened: &Media) -> Vec<(mpsc::Receiver<Result<Value>>, bool)> {
    let (user, token) = (&session.user_id, session.token.as_str());
    if opened.kind == "Episode" {
        return vec![(ask(format!("/Items/{}?userId={user}", opened.id), token), false)];
    }
    // The episode in progress, else the next one, else the first.
    [
        format!("/UserItems/Resume?userId={user}&parentId={root}&limit=1&mediaTypes=Video&{DETAIL_FIELDS}"),
        format!("/Shows/NextUp?userId={user}&seriesId={root}&limit=1&{DETAIL_FIELDS}"),
        format!("/Shows/{root}/Episodes?userId={user}&isMissing=false&limit=1&{DETAIL_FIELDS}"),
    ]
    .into_iter()
    .map(|path| (ask(path, token), true))
    .collect()
}

/// "1 season", "3 seasons": the specials are not one.
pub fn seasons_fact(seasons: &[Season]) -> String {
    match seasons.iter().filter(|season| season.name != "Specials").count() {
        0 | 1 => "1 season".into(),
        count => format!("{count} seasons"),
    }
}

/// The words of the details page for `item` (the show or the movie), with
/// its seasons and what Play starts. The pictures are left for `details`.
pub(super) fn describe(item: &Value, opened: &Media, seasons: Vec<Season>, up_next: Option<Episode>) -> Details {
    let series = item["Type"] == "Series";
    let season_id = season_to_show(opened, &seasons, up_next.as_ref());

    let mut facts = Vec::new();
    if let Some(year) = item["ProductionYear"].as_u64() {
        let end = item["EndDate"].as_str().and_then(|date| date.get(..4)?.parse::<u64>().ok());
        facts.push(match end {
            Some(end) if series && item["Status"] == "Ended" && end > year => format!("{year}–{end}"),
            _ => year.to_string(),
        });
    }
    if series {
        facts.push(seasons_fact(&seasons));
    } else if let Some(ticks) = item["RunTimeTicks"].as_u64() {
        facts.push(duration(ticks / 10_000_000));
    }
    let genres: Vec<&str> = item["Genres"].as_array().into_iter().flatten().filter_map(Value::as_str).take(3).collect();
    if !genres.is_empty() {
        facts.push(genres.join(", "));
    }

    Details {
        title: item["Name"].as_str().unwrap_or(&opened.title).to_string(),
        series,
        overview: plain(item["Overview"].as_str().unwrap_or("")),
        facts,
        rating: item["OfficialRating"].as_str().map(String::from),
        logo: None,
        backdrop: None,
        seasons,
        up_next,
        season_id,
        seen: Seen::of(item),
    }
}

/// A cache of the last `limit` things read, by user and id. Pages are read
/// ahead as focus rests on tiles, so without a limit an evening of browsing
/// would keep every show's page.
///
/// `clear` starts a new generation: a read that started before it (and so
/// may have the old watched marks) is not kept when it finishes after.
pub(super) struct Kept<V> {
    limit: usize,
    next: u64,
    generation: u64,
    items: std::collections::BTreeMap<(String, String), (u64, V)>,
}

impl<V: Clone> Kept<V> {
    const fn new(limit: usize) -> Self {
        Kept { limit, next: 0, generation: 0, items: std::collections::BTreeMap::new() }
    }

    /// Keeps `value` if it was read in this generation.
    fn insert(&mut self, generation: u64, key: (String, String), value: V) {
        if generation != self.generation {
            return;
        }
        if self.items.len() >= self.limit
            && !self.items.contains_key(&key)
            && let Some(oldest) = self.items.iter().min_by_key(|(_, (at, _))| *at).map(|(key, _)| key.clone())
        {
            self.items.remove(&oldest);
        }
        self.next += 1;
        self.items.insert(key, (self.next, value));
    }

    fn get(&self, key: &(String, String)) -> Option<V> {
        self.items.get(key).map(|(_, value)| value.clone())
    }

    fn contains(&self, key: &(String, String)) -> bool {
        self.items.contains_key(key)
    }

    fn clear(&mut self) {
        self.items.clear();
        self.generation += 1;
    }
}

/// How many pages, and how many seasons' episodes, are kept.
pub(super) const PAGES_KEPT: usize = 64;
pub(super) const SEASONS_KEPT: usize = 64;

pub(super) type DetailsCache = Kept<Details>;

/// The details last read for each tile opened, by user and tile, so a page
/// opened again shows at once while it is read again behind it.
pub(super) fn details_cache() -> std::sync::MutexGuard<'static, DetailsCache> {
    static CACHE: Mutex<DetailsCache> = Mutex::new(Kept::new(PAGES_KEPT));
    CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(super) fn remember_details(generation: u64, session: &Session, opened: &Media, details: &Details) {
    details_cache().insert(generation, (session.user_id.clone(), opened.id.clone()), details.clone());
}

/// The details read the last time `opened` was opened, if it has been
/// since anything was last watched.
pub fn cached_details(session: &Session, opened: &Media) -> Option<Details> {
    details_cache().get(&(session.user_id.clone(), opened.id.clone()))
}

/// Forgets every page read so far, once something has been watched: what
/// Play starts, and from where, may have changed, and which episodes are
/// ticked off.
pub fn forget_details() {
    details_cache().clear();
    episodes_cache().clear();
}

pub(super) type EpisodesCache = Kept<Vec<Episode>>;

/// The episodes last read for each season, by user and season, like the
/// details: a page opened again, or a season gone back to, shows at once.
pub(super) fn episodes_cache() -> std::sync::MutexGuard<'static, EpisodesCache> {
    static CACHE: Mutex<EpisodesCache> = Mutex::new(Kept::new(SEASONS_KEPT));
    CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Whether `cached_episodes` has a season, without reading it.
pub fn has_cached_episodes(session: &Session, season_id: &str) -> bool {
    episodes_cache().contains(&(session.user_id.clone(), season_id.to_string()))
}

/// The episodes of a season as last read, if they have been since anything
/// was last watched, with any pictures downloaded since.
pub fn cached_episodes(session: &Session, season_id: &str) -> Option<Vec<Episode>> {
    let mut episodes = episodes_cache().get(&(session.user_id.clone(), season_id.to_string()))?;
    for episode in episodes.iter_mut().filter(|episode| episode.still.is_none()) {
        episode.still = kept_still(&episode.media);
    }
    Some(episodes)
}

/// A logo's width over its height, and whether it is light enough to read
/// on black: the mean luminance of its pixels, weighted by how opaque each
/// is, must be over `LIGHT_LOGO`. Worked out once per picture and kept.
pub(super) fn logo_look(path: &std::path::Path) -> Option<(f32, bool)> {
    use std::{collections::HashMap, sync::Mutex};
    static SEEN: Mutex<Option<HashMap<PathBuf, (f32, bool)>>> = Mutex::new(None);
    if let Some(known) = SEEN.lock().ok().and_then(|seen| seen.as_ref()?.get(path).copied()) {
        return Some(known);
    }
    // Saved as .jpg like every picture, but logos are PNGs: read the format
    // from the bytes, not the name.
    let picture = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.decode().ok()?;
    if picture.height() == 0 {
        return None;
    }
    let aspect = picture.width() as f32 / picture.height() as f32;
    let light = is_light_logo(&picture);
    if let Ok(mut seen) = SEEN.lock() {
        seen.get_or_insert_with(HashMap::new).insert(path.to_path_buf(), (aspect, light));
    }
    Some((aspect, light))
}

/// Whether a logo is light enough to read on black. Steam games' logos are
/// held to it too.
pub fn is_light_logo(picture: &image::DynamicImage) -> bool {
    // sRGB to linear light, for relative luminance.
    let linear = |c: u8| {
        let c = c as f32 / 255.;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    let (mut weight, mut sum) = (0f64, 0f64);
    for pixel in picture.thumbnail(256, 256).to_rgba8().pixels() {
        let [r, g, b, a] = pixel.0;
        let alpha = a as f64 / 255.;
        let luminance = 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
        weight += alpha;
        sum += alpha * luminance as f64;
    }
    weight > 0. && sum / weight > LIGHT_LOGO
}

/// Logos at or under this mean luminance (linear, 0 to 1) count as dark.
/// About 2.6 to 1 contrast against black. 17 Again's near-black logo is
/// 0.04; the darkest readable ones seen (Avengers' grey metal) are 0.16.
pub(super) const LIGHT_LOGO: f64 = 0.08;

/// The episodes of one season, with the pictures already downloaded (the
/// rest come from `still`). Kept for `cached_episodes`.
pub fn episodes(session: &Session, series_id: &str, season_id: &str) -> Result<Vec<Episode>> {
    let generation = episodes_cache().generation;
    let user = &session.user_id;
    let token = Some(session.token.as_str());
    let reply = get(&format!("/Shows/{series_id}/Episodes?userId={user}&seasonId={season_id}&isMissing=false&{DETAIL_FIELDS},MediaStreams"), token)?;
    let mut episodes: Vec<Episode> = list(&reply["Items"]).iter().filter_map(|item| episode(item, token)).collect();
    for episode in &mut episodes {
        episode.still = kept_still(&episode.media);
    }
    episodes_cache().insert(generation, (user.clone(), season_id.to_string()), episodes.clone());
    Ok(episodes)
}

/// Every episode of a show that is in the library, with the languages of
/// its sound and without pictures: what english.rs looks through. Call it
/// off the interface thread.
pub fn all_episodes(session: &Session, series_id: &str) -> Result<Vec<Episode>> {
    if !safe_id(series_id) {
        return Err(NOT_FOUND.into());
    }
    let user = &session.user_id;
    let token = Some(session.token.as_str());
    let reply = get(&format!("/Shows/{series_id}/Episodes?userId={user}&isMissing=false&Fields=Path,ParentId,MediaStreams"), token)?;
    Ok(list(&reply["Items"]).iter().filter_map(|item| episode(item, token)).collect())
}

/// The episode after `current` in its show, with its picture: what plays
/// next when it ends. None for the last episode and for anything that is not
/// an episode. Call it off the interface thread.
pub fn next_episode(session: &Session, current: &Media) -> Option<Episode> {
    if current.kind != "Episode" {
        return None;
    }
    let series = current.series_id.as_ref()?;
    let user = &session.user_id;
    let token = Some(session.token.as_str());
    // The list starts at the current episode itself.
    let reply = get(&format!("/Shows/{series}/Episodes?userId={user}&startItemId={}&isMissing=false&limit=3&{DETAIL_FIELDS}", current.id), token).ok()?;
    let items = list(&reply["Items"]);
    let after = items.iter().position(|item| item["Id"].as_str() == Some(current.id.as_str())).map_or(0, |at| at + 1);
    let mut next = episode(items.get(after)?, token)?;
    next.still = still(session, &next.media).or_else(|| fetch_tile(session, &next.media));
    Some(next)
}

/// An episode's season and number in its show.
pub fn place_in_show(session: &Session, id: &str) -> Option<(u64, u64)> {
    if !safe_id(id) {
        return None;
    }
    let item = get(&format!("/Users/{}/Items/{id}", session.user_id), Some(&session.token)).ok()?;
    Some((item["ParentIndexNumber"].as_u64()?, item["IndexNumber"].as_u64()?))
}

/// An episode's own picture, cut to 16:9 and kept like the other pictures.
/// None when the server has none for it (no tag): not a copy kept from
/// before it was taken away.
pub fn still(session: &Session, episode: &Media) -> Option<PathBuf> {
    let tag = episode.still_tag.as_deref()?;
    picture(&episode.id, "Primary", Some(tag), 480, Some(&session.token), true).and_then(|path| crate::library::tile_picture(&path))
}

/// `still`, only if it has been downloaded before.
pub(super) fn kept_still(episode: &Media) -> Option<PathBuf> {
    let tag = episode.still_tag.as_deref()?;
    picture(&episode.id, "Primary", Some(tag), 480, None, false).and_then(|path| crate::library::tile_picture(&path))
}

pub(super) fn episode(item: &Value, token: Option<&str>) -> Option<Episode> {
    let media = media(item, token, false)?;
    let episode = media.kind == "Episode";
    Some(Episode {
        season_number: if episode { item["ParentIndexNumber"].as_u64() } else { None },
        number: if episode { item["IndexNumber"].as_u64() } else { None },
        name: episode_name(item["Name"].as_str().unwrap_or(""), if episode { item["IndexNumber"].as_u64() } else { None }),
        overview: plain(item["Overview"].as_str().unwrap_or("")),
        runtime_ticks: item["RunTimeTicks"].as_u64().unwrap_or(0),
        played: item["UserData"]["Played"].as_bool().unwrap_or(false),
        still: None,
        audio: audio_languages(item),
        missing: None,
        media,
    })
}

/// An episode as an item reads, for tests elsewhere.
#[cfg(test)]
pub fn episode_of(item: &Value) -> Option<Episode> {
    episode(item, None)
}

/// An episode's name, or "Episode 7" where Jellyfin has only the file's
/// name for it ("The.Apothecary.Diaries.S03E07.1080p...", before its own
/// details arrive) or a database's own placeholder ("Episode #3.7").
pub(crate) fn episode_name(name: &str, number: Option<u64>) -> String {
    let name = name.trim();
    let placeholder = name.strip_prefix("Episode #").is_some_and(|place| place.split('.').all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit())));
    if !looks_like_a_file(name) && !placeholder {
        return name.to_string();
    }
    number.map_or_else(|| name.to_string(), |number| format!("Episode {number}"))
}

/// A release's file name rather than a title: words joined by dots or
/// underscores, or an S01E02 code in it.
pub(super) fn looks_like_a_file(name: &str) -> bool {
    // Two or more real words joined, not initials ("S.O.S.").
    let joined = !name.contains(' ') && name.split(['.', '_']).filter(|word| word.chars().filter(|c| c.is_alphabetic()).count() >= 2).count() >= 2;
    let lower = name.to_lowercase();
    let bytes = lower.as_bytes();
    let code = bytes.windows(6).any(|w| w[0] == b's' && w[1].is_ascii_digit() && w[2].is_ascii_digit() && w[3] == b'e' && w[4].is_ascii_digit() && w[5].is_ascii_digit());
    joined || code
}

/// The languages of an item's sound tracks, by name, each once (read with
/// `MediaStreams`; empty without).
pub(super) fn audio_languages(item: &Value) -> Vec<String> {
    let mut languages: Vec<String> = Vec::new();
    for stream in list(&item["MediaStreams"]).iter().filter(|stream| stream["Type"].as_str() == Some("Audio")) {
        let name = crate::player::language_name(stream["Language"].as_str().unwrap_or(""));
        if !name.is_empty() && !languages.contains(&name) {
            languages.push(name);
        }
    }
    languages
}

/// `1h 52m` or `24m`.
pub fn duration(seconds: u64) -> String {
    let (hours, minutes) = (seconds / 3600, (seconds / 60 % 60).max(if seconds < 3600 { 1 } else { 0 }));
    match (hours, minutes) {
        (0, minutes) => format!("{minutes}m"),
        (hours, 0) => format!("{hours}h"),
        (hours, minutes) => format!("{hours}h {minutes}m"),
    }
}

/// Overviews can carry a little HTML; keep only the words.
pub(super) fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;
    for c in text.chars() {
        match c {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn clock(ticks: u64) -> String {
    let seconds = ticks / 10_000_000;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

#[cfg(test)]
mod name_tests {
    use super::episode_name;

    #[test]
    fn a_file_name_is_not_shown_as_an_episode_name() {
        assert_eq!(episode_name("The.Apothecary.Diaries.S03E07.1080p.WEB-DL", Some(7)), "Episode 7");
        assert_eq!(episode_name("The Apothecary Diaries S03E08 1080p", Some(8)), "Episode 8");
        assert_eq!(episode_name("Episode #2.1", Some(1)), "Episode 1");
        assert_eq!(episode_name("Episode #2.1", None), "Episode #2.1");
        assert_eq!(episode_name("Episode #One", Some(1)), "Episode #One");
        assert_eq!(episode_name("Show_Name_Episode_3", Some(3)), "Episode 3");
        // Real names stay, dots and all.
        assert_eq!(episode_name("Hakuja Sen'nyo", Some(5)), "Hakuja Sen'nyo");
        assert_eq!(episode_name("Mr. Robot's Day Off", Some(2)), "Mr. Robot's Day Off");
        assert_eq!(episode_name("S.O.S.", Some(1)), "S.O.S.");
        // Without a number it is kept as it is.
        assert_eq!(episode_name("The.Show.S01E02", None), "The.Show.S01E02");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_languages_are_named_once_each() {
        let item = json!({ "MediaStreams": [
            { "Type": "Video" }, { "Type": "Audio", "Language": "jpn" }, { "Type": "Audio", "Language": "eng" },
            { "Type": "Audio", "Language": "jpn" }, { "Type": "Subtitle", "Language": "fre" }, { "Type": "Audio", "Language": "tlh" },
        ] });
        assert_eq!(audio_languages(&item), vec!["Japanese", "English", "TLH"]);
        assert!(audio_languages(&json!({})).is_empty());
    }

    /// An item as a tile reads it, without pictures or the server.
    fn from_tile(item: Value) -> Media {
        media(&item, None, false).unwrap()
    }

    #[test]
    fn describes_a_show() {
        let item = json!({
            "Id": "show", "Type": "Series", "Name": "The Show", "ProductionYear": 2008,
            "EndDate": "2013-09-29T00:00:00.0000000Z", "Status": "Ended", "OfficialRating": "TV-14",
            "Genres": ["Drama", "Crime", "Thriller", "Western"], "Overview": "<p>A teacher</p>turns.",
        });
        let seasons = ["Specials", "Season 1", "Season 2"]
            .iter()
            .enumerate()
            .map(|(at, name)| Season { id: format!("s{at}"), name: name.to_string(), ..Season::default() })
            .collect::<Vec<_>>();
        let next = episode(&json!({ "Id": "e", "Type": "Episode", "SeriesId": "show", "SeasonId": "s2" }), None);

        let opened = from_tile(json!({ "Id": "show", "Type": "Series", "Name": "The Show" }));
        let details = describe(&item, &opened, seasons.clone(), next.clone());
        assert!(details.series);
        assert_eq!(details.facts, ["2008–2013", "2 seasons", "Drama, Crime, Thriller"]);
        assert_eq!(details.overview, "A teacher turns.");
        assert_eq!(details.rating.as_deref(), Some("TV-14"));
        // The season of what Play starts is shown first...
        assert_eq!(details.season_id.as_deref(), Some("s2"));
        assert!(details.logo.is_none() && details.backdrop.is_none());

        // ...unless a season was opened, or there is nothing to play.
        let opened = from_tile(json!({ "Id": "s1", "Type": "Season", "SeriesId": "show" }));
        assert_eq!(describe(&item, &opened, seasons.clone(), next).season_id.as_deref(), Some("s1"));
        assert_eq!(describe(&item, &opened, seasons.clone(), None).season_id.as_deref(), Some("s1"));
        let opened = from_tile(json!({ "Id": "show", "Type": "Series" }));
        assert_eq!(describe(&item, &opened, seasons, None).season_id.as_deref(), Some("s0"));
    }

    #[test]
    fn a_folder_of_another_seasons_episodes_is_no_season() {
        let season = |id: &str, number: Option<u64>| Season { id: id.into(), name: id.into(), number, ..Season::default() };
        let ids = |seasons: &[Season]| seasons.iter().map(|season| season.id.clone()).collect::<Vec<_>>();

        // Season 1's file in a folder called Season 2.
        let tidy = without_folders(vec![season("one", Some(1)), season("two", Some(2))], &[(Some(1), "two")]);
        assert_eq!(ids(&tidy), ["one"]);
        assert!(tidy[0].is("two") && tidy[0].is("one"));
        // What Play starts is filed under the folder: its season is shown.
        let opened = from_tile(json!({ "Id": "show", "Type": "Series" }));
        let next = |season: u64, id: &str| episode(&json!({ "Id": "e", "Type": "Episode", "SeriesId": "show", "SeasonId": id, "ParentIndexNumber": season }), None);
        assert_eq!(season_to_show(&opened, &tidy, next(1, "two").as_ref()).as_deref(), Some("one"));

        // One folder with every season and a special in it.
        let seasons = vec![season("sp", Some(0)), season("one", Some(1)), season("two", Some(2)), season("S01-S02", None)];
        let tidy = without_folders(seasons, &[(Some(0), "S01-S02"), (Some(1), "S01-S02"), (Some(2), "S01-S02")]);
        assert_eq!(ids(&tidy), ["sp", "one", "two"]);
        assert_eq!(season_to_show(&opened, &tidy, next(2, "S01-S02").as_ref()).as_deref(), Some("two"));
        let folder = from_tile(json!({ "Id": "S01-S02", "Type": "Season", "SeriesId": "show" }));
        assert_eq!(season_to_show(&folder, &tidy, None).as_deref(), Some("one"));

        // Two halves of a season in folders of their own names, and specials
        // numbered in a season.
        let seasons = vec![season("sp", Some(0)), season("one", Some(1)), season("two", Some(2)), season("S01P01", None), season("S01P02", None)];
        let held = [(Some(2), "sp"), (Some(2), "two"), (Some(1), "S01P01"), (Some(1), "S01P02")];
        assert_eq!(ids(&without_folders(seasons, &held)), ["one", "two"]);

        // Kept: the only place an episode is, and one with nothing in it.
        let seasons = vec![season("one", Some(1)), season("extras", None), season("three", Some(3))];
        assert_eq!(ids(&without_folders(seasons, &[(Some(1), "one"), (None, "extras")])), ["one", "extras", "three"]);
    }

    #[test]
    fn describes_a_movie() {
        let item = json!({ "Id": "m", "Type": "Movie", "ProductionYear": 1999, "RunTimeTicks": 81_600_000_000u64 });
        let opened = from_tile(json!({ "Id": "m", "Type": "Movie", "Name": "From the tile" }));
        let details = describe(&item, &opened, Vec::new(), episode(&item, None));
        assert!(!details.series);
        assert_eq!(details.title, "From the tile");
        assert_eq!(details.facts, ["1999", "2h 16m"]);
        assert_eq!(details.up_next.map(|next| next.media.id).as_deref(), Some("m"));
        assert_eq!(details.season_id, None);
    }

    #[test]
    fn keeps_only_the_latest_reads() {
        let mut kept = Kept::new(2);
        let key = |id: &str| ("user".to_string(), id.to_string());
        kept.insert(0, key("a"), 1);
        kept.insert(0, key("b"), 2);
        // Read again: newest now, and nothing is pushed out.
        kept.insert(0, key("a"), 3);
        assert_eq!((kept.get(&key("a")), kept.get(&key("b"))), (Some(3), Some(2)));
        kept.insert(0, key("c"), 4);
        assert_eq!((kept.get(&key("a")), kept.get(&key("b")), kept.get(&key("c"))), (Some(3), None, Some(4)));
    }

    #[test]
    fn keeps_pages_until_something_is_watched() {
        let session = Session { token: "none".into(), user_id: "cache-test".into() };
        let other = Session { token: "none".into(), user_id: "someone else".into() };
        let opened = from_tile(json!({ "Id": "cached", "Type": "Movie" }));
        let item = json!({ "Id": "cached", "Type": "Movie", "Name": "Kept" });
        assert!(cached_details(&session, &opened).is_none());
        let generation = details_cache().generation;
        remember_details(generation, &session, &opened, &describe(&item, &opened, Vec::new(), None));
        assert_eq!(cached_details(&session, &opened).map(|details| details.title).as_deref(), Some("Kept"));
        assert!(cached_details(&other, &opened).is_none());
        forget_details();
        assert!(cached_details(&session, &opened).is_none());
        // A read that started before something was watched is not kept.
        remember_details(generation, &session, &opened, &describe(&item, &opened, Vec::new(), None));
        assert!(cached_details(&session, &opened).is_none());
    }

    #[test]
    fn bad_details_never_panic() {
        let item = json!({
            "Id": "show", "Type": "Series", "Name": "The Show", "ProductionYear": 2008, "RunTimeTicks": 81_600_000_000u64,
            "EndDate": "2013-09-29T00:00:00.0000000Z", "Status": "Ended", "OfficialRating": "TV-14", "CommunityRating": 8.9,
            "Genres": ["Drama", "Crime"], "Overview": "<p>A <b>teacher</b></p>turns &amp; more", "ImageTags": {"Logo": "l"},
            "BackdropImageTags": ["b"],
        });
        let opened = from_tile(json!({ "Id": "show", "Type": "Series", "Name": "The Show" }));
        let seasons = vec![Season { id: "s1".into(), name: "Season 1".into(), ..Season::default() }];
        let sample_episode = json!({
            "Id": "e", "Type": "Episode", "SeriesId": "show", "SeasonId": "s1", "IndexNumber": 3, "ParentIndexNumber": 1,
            "Name": "Three", "Overview": "<i>x</i>", "RunTimeTicks": 14_400_000_000u64, "ImageTags": {"Primary": "p"},
            "UserData": {"Played": true, "PlaybackPositionTicks": 99_999_999_999_999u64},
        });
        for value in crate::fuzz::values(&item) {
            describe(&value, &opened, seasons.clone(), None);
            describe(&value, &opened, Vec::new(), episode(&sample_episode, None));
        }
        for value in crate::fuzz::values(&sample_episode) {
            if let Some(episode) = episode(&value, None) {
                episode.code();
                episode.left();
                episode.progress();
            }
        }
        for text in crate::fuzz::texts("<p>A <b>teacher</b></p>turns &amp; more &lt; &#39; &unknown; <br/>") {
            plain(&text);
        }
        for ticks in [0, 1, u64::MAX] {
            clock(ticks);
            duration(ticks);
        }
    }
}
