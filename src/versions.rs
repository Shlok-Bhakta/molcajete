//! Other versions of what is in the library: the releases the indexers
//! have for an episode, a season or a movie, with the language of their
//! sound read from their names (the services read "Dual Audio" as
//! Japanese), and taking one instead of what is there: streamed (in a
//! minute, nothing kept on the drive) or downloaded. What was there goes in
//! the trash first, with Sonarr or Radarr left watching for it, and comes
//! back if the new one cannot be asked for.
//!
//! An episode not in the library yet (out, not downloaded) is found from
//! where Sonarr has it (schedule.rs) and has nothing to put in the trash.
//! english.rs takes the best version with English sound on its own
//! (`english_first`).
//!
//! Prowlarr is asked directly when it has a key: by the show's or movie's
//! id and by name at once, which takes a second. The chosen one is handed
//! to Sonarr or Radarr (`release/push`), which fetch it as their own.
//! Without Prowlarr, Sonarr's or Radarr's own search is used, which takes
//! up to a minute.

use std::{path::PathBuf, time::Duration};

use serde_json::{Value, json};

use crate::{
    jellyfin::{self, Session},
    requests::{
        api,
        servers::{self, Server, Service},
    },
    trash::{self, Ask, Kind, arr},
};

/// Part of what `take` says when Sonarr or Radarr read a release's name as
/// another show, episode or movie: nothing was changed, and the next
/// release may be the one.
pub const SOMETHING_ELSE: &str = "reads that release as something else";
/// A search of the indexers takes up to a minute.
const SEARCH: Duration = Duration::from_secs(150);
/// The most versions offered.
const MOST: usize = 40;

/// The language of a version's sound.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sound {
    /// English alone (a dub).
    English,
    /// English and the original (`Dual Audio`).
    EnglishAnd(String),
    /// Several, English usually among them (`MULTi`).
    Several,
    /// One other language.
    Only(String),
    Unknown,
}

impl Sound {
    pub fn words(&self) -> String {
        match self {
            Sound::English => "English".into(),
            Sound::EnglishAnd(other) => format!("English + {other}"),
            Sound::Several => "Several languages".into(),
            Sound::Only(language) => language.clone(),
            Sound::Unknown => "Language not given".into(),
        }
    }

    pub fn has_english(&self) -> bool {
        matches!(self, Sound::English | Sound::EnglishAnd(_))
    }

    /// For sorting: English first, then several, then the rest.
    fn rank(&self) -> u8 {
        match self {
            Sound::English | Sound::EnglishAnd(_) => 0,
            Sound::Several => 1,
            Sound::Only(_) | Sound::Unknown => 2,
        }
    }
}

/// The sound of a release, from its name first (the services' own reading
/// misses dubs), then from the languages the service gives.
pub fn sound(title: &str, languages: &[String]) -> Sound {
    let lower = title.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty()).collect();
    let has = |word: &str| words.contains(&word);
    let phrase = |a: &str, b: &str| words.windows(2).any(|pair| pair[0] == a && pair[1] == b);
    // "English Subs", "Eng Sub", "EngSub": the words on screen, not the sound.
    let subtitles = |word: &str| matches!(word, "sub" | "subs" | "subbed" | "subtitle" | "subtitles" | "subtitled" | "softsub" | "softsubs" | "hardsub" | "hardsubs");
    let spoken = |word: &str| words.iter().enumerate().any(|(at, &said)| said == word && !words.get(at + 1).is_some_and(|&next| subtitles(next)));
    let other = languages.iter().find(|language| language.as_str() != "English").cloned().unwrap_or_else(|| "original".into());
    if phrase("dual", "audio") || has("dual") || has("dualaudio") {
        return Sound::EnglishAnd(other);
    }
    if has("multi") || has("multiaudio") {
        return Sound::Several;
    }
    if phrase("english", "dub") || phrase("eng", "dub") || has("dubbed") || has("dub") || spoken("english") || spoken("eng") {
        return Sound::English;
    }
    if has("jpn") || has("japanese") || has("jap") {
        return Sound::Only("Japanese".into());
    }
    match (languages.iter().any(|language| language == "English"), languages.iter().find(|language| language.as_str() != "English")) {
        (true, Some(other)) => Sound::EnglishAnd(other.clone()),
        (true, None) => Sound::English,
        (false, Some(other)) => Sound::Only(other.clone()),
        (false, None) => Sound::Unknown,
    }
}

/// One release that could be taken.
#[derive(Clone, Debug, PartialEq)]
pub struct Version {
    pub guid: String,
    pub indexer_id: u64,
    /// Where to fetch it, for one found through Prowlarr (handed to Sonarr
    /// or Radarr to fetch); none for one from their own search.
    pub download_url: Option<String>,
    pub publish_date: String,
    pub title: String,
    pub quality: String,
    pub size: u64,
    pub sound: Sound,
    pub age_days: u64,
}

/// Where in Sonarr or Radarr the thing is.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub service: Service,
    /// The show's or movie's id there; 0 for a movie Radarr does not have
    /// yet (`take_in` puts it there).
    pub id: u64,
    /// For an episode, its id there.
    pub episode: Option<u64>,
    pub season: Option<u64>,
    /// An episode's number in its season.
    pub number: Option<u64>,
    /// What the indexers know it by.
    pub title: String,
    pub tvdb: Option<u64>,
    pub tmdb: Option<u64>,
    pub year: Option<u64>,
    /// Its original language, for names that do not say theirs.
    pub original: Option<String>,
}

impl Place {
    fn search_path(&self) -> String {
        match (self.service, self.episode, self.season) {
            (Service::Radarr, ..) => format!("/api/v3/release?movieId={}", self.id),
            (_, Some(episode), _) => format!("/api/v3/release?episodeId={episode}"),
            (_, None, Some(season)) => format!("/api/v3/release?seriesId={}&seasonNumber={season}", self.id),
            _ => format!("/api/v3/release?seriesId={}", self.id),
        }
    }
}

/// What was found: where it is, what there is now (in words), the versions.
#[derive(Clone, Debug)]
pub struct Found {
    pub place: Place,
    pub now: Option<String>,
    pub versions: Vec<Version>,
    pub files: jellyfin::Files,
}

fn server(service: Service) -> Server {
    servers::load().resolve(service)
}

