//! Jellyseerr: search, what is known about a show or movie, asking for it,
//! and the requests made so far. Only shows and movies are ever offered:
//! people, collections and anything TMDB marks as adult are dropped.
//! Browsing (the Add page's lists, a title's page) is in discover.rs.

use std::time::Duration;

use serde_json::{Value, json};

use super::servers::{Server, redact};

type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum MediaType {
    Movie,
    Tv,
}

impl MediaType {
    fn parse(text: &str) -> Option<MediaType> {
        match text {
            "movie" => Some(MediaType::Movie),
            "tv" => Some(MediaType::Tv),
            _ => None,
        }
    }

    pub fn path(self) -> &'static str {
        match self {
            MediaType::Movie => "movie",
            MediaType::Tv => "tv",
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            MediaType::Movie => "Movie",
            MediaType::Tv => "Show",
        }
    }
}

/// Where a show or movie stands, from Jellyseerr's `mediaInfo` and the
/// requests made for it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// Nobody has asked for it: it can be requested.
    New,
    /// Asked for, waiting for someone to approve it.
    Pending,
    /// Approved and being found or downloaded.
    Processing,
    /// Some of it (a show's seasons) can be watched.
    Partial,
    Available,
    /// The request was turned down; it can be asked for again.
    Declined,
    /// The request failed to reach Sonarr or Radarr.
    Failed,
    /// It was there, and has been deleted since: as good as new.
    Gone,
    /// Blocked on the server: it cannot be requested.
    Blocked,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            State::New => "Request",
            State::Pending => "Pending",
            State::Processing => "On its way",
            State::Partial => "Partly available",
            State::Available => "Available",
            State::Declined => "Declined",
            State::Failed => "Failed",
            State::Gone => "Deleted since",
            State::Blocked => "Blocked",
        }
    }

    /// Whether A asks for it.
    pub fn requestable(self) -> bool {
        matches!(self, State::New | State::Declined | State::Failed | State::Gone)
    }

    /// Whether A plays it.
    pub fn playable(self) -> bool {
        matches!(self, State::Partial | State::Available)
    }
}

/// From a `mediaInfo` object (or `null`): the media's own status first,
/// then its requests' (Jellyseerr's MediaStatus and MediaRequestStatus).
pub fn state(media_info: &Value) -> State {
    match media_info["status"].as_u64() {
        Some(5) => return State::Available,
        Some(4) => return State::Partial,
        Some(3) => return State::Processing,
        Some(2) => return State::Pending,
        Some(6) => return State::Blocked,
        _ => {}
    }
    let requests: Vec<u64> = media_info["requests"].as_array().into_iter().flatten().filter_map(|request| request["status"].as_u64()).collect();
    if requests.contains(&1) {
        State::Pending
    } else if requests.contains(&2) {
        State::Processing
    } else if requests.contains(&4) {
        State::Failed
    } else if requests.contains(&3) {
        State::Declined
    } else {
        State::New
    }
}

/// A show or movie as a list gives it: a search result, a poster on a
/// shelf, or what is kept about something that was asked for.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub tmdb_id: u64,
    pub kind: MediaType,
    pub title: String,
    pub year: Option<String>,
    pub overview: String,
    /// TMDB's paths of its poster and of the wide picture behind its page.
    pub poster: Option<String>,
    pub backdrop: Option<String>,
    /// TMDB's score out of ten, once enough people have voted.
    pub rating: Option<f32>,
    pub genres: Vec<u64>,
    pub state: State,
    pub jellyfin_id: Option<String>,
}

impl Found {
    pub fn key(&self) -> (MediaType, u64) {
        (self.kind, self.tmdb_id)
    }
}

/// A TMDB picture path, if it is one: a slash and a plain file name.
pub fn picture_path(value: &Value) -> Option<String> {
    value.as_str().filter(|path| path.starts_with('/') && path.len() > 1).map(String::from)
}

/// A year out of a date such as "2024-05-17".
pub fn year(date: &str) -> Option<String> {
    date.get(..4).filter(|year| year.chars().all(|c| c.is_ascii_digit())).map(String::from)
}

/// The score, left out until a few people have voted (one vote of ten says
/// nothing).
pub fn rating(item: &Value) -> Option<f32> {
    let score = item["voteAverage"].as_f64()? as f32;
    (item["voteCount"].as_u64().unwrap_or(0) >= 5 && score > 0. && score <= 10.).then_some(score)
}

