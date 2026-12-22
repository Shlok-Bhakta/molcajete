//! Watching what is not in the library: one episode, or a movie, streamed
//! and played in about a minute, with nothing kept on the drive.
//!
//! A on an episode (a title's page, or a show's row) or Watch on a movie
//! comes here. The show or movie is put in Sonarr or Radarr if it is not
//! there yet (tagged `stream`, watched for nothing, so neither ever fetches
//! anything for it by itself), the indexers are asked for that one episode,
//! and the best release that is that episode alone (never a season or a
//! pack of seasons) is handed to the streaming client. Its files are read
//! from Usenet as they play; the library gets a link to them. A release
//! that turns out broken (missing articles, fails in seconds) is dropped
//! and the next is tried. Once Sonarr or Radarr have it in the library,
//! Jellyfin is told and the item it makes is played.
//!
//! The episode is watched for only while its release is handed over:
//! Sonarr will not take a release for one it is not watching for, and one
//! left watched would be fetched by Sonarr on its own. What is switched on
//! is written down first (`watching.json`), so a copy that ends half way is
//! tidied by the next (`tidy`). A show or movie watched this way keeps the
//! `stream` tag, so that anything Sonarr or Radarr fetch for it by
//! themselves (a release that failed is searched for again, watched for or
//! not) goes to the streaming client too, never to the one that downloads.
//!
//! TMDB (the title's page) and Sonarr (TVDB) can number a show's episodes
//! differently, anime most of all: an episode chosen on a title's page is
//! found in Sonarr by the day it came out where the two disagree.
//!
//! While an episode plays, the next one is started the same way, not
//! played, so it is there when the episode ends (`bring_next`).

use std::{
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use crate::{
    jellyfin::{self, Session},
    requests::{
        api,
        servers::{self, Server, Service},
    },
    versions::{self, Place, Version},
};

/// The releases tried before giving up.
const TRIES: usize = 6;
/// How long a release handed over is given to show in the queue.
const TO_START: Duration = Duration::from_secs(30);
/// How long a streamed release is given to be in the library. They are in
/// within 15 to 30 seconds; a broken one fails within a few.
const TO_ARRIVE: Duration = Duration::from_secs(180);
/// How long Jellyfin is given to take in a file it was told of.
const TO_SHOW: Duration = Duration::from_secs(90);
const POLL: Duration = Duration::from_secs(2);
/// TMDB's keyword for anime, which Sonarr keeps in a folder and numbering
/// of its own.
pub const ANIME_KEYWORD: u64 = 210024;

/// A show, as a title's page or Sonarr knows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Show {
    pub title: String,
    pub tvdb: Option<u64>,
    pub tmdb: Option<u64>,
    pub anime: bool,
}

/// What to watch.
#[derive(Clone, Debug, PartialEq)]
pub enum What {
    /// An episode by its season and number, and the day it came out where
    /// they are TMDB's (a title's page), to find it in Sonarr by.
    Episode { show: Show, season: u64, number: u64, aired: Option<String> },
    Movie { title: String, tmdb: u64, year: Option<u64> },
}

impl What {
    /// "My Hero Academia S1 E3", "Dune".
    pub fn name(&self) -> String {
        match self {
            What::Episode { show, season, number, .. } => format!("{} S{season}:E{number}", show.title),
            What::Movie { title, .. } => title.clone(),
        }
    }
}

/// How it is going, for the notice while it starts.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Finding,
    /// Trying a release: its sound and quality, which try of how many.
    Trying { words: String, at: usize, of: usize },
    /// In the library, waiting for Jellyfin.
    Opening,
}

impl Step {
    pub fn words(&self) -> String {
        match self {
            Step::Finding => "Finding a version…".into(),
            Step::Trying { words, at: 1, .. } => format!("Starting {words}…"),
            Step::Trying { words, at, of } => format!("That one was broken: trying {words} ({at} of {of})…"),
            Step::Opening => "Almost there…".into(),
        }
    }
}

/// Which watch is the latest: an older one still going stops at its next
/// step instead of playing.
static LATEST: AtomicU64 = AtomicU64::new(0);

/// A new watch, which replaces any still starting.
pub fn begin() -> u64 {
    LATEST.fetch_add(1, Ordering::SeqCst) + 1
}

/// The latest watch's number: a playback started by it passes it on to
/// `bring_next`.
pub fn latest() -> u64 {
    LATEST.load(Ordering::SeqCst)
}

fn current(number: u64) -> Result<(), String> {
    if LATEST.load(Ordering::SeqCst) == number { Ok(()) } else { Err(STOPPED.into()) }
}

/// What a watch that was replaced or stopped ends with.
pub const STOPPED: &str = "stopped";

fn server(service: Service) -> Server {
    servers::load().resolve(service)
}