fn names(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(|language| language["name"].as_str().map(str::to_string)).collect()
}

/// The releases worth offering for `place`, best first: those for this very
/// episode (anime's absolute numbers bring others along) or this season's
/// packs, playable files only (no disc images), each name once, English
/// sound first and otherwise in the service's own order.
pub fn offer(place: &Place, releases: &Value) -> Vec<Version> {
    let mut seen = std::collections::HashSet::new();
    let mut versions: Vec<Version> = releases
        .as_array()
        .into_iter()
        .flatten()
        .filter(|release| release["downloadAllowed"].as_bool() != Some(false) && release["protocol"].as_str() != Some("torrent"))
        .filter(|release| {
            let season = release["mappedSeasonNumber"].as_u64().or(release["seasonNumber"].as_u64());
            let full = release["fullSeason"].as_bool() == Some(true);
            match (place.service, place.episode, place.season) {
                (Service::Radarr, ..) => true,
                (_, Some(_), Some(number)) => {
                    let wanted = release["mappedEpisodeNumbers"].as_array().or(release["episodeNumbers"].as_array());
                    !full && season == Some(number) && wanted.is_some_and(|numbers| !numbers.is_empty())
                        && release["episodeRequested"].as_bool() != Some(false)
                }
                (_, None, Some(number)) => full && season == Some(number),
                _ => true,
            }
        })
        .filter(|release| !release["quality"]["quality"]["name"].as_str().unwrap_or("").contains("BR-DISK"))
        .filter_map(|release| {
            let title = release["title"].as_str()?.to_string();
            if !seen.insert(title.clone()) {
                return None;
            }
            Some(Version {
                guid: release["guid"].as_str()?.to_string(),
                indexer_id: release["indexerId"].as_u64()?,
                download_url: None,
                publish_date: release["publishDate"].as_str().unwrap_or("").to_string(),
                sound: sound(&title, &names(&release["languages"])),
                quality: release["quality"]["quality"]["name"].as_str().unwrap_or("").to_string(),
                size: release["size"].as_u64().unwrap_or(0),
                age_days: release["age"].as_u64().unwrap_or(0),
                title,
            })
        })
        .collect();
    versions.sort_by_key(|version| version.sound.rank());
    versions.truncate(MOST);
    versions
}

/// It is in the library and the server was never told of it: copied to the
/// drive by hand, or before the server was there. What helps is said.
pub fn unknown(server: &str, what: &str) -> String {
    format!("{server} does not know this {what}. Its Library Import page takes in what is already on the drive.")
}

/// A movie Radarr has never been told of, as Radarr knows it by its TMDB
/// number: enough to look for other versions of it.
fn new_to_radarr(radarr: &Server, files: &jellyfin::Files) -> Result<Place, String> {
    let tmdb = files.tmdb.ok_or_else(|| unknown("Radarr", "movie"))?;
    let movie = crate::watch::look_up_movie(radarr, tmdb)?;
    if movie["id"].as_u64().is_some_and(|id| id > 0) {
        return Err(format!("Radarr has this movie in another folder ({})", movie["path"].as_str().unwrap_or("?")));
    }
    Ok(Place {
        service: Service::Radarr,
        id: 0,
        episode: None,
        season: None,
        number: None,
        title: movie["title"].as_str().ok_or_else(|| unknown("Radarr", "movie"))?.to_string(),
        tvdb: None,
        tmdb: Some(tmdb),
        year: movie["year"].as_u64().filter(|year| *year > 0),
        original: movie["originalLanguage"]["name"].as_str().map(str::to_string),
    })
}

/// Radarr's library folder a movie is in, and the movie's own folder in it,
/// both as Radarr writes them.
fn folder_in(roots: &Value, files: &jellyfin::Files) -> Option<(String, String)> {
    files.versions.iter().chain(files.path.as_ref()).find_map(|file| {
        let folder = file.parent()?;
        let library = arr::identity(folder.parent()?)?;
        let root = roots.as_array()?.iter().filter_map(|root| root["path"].as_str()).find(|root| arr::identity(std::path::Path::new(root)) == Some(library))?;
        Some((root.to_string(), format!("{}/{}", root.trim_end_matches('/'), folder.file_name()?.to_str()?)))
    })
}

/// Puts a movie Radarr does not have in it, where it is on the drive, and
/// says its id there.
fn take_in(radarr: &Server, place: &Place, files: &jellyfin::Files) -> Result<u64, String> {
    let tmdb = place.tmdb.ok_or_else(|| unknown("Radarr", "movie"))?;
    let roots = api::call(radarr, "GET", "/api/v3/rootfolder", None).map_err(|error| format!("Radarr: {error}"))?;
    let there = folder_in(&roots, files).ok_or("This movie has no folder of its own in one of Radarr's library folders")?;
    let movie = crate::watch::add_movie(radarr, crate::watch::look_up_movie(radarr, tmdb)?, Some(there), None)?;
    movie["id"].as_u64().filter(|id| *id > 0).ok_or_else(|| "Radarr: a movie with no id".into())
}

