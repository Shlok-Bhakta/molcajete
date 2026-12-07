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
//! left watched would be searched for again (any size, any client) if a
//! release failed.
//!
//! While an episode plays, the next one is started the same way, not
//! played, so it is there when the episode ends (`bring_next`).

use std::{
    sync::atomic::{AtomicU64, Ordering},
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
    Episode { show: Show, season: u64, number: u64 },
    Movie { title: String, tmdb: u64, year: Option<u64> },
}

impl What {
    /// "My Hero Academia S1 E3", "Dune".
    pub fn name(&self) -> String {
        match self {
            What::Episode { show, season, number } => format!("{} S{season} E{number}", show.title),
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
    step(Step::Finding);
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
    let tag = stream_tag(&tags);
    let target = match what {
        What::Episode { show, season, number: episode } => episode_target(&arr, show, *season, *episode, tag)?,
        What::Movie { title, tmdb, year } => movie_target(&arr, title, *tmdb, *year, tag)?,
    };
    current(number)?;
    if target.file.is_none() {
        let versions = versions::find_missing(target.place.clone())?.versions;
        let mut tried = 0;
        let mut why = String::from("No release of it alone was found");
        let mut arrived = false;
        for version in &versions {
            if tried == TRIES {
                break;
            }
            current(number)?;
            if !alone(&arr, &target.place, version) {
                continue;
            }
            tried += 1;
            step(Step::Trying { words: format!("{} {}", version.sound.words(), version.quality).trim().to_string(), at: tried, of: TRIES.min(versions.len()) });
            match try_one(&arr, &target, version, client, number) {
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
    step(Step::Opening);
    let file = match &target.file {
        Some(file) => file.clone(),
        None => file_of(&arr, &target.place)?.ok_or("It is in, but its file cannot be found")?,
    };
    let _ = jellyfin::files_changed(session, &[file.clone().into()], true);
    let _ = jellyfin::take_in(session, &file, &target.place.title);
    let file_name = file.rsplit('/').next().unwrap_or(&file).to_string();
    let kind = if service == Service::Radarr { "Movie" } else { "Episode" };
    let started = Instant::now();
    loop {
        current(number)?;
        if let Ok(Some(id)) = jellyfin::added(session, kind, &file_name) {
            return Ok(id);
        }
        if started.elapsed() > TO_SHOW {
            return Err("It is in the library, but Jellyfin has not taken it in yet: it will be on its page in a minute".into());
        }
        std::thread::sleep(POLL);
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
fn episode_target(sonarr: &Server, show: &Show, season: u64, number: u64, tag: Option<u64>) -> Result<Target, String> {
    let series = match find_series(sonarr, show)? {
        Some(series) => series,
        None => add_series(sonarr, show, tag)?,
    };
    let id = series["id"].as_u64().ok_or("Sonarr: a show with no id")?;
    // A show just added has its episodes read a moment later.
    let started = Instant::now();
    let episode = loop {
        let list = api::call(sonarr, "GET", &format!("/api/v3/episode?seriesId={id}"), None).map_err(|error| format!("Sonarr: {error}"))?;
        let found = list.as_array().into_iter().flatten().find(|episode| episode["seasonNumber"].as_u64() == Some(season) && episode["episodeNumber"].as_u64() == Some(number)).cloned();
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
        season: Some(season),
        number: Some(number),
        title: series["title"].as_str().unwrap_or(&show.title).to_string(),
        tvdb: series["tvdbId"].as_u64().filter(|id| *id > 0).or(show.tvdb),
        tmdb: None,
        year: None,
        original: series["originalLanguage"]["name"].as_str().map(str::to_string),
    };
    let file = if episode["hasFile"].as_bool() == Some(true) { file_of(sonarr, &place)? } else { None };
    Ok(Target { place, file })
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

/// The movie in Radarr: put there first if it is not.
fn movie_target(radarr: &Server, title: &str, tmdb: u64, year: Option<u64>, tag: Option<u64>) -> Result<Target, String> {
    let list = api::call(radarr, "GET", &format!("/api/v3/movie?tmdbId={tmdb}"), None).map_err(|error| format!("Radarr: {error}"))?;
    let movie = match list.as_array().and_then(|list| list.first()).cloned() {
        Some(movie) => movie,
        None => {
            let mut movie = api::call_within(radarr, "GET", &format!("/api/v3/movie/lookup/tmdb?tmdbId={tmdb}"), None, Duration::from_secs(30)).map_err(|error| format!("Radarr: {error}"))?;
            let defaults = defaults(Service::Radarr, false);
            movie["qualityProfileId"] = json!(match defaults.profile {
                Some(profile) => profile,
                None => first_profile(radarr)?,
            });
            movie["rootFolderPath"] = json!(match defaults.folder {
                Some(folder) => folder,
                None => first_root(radarr)?,
            });
            movie["monitored"] = json!(false);
            movie["minimumAvailability"] = json!("released");
            movie["tags"] = json!(tag.into_iter().collect::<Vec<_>>());
            movie["addOptions"] = json!({ "searchForMovie": false, "monitor": "none" });
            api::call_within(radarr, "POST", "/api/v3/movie", Some(movie), Duration::from_secs(30)).map_err(|error| format!("Radarr could not add the movie: {error}"))?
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

/// Watches for the episode (or movie) or stops.
fn watch_for(arr: &Server, place: &Place, on: bool) -> Result<(), String> {
    match (place.service, place.episode) {
        (Service::Radarr, _) => {
            let mut movie = api::call(arr, "GET", &format!("/api/v3/movie/{}", place.id), None)?;
            movie["monitored"] = json!(on);
            api::call(arr, "PUT", &format!("/api/v3/movie/{}", place.id), Some(movie)).map(|_| ())
        }
        (_, Some(episode)) => api::call(arr, "PUT", "/api/v3/episode/monitor", Some(json!({ "episodeIds": [episode], "monitored": on }))).map(|_| ()),
        _ => Ok(()),
    }
}

/// Hands one release to the streaming client and waits for it to be in
/// the library, or to fail.
fn try_one(arr: &Server, target: &Target, version: &Version, client: u64, number: u64) -> Result<(), String> {
    let place = &target.place;
    let url = version.download_url.as_ref().ok_or("no address to fetch it from")?;
    watch_for(arr, place, true)?;
    let push = json!({ "title": version.title, "downloadUrl": url, "protocol": "usenet", "publishDate": version.publish_date, "downloadClientId": client });
    let pushed = api::call_within(arr, "POST", "/api/v3/release/push", Some(push), Duration::from_secs(60));
    let result = pushed.and_then(|answer| match turned_down(&answer) {
        Some(why) => Err(why),
        None => follow(arr, place, number),
    });
    // Watched for no longer: a failed release would otherwise be searched
    // for again on its own.
    let _ = watch_for(arr, place, false);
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
fn follow(arr: &Server, place: &Place, number: u64) -> Result<(), String> {
    let started = Instant::now();
    let mut seen = false;
    loop {
        if current(number).is_err() {
            if let Some(entry) = queued(arr, place)? {
                drop_entry(arr, &entry);
            }
            return Err(STOPPED.into());
        }
        if has_file(arr, place)? {
            return Ok(());
        }
        match queued(arr, place)? {
            Some(entry) => {
                // In the queue: Sonarr or Radarr follow it to the library
                // whether or not it is watched for, so it stops being at
                // once (a copy that ends now leaves nothing watched).
                if !seen {
                    let _ = watch_for(arr, place, false);
                }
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
                std::thread::sleep(POLL);
                return if has_file(arr, place)? { Ok(()) } else { Err("it failed".into()) };
            }
            None if started.elapsed() > TO_START => return Err("it did not start".into()),
            None => {}
        }
        if started.elapsed() > TO_ARRIVE {
            if let Some(entry) = queued(arr, place)? {
                drop_entry(arr, &entry);
            }
            return Err("it took too long".into());
        }
        std::thread::sleep(POLL);
    }
}

fn queued(arr: &Server, place: &Place) -> Result<Option<Value>, String> {
    let path = match (place.service, place.episode) {
        (Service::Radarr, _) => format!("/api/v3/queue/details?movieId={}", place.id),
        (_, Some(episode)) => format!("/api/v3/queue/details?episodeIds={episode}"),
        _ => return Ok(None),
    };
    Ok(api::call(arr, "GET", &path, None)?.as_array().and_then(|list| list.first()).cloned())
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
pub fn bring_next(session: &Session, current: &jellyfin::Media) -> bool {
    let (Some(series), Some((season, number))) = (current.series_id.as_ref(), jellyfin::place_in_show(session, &current.id)) else { return false };
    let Ok(schedule) = crate::schedule::read(session, series) else { return false };
    let now = crate::schedule::now();
    let Some(next) = schedule.episodes.iter().filter(|planned| (planned.season, planned.number) > (season, number)).min_by_key(|planned| (planned.season, planned.number)) else { return false };
    if next.has_file || !next.airs.is_some_and(|airs| airs <= now) {
        return false;
    }
    let show = Show { title: schedule.show.title.clone(), tvdb: schedule.show.tvdb, tmdb: None, anime: false };
    let what = What::Episode { show, season: next.season, number: next.number };
    // The watch running now (the one that started this episode, or none):
    // a newer one asked for meanwhile stops this, as it should.
    watch(session, &what, LATEST.load(Ordering::SeqCst), &|_| {}).is_ok()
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
        let what = What::Episode { show, season: 1, number: 3 };
        assert_eq!(what.name(), "My Hero Academia S1 E3");
        assert_eq!(What::Movie { title: "Dune".into(), tmdb: 438631, year: Some(2021) }.name(), "Dune");
    }

    /// Streams one real episode: `MOLCAJETE_LIVE_WATCH=title:tvdb:season:number`.
    #[test]
    #[ignore]
    fn live_watch() {
        let Ok(spec) = std::env::var("MOLCAJETE_LIVE_WATCH") else { return };
        let parts: Vec<&str> = spec.split(':').collect();
        let show = Show { title: parts[0].into(), tvdb: parts[1].parse().ok(), tmdb: None, anime: true };
        let what = What::Episode { show, season: parts[2].parse().unwrap(), number: parts[3].parse().unwrap() };
        let session = Session::load().expect("signed in to Jellyfin");
        let started = Instant::now();
        let result = watch(&session, &what, begin(), &|step| eprintln!("{:>5.1}s {}", started.elapsed().as_secs_f32(), step.words()));
        eprintln!("{:>5.1}s {result:?}", started.elapsed().as_secs_f32());
        assert!(result.is_ok());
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
