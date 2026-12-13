//! Jellyseerr's browsing side: the Add page's lists and search, with its
//! filters (home/search.rs, `Scope::Add`), everything a title's page shows
//! (facts, people, each season and where it stands), what is like it, and
//! approving or declining a request that is waiting.
//!
//! Like search, only shows and movies are ever listed and never one TMDB
//! marks as adult; no shelf is an adult category.

use serde_json::Value;

use super::{
    api::{self, Details, Found, MediaType, State, call, picture_path, rating, year},
    servers::Server,
};

type Result<T> = std::result::Result<T, String>;

/// What the Add page shows (home/search.rs, `Scope::Add`): everything,
/// or only shows, movies or anime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Only {
    Everything,
    Shows,
    Movies,
    Anime,
}

/// The Add page's order: what is popular, best rated, newest out, or still
/// to come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Popular,
    TopRated,
    Newest,
    ComingSoon,
}

pub const ONLY: [Only; 4] = [Only::Everything, Only::Shows, Only::Movies, Only::Anime];
pub const ORDER: [Order; 4] = [Order::Popular, Order::TopRated, Order::Newest, Order::ComingSoon];

impl Only {
    pub fn word(self) -> &'static str {
        match self {
            Only::Everything => "Everything",
            Only::Shows => "Shows",
            Only::Movies => "Movies",
            Only::Anime => "Anime",
        }
    }

    fn kinds(self) -> &'static [MediaType] {
        match self {
            Only::Shows => &[MediaType::Tv],
            Only::Movies => &[MediaType::Movie],
            Only::Everything | Only::Anime => &[MediaType::Tv, MediaType::Movie],
        }
    }
}

impl Order {
    pub fn word(self) -> &'static str {
        match self {
            Order::Popular => "Popular",
            Order::TopRated => "Top rated",
            Order::Newest => "Newest",
            Order::ComingSoon => "Coming soon",
        }
    }
}

/// TMDB's animation genre, and its keyword for anime.
const ANIMATION: u64 = 16;
const ANIME: u64 = 210_024;

/// The lists a page of the Add page is made of, with the kind each one
/// leaves out: one, or a list of shows and one of movies side by side.
/// `today` keeps "Newest" to what is out and "Coming soon" to what is not.
/// No list is kept to one original language (Jellyseerr's `language`
/// does that): anime is Japanese, and the rest come from everywhere.
pub fn lists(only: Only, order: Order, today: &str) -> Vec<(String, Option<MediaType>)> {
    if only == Only::Everything && order == Order::Popular {
        return vec![("/api/v1/discover/trending".into(), None)];
    }
    only.kinds()
        .iter()
        .map(|kind| {
            let (list, date, newest) = match kind {
                MediaType::Tv => ("tv", "firstAirDate", "first_air_date.desc"),
                MediaType::Movie => ("movies", "primaryReleaseDate", "primary_release_date.desc"),
            };
            let mut filters: Vec<String> = Vec::new();
            if only == Only::Anime {
                filters.push(format!("genre={ANIMATION}&keywords={ANIME}"));
            }
            let path = match order {
                Order::Popular => format!("/api/v1/discover/{list}"),
                Order::TopRated => {
                    // Enough votes that the score means something: fewer
                    // for anime, which is voted on less.
                    let votes = match (only, kind) {
                        (Only::Anime, _) => 200,
                        (_, MediaType::Tv) => 500,
                        (_, MediaType::Movie) => 1000,
                    };
                    filters.push(format!("sortBy=vote_average.desc&voteCountGte={votes}"));
                    format!("/api/v1/discover/{list}")
                }
                Order::Newest => {
                    filters.push(format!("sortBy={newest}&voteCountGte=20&{date}Lte={today}"));
                    format!("/api/v1/discover/{list}")
                }
                // Jellyseerr's own "upcoming" lists have no genres: anime's
                // is the popular ones from today on.
                Order::ComingSoon if only == Only::Anime => {
                    filters.push(format!("{date}Gte={today}&sortBy=popularity.desc"));
                    format!("/api/v1/discover/{list}")
                }
                Order::ComingSoon => format!("/api/v1/discover/{list}/upcoming"),
            };
            let path = if filters.is_empty() { path } else { format!("{path}?{}", filters.join("&")) };
            (path, Some(*kind))
        })
        .collect()
}