/// Where `files` (an episode, season or movie, as Jellyfin has it) is in
/// Sonarr or Radarr.
fn place_of(kind: Kind, files: &jellyfin::Files) -> Result<Place, String> {
    let paths: Vec<PathBuf> = files.versions.iter().chain(&files.episodes).chain(files.path.as_ref()).cloned().collect();
    if paths.is_empty() {
        return Err("Jellyfin does not say where its files are".into());
    }
    match kind {
        Kind::Movie => {
            let radarr = server(Service::Radarr);
            let movies = api::call(&radarr, "GET", "/api/v3/movie", None).map_err(|error| format!("Radarr: {error}"))?;
            let Some(movie) = arr::owner(&movies, &paths) else { return new_to_radarr(&radarr, files) };
            Ok(Place {
                service: Service::Radarr,
                id: movie["id"].as_u64().ok_or("Radarr: a movie with no id")?,
                episode: None,
                season: None,
                number: None,
                title: movie["title"].as_str().unwrap_or("").to_string(),
                tvdb: None,
                tmdb: movie["tmdbId"].as_u64().filter(|id| *id > 0),
                year: movie["year"].as_u64().filter(|year| *year > 0),
                original: movie["originalLanguage"]["name"].as_str().map(str::to_string),
            })
        }
        Kind::Show => Err("Choose a season or an episode for other versions".into()),
        Kind::Season | Kind::Episode => {
            let sonarr = server(Service::Sonarr);
            let shows = api::call(&sonarr, "GET", "/api/v3/series", None).map_err(|error| format!("Sonarr: {error}"))?;
            let show = arr::owner(&shows, &paths).ok_or_else(|| unknown("Sonarr", "show"))?;
            let id = show["id"].as_u64().ok_or("Sonarr: a show with no id")?;
            let season = files.season.ok_or("Jellyfin did not say which season it is")?;
            let episode = match kind {
                Kind::Episode => {
                    let number = files.number.ok_or("Jellyfin did not say which episode it is")?;
                    let episodes = api::call(&sonarr, "GET", &format!("/api/v3/episode?seriesId={id}"), None).map_err(|error| format!("Sonarr: {error}"))?;
                    let found = episodes.as_array().into_iter().flatten().find(|episode| {
                        episode["seasonNumber"].as_u64() == Some(season) && episode["episodeNumber"].as_u64() == Some(number)
                    });
                    Some(found.and_then(|episode| episode["id"].as_u64()).ok_or("Sonarr does not have this episode")?)
                }
                _ => None,
            };
            Ok(Place {
                service: Service::Sonarr,
                id,
                episode,
                season: Some(season),
                number: files.number.filter(|_| kind == Kind::Episode),
                title: show["title"].as_str().unwrap_or("").to_string(),
                tvdb: show["tvdbId"].as_u64().filter(|id| *id > 0),
                tmdb: None,
                year: None,
                original: show["originalLanguage"]["name"].as_str().map(str::to_string),
            })
        }
    }
}

/// What is there now, in words: its sound and quality, as the service has it.
fn now_words(place: &Place, files: &jellyfin::Files) -> Option<String> {
    if place.id == 0 {
        return Some("Radarr does not have this movie yet: taking a version puts it there".into());
    }
    let service = server(place.service);
    let list = match place.service {
        Service::Radarr => api::call(&service, "GET", &format!("/api/v3/moviefile?movieId={}", place.id), None).ok()?,
        _ => api::call(&service, "GET", &format!("/api/v3/episodefile?seriesId={}", place.id), None).ok()?,
    };
    let ours = arr::under(&files.versions.iter().chain(&files.episodes).chain(files.path.as_ref()).cloned().collect::<Vec<_>>());
    let file = list.as_array()?.iter().find(|file| {
        file["path"].as_str().and_then(|path| arr::identity(std::path::Path::new(path))).is_some_and(|id| ours.contains(&id))
    })?;
    let name = file["sceneName"].as_str().or(file["relativePath"].as_str()).unwrap_or("");
    let sound = sound(name, &names(&file["languages"]));
    let quality = file["quality"]["quality"]["name"].as_str().unwrap_or("");
    Some(format!("Now: {}  ·  {quality}", sound.words()))
}

/// Finds the other versions of what `ask` names: through Prowlarr in a
/// second when it can be asked, else through Sonarr or Radarr in a minute.
pub fn find(session: &Session, ask: &Ask) -> Result<Found, String> {
    let files = jellyfin::files(session, &ask.id)?;
    let place = place_of(ask.kind, &files)?;
    let versions = search(&place)?;
    let now = now_words(&place, &files);
    Ok(Found { versions, place, now, files })
}

/// Finds the versions of an episode the library does not have (out, and
/// not downloaded): where it is comes from Sonarr (schedule.rs), and there
/// is nothing to put aside when one is taken.
pub fn find_missing(place: Place) -> Result<Found, String> {
    let versions = search(&place)?;
    Ok(Found { versions, place, now: Some("Not in the library yet".into()), files: jellyfin::Files::default() })
}

/// The releases for `place`: through Prowlarr in a second when it can be
/// asked, else through Sonarr or Radarr in a minute.
fn search(place: &Place) -> Result<Vec<Version>, String> {
    let prowlarr = server(Service::Prowlarr);
    let quick = (!prowlarr.key.is_empty()).then(|| ask_prowlarr(&prowlarr, place)).and_then(Result::ok);
    match quick {
        Some(versions) => Ok(versions),
        // Radarr's own search needs it to be there.
        None if place.id == 0 => Err(unknown("Radarr", "movie")),
        None => {
            let service = server(place.service);
            let releases =
                api::call_within(&service, "GET", &place.search_path(), None, SEARCH).map_err(|error| format!("{}: {error}", place.service.name()))?;
            Ok(offer(place, &releases))
        }
    }
}

/// The versions with English sound to switch to, best first: those that
/// name this very episode (`S03E08`, not an absolute "- 08" that may be
/// another season's), English and the original over English alone (the
/// original stays a track away), 1080p over the rest, then the newest.
pub fn english_first<'a>(place: &Place, versions: &'a [Version]) -> Vec<&'a Version> {
    let named = |version: &Version| match (place.season, place.number) {
        (Some(season), Some(number)) => names_episode(&version.title, season, number) == Some(true),
        _ => true,
    };
    let mut english: Vec<&Version> = versions.iter().filter(|version| version.sound.has_english()).collect();
    english.sort_by_key(|version| (!named(version), resolution(&version.quality), !matches!(version.sound, Sound::EnglishAnd(_)), version.age_days));
    english
}

/// Prowlarr's searches for `place`: by id (the indexers match it exactly)
/// and by name, at once.
fn prowlarr_queries(place: &Place) -> Vec<(String, &'static str, u32)> {
    let mut queries = Vec::new();
    match (place.service, place.season, place.number) {
        (Service::Radarr, ..) => {
            if let Some(tmdb) = place.tmdb {
                queries.push((format!("{{TmdbId:{tmdb}}}"), "movie", 2000));
            }
            let year = place.year.map(|year| format!(" {year}")).unwrap_or_default();
            queries.push((format!("{}{year}", place.title), "movie", 2000));
        }
        (_, Some(season), Some(number)) => {
            if let Some(tvdb) = place.tvdb {
                queries.push((format!("{{TvdbId:{tvdb}}}{{Season:{season:02}}}{{Episode:{number:02}}}"), "tvsearch", 5000));
            }
            queries.push((format!("{} S{season:02}E{number:02}", place.title), "search", 5000));
        }
        (_, Some(season), None) => {
            if let Some(tvdb) = place.tvdb {
                queries.push((format!("{{TvdbId:{tvdb}}}{{Season:{season:02}}}"), "tvsearch", 5000));
            }
            queries.push((format!("{} S{season:02}", place.title), "search", 5000));
        }
        _ => queries.push((place.title.clone(), "search", 5000)),
    }
    queries
}