/// One search result, if it is a show or a movie fit to offer.
pub fn found(item: &Value) -> Option<Found> {
    let kind = MediaType::parse(item["mediaType"].as_str()?)?;
    if item["adult"].as_bool() == Some(true) {
        return None;
    }
    let title = item["title"].as_str().or_else(|| item["name"].as_str())?.trim().to_string();
    if title.is_empty() {
        return None;
    }
    let date = item["releaseDate"].as_str().or_else(|| item["firstAirDate"].as_str()).unwrap_or("");
    Some(Found {
        tmdb_id: item["id"].as_u64()?,
        kind,
        title,
        year: year(date),
        overview: item["overview"].as_str().unwrap_or("").to_string(),
        poster: picture_path(&item["posterPath"]),
        backdrop: picture_path(&item["backdropPath"]),
        rating: rating(item),
        genres: item["genreIds"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect(),
        state: state(&item["mediaInfo"]),
        jellyfin_id: item["mediaInfo"]["jellyfinMediaId"].as_str().filter(|id| !id.is_empty()).map(String::from),
    })
}

pub fn parse_search(body: &Value) -> Vec<Found> {
    body["results"].as_array().into_iter().flatten().filter_map(found).collect()
}

/// What the details call adds: the state as it is now, where to play it
/// and a show's seasons (specials left out).
#[derive(Clone, Debug, PartialEq)]
pub struct Details {
    pub tmdb_id: u64,
    pub kind: MediaType,
    pub title: String,
    pub state: State,
    pub jellyfin_id: Option<String>,
    pub seasons: Vec<u64>,
    /// TMDB marks it adult: never offered or listed.
    pub adult: bool,
}

pub fn parse_details(kind: MediaType, body: &Value) -> Option<Details> {
    Some(Details {
        tmdb_id: body["id"].as_u64()?,
        kind,
        title: body["title"].as_str().or_else(|| body["name"].as_str()).unwrap_or("").to_string(),
        state: state(&body["mediaInfo"]),
        jellyfin_id: body["mediaInfo"]["jellyfinMediaId"].as_str().filter(|id| !id.is_empty()).map(String::from),
        seasons: body["seasons"].as_array().into_iter().flatten().filter_map(|season| season["seasonNumber"].as_u64()).filter(|n| *n > 0).collect(),
        adult: body["adult"].as_bool() == Some(true),
    })
}

/// The body of a request: a movie, or a show with the seasons asked for.
/// With `tag`, Sonarr or Radarr is to give it that tag, which is how a
/// request is sent to the client that streams instead of the one that
/// downloads (discover.rs, `StreamTags`).
pub fn request_body(details: &Details, tag: Option<u64>) -> Value {
    let mut body = match details.kind {
        MediaType::Movie => json!({ "mediaType": "movie", "mediaId": details.tmdb_id }),
        MediaType::Tv => json!({ "mediaType": "tv", "mediaId": details.tmdb_id, "seasons": details.seasons }),
    };
    if let Some(tag) = tag {
        body["tags"] = json!([tag]);
    }
    body
}

/// The Requests tab's filter, as Jellyseerr names it.
pub const FILTERS: [(&str, &str); 4] = [("All", "all"), ("Pending", "pending"), ("In progress", "processing"), ("Available", "available")];

/// A request made earlier.
#[derive(Clone, Debug, PartialEq)]
pub struct Tracked {
    pub id: u64,
    pub tmdb_id: u64,
    pub kind: MediaType,
    pub state: State,
    pub by: Option<String>,
    pub created: String,
    pub seasons: Vec<u64>,
    /// What Sonarr or Radarr is downloading for it, as Jellyseerr knows.
    pub downloads: Vec<Value>,
}

/// A request's state: its own (waiting, declined, failed) until approved,
/// then the media's.
pub fn request_state(request: &Value) -> State {
    match request["status"].as_u64() {
        Some(1) => State::Pending,
        Some(3) => State::Declined,
        Some(4) => State::Failed,
        _ => match request["media"]["status"].as_u64() {
            Some(5) => State::Available,
            Some(4) => State::Partial,
            Some(6) => State::Blocked,
            Some(7) => State::Gone,
            // Approved, not there yet: being looked for or downloaded.
            _ => State::Processing,
        },
    }
}

pub fn parse_requests(body: &Value) -> Vec<Tracked> {
    body["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|request| {
            let media = &request["media"];
            Some(Tracked {
                id: request["id"].as_u64()?,
                tmdb_id: media["tmdbId"].as_u64()?,
                kind: MediaType::parse(media["mediaType"].as_str().or_else(|| request["type"].as_str())?)?,
                state: request_state(request),
                by: request["requestedBy"]["displayName"].as_str().map(String::from),
                created: request["createdAt"].as_str().unwrap_or("").to_string(),
                seasons: request["seasons"].as_array().into_iter().flatten().filter_map(|season| season["seasonNumber"].as_u64()).collect(),
                downloads: media["downloadStatus"].as_array().cloned().unwrap_or_default(),
            })
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Counts {
    pub total: u64,
    pub pending: u64,
    pub processing: u64,
    pub available: u64,
}

pub fn parse_counts(body: &Value) -> Counts {
    let n = |name: &str| body[name].as_u64().unwrap_or(0);
    Counts { total: n("total"), pending: n("pending"), processing: n("processing"), available: n("available") }
}

/// Requests that became watchable since the last look, by request id:
/// what a notice should tell about. The first look tells nothing.
pub fn newly_available(before: Option<&[Tracked]>, now: &[Tracked]) -> Vec<u64> {
    let Some(before) = before else { return Vec::new() };
    now.iter()
        .filter(|request| request.state.playable())
        .filter(|request| before.iter().any(|old| old.id == request.id && !old.state.playable()))
        .map(|request| request.id)
        .collect()
}

// ------------------------------------------------------------------ calls --

/// Percent-encodes text for a URL query or path.
pub fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

pub fn agent() -> ureq::Agent {
    // No redirects: the key header would go along to wherever they point.
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(8))).http_status_as_error(false).max_redirects(0).build().into()
}

/// What went wrong, in a few words, with the key taken out.
fn failure(server: &Server, status: u16, body: &Value) -> String {
    let message = body["message"].as_str().or_else(|| body["error"].as_str()).unwrap_or("");
    let words = match status {
        401 | 403 => "The API key was not accepted".to_string(),
        404 => "Not found on the server".to_string(),
        409 => "Already requested".to_string(),
        _ if !message.is_empty() => unreachable(message).unwrap_or_else(|| message.to_string()),
        _ => format!("The server answered {status}"),
    };
    redact(&words, &server.key)
}

/// Sonarr and Radarr pass on what the system said when they could not get
/// through to a site of theirs, the site after it in brackets ("Resource
/// temporarily unavailable (api.radarr.video:443)" for a name that was not
/// found): said in words that mean something on a TV.
fn unreachable(message: &str) -> Option<String> {
    const SAID: [&str; 7] = [
        "Resource temporarily unavailable",
        "Name or service not known",
        "Name does not resolve",
        "Connection refused",
        "Connection timed out",
        "No route to host",
        "Network is unreachable",
    ];
    let (said, rest) = message.split_once(" (")?;
    let site = rest.split_once(')')?.0;
    let site = site.rsplit_once(':').map_or(site, |(site, _)| site);
    (SAID.contains(&said) && !site.is_empty()).then(|| format!("It cannot reach {site} right now"))
}

#[cfg(test)]
mod unreachable_tests {
    use super::unreachable;

    #[test]
    fn a_site_out_of_reach_is_said_in_words() {
        assert_eq!(unreachable("Resource temporarily unavailable (api.radarr.video:443)").as_deref(), Some("It cannot reach api.radarr.video right now"));
        assert_eq!(unreachable("Connection refused (localhost:8080)").as_deref(), Some("It cannot reach localhost right now"));
        // Anything else is passed on as it is.
        assert_eq!(unreachable("This movie has already been added"), None);
        assert_eq!(unreachable("Not enough room (12 GB)"), None);
        assert_eq!(unreachable("Connection refused ("), None);
    }
}

/// No answer from `server`, in words for the TV: which it was is said
/// around it, where it should be is what may need putting right. (Not for
/// one on this machine, which is only down or still starting.)
pub fn no_answer(server: &Server, error: ureq::Error) -> String {
    let at = server.url.split_once("://").map_or(server.url.as_str(), |(_, at)| at).trim_end_matches('/');
    let here = ["localhost", "127.0.0.1"].contains(&at.split([':', '/']).next().unwrap_or_default());
    match error {
        ureq::Error::Io(_) | ureq::Error::ConnectionFailed | ureq::Error::Timeout(_) | ureq::Error::HostNotFound if here => "No answer".into(),
        ureq::Error::Io(_) | ureq::Error::ConnectionFailed | ureq::Error::Timeout(_) | ureq::Error::HostNotFound => format!("No answer from {at}"),
        other => redact(&format!("Could not ask {at}: {other}"), &server.key),
    }
}

/// Calls the service with its key in the `X-Api-Key` header.
pub fn call(server: &Server, method: &str, path: &str, body: Option<Value>) -> Result<Value> {
    call_within(server, method, path, body, Duration::from_secs(8))
}

/// `call`, waiting up to `limit` for the answer: a search of the indexers
/// for releases takes a minute.
pub fn call_within(server: &Server, method: &str, path: &str, body: Option<Value>, limit: Duration) -> Result<Value> {
    if server.key.is_empty() {
        return Err("No API key yet: add it under Servers".into());
    }
    let url = format!("{}{path}", server.url);
    let agent = agent();
    let response = match (method, body) {
        ("POST", Some(body)) => agent.post(&url).config().timeout_global(Some(limit)).build().header("X-Api-Key", &server.key).send_json(body),
        ("PUT", Some(body)) => agent.put(&url).config().timeout_global(Some(limit)).build().header("X-Api-Key", &server.key).send_json(body),
        ("DELETE", _) => agent.delete(&url).config().timeout_global(Some(limit)).build().header("X-Api-Key", &server.key).call(),
        _ => agent.get(&url).config().timeout_global(Some(limit)).build().header("X-Api-Key", &server.key).header("Accept", "application/json").call(),
    };
    let mut response = response.map_err(|error| no_answer(server, error))?;
    let status = response.status().as_u16();
    let body: Value = response.body_mut().read_json().unwrap_or(Value::Null);
    if (200..300).contains(&status) { Ok(body) } else { Err(failure(server, status, &body)) }
}

/// Has Sonarr or Radarr do something (a search, a look at the drive) and
/// waits for it to be done, up to `limit`: what became of it.
pub fn command(server: &Server, body: Value, limit: Duration) -> Result<Value> {
    let start = std::time::Instant::now();
    let mut state = call(server, "POST", "/api/v3/command", Some(body))?;
    let Some(id) = state["id"].as_u64() else { return Ok(state) };
    while !matches!(state["status"].as_str(), Some("completed" | "failed" | "aborted" | "cancelled" | "orphaned")) && start.elapsed() < limit {
        std::thread::sleep(Duration::from_millis(500));
        state = call(server, "GET", &format!("/api/v3/command/{id}"), None)?;
    }
    Ok(state)
}

pub fn search(server: &Server, query: &str) -> Result<Vec<Found>> {
    call(server, "GET", &format!("/api/v1/search?query={}&page=1&language=en", encode(query.trim())), None).map(|body| parse_search(&body))
}

/// The sizes a request can ask for: what is shown, what it means (for one
/// it means more than its name, `size_words`), and the Sonarr and Radarr
/// quality profile it stands for.
pub const QUALITIES: [(&str, &str, &str); 3] = [
    ("1080p", "The usual", "HD-1080p"),
    ("4K", "About four times that; only worth it on a 4K TV", "Ultra-HD"),
    ("720p", "Smaller and quicker", "HD-720p"),
];

/// What the size at `index` of `QUALITIES` means for a movie, or a show.
pub fn size_words(index: usize, kind: MediaType) -> String {
    let (_, about, _) = QUALITIES[index];
    match (index, kind) {
        (0, MediaType::Movie) => format!("{about}: about 2 to 10 GB"),
        (0, MediaType::Tv) => format!("{about}: about 1 to 3 GB an episode"),
        _ => about.to_string(),
    }
}

/// The id Jellyseerr's default Sonarr or Radarr gives the profile `name`.
fn profile_id(server: &Server, kind: MediaType, name: &str) -> Option<u64> {
    let service = if kind == MediaType::Movie { "radarr" } else { "sonarr" };
    let servers = call(server, "GET", &format!("/api/v1/service/{service}"), None).ok()?;
    let id = servers.as_array()?.iter().find(|one| one["is4k"].as_bool() != Some(true) && one["isDefault"].as_bool() == Some(true)).or_else(|| servers.as_array()?.first())?["id"].as_u64()?;
    let one = call(server, "GET", &format!("/api/v1/service/{service}/{id}"), None).ok()?;
    one["profiles"].as_array()?.iter().find(|profile| profile["name"].as_str() == Some(name))?["id"].as_u64()
}

/// Asks for it, with the quality profile `quality` names when there is one
/// by that name (else the server's default).
pub fn request(server: &Server, details: &Details, tag: Option<u64>, quality: Option<&str>) -> Result<()> {
    let mut body = request_body(details, tag);
    if let Some(profile) = quality.and_then(|name| profile_id(server, details.kind, name)) {
        body["profileId"] = json!(profile);
    }
    call(server, "POST", "/api/v1/request", Some(body)).map(|_| ())
}

pub fn counts(server: &Server) -> Result<Counts> {
    call(server, "GET", "/api/v1/request/count", None).map(|body| parse_counts(&body))
}

pub fn requests(server: &Server, filter: &str) -> Result<Vec<Tracked>> {
    call(server, "GET", &format!("/api/v1/request?take=100&skip=0&sort=added&filter={}", encode(filter)), None).map(|body| parse_requests(&body))
}

/// The sizes of picture asked of TMDB: a poster for a tile, and the wide
/// picture behind a page.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Size {
    Poster,
    Backdrop,
    /// An episode's picture.
    Still,
}