/// Gets `what` into the library, streamed, and returns the Jellyfin id to
/// play. `number` is from `begin`; `step` hears how it is going. Call it
/// off the interface thread: it takes about a minute.
pub fn watch(session: &Session, what: &What, number: u64, step: &(dyn Fn(Step) + Sync)) -> Result<String, String> {
    let _hold = crate::update::hold();
    step(Step::Finding);
    tidy();
    let service = match what {
        What::Episode { .. } => Service::Sonarr,
        What::Movie { .. } => Service::Radarr,
    };
    let arr = server(service);
    let name = service.name();
    if arr.key.is_empty() {
        return Err(format!("{name} is not set up"));
    }
    let clients = api::call(&arr, "GET", "/api/v3/downloadclient", None).map_err(|error| format!("{name}: {error}"))?;
    let tags = api::call(&arr, "GET", "/api/v3/tag", None).map_err(|error| format!("{name}: {error}"))?;
    let client = versions::client(&clients, &tags, true).ok_or("Streaming is not set up: no download client has the stream tag")?;
    let client_name = clients.as_array().into_iter().flatten().find(|one| one["id"].as_u64() == Some(client)).and_then(|one| one["name"].as_str()).unwrap_or("").to_string();
    let tag = stream_tag(&tags);
    let target = match what {
        What::Episode { show, season, number: episode, aired } => episode_target(&arr, show, *season, *episode, aired.as_deref(), tag)?,
        What::Movie { title, tmdb, year } => movie_target(&arr, title, *tmdb, *year, tag)?,
    };
    current(number)?;
    let mut target = target;
    if target.file.is_none() {
        match Busy::claim(&target.place) {
            Some(_busy) => get_it(&arr, &target, client, &client_name, number, step)?,
            // Being fetched already (asked for twice, or ahead and asked
            // for): that one is waited for.
            None => wait_for_file(&arr, &target.place, number)?,
        }
        target.file = file_of(&arr, &target.place)?;
    }
    step(Step::Opening);
    let file = target.file.clone().ok_or("It is in, but its file cannot be found")?;
    let _ = jellyfin::files_changed(session, &[file.clone().into()], true);
    let _ = jellyfin::take_in(session, &file, &target.place.title);
    let file_name = file.rsplit('/').next().unwrap_or(&file).to_string();
    let kind = if service == Service::Radarr { "Movie" } else { "Episode" };
    let started = Instant::now();
    loop {
        current(number)?;
        if let Ok(Some(id)) = jellyfin::find_file(session, kind, &target.place.title, &file_name) {
            return Ok(id);
        }
        if started.elapsed() > TO_SHOW {
            return Err("It is in the library, but Jellyfin has not taken it in yet: it will be on its page in a minute".into());
        }
        std::thread::sleep(POLL);
    }
}

/// Tries the releases, best first, until one is in the library.
fn get_it(arr: &Server, target: &Target, client: u64, client_name: &str, number: u64, step: &(dyn Fn(Step) + Sync)) -> Result<(), String> {
    {
        let versions = versions::find_missing(target.place.clone())?.versions;
        let mut tried = 0;
        let mut why = String::from("No release of it alone was found");
        let mut arrived = false;
        for version in &versions {
            if tried == TRIES {
                break;
            }
            current(number)?;
            // In meanwhile (another copy, or Sonarr by itself).
            if has_file(arr, &target.place)? {
                arrived = true;
                break;
            }
            if !alone(arr, &target.place, version) {
                continue;
            }
            tried += 1;
            step(Step::Trying { words: format!("{} {}", version.sound.words(), version.quality).trim().to_string(), at: tried, of: TRIES.min(versions.len()) });
            match try_one(arr, target, version, client, client_name, number) {
                Ok(()) => {
                    arrived = true;
                    break;
                }
                Err(error) if error == STOPPED => return Err(error),
                Err(error) => why = error,
            }
        }
        if !arrived {
            return Err(if tried == 0 { why } else { format!("No version would play ({why})") });
        }
    }
    Ok(())
}

/// Waits for what another watch is fetching.
fn wait_for_file(arr: &Server, place: &Place, number: u64) -> Result<(), String> {
    let started = Instant::now();
    loop {
        current(number)?;
        if has_file(arr, place)? {
            return Ok(());
        }
        if started.elapsed() > TO_ARRIVE {
            return Err("It is being fetched, but has not come in".into());
        }
        std::thread::sleep(POLL);
    }
}

/// What is being fetched now, by episode or movie: one watch at a time each.
static BUSY: Mutex<Vec<(bool, u64)>> = Mutex::new(Vec::new());

struct Busy((bool, u64));

impl Busy {
    fn key(place: &Place) -> (bool, u64) {
        (place.service == Service::Radarr, place.episode.unwrap_or(place.id))
    }

    fn claim(place: &Place) -> Option<Busy> {
        let key = Busy::key(place);
        let mut busy = BUSY.lock().ok()?;
        if busy.contains(&key) {
            return None;
        }
        busy.push(key);
        Some(Busy(key))
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        if let Ok(mut busy) = BUSY.lock() {
            busy.retain(|key| *key != self.0);
        }
    }
}

/// The `stream` tag's id, where there is one.
fn stream_tag(tags: &Value) -> Option<u64> {
    tags.as_array()?.iter().find(|tag| tag["label"].as_str().is_some_and(|label| label.eq_ignore_ascii_case("stream")))?["id"].as_u64()
}

/// Where the thing is in Sonarr or Radarr, and its file if it has one.
struct Target {
    place: Place,
    file: Option<String>,
}