/// A list's path with the page asked for.
fn paged(path: &str, page: u32) -> String {
    format!("{path}{}page={page}", if path.contains('?') { '&' } else { '?' })
}

/// A page of the Add page with nothing typed: the lists for its filters,
/// taken in turns when there are two.
pub fn browse(server: &Server, only: Only, order: Order, page: u32) -> Result<Page> {
    let today = today();
    let answers: Vec<Result<Page>> = lists(only, order, &today)
        .into_iter()
        .map(|(path, kind)| call(server, "GET", &paged(&path, page), None).map(|body| parse_page(&body, kind)))
        .collect();
    if answers.iter().all(Result::is_err) {
        return Err(answers.into_iter().find_map(Result::err).unwrap_or_default());
    }
    let pages: Vec<Page> = answers.into_iter().flatten().collect();
    Ok(Page { pages: pages.iter().map(|page| page.pages).max().unwrap_or(1), items: in_turns(pages.into_iter().map(|page| page.items).collect()) })
}

/// Lists taken one from each in turn: a show, a movie, a show...
fn in_turns(lists: Vec<Vec<Found>>) -> Vec<Found> {
    let longest = lists.iter().map(Vec::len).max().unwrap_or(0);
    let mut lists: Vec<std::vec::IntoIter<Found>> = lists.into_iter().map(Vec::into_iter).collect();
    let mut all = Vec::new();
    for _ in 0..longest {
        all.extend(lists.iter_mut().filter_map(Iterator::next));
    }
    all
}

/// A page of what Jellyseerr finds for typed text, kept to the filters:
/// the kind, anime (animated and Japanese), and the order (in Jellyseerr's
/// own order for Popular, which is by how well it matches).
pub fn search(server: &Server, query: &str, only: Only, order: Order, page: u32) -> Result<Page> {
    let body = call(server, "GET", &format!("/api/v1/search?query={}&page={page}&language=en", api::encode(query.trim())), None)?;
    Ok(filter_search(&body, only, order, &today()))
}

fn filter_search(body: &Value, only: Only, order: Order, today: &str) -> Page {
    let date = |item: &Value| item["releaseDate"].as_str().or_else(|| item["firstAirDate"].as_str()).unwrap_or("").to_string();
    let mut kept: Vec<(&Value, Found)> = body["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| {
            only != Only::Anime
                || (item["originalLanguage"].as_str() == Some("ja") && item["genreIds"].as_array().is_some_and(|ids| ids.iter().any(|id| id.as_u64() == Some(ANIMATION))))
        })
        .filter_map(|item| Some((item, api::found(item)?)))
        .filter(|(_, found)| only.kinds().contains(&found.kind))
        .filter(|(item, _)| order != Order::ComingSoon || date(item).as_str() > today)
        // Newest is of what is out already, as when browsing.
        .filter(|(item, _)| order != Order::Newest || !date(item).is_empty() && date(item).as_str() <= today)
        .collect();
    match order {
        Order::Popular | Order::ComingSoon => {}
        Order::TopRated => kept.sort_by(|(_, a), (_, b)| b.rating.unwrap_or(0.).total_cmp(&a.rating.unwrap_or(0.))),
        Order::Newest => kept.sort_by_key(|(item, _)| std::cmp::Reverse(date(item))),
    }
    Page { items: kept.into_iter().map(|(_, found)| found).collect(), pages: body["totalPages"].as_u64().unwrap_or(1).min(MAX_PAGES as u64) as u32 }
}

/// No list goes on past this many pages (twenty posters each).
pub const MAX_PAGES: u32 = 10;

/// One page of a shelf, and how many pages there are.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub items: Vec<Found>,
    pub pages: u32,
}

/// A page of a list. Where the list leaves the kind out, `kind` says it.
pub fn parse_page(body: &Value, kind: Option<MediaType>) -> Page {
    let items = body["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| match (item["mediaType"].as_str(), kind) {
            (Some(_), _) | (None, None) => api::found(item),
            (None, Some(kind)) => {
                // Not an object, it has no kind to be given (and setting one would panic).
                let mut item = item.as_object()?.clone();
                item.insert("mediaType".into(), Value::from(kind.path()));
                api::found(&Value::Object(item))
            }
        })
        .collect();
    Page { items, pages: body["totalPages"].as_u64().unwrap_or(1).min(MAX_PAGES as u64) as u32 }
}