impl Size {
    pub fn name(self) -> &'static str {
        match self {
            Size::Poster => "w342",
            Size::Backdrop => "w1280",
            Size::Still => "w300",
        }
    }

    /// What a picture is known by once it is downloaded.
    pub fn key(self, path: &str) -> String {
        format!("{}{path}", self.name())
    }
}

pub fn cache_dir() -> Option<std::path::PathBuf> {
    Some(std::path::PathBuf::from(std::env::var_os("HOME")?).join(".cache/molcajete/tmdb"))
}

/// The picture at `path`, downloaded once into the cache.
pub fn picture(size: Size, path: &str) -> Option<std::path::PathBuf> {
    let base = std::env::var("MOLCAJETE_TMDB_IMAGES").unwrap_or_else(|_| "https://image.tmdb.org/t/p".into());
    let name: String = path.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '.').collect();
    let dir = cache_dir()?;
    let file = dir.join(format!("{}-{name}", size.name()));
    if file.exists() {
        return Some(file);
    }
    std::fs::create_dir_all(&dir).ok()?;
    let mut response = agent().get(format!("{base}/{}{path}", size.name())).call().ok()?;
    if response.status().as_u16() != 200 {
        return None;
    }
    let bytes = response.body_mut().with_config().limit(8 * 1024 * 1024).read_to_vec().ok()?;
    // Only a whole picture is kept (see jellyfin::whole_picture).
    if !crate::jellyfin::whole_picture(&bytes) {
        return None;
    }
    crate::library::write_cache(&file, |temp| std::fs::write(temp, &bytes)).ok()?;
    Some(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Value {
        let text = match name {
            "search" => include_str!("fixtures/search.json"),
            "movie" => include_str!("fixtures/movie.json"),
            "tv" => include_str!("fixtures/tv.json"),
            "requests" => include_str!("fixtures/requests.json"),
            "count" => include_str!("fixtures/request_count.json"),
            _ => unreachable!(),
        };
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn search_keeps_only_shows_and_movies_and_never_adult_ones() {
        let results = parse_search(&fixture("search"));
        let titles: Vec<&str> = results.iter().map(|found| found.title.as_str()).collect();
        // The person, the collection and the adult-flagged movie are gone.
        assert_eq!(titles, ["Harbor Lights", "Fog Over the Bay", "The Tide Keepers", "Night Ferry"]);
        assert!(results.iter().all(|found| found.tmdb_id != 404));
        let harbor = &results[0];
        assert_eq!((harbor.kind, harbor.year.as_deref(), harbor.state), (MediaType::Movie, Some("2024"), State::Available));
        assert_eq!(harbor.jellyfin_id.as_deref(), Some("aa11bb22cc33"));
        assert_eq!(harbor.poster.as_deref(), Some("/harbor.jpg"));
        assert_eq!((harbor.backdrop.as_deref(), harbor.rating), (Some("/harbor-wide.jpg"), Some(7.4)));
        // Two votes say nothing: no score.
        assert_eq!(results[1].rating, None);
        assert_eq!(Size::Backdrop.key("/harbor-wide.jpg"), "w1280/harbor-wide.jpg");
        assert_eq!((results[1].kind, results[1].state), (MediaType::Tv, State::New));
        // Unknown media with a waiting request is Pending; an empty date has no year.
        assert_eq!(results[2].state, State::Pending);
        assert_eq!((results[3].state, results[3].year.clone()), (State::Processing, None));
    }

    #[test]
    fn filters_offer_no_adult_categories() {
        let words = |name: &str| {
            let name = name.to_lowercase();
            ["adult", "xxx", "porn", "erotic", "18+"].iter().any(|bad| name.contains(bad))
        };
        assert!(!FILTERS.iter().any(|(name, _)| words(name)));
    }

    #[test]
    fn media_states_drive_request_or_play() {
        let state_of = |value: Value| state(&value);
        assert_eq!(state_of(Value::Null), State::New);
        assert_eq!(state_of(json!({"status": 1, "requests": []})), State::New);
        assert_eq!(state_of(json!({"status": 2})), State::Pending);
        assert_eq!(state_of(json!({"status": 3})), State::Processing);
        assert_eq!(state_of(json!({"status": 4})), State::Partial);
        assert_eq!(state_of(json!({"status": 5})), State::Available);
        assert_eq!(state_of(json!({"status": 1, "requests": [{"status": 3}]})), State::Declined);
        assert_eq!(state_of(json!({"status": 1, "requests": [{"status": 3}, {"status": 1}]})), State::Pending);
        assert!(State::New.requestable() && State::Declined.requestable() && !State::Pending.requestable());
        assert!(State::Available.playable() && State::Partial.playable() && !State::Processing.playable());
    }

    #[test]
    fn details_and_request_bodies() {
        let movie = parse_details(MediaType::Movie, &fixture("movie")).unwrap();
        assert_eq!((movie.tmdb_id, movie.state, movie.title.as_str()), (707, State::Processing, "Night Ferry"));
        assert_eq!(request_body(&movie, None), json!({"mediaType": "movie", "mediaId": 707}));
        // To be streamed: the tag goes along.
        assert_eq!(request_body(&movie, Some(7)), json!({"mediaType": "movie", "mediaId": 707, "tags": [7]}));
        let show = parse_details(MediaType::Tv, &fixture("tv")).unwrap();
        // Specials (season 0) are not asked for.
        assert_eq!(show.seasons, [1, 2, 3]);
        assert_eq!(show.state, State::New);
        assert_eq!(request_body(&show, None), json!({"mediaType": "tv", "mediaId": 202, "seasons": [1, 2, 3]}));
    }

    #[test]
    fn a_request_for_something_deleted_since_is_not_on_its_way() {
        let request = |status: u64, media: u64| request_state(&json!({"status": status, "media": {"status": media}}));
        assert_eq!(request(5, 7), State::Gone);
        assert_eq!(request(2, 3), State::Processing);
        assert_eq!(request(5, 5), State::Available);
        // Its page offers it as new.
        assert_eq!(state(&json!({"status": 7, "requests": [{"status": 5}]})), State::New);
        assert!(State::Gone.requestable());
    }

    #[test]
    fn requests_and_counts() {
        let requests = parse_requests(&fixture("requests"));
        let states: Vec<(u64, State)> = requests.iter().map(|request| (request.id, request.state)).collect();
        assert_eq!(
            states,
            [(10, State::Processing), (9, State::Pending), (8, State::Available), (7, State::Declined), (6, State::Partial)]
        );
        assert_eq!(requests[1].seasons, [1, 2]);
        assert_eq!(requests[1].by.as_deref(), Some("guest"));
        assert_eq!(requests[0].downloads.len(), 1);
        assert_eq!(parse_counts(&fixture("count")), Counts { total: 5, pending: 1, processing: 2, available: 1 });
    }

    #[test]
    fn tells_only_about_requests_that_just_became_available() {
        let mut before = parse_requests(&fixture("requests"));
        // First look: nothing to tell.
        assert!(newly_available(None, &before).is_empty());
        let mut now = before.clone();
        now[0].state = State::Available; // Night Ferry finished.
        now[1].state = State::Processing; // Approved, not ready.
        assert_eq!(newly_available(Some(&before), &now), [10]);
        // Already available before: not told again.
        before[0].state = State::Available;
        assert!(newly_available(Some(&before), &now).is_empty());
    }

    #[test]
    fn queries_are_encoded() {
        assert_eq!(encode("fog & bay?"), "fog%20%26%20bay%3F");
        assert_eq!(encode("café"), "caf%C3%A9");
    }
}