/// The episode in Sonarr: the show put there first if it is not.
fn episode_target(sonarr: &Server, show: &Show, season: u64, number: u64, aired: Option<&str>, tag: Option<u64>) -> Result<Target, String> {
    let series = match find_series(sonarr, show)? {
        Some(series) => {
            keep_tag(sonarr, &format!("/api/v3/series/{}", series["id"]), tag);
            series
        }
        None => add_series(sonarr, show, tag)?,
    };
    let id = series["id"].as_u64().ok_or("Sonarr: a show with no id")?;
    // A show just added has its episodes read a moment later.
    let started = Instant::now();
    let episode = loop {
        let list = api::call(sonarr, "GET", &format!("/api/v3/episode?seriesId={id}"), None).map_err(|error| format!("Sonarr: {error}"))?;
        let found = pick_episode(list.as_array().map_or(&[], Vec::as_slice), season, number, aired).cloned();
        match found {
            Some(episode) => break episode,
            None if list.as_array().is_some_and(|list| !list.is_empty()) || started.elapsed() > Duration::from_secs(40) => {
                return Err(format!("Sonarr does not know season {season} episode {number}"));
            }
            None => std::thread::sleep(POLL),
        }
    };
    let place = Place {
        service: Service::Sonarr,
        id,
        episode: episode["id"].as_u64(),
        season: episode["seasonNumber"].as_u64(),
        number: episode["episodeNumber"].as_u64(),
        title: series["title"].as_str().unwrap_or(&show.title).to_string(),
        tvdb: series["tvdbId"].as_u64().filter(|id| *id > 0).or(show.tvdb),
        tmdb: None,
        year: None,
        original: series["originalLanguage"]["name"].as_str().map(str::to_string),
    };
    let file = if episode["hasFile"].as_bool() == Some(true) { file_of(sonarr, &place)? } else { None };
    Ok(Target { place, file })
}

/// Sonarr's episode for one chosen by its season and number: the same
/// numbers, unless `aired` (TMDB's day for it) says otherwise. Then the one
/// that came out that day, or a day either side (time zones); of several,
/// the one with the same numbers.
pub fn pick_episode<'a>(list: &'a [Value], season: u64, number: u64, aired: Option<&str>) -> Option<&'a Value> {
    let same = |episode: &&Value| episode["seasonNumber"].as_u64() == Some(season) && episode["episodeNumber"].as_u64() == Some(number);
    let exact = list.iter().find(same);
    let Some(day) = aired.and_then(days) else { return exact };
    let near = |episode: &&Value| episode["seasonNumber"].as_u64().is_some_and(|season| season > 0) && episode["airDate"].as_str().and_then(days).is_some_and(|other| other.abs_diff(day) <= 1);
    if exact.is_some_and(|episode| near(&episode)) {
        return exact;
    }
    let close: Vec<&Value> = list.iter().filter(near).collect();
    match close.as_slice() {
        [one] => Some(one),
        _ => exact,
    }
}

/// Days since 1970 of a year-month-day date (Howard Hinnant's
/// days_from_civil).
fn days(date: &str) -> Option<u64> {
    let mut parts = date.get(..10)?.split('-').map(str::parse::<i64>);
    let (year, month, day) = (parts.next()?.ok()?, parts.next()?.ok()?, parts.next()?.ok()?);
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    u64::try_from(era * 146_097 + doe - 719_468).ok()
}

/// Gives a show or movie already there the stream tag, so whatever Sonarr
/// or Radarr fetch for it by themselves streams too.
fn keep_tag(arr: &Server, path: &str, tag: Option<u64>) {
    let Some(tag) = tag else { return };
    let Ok(mut item) = api::call(arr, "GET", path, None) else { return };
    let tags = item["tags"].as_array().cloned().unwrap_or_default();
    if tags.iter().any(|one| one.as_u64() == Some(tag)) {
        return;
    }
    item["tags"] = Value::Array(tags.into_iter().chain([json!(tag)]).collect());
    let _ = api::call(arr, "PUT", path, Some(item));
}

fn find_series(sonarr: &Server, show: &Show) -> Result<Option<Value>, String> {
    let list = api::call(sonarr, "GET", "/api/v3/series", None).map_err(|error| format!("Sonarr: {error}"))?;
    Ok(list
        .as_array()
        .into_iter()
        .flatten()
        .find(|series| {
            show.tvdb.is_some_and(|tvdb| series["tvdbId"].as_u64() == Some(tvdb)) || show.tmdb.is_some_and(|tmdb| series["tmdbId"].as_u64() == Some(tmdb))
        })
        .cloned())
}