/// A season of a show and where it stands.
#[derive(Clone, Debug, PartialEq)]
pub struct Season {
    pub number: u64,
    pub episodes: u64,
    pub year: Option<String>,
    pub state: State,
}

/// Everything a title's page shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    /// What a request needs: the id, the kind, the state as it is now.
    pub details: Details,
    pub year: Option<String>,
    pub overview: String,
    pub tagline: String,
    pub poster: Option<String>,
    pub backdrop: Option<String>,
    pub rating: Option<f32>,
    pub genres: Vec<String>,
    /// The age rating in the US ("PG-13", "TV-14").
    pub certificate: Option<String>,
    /// Minutes: the movie's, or a usual episode's.
    pub runtime: Option<u64>,
    /// "Ended", "Returning Series", "Post Production": TMDB's word.
    pub status: String,
    /// The full date it comes out, when that is still ahead.
    pub release: Option<String>,
    /// "Directed by …", "Created by …", "With …".
    pub people: Vec<String>,
    /// A show's seasons, specials left out.
    pub seasons: Vec<Season>,
    /// Requests waiting for a yes or no, by id.
    pub waiting: Vec<u64>,
    /// What is downloading for it, as Jellyseerr knows.
    pub downloads: Vec<Value>,
    /// A show's TVDB id, which Sonarr knows it by.
    pub tvdb: Option<u64>,
    /// Anime (TMDB's keyword), which Sonarr keeps apart.
    pub anime: bool,
}

impl Info {
    /// The same title as a list would give it.
    pub fn brief(&self) -> Found {
        Found {
            tmdb_id: self.details.tmdb_id,
            kind: self.details.kind,
            title: self.details.title.clone(),
            year: self.year.clone(),
            overview: self.overview.clone(),
            poster: self.poster.clone(),
            backdrop: self.backdrop.clone(),
            rating: self.rating,
            genres: Vec::new(),
            state: self.details.state,
            jellyfin_id: self.details.jellyfin_id.clone(),
        }
    }

    /// The seasons that can still be asked for.
    pub fn open_seasons(&self) -> Vec<u64> {
        self.seasons.iter().filter(|season| season.state.requestable()).map(|season| season.number).collect()
    }

    /// Whether anything of it can be asked for now: the movie, or a season.
    pub fn requestable(&self) -> bool {
        match self.details.kind {
            MediaType::Movie => self.details.state.requestable(),
            MediaType::Tv if self.details.state == State::Blocked => false,
            MediaType::Tv if self.seasons.is_empty() => self.details.state.requestable(),
            MediaType::Tv => !self.open_seasons().is_empty(),
        }
    }
}

/// Where each season stands: what the library has of it first, then the
/// requests that name it (a declined one leaves it open).
fn season_state(media_info: &Value, number: u64) -> State {
    let of = |list: &Value| list.as_array().into_iter().flatten().find(|season| season["seasonNumber"].as_u64() == Some(number)).cloned();
    match of(&media_info["seasons"]).and_then(|season| season["status"].as_u64()) {
        Some(5) => return State::Available,
        Some(4) => return State::Partial,
        Some(3) => return State::Processing,
        Some(2) => return State::Pending,
        _ => {}
    }
    let mut state = State::New;
    for request in media_info["requests"].as_array().into_iter().flatten() {
        if of(&request["seasons"]).is_none() {
            continue;
        }
        match request["status"].as_u64() {
            Some(1) => return State::Pending,
            Some(2) => state = State::Processing,
            Some(3) if state == State::New => state = State::Declined,
            _ => {}
        }
    }
    state
}