fn ask_prowlarr(prowlarr: &Server, place: &Place) -> Result<Vec<Version>, String> {
    let answers: Vec<Result<Value, String>> = std::thread::scope(|scope| {
        let asked: Vec<_> = prowlarr_queries(place)
            .into_iter()
            .map(|(query, kind, category)| {
                scope.spawn(move || {
                    let path = format!("/api/v1/search?query={}&type={kind}&categories={category}&limit=100", api::encode(&query));
                    api::call_within(prowlarr, "GET", &path, None, Duration::from_secs(30))
                })
            })
            .collect();
        asked.into_iter().map(|answer| answer.join().unwrap_or_else(|_| Err("a search failed".into()))).collect()
    });
    if answers.iter().all(Result::is_err) {
        return Err(answers.into_iter().find_map(Result::err).unwrap_or_default());
    }
    let mut all = Vec::new();
    for answer in answers.into_iter().flatten() {
        all.extend(answer.as_array().cloned().unwrap_or_default());
    }
    Ok(offer_found(place, &Value::Array(all)))
}

/// Whether a name says which episode it is (`S03E01`), and if so, whether
/// it is this one.
fn names_episode(title: &str, season: u64, number: u64) -> Option<bool> {
    let lower = title.to_lowercase();
    let bytes = lower.as_bytes();
    let mut said = None;
    for (at, _) in lower.match_indices('s') {
        if at > 0 && bytes[at - 1].is_ascii_alphanumeric() {
            continue;
        }
        let rest = &lower[at + 1..];
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() || digits.len() > 2 {
            continue;
        }
        let Some(episode) = rest[digits.len()..].strip_prefix('e') else { continue };
        let episode_digits: String = episode.chars().take_while(char::is_ascii_digit).collect();
        if episode_digits.is_empty() {
            continue;
        }
        let this = digits.parse::<u64>().ok() == Some(season) && episode_digits.parse::<u64>().ok() == Some(number);
        said = Some(said.unwrap_or(false) || this);
    }
    said
}

/// A season pack: names the season and no episode.
fn names_season_only(title: &str, season: u64) -> bool {
    let lower = title.to_lowercase();
    names_episode(title, season, u64::MAX).is_none() && (lower.contains(&format!("s{season:02}")) || lower.contains(&format!("season {season}")))
}

/// A disc image: nothing a player or the streaming mount can open.
fn disc(title: &str) -> bool {
    let lower = title.to_lowercase();
    ["bd25", "bd50", "bd66", "bd100", "bdmv", "complete.bluray", "complete bluray", "untouched", ".iso", "full disc"].iter().any(|word| lower.contains(word))
}

/// The quality a name says: `WEB-DL 1080p`, `Bluray 2160p`.
pub fn quality_of(title: &str) -> String {
    let lower = title.to_lowercase();
    let resolution = ["2160p", "1080p", "720p", "576p", "480p"].into_iter().find(|resolution| lower.contains(resolution)).or_else(|| lower.contains("4k").then_some("2160p"));
    let source = if lower.contains("remux") {
        Some("Remux")
    } else if lower.contains("webrip") {
        Some("WEBRip")
    } else if lower.contains("web-dl") || lower.contains("webdl") || lower.contains(".web.") || lower.contains(" web ") || lower.contains("[web") {
        Some("WEB-DL")
    } else if lower.contains("bluray") || lower.contains("bdrip") || lower.contains("blu-ray") || lower.contains(" bd ") || lower.contains("(bd") {
        Some("Bluray")
    } else if lower.contains("hdtv") {
        Some("HDTV")
    } else {
        None
    };
    [source, resolution].into_iter().flatten().collect::<Vec<_>>().join(" ")
}

/// For sorting by quality: 1080p first, then 2160p, then 720p, then the
/// rest. Read from the end of the quality's name, as names from a release
/// (`WEB-DL 1080p`) and Sonarr's own (`WEBDL-1080p`) both end in it.
fn resolution(quality: &str) -> u8 {
    let lower = quality.to_lowercase();
    if lower.ends_with("1080p") {
        0
    } else if lower.ends_with("2160p") {
        1
    } else if lower.ends_with("720p") {
        2
    } else {
        3
    }
}

/// Prowlarr's answers worth offering for `place`, best first: this episode
/// (or this season's packs) only, no disc images, each name once; English
/// sound first, then 1080p, then the newest.
pub fn offer_found(place: &Place, found: &Value) -> Vec<Version> {
    let mut seen = std::collections::HashSet::new();
    let mut versions: Vec<Version> = found
        .as_array()
        .into_iter()
        .flatten()
        .filter(|release| release["protocol"].as_str() != Some("torrent"))
        .filter_map(|release| {
            let title = release["title"].as_str()?.to_string();
            if disc(&title) || !seen.insert(title.clone()) {
                return None;
            }
            let fits = match (place.service, place.season, place.number) {
                (Service::Radarr, ..) => true,
                (_, Some(season), Some(number)) => match names_episode(&title, season, number) {
                    Some(this) => this,
                    None => !names_season_only(&title, season),
                },
                (_, Some(season), None) => names_season_only(&title, season),
                _ => true,
            };
            fits.then(|| Version {
                guid: release["guid"].as_str().unwrap_or("").to_string(),
                indexer_id: release["indexerId"].as_u64().unwrap_or(0),
                download_url: release["downloadUrl"].as_str().map(str::to_string),
                publish_date: release["publishDate"].as_str().unwrap_or("").to_string(),
                sound: sound(&title, &place.original.iter().cloned().collect::<Vec<_>>()),
                quality: quality_of(&title),
                size: release["size"].as_u64().unwrap_or(0),
                age_days: release["age"].as_u64().unwrap_or(0),
                title,
            })
        })
        // Too small to be the whole thing: a sample, or a broken post.
        .filter(|version| version.download_url.is_some() && version.size >= if place.service == Service::Radarr { 500_000_000 } else { 200_000_000 })
        .collect();
    versions.sort_by_key(|version| (version.sound.rank(), resolution(&version.quality), version.age_days));
    versions.truncate(MOST);
    versions
}