/// Puts the show in Sonarr, watched for nothing and tagged to stream, in
/// the folder and size requests use (Jellyseerr's settings for Sonarr).
fn add_series(sonarr: &Server, show: &Show, tag: Option<u64>) -> Result<Value, String> {
    let tvdb = show.tvdb.ok_or("TMDB does not give this show's TVDB id, which Sonarr needs")?;
    let found = api::call_within(sonarr, "GET", &format!("/api/v3/series/lookup?term=tvdb:{tvdb}"), None, Duration::from_secs(30)).map_err(|error| format!("Sonarr: {error}"))?;
    let mut series = found.as_array().and_then(|list| list.first()).cloned().ok_or("Sonarr cannot find this show")?;
    let defaults = defaults(Service::Sonarr, show.anime);
    let folder = match defaults.folder {
        Some(folder) => folder,
        None => first_root(sonarr)?,
    };
    let profile = match defaults.profile {
        Some(profile) => profile,
        None => first_profile(sonarr)?,
    };
    if let Some(seasons) = series["seasons"].as_array_mut() {
        for season in seasons {
            season["monitored"] = json!(false);
        }
    }
    series["qualityProfileId"] = json!(profile);
    series["rootFolderPath"] = json!(folder);
    series["seasonFolder"] = json!(true);
    series["monitored"] = json!(true);
    series["monitorNewItems"] = json!("none");
    series["seriesType"] = json!(if show.anime { "anime" } else { "standard" });
    series["tags"] = json!(tag.into_iter().collect::<Vec<_>>());
    series["addOptions"] = json!({ "monitor": "none", "searchForMissingEpisodes": false, "searchForCutoffUnmetEpisodes": false });
    api::call_within(sonarr, "POST", "/api/v3/series", Some(series), Duration::from_secs(30)).map_err(|error| format!("Sonarr could not add the show: {error}"))
}

/// What Radarr can say of a movie by its TMDB number, in the library or not.
pub fn look_up_movie(radarr: &Server, tmdb: u64) -> Result<Value, String> {
    api::call_within(radarr, "GET", &format!("/api/v3/movie/lookup/tmdb?tmdbId={tmdb}"), None, Duration::from_secs(30)).map_err(|error| format!("Radarr: {error}"))
}

/// Puts a movie `look_up_movie` found in Radarr, watched for nothing: in the
/// folder requests use, or the one it is in already (`there`: the library
/// folder, and the movie's in it), whose file Radarr then takes in.
pub fn add_movie(radarr: &Server, mut movie: Value, there: Option<(String, String)>, tag: Option<u64>) -> Result<Value, String> {
    let defaults = defaults(Service::Radarr, false);
    movie["qualityProfileId"] = json!(match defaults.profile {
        Some(profile) => profile,
        None => first_profile(radarr)?,
    });
    let root = match (&there, defaults.folder) {
        (Some((root, _)), _) => root.clone(),
        (None, Some(folder)) => folder,
        (None, None) => first_root(radarr)?,
    };
    movie["rootFolderPath"] = json!(root);
    if let Some((_, folder)) = there {
        movie["path"] = json!(folder);
    }
    movie["monitored"] = json!(false);
    movie["minimumAvailability"] = json!("released");
    movie["tags"] = json!(tag.into_iter().collect::<Vec<_>>());
    movie["addOptions"] = json!({ "searchForMovie": false, "monitor": "none" });
    api::call_within(radarr, "POST", "/api/v3/movie", Some(movie), Duration::from_secs(30)).map_err(|error| format!("Radarr could not add the movie: {error}"))
}

/// The movie in Radarr: put there first if it is not.
fn movie_target(radarr: &Server, title: &str, tmdb: u64, year: Option<u64>, tag: Option<u64>) -> Result<Target, String> {
    let list = api::call(radarr, "GET", &format!("/api/v3/movie?tmdbId={tmdb}"), None).map_err(|error| format!("Radarr: {error}"))?;
    let movie = match list.as_array().and_then(|list| list.first()).cloned() {
        Some(movie) => {
            keep_tag(radarr, &format!("/api/v3/movie/{}", movie["id"]), tag);
            movie
        }
        None => {
            let movie = look_up_movie(radarr, tmdb)?;
            add_movie(radarr, movie, None, tag)?
        }
    };
    let place = Place {
        service: Service::Radarr,
        id: movie["id"].as_u64().ok_or("Radarr: a movie with no id")?,
        episode: None,
        season: None,
        number: None,
        title: movie["title"].as_str().unwrap_or(title).to_string(),
        tvdb: None,
        tmdb: Some(tmdb),
        year: movie["year"].as_u64().or(year),
        original: movie["originalLanguage"]["name"].as_str().map(str::to_string),
    };
    let file = movie["movieFile"]["path"].as_str().map(str::to_string);
    Ok(Target { place, file })
}

/// The folder and size Jellyseerr asks Sonarr or Radarr for.
#[derive(Default)]
struct Defaults {
    folder: Option<String>,
    profile: Option<u64>,
}

fn defaults(service: Service, anime: bool) -> Defaults {
    let jellyseerr = server(Service::Jellyseerr);
    let path = if service == Service::Radarr { "/api/v1/settings/radarr" } else { "/api/v1/settings/sonarr" };
    let Ok(list) = api::call(&jellyseerr, "GET", path, None) else { return Defaults::default() };
    let servers: Vec<&Value> = list.as_array().into_iter().flatten().filter(|server| server["is4k"].as_bool() != Some(true)).collect();
    let Some(chosen) = servers.iter().find(|server| server["isDefault"].as_bool() == Some(true)).or(servers.first()) else { return Defaults::default() };
    let pick = |anime_key: &str, key: &str| if anime { chosen[anime_key].clone() } else { Value::Null }.as_str().map(str::to_string).or_else(|| chosen[key].as_str().map(str::to_string));
    Defaults {
        folder: pick("activeAnimeDirectory", "activeDirectory"),
        profile: if anime { chosen["activeAnimeProfileId"].as_u64() } else { None }.or(chosen["activeProfileId"].as_u64()),
    }
}