/// The US age rating: a show's, or a movie's from its cinema release.
fn certificate(kind: MediaType, body: &Value) -> Option<String> {
    let us = |list: &Value| list.as_array().into_iter().flatten().find(|entry| entry["iso_3166_1"].as_str() == Some("US")).cloned();
    let text = match kind {
        MediaType::Tv => us(&body["contentRatings"]["results"])?["rating"].as_str()?.to_string(),
        MediaType::Movie => us(&body["releases"]["results"])?["release_dates"]
            .as_array()?
            .iter()
            .filter_map(|date| date["certification"].as_str())
            .find(|text| !text.is_empty())?
            .to_string(),
    };
    let text = text.trim().to_string();
    (!text.is_empty() && text.chars().count() <= 8).then_some(text)
}

fn names(list: &Value, most: usize) -> Vec<String> {
    list.as_array().into_iter().flatten().filter_map(|person| person["name"].as_str()).filter(|name| !name.trim().is_empty()).take(most).map(String::from).collect()
}

/// "A", "A and B", "A, B and C".
pub fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

pub fn parse_info(kind: MediaType, body: &Value, today: &str) -> Option<Info> {
    let details = api::parse_details(kind, body)?;
    let media_info = &body["mediaInfo"];
    let date = body["releaseDate"].as_str().or_else(|| body["firstAirDate"].as_str()).unwrap_or("");
    let seasons = body["seasons"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|season| {
            let number = season["seasonNumber"].as_u64().filter(|n| *n > 0)?;
            Some(Season {
                number,
                episodes: season["episodeCount"].as_u64().unwrap_or(0),
                year: season["airDate"].as_str().and_then(year),
                state: season_state(media_info, number),
            })
        })
        .collect();
    let mut people = Vec::new();
    let makers = match kind {
        MediaType::Movie => {
            let directors: Vec<Value> = body["credits"]["crew"].as_array().into_iter().flatten().filter(|person| person["job"].as_str() == Some("Director")).cloned().collect();
            ("Directed by", names(&Value::from(directors), 2))
        }
        MediaType::Tv => ("Created by", names(&body["createdBy"], 2)),
    };
    if !makers.1.is_empty() {
        people.push(format!("{} {}", makers.0, listed(&makers.1)));
    }
    let cast = names(&body["credits"]["cast"], 3);
    if !cast.is_empty() {
        people.push(format!("With {}", listed(&cast)));
    }
    let runtime = match kind {
        MediaType::Movie => body["runtime"].as_u64(),
        MediaType::Tv => body["episodeRunTime"].as_array().and_then(|times| times.first()).and_then(Value::as_u64),
    };
    Some(Info {
        details,
        year: year(date),
        overview: body["overview"].as_str().unwrap_or("").trim().to_string(),
        tagline: body["tagline"].as_str().unwrap_or("").trim().to_string(),
        poster: picture_path(&body["posterPath"]),
        backdrop: picture_path(&body["backdropPath"]),
        rating: rating(body),
        genres: names(&body["genres"], 3),
        certificate: certificate(kind, body),
        runtime: runtime.filter(|minutes| *minutes > 0 && *minutes < 1000),
        status: body["status"].as_str().unwrap_or("").to_string(),
        // Dates compare as text: both are year-month-day.
        release: (date.len() == 10 && date > today).then(|| date.to_string()),
        people,
        seasons,
        waiting: media_info["requests"].as_array().into_iter().flatten().filter(|request| request["status"].as_u64() == Some(1)).filter_map(|request| request["id"].as_u64()).collect(),
        downloads: media_info["downloadStatus"].as_array().cloned().unwrap_or_default(),
        tvdb: body["externalIds"]["tvdbId"].as_u64().filter(|id| *id > 0),
        anime: kind == MediaType::Tv && body["keywords"].as_array().into_iter().flatten().any(|keyword| keyword["id"].as_u64() == Some(crate::watch::ANIME_KEYWORD)),
    })
}

/// One episode of a show, as TMDB has it.
#[derive(Clone, Debug, PartialEq)]
pub struct Episode {
    pub season: u64,
    pub number: u64,
    pub name: String,
    pub overview: String,
    /// Year-month-day it came out.
    pub aired: Option<String>,
    /// TMDB's path of its picture.
    pub still: Option<String>,
}

impl Episode {
    /// Out already (one with no date is not).
    pub fn out(&self, today: &str) -> bool {
        self.aired.as_deref().is_some_and(|aired| aired <= today)
    }
}