/// The download client to send a version to: the streaming one (tagged
/// `stream`) or the one that downloads.
pub fn client(clients: &Value, tags: &Value, stream: bool) -> Option<u64> {
    let tag = tags.as_array()?.iter().find(|tag| tag["label"].as_str() == Some("stream")).and_then(|tag| tag["id"].as_u64());
    let streams = |client: &Value| tag.is_some_and(|tag| client["tags"].as_array().is_some_and(|tags| tags.iter().any(|t| t.as_u64() == Some(tag))));
    let mut fitting: Vec<&Value> = clients.as_array()?.iter().filter(|client| client["enable"].as_bool() != Some(false) && streams(client) == stream).collect();
    fitting.sort_by_key(|client| client["priority"].as_u64().unwrap_or(50));
    fitting.first().and_then(|client| client["id"].as_u64())
}

/// Takes `version` instead of what is there: what is there goes in the
/// trash (Sonarr or Radarr still watching for it), then the version is
/// sent to be streamed or downloaded. If it cannot be sent, what was there
/// comes back.
pub fn take(session: &Session, ask: &Ask, found: &Found, version: &Version, stream: bool) -> Result<String, String> {
    let _hold = crate::update::hold();
    let service = server(found.place.service);
    let name = found.place.service.name();
    let mut place = found.place.clone();
    let clients = api::call(&service, "GET", "/api/v3/downloadclient", None).map_err(|error| format!("{name}: {error}"))?;
    let tags = api::call(&service, "GET", "/api/v3/tag", None).map_err(|error| format!("{name}: {error}"))?;
    let client = client(&clients, &tags, stream).ok_or(if stream { "Streaming is not set up for this" } else { "No download client is set up" })?;
    if place.id == 0 {
        place.id = take_in(&service, &place, &found.files)?;
    }
    // Before anything moves: the release must be for this very thing, as
    // Sonarr or Radarr read its name (an indexer's name search can bring
    // another show's S03E01, or another episode numbered 1).
    let parsed = api::call(&service, "GET", &format!("/api/v3/parse?title={}", api::encode(&version.title)), None).map_err(|error| format!("{name}: {error}"))?;
    if !is_for(&place, &parsed) {
        return Err(format!("{name} {SOMETHING_ELSE}; nothing was changed"));
    }
    let has_files = !found.files.versions.is_empty() || !found.files.episodes.is_empty() || found.files.path.as_ref().is_some_and(|path| path.is_file());
    let entry = if has_files {
        let mut aside = ask.clone();
        aside.part = if aside.part.is_empty() { "the version before".into() } else { format!("{}  ·  the version before", aside.part) };
        Some(trash::put_away(session, &aside, false, Some(found.files.clone()))?.0)
    } else {
        None
    };
    // So it sees the old files gone before the new one arrives.
    let rescan = match place.service {
        Service::Radarr => json!({ "name": "RescanMovie", "movieId": place.id }),
        _ => json!({ "name": "RescanSeries", "seriesId": place.id }),
    };
    // Waited for: a version handed over while the old file still counts
    // would be turned down as no better than it.
    if let Ok(command) = api::call(&service, "POST", "/api/v3/command", Some(rescan))
        && let Some(id) = command["id"].as_u64()
    {
        for _ in 0..60 {
            let state = api::call(&service, "GET", &format!("/api/v3/command/{id}"), None).ok();
            if state.as_ref().is_none_or(|state| matches!(state["status"].as_str(), Some("completed" | "failed" | "aborted" | "cancelled"))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    let prowlarr_key = server(Service::Prowlarr).key;
    // What is not watched for is, while it is handed over: Sonarr and Radarr
    // turn a release for it down otherwise, and follow one they have sent to
    // a client either way.
    let sent = crate::watch::watch_for(&service, &place).and_then(|on| {
        let sent = match &version.download_url {
            // Found through Prowlarr: handed over to fetch as its own.
            Some(url) => {
                let push = json!({ "title": version.title, "downloadUrl": url, "protocol": "usenet", "publishDate": version.publish_date, "downloadClientId": client });
                api::call_within(&service, "POST", "/api/v3/release/push", Some(push), Duration::from_secs(60)).and_then(|answer| turned_down(&answer).map_or(Ok(()), Err))
            }
            None => {
                let grab = json!({ "guid": version.guid, "indexerId": version.indexer_id, "downloadClientId": client });
                api::call_within(&service, "POST", "/api/v3/release", Some(grab), Duration::from_secs(60)).map(|_| ())
            }
        };
        crate::watch::stop_watching(&service, place.service, &on);
        sent
    });
    // Handed over is not started: it counts once it is in the queue (or,
    // streamed, already in the library).
    let sent = sent.and_then(|_| {
        for _ in 0..15 {
            if matches!(coming(&place), Ok(Coming::Along(_) | Coming::Arrived)) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        Err("it did not start".to_string())
    });
    if let Err(error) = sent {
        let error = servers::redact(&error, &prowlarr_key);
        let back = match &entry {
            Some(entry) => match trash::take_out(entry) {
                Ok(_) => "; the version before is back".to_string(),
                Err(why) => format!("; the version before is still in Downloads > Trash ({why})"),
            },
            None => String::new(),
        };
        return Err(format!("{name} could not get it: {error}{back}"));
    }
    Ok(if stream { format!("Streaming {}: ready in a minute or two", version.sound.words()) } else { format!("Downloading {}", version.sound.words()) })
}

/// How a version on its way is getting on.
#[derive(Clone, Debug, PartialEq)]
pub enum Coming {
    /// Not in the queue yet (just handed over, or between steps).
    Waiting,
    /// Downloading or streaming in: how far, 0 to 1.
    Along(f32),
    /// In the library.
    Arrived,
}

/// Where the version on its way to `place` has got to.
pub fn coming(place: &Place) -> Result<Coming, String> {
    let service = server(place.service);
    let (queue, item) = match (place.service, place.episode) {
        (Service::Radarr, _) => (format!("/api/v3/queue/details?movieId={}", place.id), format!("/api/v3/movie/{}", place.id)),
        (_, Some(episode)) => (format!("/api/v3/queue/details?episodeIds={episode}"), format!("/api/v3/episode/{episode}")),
        // A season: its episodes, whatever else of the show is on its way.
        _ => (format!("/api/v3/queue/details?seriesId={}", place.id), format!("/api/v3/episode?seriesId={}&seasonNumber={}", place.id, place.season.unwrap_or(0))),
    };
    let ours = |entry: &&Value| place.service == Service::Radarr || place.episode.is_some() || place.season.is_none() || entry["seasonNumber"].as_u64() == place.season;
    let queued = api::call(&service, "GET", &queue, None)?;
    if let Some(entry) = queued.as_array().and_then(|list| list.iter().find(ours)) {
        let size = entry["size"].as_f64().unwrap_or(0.);
        let left = entry["sizeleft"].as_f64().unwrap_or(size);
        return Ok(Coming::Along(if size > 0. { (1. - left / size).clamp(0., 1.) as f32 } else { 0. }));
    }
    let item = api::call(&service, "GET", &item, None)?;
    let here = |item: &Value| item["hasFile"].as_bool() == Some(true);
    Ok(if here(&item) || item.as_array().is_some_and(|season| season.iter().filter(ours).any(here)) { Coming::Arrived } else { Coming::Waiting })
}

/// Whether Sonarr's or Radarr's reading of a release's name (`/parse`) is
/// `place`: the same show and episode (any episode of the season, for a
/// season), or the same movie.
pub fn is_for(place: &Place, parsed: &Value) -> bool {
    match place.service {
        Service::Radarr => parsed["movie"]["id"].as_u64() == Some(place.id),
        _ => {
            let episodes = parsed["episodes"].as_array().cloned().unwrap_or_default();
            parsed["series"]["id"].as_u64() == Some(place.id)
                && match (place.episode, place.season) {
                    (Some(episode), _) => episodes.iter().any(|one| one["id"].as_u64() == Some(episode)),
                    (None, Some(season)) => !episodes.is_empty() && episodes.iter().all(|one| one["seasonNumber"].as_u64() == Some(season)),
                    _ => true,
                }
        }
    }
}

/// Why Sonarr or Radarr turned a handed-over release down, if they did.
fn turned_down(answer: &Value) -> Option<String> {
    let decisions: Vec<&Value> = match answer {
        Value::Array(list) => list.iter().collect(),
        one => vec![one],
    };
    // Only an explicit yes: one put off for now is neither approved nor
    // rejected, and is not being fetched.
    let approved = decisions.iter().any(|decision| decision["approved"].as_bool() == Some(true));
    if approved || decisions.is_empty() {
        return None;
    }
    let why: Vec<String> = decisions.iter().flat_map(|decision| decision["rejections"].as_array().cloned().unwrap_or_default()).filter_map(|why| why.as_str().map(str::to_string)).collect();
    Some(if why.is_empty() { "it was turned down".into() } else { why.join("; ") })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::requests::downloads::size_words;

    fn version(title: &str, age_days: u64) -> Version {
        Version {
            guid: title.into(),
            indexer_id: 1,
            download_url: Some(format!("http://x/{title}")),
            publish_date: String::new(),
            sound: sound(title, &["Japanese".to_string()]),
            quality: quality_of(title),
            size: 1_000_000_000,
            age_days,
            title: title.into(),
        }
    }

    #[test]
    fn english_goes_to_the_named_episode_with_both_tracks_in_1080p() {
        let place = Place { season: Some(3), number: Some(8), ..episode_place() };
        let versions = [
            version("The.Apothecary.Diaries.S03E08.1080p.NF.WEB-DL.JPN.AAC2.0.H.264-ToonsHub", 0),
            version("[DB]Kusuriya no Hitorigoto - 08 (Dual Audio 10bit 1080p x265)", 0),
            version("[Yameii] The Apothecary Diaries - S03E08 [English Dub] [CR WEB-DL 1080p H264 AAC]", 1),
            version("The.Apothecary.Diaries.S03E08.720p.CR.WEB-DL.DUAL.AAC2.0.H.264-VARYG", 0),
            version("The.Apothecary.Diaries.S03E08.1080p.CR.WEB-DL.DUAL.AAC2.0.H.264-VARYG", 2),
        ];
        let order: Vec<&str> = english_first(&place, &versions).iter().map(|version| version.title.as_str()).collect();
        assert_eq!(
            order,
            [
                "The.Apothecary.Diaries.S03E08.1080p.CR.WEB-DL.DUAL.AAC2.0.H.264-VARYG",
                "[Yameii] The Apothecary Diaries - S03E08 [English Dub] [CR WEB-DL 1080p H264 AAC]",
                "The.Apothecary.Diaries.S03E08.720p.CR.WEB-DL.DUAL.AAC2.0.H.264-VARYG",
                // An absolute number may be another season's episode 8: last.
                "[DB]Kusuriya no Hitorigoto - 08 (Dual Audio 10bit 1080p x265)",
            ]
        );
        assert!(english_first(&place, &versions[..1]).is_empty(), "Japanese alone is no switch");
    }

    #[test]
    fn the_sound_is_read_from_the_name_first() {
        let japanese = ["Japanese".to_string()];
        assert_eq!(sound("[DB]Kusuriya no Hitorigoto - 01 (Dual Audio 10bit BD1080p x265)", &japanese), Sound::EnglishAnd("Japanese".into()));
        assert_eq!(sound("The.Apothecary.Diaries.2023.S03E03.1080p.CR.WEBRip.DUAL.DDP2.0.x265-Cytox", &japanese), Sound::EnglishAnd("Japanese".into()));
        assert_eq!(sound("[Yameii] The Apothecary Diaries - S03E05 v2 [English Dub] [CR WEB-DL 1080p]", &japanese), Sound::English);
        assert_eq!(sound("The.Apothecary.Diaries.S03E06.1080p.CR.WEB-DL.MULTi.AAC2.0.H.264.MSubs-ToonsHub", &japanese), Sound::Several);
        assert_eq!(sound("The.Apothecary.Diaries.S03E10.1080p.NF.WEB-DL.JPN.AAC2.0.H.264.MSubs-ToonsHub", &japanese), Sound::Only("Japanese".into()));
        assert_eq!(sound("Sintel.2010.1080p.WEB.H264-CLASSiCALHD", &["English".to_string()]), Sound::English);
        assert_eq!(sound("Some.Film.2001.1080p.WEB", &[]), Sound::Unknown);
        assert_eq!(sound("The.Apothecary.Diaries.S03E01.1080p.CR.WEB-DL.JPN.AAC2.0", &[]), Sound::Only("Japanese".into()));
        // "MSubs" and "Engine" are not English sound.
        assert_eq!(sound("Show.S01E01.Engine.1080p.MSubs", &japanese), Sound::Only("Japanese".into()));
        assert!(Sound::EnglishAnd("Japanese".into()).has_english() && !Sound::Several.has_english());
        // English words on screen are not English sound.
        assert_eq!(sound("[Erai-raws] Kusuriya no Hitorigoto - 32 JPN [English Subs] [1080p]", &japanese), Sound::Only("Japanese".into()));
        assert_eq!(sound("Show.S03E08.1080p.WEB.Eng.Sub", &japanese), Sound::Only("Japanese".into()));
        assert_eq!(sound("Show - 08 [English Dub] [English Subs]", &japanese), Sound::English);
    }

    #[test]
    fn sonarrs_quality_names_sort_by_resolution_too() {
        assert!(resolution("WEBDL-1080p") < resolution("WEBDL-720p"));
        assert_eq!(resolution("WEB-DL 1080p"), resolution("Bluray-1080p"));
        assert_eq!(resolution("Unknown"), 3);
    }

    fn release(title: &str, season: u64, episodes: &[u64], full: bool, quality: &str) -> Value {
        json!({ "guid": title, "indexerId": 1, "title": title, "mappedSeasonNumber": season, "mappedEpisodeNumbers": episodes,
                "fullSeason": full, "downloadAllowed": true, "protocol": "usenet", "size": 1_000_000_000u64, "age": 3,
                "languages": [{ "name": "Japanese" }], "quality": { "quality": { "name": quality } } })
    }

    #[test]
    fn only_this_episode_or_this_seasons_packs_are_offered_english_first() {
        let releases = json!([
            release("Show S03E01 JPN", 3, &[1], false, "WEBDL-1080p"),
            release("Show 2nd Season - 01 (Dual Audio)", 2, &[1], false, "Bluray-1080p"),
            release("Show S03E01 [English Dub]", 3, &[1], false, "WEBDL-1080p"),
            release("Show S03E01 JPN", 3, &[1], false, "WEBDL-1080p"),
            release("Show S03 Complete (Dual Audio)", 3, &[], true, "WEBDL-1080p"),
            release("Show S03E01 BD25", 3, &[1], false, "BR-DISK"),
        ]);
        let episode = Place { season: Some(3), ..episode_place() };
        let titles: Vec<String> = offer(&episode, &releases).into_iter().map(|version| version.title).collect();
        assert_eq!(titles, vec!["Show S03E01 [English Dub]", "Show S03E01 JPN"]);
        let season = Place { episode: None, number: None, ..episode_place() };
        let titles: Vec<String> = offer(&season, &releases).into_iter().map(|version| version.title).collect();
        assert_eq!(titles, vec!["Show S03 Complete (Dual Audio)"]);
    }

    fn episode_place() -> Place {
        Place { service: Service::Sonarr, id: 2, episode: Some(79), season: Some(3), number: Some(1), title: "The Apothecary Diaries".into(), tvdb: Some(417094), tmdb: None, year: None, original: Some("Japanese".into()) }
    }

    #[test]
    fn prowlarr_is_asked_by_id_and_by_name() {
        let queries = prowlarr_queries(&episode_place());
        assert_eq!(queries[0], ("{TvdbId:417094}{Season:03}{Episode:01}".to_string(), "tvsearch", 5000));
        assert_eq!(queries[1], ("The Apothecary Diaries S03E01".to_string(), "search", 5000));
    }

    #[test]
    fn prowlarrs_answers_are_this_episode_only_playable_and_english_first() {
        let item = |title: &str, size: u64| json!({ "title": title, "guid": title, "indexerId": 1, "downloadUrl": format!("http://p/{title}"), "protocol": "usenet", "size": size, "age": 3, "publishDate": "2026-11-01T00:00:00Z" });
        let found = json!([
            item("The.Apothecary.Diaries.S03E01.1080p.CR.WEB-DL.JPN.AAC2.0", 1_800_000_000),
            item("The.Apothecary.Diaries.S03E10.1080p.CR.WEB-DL.DUAL", 1_700_000_000),
            item("The.Apothecary.Diaries.S03E01.1080p.CR.WEB-DL.DUAL.AAC2.0.H.264-VARYG", 1_700_000_000),
            item("The.Apothecary.Diaries.S03.1080p.CR.WEB-DL.DUAL", 20_000_000_000),
            item("[Yameii] The Apothecary Diaries - 01 [English Dub] [CR WEB-DL 1080p]", 1_500_000_000),
            item("The.Apothecary.Diaries.S03E01.BD25.Untouched", 25_000_000_000),
            item("The.Apothecary.Diaries.S03E01.2160p.WEB-DL.DUAL", 0),
        ]);
        let titles: Vec<String> = offer_found(&episode_place(), &found).into_iter().map(|version| version.title).collect();
        assert_eq!(
            titles,
            vec![
                "The.Apothecary.Diaries.S03E01.1080p.CR.WEB-DL.DUAL.AAC2.0.H.264-VARYG",
                "[Yameii] The Apothecary Diaries - 01 [English Dub] [CR WEB-DL 1080p]",
                "The.Apothecary.Diaries.S03E01.1080p.CR.WEB-DL.JPN.AAC2.0",
            ]
        );
        assert_eq!(quality_of("The.Apothecary.Diaries.S03E01.1080p.CR.WEB-DL.DUAL"), "WEB-DL 1080p");
        assert_eq!(quality_of("Film.2009.2160p.BluRay.REMUX"), "Remux 2160p");
        assert_eq!(names_episode("Show.S03E01E02.1080p", 3, 1), Some(true));
        assert_eq!(names_episode("Show.S03E10.1080p", 3, 1), Some(false));
        assert_eq!(names_episode("Show - 01 [1080p]", 3, 1), None);
        assert!(names_season_only("Show.S03.1080p.WEB-DL", 3) && !names_season_only("Show.S03E01.1080p", 3));
    }

    #[test]
    fn a_movie_is_taken_in_where_it_is() {
        let library = std::env::temp_dir().join(format!("molcajete-take-in-{}", std::process::id()));
        let folder = library.join("Paper Boats (2011)");
        std::fs::create_dir_all(&folder).unwrap();
        let link = library.with_extension("seen");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&library, &link).unwrap();
        // Radarr may know the same folder by another path.
        let roots = json!([{ "path": "/nowhere" }, { "path": format!("{}/", link.display()) }]);
        let of = |path: PathBuf| folder_in(&roots, &jellyfin::Files { path: Some(path), ..Default::default() });
        assert_eq!(of(folder.join("Paper Boats.mkv")), Some((format!("{}/", link.display()), format!("{}/Paper Boats (2011)", link.display()))));
        // One loose in the library has no folder to give.
        assert_eq!(of(library.join("Paper Boats.mkv")), None);
        let _ = std::fs::remove_dir_all(&library);
        let _ = std::fs::remove_file(&link);
    }

    #[test]
    fn a_hand_over_turned_down_says_why() {
        assert_eq!(turned_down(&json!([{ "approved": true }])), None);
        // Put off for now is not taken.
        assert!(turned_down(&json!([{ "approved": false, "rejected": false, "temporarilyRejected": true }])).is_some());
        let place = episode_place();
        assert!(is_for(&place, &json!({ "series": { "id": 2 }, "episodes": [{ "id": 79, "seasonNumber": 3 }] })));
        assert!(!is_for(&place, &json!({ "series": { "id": 2 }, "episodes": [{ "id": 31, "seasonNumber": 1 }] })), "another episode 1");
        assert!(!is_for(&place, &json!({ "series": { "id": 9 }, "episodes": [{ "id": 79 }] })), "another show");
        let season = Place { episode: None, number: None, ..episode_place() };
        assert!(is_for(&season, &json!({ "series": { "id": 2 }, "episodes": [{ "id": 79, "seasonNumber": 3 }, { "id": 80, "seasonNumber": 3 }] })));
        assert!(!is_for(&season, &json!({ "series": { "id": 2 }, "episodes": [] })));
        assert_eq!(turned_down(&json!([{ "approved": false, "rejected": true, "rejections": ["Not wanted in profile"] }])), Some("Not wanted in profile".into()));
    }

    #[test]
    fn streams_go_to_the_tagged_client_and_downloads_to_the_other() {
        let clients = json!([
            { "id": 2, "name": "infinidysk", "enable": true, "priority": 1, "tags": [1] },
            { "id": 1, "name": "SABnzbd", "enable": true, "priority": 2, "tags": [] },
            { "id": 3, "name": "off", "enable": false, "priority": 0, "tags": [] },
        ]);
        let tags = json!([{ "id": 1, "label": "stream" }]);
        assert_eq!(client(&clients, &tags, true), Some(2));
        assert_eq!(client(&clients, &tags, false), Some(1));
        assert_eq!(client(&clients, &json!([]), true), None);
    }

    fn live_kind() -> Kind {
        match std::env::var("MOLCAJETE_LIVE_KIND").as_deref() {
            Ok("season") => Kind::Season,
            Ok("movie") => Kind::Movie,
            _ => Kind::Episode,
        }
    }

    /// Against the real servers: `MOLCAJETE_LIVE_ITEM=<jellyfin id>` and
    /// `MOLCAJETE_LIVE_KIND=episode|season|movie`. Only looks.
    #[test]
    #[ignore]
    fn live_find() {
        let session = Session::load().expect("signed in");
        let id = std::env::var("MOLCAJETE_LIVE_ITEM").expect("MOLCAJETE_LIVE_ITEM");
        let ask = Ask { id, kind: live_kind(), title: String::new(), part: String::new(), picture: None };
        let found = find(&session, &ask).unwrap();
        println!("{:?} now={:?} versions={}", found.place, found.now, found.versions.len());
        for version in &found.versions {
            println!("{:<22} {:<14} {:>8} {:>4}d  {}", version.sound.words(), version.quality, size_words(version.size), version.age_days, version.title);
        }
    }

    /// Against the real servers: swaps `MOLCAJETE_LIVE_ITEM` for its first English version, streamed. Changes the library.
    #[test]
    #[ignore]
    fn live_take_stream() {
        let session = Session::load().expect("signed in");
        let id = std::env::var("MOLCAJETE_LIVE_ITEM").expect("MOLCAJETE_LIVE_ITEM");
        let ask = Ask { id, kind: live_kind(), title: "live test".into(), part: String::new(), picture: None };
        let found = find(&session, &ask).unwrap();
        let version = found.versions.iter().find(|version| version.sound.has_english()).expect("an English version").clone();
        println!("taking {}", version.title);
        println!("{:?}", take(&session, &ask, &found, &version, true));
    }

    #[test]
    fn bad_releases_never_panic() {
        let releases = json!([
            release("Show S03E01 JPN", 3, &[1], false, "WEBDL-1080p"),
            release("Show S03 Complete (Dual Audio)", 3, &[], true, "WEBDL-1080p"),
        ]);
        let found = json!([{ "title": "The.Apothecary.Diaries.S03E01.1080p.CR.WEB-DL.DUAL", "guid": "g", "indexerId": 1, "downloadUrl": "http://p/x", "protocol": "usenet", "size": 1_700_000_000u64, "age": 3, "publishDate": "2026-11-01T00:00:00Z", "languages": [{"name": "English"}] }]);
        let season = Place { episode: None, number: None, ..episode_place() };
        for value in crate::fuzz::values(&releases) {
            for place in [episode_place(), season.clone()] {
                let offered = offer(&place, &value);
                english_first(&place, &offered);
            }
            turned_down(&value);
            client(&value, &value, true);
        }
        for value in crate::fuzz::values(&found) {
            let offered = offer_found(&episode_place(), &value);
            english_first(&episode_place(), &offered);
        }
        for text in crate::fuzz::texts("The.Apothecary.Diaries.S03E01E02.1080p.CR.WEB-DL.DUAL [English Dub] - 01 2160p") {
            quality_of(&text);
            names_episode(&text, 3, 1);
            names_season_only(&text, 3);
            sound(&text, &["English".to_string()]);
        }
    }

}