fn first_root(arr: &Server) -> Result<String, String> {
    let roots = api::call(arr, "GET", "/api/v3/rootfolder", None)?;
    roots.as_array().and_then(|list| list.first()).and_then(|root| root["path"].as_str()).map(str::to_string).ok_or_else(|| "No library folder is set up there".into())
}

fn first_profile(arr: &Server) -> Result<u64, String> {
    let profiles = api::call(arr, "GET", "/api/v3/qualityprofile", None)?;
    let list = profiles.as_array().cloned().unwrap_or_default();
    list.iter().find(|profile| profile["name"].as_str() == Some("HD-1080p")).or(list.first()).and_then(|profile| profile["id"].as_u64()).ok_or_else(|| "No quality profile is set up there".into())
}

/// Whether a release is this episode alone (or this movie), as Sonarr or
/// Radarr read its name: not another show's, not a season, not several.
fn alone(arr: &Server, place: &Place, version: &Version) -> bool {
    let Ok(parsed) = api::call(arr, "GET", &format!("/api/v3/parse?title={}", api::encode(&version.title)), None) else { return false };
    if !versions::is_for(place, &parsed) {
        return false;
    }
    if place.service == Service::Radarr {
        return true;
    }
    single_episode(&parsed)
}

/// One episode, by Sonarr's reading: not a full season, not several seasons,
/// not several episodes.
pub fn single_episode(parsed: &Value) -> bool {
    let info = &parsed["parsedEpisodeInfo"];
    info["fullSeason"].as_bool() != Some(true)
        && info["isMultiSeason"].as_bool() != Some(true)
        && info["isSeasonExtra"].as_bool() != Some(true)
        && parsed["episodes"].as_array().is_some_and(|episodes| episodes.len() == 1)
}

/// Where what this copy switched on in Sonarr or Radarr is written down.
fn switched_file() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("MOLCAJETE_WATCHING_FILE") {
        return Some(path.into());
    }
    Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state/molcajete/watching.json"))
}

/// One thing switched on: `path` is its address there ("/api/v3/episode/7").
static SWITCHED: Mutex<()> = Mutex::new(());

/// Those this copy switched on and still needs, a season being looked for
/// say: not left over from one that ended (`tidy`).
static IN_USE: Mutex<Vec<(Service, String)>> = Mutex::new(Vec::new());

/// Notes that `path` is needed (once more), or that one need for it is over.
fn needs(service: Service, path: &str, on: bool) {
    let mut all = IN_USE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let one = (service, path.to_string());
    if on {
        all.push(one);
    } else if let Some(at) = all.iter().position(|other| *other == one) {
        all.swap_remove(at);
    }
}

fn needed(service: Service, path: &str) -> bool {
    IN_USE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).iter().any(|(of, other)| (*of, other.as_str()) == (service, path))
}

fn switched() -> Vec<Value> {
    switched_file().and_then(|path| std::fs::read(path).ok()).and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()).and_then(|value| value.as_array().cloned()).unwrap_or_default()
}