/// A season's episodes. Call it off the interface thread.
pub fn season(server: &Server, tmdb_id: u64, season: u64) -> Result<Vec<Episode>> {
    let body = call(server, "GET", &format!("/api/v1/tv/{tmdb_id}/season/{season}?language=en"), None)?;
    Ok(parse_season(&body))
}

pub fn parse_season(body: &Value) -> Vec<Episode> {
    let mut episodes: Vec<Episode> = body["episodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|episode| {
            Some(Episode {
                season: episode["seasonNumber"].as_u64()?,
                number: episode["episodeNumber"].as_u64()?,
                name: episode["name"].as_str().unwrap_or("").trim().to_string(),
                overview: episode["overview"].as_str().unwrap_or("").trim().to_string(),
                aired: episode["airDate"].as_str().filter(|date| date.len() == 10).map(str::to_string),
                still: still_path(&episode["stillPath"]),
            })
        })
        .collect();
    episodes.sort_by_key(|episode| episode.number);
    episodes
}

/// A picture's TMDB path from a still, which Jellyseerr gives as a whole
/// address (`https://image.tmdb.org/t/p/original//abc.jpg`).
fn still_path(value: &Value) -> Option<String> {
    let text = value.as_str()?;
    let path = match text.find("/t/p/") {
        Some(at) => {
            let rest = &text[at + 5..];
            &rest[rest.find('/')?..]
        }
        None => text,
    };
    let path = format!("/{}", path.trim_start_matches('/'));
    (path.len() > 1).then_some(path)
}