fn write_switched(list: &[Value]) {
    let Some(path) = switched_file() else { return };
    if list.is_empty() {
        let _ = std::fs::remove_file(path);
        return;
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = crate::library::write_atomic(&path, |temp| std::fs::write(temp, Value::Array(list.to_vec()).to_string()));
}

/// Writes down (or crosses off) one thing switched on.
fn note(service: Service, path: &str, on: bool) {
    let _held = SWITCHED.lock();
    let entry = json!({ "radarr": service == Service::Radarr, "path": path });
    let mut list = switched();
    list.retain(|one| *one != entry);
    if on {
        list.push(entry);
    }
    write_switched(&list);
}

/// Switches off what a copy that ended half way left switched on.
pub fn tidy() {
    let list = {
        let _held = SWITCHED.lock();
        switched()
    };
    for entry in list {
        let service = if entry["radarr"].as_bool() == Some(true) { Service::Radarr } else { Service::Sonarr };
        let Some(path) = entry["path"].as_str().filter(|path| !needed(service, path)) else { continue };
        if set_monitored(&server(service), path, false).is_ok() {
            note(service, path, false);
        }
    }
}

/// The address of the episode (or movie) itself, which says whether it is
/// watched for.
fn item_path(place: &Place) -> Option<String> {
    match (place.service, place.episode) {
        (Service::Radarr, _) => Some(format!("/api/v3/movie/{}", place.id)),
        (_, Some(episode)) => Some(format!("/api/v3/episode/{episode}")),
        _ => None,
    }
}

fn set_monitored(arr: &Server, path: &str, on: bool) -> Result<(), String> {
    match path.strip_prefix("/api/v3/episode/").and_then(|id| id.parse::<u64>().ok()) {
        Some(episode) => api::call(arr, "PUT", "/api/v3/episode/monitor", Some(json!({ "episodeIds": [episode], "monitored": on }))).map(|_| ()),
        None => {
            let mut item = api::call(arr, "GET", path, None)?;
            item["monitored"] = json!(on);
            api::call(arr, "PUT", path, Some(item)).map(|_| ())
        }
    }
}

/// The episodes of a season nobody asked for by number, each by its address.
fn season_paths(arr: &Server, place: &Place) -> Result<Vec<String>, String> {
    let (Service::Sonarr, None, Some(season)) = (place.service, place.episode, place.season) else { return Ok(Vec::new()) };
    let episodes = api::call(arr, "GET", &format!("/api/v3/episode?seriesId={}&seasonNumber={season}", place.id), None)?;
    let ids = episodes.as_array().into_iter().flatten().filter(|episode| episode["seasonNumber"].as_u64() == Some(season)).filter_map(|episode| episode["id"].as_u64());
    Ok(ids.map(|id| format!("/api/v3/episode/{id}")).collect())
}

/// Has Sonarr or Radarr watch for it, for a release to be taken for it: the
/// episode (or a season's) and its show, or the movie. A release handed over
/// for anything else is turned down ("Series is not monitored"). Returns
/// what was switched on (and written down), to switch off again; what was
/// watched for already stays.
pub fn watch_for(arr: &Server, place: &Place) -> Result<Vec<String>, String> {
    let show = (place.service == Service::Sonarr).then(|| format!("/api/v3/series/{}", place.id));
    switch_on(arr, place.service, show.into_iter().chain(item_path(place)).chain(season_paths(arr, place)?))
}

/// The same by their addresses.
pub fn switch_on(arr: &Server, service: Service, paths: impl IntoIterator<Item = String>) -> Result<Vec<String>, String> {
    let mut on = Vec::new();
    for path in paths {
        let item = api::call(arr, "GET", &path, None)?;
        if item["monitored"].as_bool() == Some(true) {
            continue;
        }
        needs(service, &path, true);
        note(service, &path, true);
        if let Err(error) = set_monitored(arr, &path, true) {
            stop_watching(arr, service, &on);
            needs(service, &path, false);
            note(service, &path, false);
            return Err(error);
        }
        on.push(path);
    }
    Ok(on)
}

/// Switches off what `watch_for` switched on, and crosses it off.
pub fn stop_watching(arr: &Server, service: Service, on: &[String]) {
    for path in on {
        needs(service, path, false);
        if set_monitored(arr, path, false).is_ok() {
            note(service, path, false);
        }
    }
}

/// Hands one release to the streaming client and waits for it to be in
/// the library, or to fail. It is watched for only while it is handed over.
fn try_one(arr: &Server, target: &Target, version: &Version, client: u64, client_name: &str, number: u64) -> Result<(), String> {
    let place = &target.place;
    let url = version.download_url.as_ref().ok_or("no address to fetch it from")?;
    let on = watch_for(arr, place)?;
    let push = json!({ "title": version.title, "downloadUrl": url, "protocol": "usenet", "publishDate": version.publish_date, "downloadClientId": client });
    let pushed = api::call_within(arr, "POST", "/api/v3/release/push", Some(push), Duration::from_secs(60));
    // Handed over (or not): watched for no longer. Sonarr and Radarr follow
    // what they have sent to a client whether or not it is watched for.
    stop_watching(arr, place.service, &on);
    let result = pushed.and_then(|answer| match turned_down(&answer) {
        Some(why) => Err(why),
        None => follow(arr, place, number, client_name, &version.title),
    });
    result.map_err(|error| servers::redact(&error, &server(Service::Prowlarr).key))
}

/// Why Sonarr or Radarr turned a release down, if they did.
fn turned_down(answer: &Value) -> Option<String> {
    let decisions: Vec<&Value> = match answer {
        Value::Array(list) => list.iter().collect(),
        one => vec![one],
    };
    decisions.iter().find_map(|decision| {
        let reasons: Vec<&str> = decision["rejections"].as_array().into_iter().flatten().filter_map(|reason| reason.as_str().or(reason["reason"].as_str())).collect();
        (decision["approved"].as_bool() == Some(false) || decision["rejected"].as_bool() == Some(true)).then(|| if reasons.is_empty() { "turned down".to_string() } else { reasons.join("; ") })
    })
}

/// Follows a release handed over: in the queue, then in the library. One
/// that fails, or that Sonarr or Radarr cannot take in, is taken out of the
/// queue and never offered again.
fn follow(arr: &Server, place: &Place, number: u64, client: &str, title: &str) -> Result<(), String> {
    let started = Instant::now();
    let mut seen = false;
    loop {
        // Stopped: what was handed over is left to finish (it takes no
        // space), not thrown away.
        current(number)?;
        if has_file(arr, place)? {
            return Ok(());
        }
        match queued(arr, place, client, title)? {
            Some(entry) => {
                seen = true;
                let state = entry["trackedDownloadState"].as_str().unwrap_or("");
                let status = entry["trackedDownloadStatus"].as_str().unwrap_or("");
                if matches!(state, "importBlocked" | "importFailed" | "failedPending" | "failed") || status == "error" {
                    let why = entry["statusMessages"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .flat_map(|message| message["messages"].as_array().cloned().unwrap_or_default())
                        .find_map(|message| message.as_str().map(str::to_string))
                        .or_else(|| entry["errorMessage"].as_str().map(str::to_string))
                        .unwrap_or_else(|| "it could not be taken in".into());
                    drop_entry(arr, &entry);
                    return Err(why);
                }
            }
            // Gone from the queue without a file: it failed (and Sonarr
            // dropped it), or it is between the queue and the library.
            None if seen => {
                let gone = Instant::now();
                while gone.elapsed() < Duration::from_secs(30) {
                    std::thread::sleep(POLL);
                    if has_file(arr, place)? {
                        return Ok(());
                    }
                }
                return Err("it failed".into());
            }
            None if started.elapsed() > TO_START => return Err("it did not start".into()),
            None => {}
        }
        if started.elapsed() > TO_ARRIVE {
            if let Some(entry) = queued(arr, place, client, title)? {
                drop_entry(arr, &entry);
            }
            return Err("it took too long".into());
        }
        std::thread::sleep(POLL);
    }
}

/// The queue's entry for the release handed over: by the streaming client
/// and its name, never another download of the same thing.
fn queued(arr: &Server, place: &Place, client: &str, title: &str) -> Result<Option<Value>, String> {
    let path = match (place.service, place.episode) {
        (Service::Radarr, _) => format!("/api/v3/queue/details?movieId={}", place.id),
        (_, Some(episode)) => format!("/api/v3/queue/details?episodeIds={episode}"),
        _ => return Ok(None),
    };
    let list = api::call(arr, "GET", &path, None)?;
    Ok(list.as_array().into_iter().flatten().find(|entry| entry["downloadClient"].as_str() == Some(client) && entry["title"].as_str() == Some(title)).cloned())
}

/// Out of the queue and the client, and never taken again.
fn drop_entry(arr: &Server, entry: &Value) {
    if let Some(id) = entry["id"].as_u64() {
        let _ = api::call(arr, "DELETE", &format!("/api/v3/queue/{id}?removeFromClient=true&blocklist=true&skipRedownload=true"), None);
    }
}

fn has_file(arr: &Server, place: &Place) -> Result<bool, String> {
    let path = match (place.service, place.episode) {
        (Service::Radarr, _) => format!("/api/v3/movie/{}", place.id),
        (_, Some(episode)) => format!("/api/v3/episode/{episode}"),
        _ => return Ok(false),
    };
    Ok(api::call(arr, "GET", &path, None)?["hasFile"].as_bool() == Some(true))
}

/// Where its file is, as Sonarr or Radarr have it.
fn file_of(arr: &Server, place: &Place) -> Result<Option<String>, String> {
    match (place.service, place.episode) {
        (Service::Radarr, _) => Ok(api::call(arr, "GET", &format!("/api/v3/movie/{}", place.id), None)?["movieFile"]["path"].as_str().map(str::to_string)),
        (_, Some(episode)) => {
            let episode = api::call(arr, "GET", &format!("/api/v3/episode/{episode}"), None)?;
            let Some(file) = episode["episodeFileId"].as_u64().filter(|id| *id > 0) else { return Ok(None) };
            Ok(api::call(arr, "GET", &format!("/api/v3/episodefile/{file}"), None)?["path"].as_str().map(str::to_string))
        }
        _ => Ok(None),
    }
}

/// While an episode plays: when the library does not have the one after
/// it and Sonarr says it is out, it is streamed now, not to play, so it is
/// there (and offered as the next episode) when this one ends. True when
/// it was brought in. Call it off the interface thread.
pub fn bring_next(session: &Session, current: &jellyfin::Media, number: u64) -> bool {
    let (Some(series), Some(here)) = (current.series_id.as_ref(), jellyfin::place_in_show(session, &current.id)) else { return false };
    let Ok(schedule) = crate::schedule::read(session, series) else { return false };
    let now = crate::schedule::now();
    let Some(next) = schedule.episodes.iter().filter(|planned| (planned.season, planned.number) > here).min_by_key(|planned| (planned.season, planned.number)) else { return false };
    if next.has_file || !next.airs.is_some_and(|airs| airs <= now) {
        return false;
    }
    let show = Show { title: schedule.show.title.clone(), tvdb: schedule.show.tvdb, tmdb: None, anime: false };
    let what = What::Episode { show, season: next.season, number: next.number, aired: None };
    // `number` is the watch that was latest when this episode started: a
    // newer one asked for meanwhile stops this, as it should.
    watch(session, &what, number, &|_| {}).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_episode_only_by_sonarrs_reading() {
        let one = json!({ "parsedEpisodeInfo": { "fullSeason": false }, "episodes": [{ "id": 3 }] });
        assert!(single_episode(&one));
        let season = json!({ "parsedEpisodeInfo": { "fullSeason": true }, "episodes": [{ "id": 3 }] });
        assert!(!single_episode(&season));
        let seasons = json!({ "parsedEpisodeInfo": { "isMultiSeason": true }, "episodes": [{ "id": 3 }] });
        assert!(!single_episode(&seasons));
        let two = json!({ "parsedEpisodeInfo": {}, "episodes": [{ "id": 3 }, { "id": 4 }] });
        assert!(!single_episode(&two));
        assert!(!single_episode(&json!({ "parsedEpisodeInfo": {}, "episodes": [] })));
    }

    #[test]
    fn a_turned_down_release_says_why() {
        assert_eq!(turned_down(&json!([{ "approved": false, "rejections": ["Episode is not monitored"] }])).as_deref(), Some("Episode is not monitored"));
        assert_eq!(turned_down(&json!([{ "approved": true, "rejections": [] }])), None);
    }

    #[test]
    fn names() {
        let show = Show { title: "My Hero Academia".into(), tvdb: Some(305074), tmdb: Some(65930), anime: true };
        let what = What::Episode { show, season: 1, number: 3, aired: None };
        assert_eq!(what.name(), "My Hero Academia S1:E3");
        assert_eq!(What::Movie { title: "Dune".into(), tmdb: 438631, year: Some(2021) }.name(), "Dune");
    }

    /// Streams one real episode: `MOLCAJETE_LIVE_WATCH=title:tvdb:season:number`.
    #[test]
    #[ignore]
    fn live_watch() {
        let Ok(spec) = std::env::var("MOLCAJETE_LIVE_WATCH") else { return };
        let parts: Vec<&str> = spec.split(':').collect();
        let show = Show { title: parts[0].into(), tvdb: parts[1].parse().ok(), tmdb: None, anime: true };
        let what = What::Episode { show, season: parts[2].parse().unwrap(), number: parts[3].parse().unwrap(), aired: None };
        let session = Session::load().expect("signed in to Jellyfin");
        let started = Instant::now();
        let result = watch(&session, &what, begin(), &|step| eprintln!("{:>5.1}s {}", started.elapsed().as_secs_f32(), step.words()));
        eprintln!("{:>5.1}s {result:?}", started.elapsed().as_secs_f32());
        assert!(result.is_ok());
    }

    #[test]
    fn tmdbs_episode_is_found_in_sonarr_by_the_day_it_came_out() {
        let list = vec![
            json!({ "id": 1, "seasonNumber": 1, "episodeNumber": 13, "airDate": "2016-06-26" }),
            json!({ "id": 2, "seasonNumber": 2, "episodeNumber": 1, "airDate": "2017-04-01" }),
            json!({ "id": 3, "seasonNumber": 2, "episodeNumber": 2, "airDate": "2017-04-08" }),
            json!({ "id": 4, "seasonNumber": 2, "episodeNumber": 3, "airDate": "2017-04-08" }),
        ];
        let id = |picked: Option<&Value>| picked.and_then(|episode| episode["id"].as_u64());
        // The same numbers and day, or no day to go by: the same numbers.
        assert_eq!(id(pick_episode(&list, 2, 1, Some("2017-04-01"))), Some(2));
        assert_eq!(id(pick_episode(&list, 2, 1, None)), Some(2));
        // TMDB's S1 E14 is Sonarr's S2 E1: found by the day (a day off for time zones).
        assert_eq!(id(pick_episode(&list, 1, 14, Some("2017-04-02"))), Some(2));
        // Two came out that day: the one with the same numbers, else none
        // better than the numbers.
        assert_eq!(id(pick_episode(&list, 2, 3, Some("2017-04-08"))), Some(4));
        assert_eq!(id(pick_episode(&list, 9, 9, Some("2017-04-08"))), None);
        assert_eq!(days("1970-01-02"), Some(1));
        assert_eq!(days("2016-03-01").unwrap() - days("2016-02-28").unwrap(), 2);
    }

    #[test]
    fn what_is_switched_on_is_written_down_until_switched_off() {
        let dir = std::env::temp_dir().join(format!("molcajete-watching-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        // SAFETY: only this test reads the variable.
        unsafe { std::env::set_var("MOLCAJETE_WATCHING_FILE", dir.join("watching.json")) };
        note(Service::Sonarr, "/api/v3/episode/7", true);
        note(Service::Radarr, "/api/v3/movie/3", true);
        note(Service::Sonarr, "/api/v3/episode/7", true);
        assert_eq!(switched().len(), 2);
        // Needed until this copy is done with it, whoever else tidies up.
        needs(Service::Sonarr, "/api/v3/episode/7", true);
        assert!(needed(Service::Sonarr, "/api/v3/episode/7") && !needed(Service::Radarr, "/api/v3/movie/3"));
        needs(Service::Sonarr, "/api/v3/episode/7", false);
        assert!(!needed(Service::Sonarr, "/api/v3/episode/7"));
        note(Service::Sonarr, "/api/v3/episode/7", false);
        assert_eq!(switched(), [json!({ "radarr": true, "path": "/api/v3/movie/3" })]);
        note(Service::Radarr, "/api/v3/movie/3", false);
        assert!(!dir.join("watching.json").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn one_watch_at_a_time_for_each_episode() {
        let place = |episode| Place { service: Service::Sonarr, id: 4, episode: Some(episode), season: Some(1), number: Some(1), title: String::new(), tvdb: None, tmdb: None, year: None, original: None };
        let first = Busy::claim(&place(901)).unwrap();
        assert!(Busy::claim(&place(901)).is_none());
        assert!(Busy::claim(&place(902)).is_some());
        drop(first);
        assert!(Busy::claim(&place(901)).is_some());
    }

    #[test]
    fn a_newer_watch_stops_the_one_before() {
        let first = begin();
        assert!(current(first).is_ok());
        let second = begin();
        assert_eq!(current(first), Err(STOPPED.into()));
        assert!(current(second).is_ok());
    }
}