/// Today as year-month-day (UTC), for telling what is still to come out.
pub fn today() -> String {
    let days = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs() / 86_400) as i64;
    let (year, month, day) = civil(days);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Days since 1970 as a date (Howard Hinnant's civil_from_days).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// "18 December 2026" from "2026-12-18".
pub fn date_words(date: &str) -> String {
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let mut parts = date.splitn(3, '-').map(|part| part.parse::<usize>().ok());
    match (parts.next().flatten(), parts.next().flatten(), parts.next().flatten()) {
        (Some(year), Some(month @ 1..=12), Some(day @ 1..=31)) => format!("{day} {} {year}", MONTHS[month - 1]),
        _ => date.to_string(),
    }
}

/// "2 h 16 min", "48 min".
pub fn runtime_words(minutes: u64) -> String {
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

pub fn info(server: &Server, kind: MediaType, tmdb_id: u64) -> Result<Info> {
    let body = call(server, "GET", &format!("/api/v1/{}/{tmdb_id}?language=en", kind.path()), None)?;
    parse_info(kind, &body, &today()).ok_or_else(|| "The server sent something unexpected".into())
}

/// What Jellyseerr recommends beside a title; the title itself left out.
pub fn similar(server: &Server, kind: MediaType, tmdb_id: u64) -> Result<Vec<Found>> {
    let body = call(server, "GET", &format!("/api/v1/{}/{tmdb_id}/recommendations?language=en&page=1", kind.path()), None)?;
    Ok(parse_page(&body, Some(kind)).items.into_iter().filter(|found| found.tmdb_id != tmdb_id).collect())
}

/// The tag that marks a title to be streamed, not downloaded. Where Sonarr
/// or Radarr has a tag of this name, with a download client that carries it
/// (one that serves a release's files straight from Usenet, such as
/// infinidysk or AltMount), a request given the tag goes to that client: the
/// title is in Jellyfin about a minute later and takes no disk space.
pub const STREAM_TAG: &str = "stream";

/// The id of that tag in Radarr (movies) and in Sonarr (shows), where each
/// has one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StreamTags {
    pub movie: Option<u64>,
    pub tv: Option<u64>,
}

impl StreamTags {
    pub fn of(self, kind: MediaType) -> Option<u64> {
        match kind {
            MediaType::Movie => self.movie,
            MediaType::Tv => self.tv,
        }
    }
}

/// The server requests go to by default (not the 4K one), from
/// Jellyseerr's list of its Sonarrs or Radarrs.
pub fn default_service(list: &Value) -> Option<u64> {
    let servers: Vec<&Value> = list.as_array().into_iter().flatten().filter(|server| server["is4k"].as_bool() != Some(true)).collect();
    servers.iter().find(|server| server["isDefault"].as_bool() == Some(true)).or(servers.first())?["id"].as_u64()
}

/// The stream tag's id among a server's tags.
pub fn parse_stream_tag(service: &Value) -> Option<u64> {
    service["tags"].as_array().into_iter().flatten().find(|tag| tag["label"].as_str().is_some_and(|label| label.eq_ignore_ascii_case(STREAM_TAG)))?["id"].as_u64()
}

/// Asks Jellyseerr which of its servers can stream. Whatever cannot be
/// read counts as not being able to.
pub fn stream_tags(server: &Server) -> StreamTags {
    let tag = |service: &str| {
        let id = default_service(&call(server, "GET", &format!("/api/v1/service/{service}"), None).ok()?)?;
        parse_stream_tag(&call(server, "GET", &format!("/api/v1/service/{service}/{id}"), None).ok()?)
    };
    StreamTags { movie: tag("radarr"), tv: tag("sonarr") }
}

/// Asks Jellyseerr to look at what Jellyfin has added now, rather than at
/// its next five-minute scan: a streamed title is there within a minute or
/// so, and its page should say so.
pub fn look_again(server: &Server) -> Result<()> {
    call(server, "POST", "/api/v1/settings/jobs/jellyfin-recently-added-scan/run", Some(Value::Object(Default::default()))).map(|_| ())
}

/// Says yes or no to a request that is waiting.
pub fn decide(server: &Server, request: u64, approve: bool) -> Result<()> {
    call(server, "POST", &format!("/api/v1/request/{request}/{}", if approve { "approve" } else { "decline" }), Some(Value::Object(Default::default()))).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Value {
        let text = match name {
            "discover" => include_str!("fixtures/discover.json"),
            "tv" => include_str!("fixtures/tv_info.json"),
            "movie" => include_str!("fixtures/movie_info.json"),
            _ => unreachable!(),
        };
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn a_shelf_page_keeps_only_shows_and_movies_and_never_adult_ones() {
        let page = parse_page(&fixture("discover"), None);
        let titles: Vec<&str> = page.items.iter().map(|found| found.title.as_str()).collect();
        assert_eq!(titles, ["Harbor Lights", "Fog Over the Bay", "Salt Road", "Night Ferry"]);
        assert_eq!(page.pages, 3);
        assert_eq!((page.items[0].state, page.items[3].state), (State::Available, State::Processing));
        // A list that leaves the kind out takes its shelf's.
        let mut body = fixture("discover");
        for item in body["results"].as_array_mut().unwrap() {
            item.as_object_mut().unwrap().remove("mediaType");
        }
        body["totalPages"] = Value::from(900);
        let page = parse_page(&body, Some(MediaType::Tv));
        // The person has a name too, so it reads as a show here; the adult one is still gone.
        assert!(page.items.iter().all(|found| found.kind == MediaType::Tv && found.tmdb_id != 404));
        assert_eq!(page.pages, MAX_PAGES);
        // Without either, nothing can be told.
        assert!(parse_page(&body, None).items.is_empty());
        // Entries that are not objects are passed over: giving one a kind panicked.
        let count = page.items.len();
        body["results"].as_array_mut().unwrap().extend([Value::from(5), Value::from("x"), Value::Null, Value::from(true)]);
        assert_eq!(parse_page(&body, Some(MediaType::Tv)).items.len(), count);
    }

    #[test]
    fn every_filter_asks_for_a_list_and_none_is_an_adult_category() {
        for only in ONLY {
            for order in ORDER {
                let lists = lists(only, order, "2026-12-05");
                assert!(!lists.is_empty());
                for (path, kind) in &lists {
                    assert!(path.starts_with("/api/v1/discover/") && !path.contains("language="), "{path}");
                    assert!(!["adult", "xxx", "porn", "erotic"].iter().any(|bad| path.contains(bad)), "{path}");
                    assert!(kind.is_some() || path.contains("trending"), "{path} needs its kind");
                    if only == Only::Anime {
                        assert!(path.contains("genre=16&keywords=210024"), "{path}");
                    }
                }
            }
        }
        // Popular everything is the trending list; the rest take both kinds.
        assert_eq!(lists(Only::Everything, Order::Popular, "x"), [("/api/v1/discover/trending".to_string(), None)]);
        assert_eq!(lists(Only::Everything, Order::TopRated, "x").len(), 2);
        assert_eq!(lists(Only::Shows, Order::ComingSoon, "x"), [("/api/v1/discover/tv/upcoming".to_string(), Some(MediaType::Tv))]);
        assert_eq!(paged("/api/v1/discover/tv/upcoming", 2), "/api/v1/discover/tv/upcoming?page=2");
        assert_eq!(paged("/api/v1/discover/tv?genre=16", 3), "/api/v1/discover/tv?genre=16&page=3");
        assert!(lists(Only::Movies, Order::Newest, "2026-12-05")[0].0.ends_with("primaryReleaseDateLte=2026-12-05"));
        assert!(lists(Only::Anime, Order::ComingSoon, "2026-12-05")[0].0.contains("firstAirDateGte=2026-12-05"));
    }

    fn found(id: u64) -> Found {
        api::found(&serde_json::json!({ "id": id, "mediaType": if id.is_multiple_of(2) { "tv" } else { "movie" }, "title": format!("T{id}") })).unwrap()
    }

    #[test]
    fn two_lists_are_taken_in_turns() {
        let ids = |all: Vec<Found>| all.iter().map(|found| found.tmdb_id).collect::<Vec<_>>();
        assert_eq!(ids(in_turns(vec![vec![found(2), found(4), found(6)], vec![found(1)]])), [2, 1, 4, 6]);
        assert!(in_turns(Vec::new()).is_empty());
    }

    #[test]
    fn a_search_keeps_to_the_filters() {
        let body = serde_json::json!({ "totalPages": 40, "results": [
            { "id": 1, "mediaType": "tv", "name": "Frieren", "originalLanguage": "ja", "genreIds": [16, 10765], "firstAirDate": "2023-09-29", "voteAverage": 8.8, "voteCount": 600 },
            { "id": 2, "mediaType": "movie", "title": "Your Name.", "originalLanguage": "ja", "genreIds": [16], "releaseDate": "2016-08-26", "voteAverage": 8.5, "voteCount": 11000 },
            { "id": 3, "mediaType": "tv", "name": "Arcane", "originalLanguage": "en", "genreIds": [16], "firstAirDate": "2021-11-06", "voteAverage": 8.7, "voteCount": 5000 },
            { "id": 4, "mediaType": "movie", "title": "Next Year", "originalLanguage": "en", "genreIds": [18], "releaseDate": "2027-03-01" },
            { "id": 5, "mediaType": "person", "name": "Someone" },
        ]});
        let ids = |only, order| filter_search(&body, only, order, "2026-12-05").items.iter().map(|found| found.tmdb_id).collect::<Vec<_>>();
        assert_eq!(ids(Only::Everything, Order::Popular), [1, 2, 3, 4]);
        assert_eq!(ids(Only::Shows, Order::Popular), [1, 3]);
        assert_eq!(ids(Only::Movies, Order::Popular), [2, 4]);
        // Anime: animated and Japanese (not Arcane).
        assert_eq!(ids(Only::Anime, Order::Popular), [1, 2]);
        assert_eq!(ids(Only::Everything, Order::TopRated), [1, 3, 2, 4]);
        // Newest is of what is out: next year's title is Coming soon's.
        assert_eq!(ids(Only::Everything, Order::Newest), [1, 3, 2]);
        assert_eq!(ids(Only::Everything, Order::ComingSoon), [4]);
        assert_eq!(filter_search(&body, Only::Everything, Order::Popular, "x").pages, MAX_PAGES);
        for value in crate::fuzz::values(&body) {
            let _ = filter_search(&value, Only::Anime, Order::Newest, "2026-12-05");
        }
    }

    #[test]
    fn a_shows_page_knows_each_season() {
        let info = parse_info(MediaType::Tv, &fixture("tv"), "2026-12-04").unwrap();
        assert_eq!((info.details.title.as_str(), info.details.state), ("The Tide Keepers", State::Partial));
        assert_eq!(info.details.jellyfin_id.as_deref(), Some("dd44ee55ff66"));
        let seasons: Vec<(u64, u64, State)> = info.seasons.iter().map(|season| (season.number, season.episodes, season.state)).collect();
        // In the library; downloading; waiting for a yes; turned down before (open again). No specials.
        assert_eq!(seasons, [(1, 8, State::Available), (2, 8, State::Processing), (3, 10, State::Pending), (4, 8, State::Declined)]);
        assert_eq!(info.open_seasons(), [4]);
        assert!(info.requestable());
        assert_eq!(info.waiting, [12]);
        assert_eq!((info.certificate.as_deref(), info.runtime, info.year.as_deref()), (Some("TV-14"), Some(48), Some("2019")));
        assert_eq!(info.genres, ["Drama", "Sci-Fi & Fantasy"]);
        assert_eq!(info.people, ["Created by Ines Marlow", "With Tomas Reel, June Okafor and Per Lind"]);
        assert_eq!(info.downloads.len(), 1);
        assert_eq!(info.release, None);
        let brief = info.brief();
        assert_eq!((brief.key(), brief.poster.as_deref(), brief.backdrop.as_deref()), ((MediaType::Tv, 606), Some("/tide.jpg"), Some("/tide-wide.jpg")));
    }

    #[test]
    fn a_movies_page_knows_when_it_comes_out() {
        let info = parse_info(MediaType::Movie, &fixture("movie"), "2026-12-04").unwrap();
        assert_eq!(info.details.state, State::New);
        assert!(info.requestable() && info.seasons.is_empty() && info.waiting.is_empty());
        // The first US certificate that says something.
        assert_eq!(info.certificate.as_deref(), Some("PG-13"));
        assert_eq!(info.people, ["Directed by Ines Marlow", "With June Okafor and Tomas Reel"]);
        assert_eq!(info.release.as_deref(), Some("2026-12-18"));
        assert_eq!(info.rating, Some(7.75));
        // Out already: no date to wait for.
        assert_eq!(parse_info(MediaType::Movie, &fixture("movie"), "2027-01-01").unwrap().release, None);
        // Odd data: nothing to stand on is no page; the rest reads as empty.
        assert!(parse_info(MediaType::Movie, &Value::Null, "2026-12-04").is_none());
        let bare = parse_info(MediaType::Tv, &serde_json::json!({"id": 5, "seasons": "many", "credits": 7, "runtime": -3}), "x").unwrap();
        assert!(bare.seasons.is_empty() && bare.people.is_empty() && bare.runtime.is_none() && bare.certificate.is_none());
    }

    #[test]
    fn the_stream_tag_is_found_by_name_on_the_default_server() {
        let service: Value = serde_json::from_str(include_str!("fixtures/service.json")).unwrap();
        // Whatever its case; other tags are not it.
        assert_eq!(parse_stream_tag(&service), Some(7));
        assert_eq!(parse_stream_tag(&serde_json::json!({"tags": [{"label": "streaming", "id": 2}]})), None);
        assert_eq!(parse_stream_tag(&Value::Null), None);
        // The default server that is not the 4K one; without a default, the first.
        let list = serde_json::json!([{"id": 3, "is4k": true, "isDefault": true}, {"id": 1, "is4k": false, "isDefault": false}, {"id": 2, "is4k": false, "isDefault": true}]);
        assert_eq!(default_service(&list), Some(2));
        assert_eq!(default_service(&serde_json::json!([{"id": 5, "is4k": false}])), Some(5));
        assert_eq!(default_service(&serde_json::json!([{"id": 3, "is4k": true}])), None);
        let tags = StreamTags { movie: Some(7), tv: None };
        assert_eq!((tags.of(MediaType::Movie), tags.of(MediaType::Tv)), (Some(7), None));
    }

    #[test]
    fn words_for_dates_and_lengths() {
        assert_eq!(date_words("2026-12-18"), "18 December 2026");
        assert_eq!(date_words("soon"), "soon");
        assert_eq!(date_words("2026-13-40"), "2026-13-40");
        assert_eq!((runtime_words(136), runtime_words(48), runtime_words(120)), ("2 h 16 min".into(), "48 min".into(), "2 h".into()));
        assert_eq!(listed(&["A".into(), "B".into(), "C".into()]), "A, B and C");
        assert_eq!((civil(0), civil(20_791)), ((1970, 1, 1), (2026, 12, 4)));
        assert_eq!(today().len(), 10);
    }
}
