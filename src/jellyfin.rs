//! Jellyfin: sign in by Quick Connect code, read what to show on the home
//! screen, and play it in mpv while reporting progress back, so "continue
//! watching" stays the same on every device.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    process::Command,
    sync::{Mutex, OnceLock, mpsc},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const CLIENT: &str = "molcajete";
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The server, `http://localhost:8096` unless `MOLCAJETE_JELLYFIN` says otherwise.
pub fn server() -> String {
    std::env::var("MOLCAJETE_JELLYFIN").unwrap_or_else(|_| "http://localhost:8096".into())
}

fn host() -> String {
    std::fs::read_to_string("/etc/hostname").map(|name| name.trim().to_string()).unwrap_or_else(|_| "tv".into())
}

fn authorization(token: Option<&str>) -> String {
    let host = host();
    let mut value = format!(r#"MediaBrowser Client="{CLIENT}", Device="{host}", DeviceId="molcajete-{host}", Version="{VERSION}""#);
    if let Some(token) = token {
        value.push_str(&format!(r#", Token="{token}""#));
    }
    value
}

type Result<T> = std::result::Result<T, String>;

/// One connection pool for every request, so the server is not dialled
/// again for each list and picture. Every request gives up rather than
/// hang: a server that does not pick up within `CONNECT` is down, and no
/// answer may take longer than `ANSWER` (pictures get `PICTURE`, since
/// Jellyfin may resize a big one the first time it is asked for). Nothing
/// waits on these on the interface thread, so the limits are generous: a
/// server that has been swapped out can take over ten seconds to answer
/// its first request.
fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .timeout_connect(Some(CONNECT))
            .timeout_global(Some(ANSWER))
            // The details page and the picture fetchers ask several things at once.
            .max_idle_connections_per_host(8)
            .build()
            .into()
    })
}

const CONNECT: Duration = Duration::from_secs(2);
const ANSWER: Duration = Duration::from_secs(30);
const PICTURE: Duration = Duration::from_secs(30);
/// A whole library in one answer can be long.
const LIBRARY: Duration = Duration::from_secs(30);

fn get(path: &str, token: Option<&str>) -> Result<Value> {
    get_within(path, token, ANSWER)
}

fn get_within(path: &str, token: Option<&str>, limit: Duration) -> Result<Value> {
    let asked = Instant::now();
    let answer = agent()
        .get(format!("{}{path}", server()))
        .config()
        .timeout_global(Some(limit))
        .build()
        .header("Authorization", authorization(token))
        .call()
        .map_err(|error| error.to_string())
        .and_then(|mut response| response.body_mut().read_json().map_err(|error| error.to_string()));
    crate::timing::note(|| format!("GET {:.0} ms {}{path}", crate::timing::ms(asked), if answer.is_ok() { "" } else { "FAILED " }));
    answer
}

/// Starts `get` on its own thread, so several requests can be out at once.
/// The answer is read with `answer` when it is wanted, and is simply
/// dropped if it never is.
fn ask(path: String, token: &str) -> mpsc::Receiver<Result<Value>> {
    let (send, reply) = mpsc::channel();
    let token = token.to_string();
    std::thread::spawn(move || {
        let _ = send.send(get(&path, Some(&token)));
    });
    reply
}

fn answer(asked: mpsc::Receiver<Result<Value>>) -> Result<Value> {
    asked.recv().unwrap_or_else(|_| Err("the request was lost".into()))
}

fn post(path: &str, token: Option<&str>, body: Value) -> Result<Value> {
    post_within(path, token, body, Duration::from_secs(5))
}

fn post_within(path: &str, token: Option<&str>, body: Value, limit: Duration) -> Result<Value> {
    let mut response = agent()
        .post(format!("{}{path}", server()))
        .config()
        .timeout_global(Some(limit))
        .build()
        .header("Authorization", authorization(token))
        .send_json(body)
        .map_err(|error| error.to_string())?;
    // Reports answer with an empty body.
    Ok(response.body_mut().read_json().unwrap_or(Value::Null))
}

/// The address a phone should use for this server: the machine's Tailscale
/// name when it has one (works from anywhere on the tailnet), else the
/// configured address.
pub fn phone_address() -> String {
    let tailscale = Command::new("tailscale")
        .args(["status", "--json"])
        .output()
        .ok()
        .and_then(|output| serde_json::from_slice::<Value>(&output.stdout).ok())
        .and_then(|status| status["Self"]["DNSName"].as_str().map(|name| name.trim_end_matches('.').to_string()))
        .filter(|name| !name.is_empty());
    match tailscale {
        Some(name) => format!("http://{name}:8096"),
        None => server(),
    }
}

// ------------------------------------------------------------- signing in --

#[derive(Clone, Serialize, Deserialize)]
pub struct Session {
    pub token: String,
    pub user_id: String,
}

fn session_file() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state/molcajete/jellyfin.json"))
}

impl Session {
    pub fn load() -> Option<Session> {
        serde_json::from_str(&std::fs::read_to_string(session_file()?).ok()?).ok()
    }

    fn save(&self) -> Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let path = session_file().ok_or("no home folder")?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
        }
        // The token is a password: readable by this user only.
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
            .map_err(|error| error.to_string())?;
        file.write_all(serde_json::to_string(self).map_err(|error| error.to_string())?.as_bytes())
            .map_err(|error| error.to_string())
    }

    /// Whether the server still accepts this sign-in.
    pub fn valid(&self) -> bool {
        get(&format!("/Users/{}", self.user_id), Some(&self.token)).is_ok()
    }
}

/// Asks the server for a Quick Connect code. Returns the code to show and
/// the secret to wait on.
pub fn quick_connect_start() -> Result<(String, String)> {
    let reply = post("/QuickConnect/Initiate", None, Value::Null)?;
    let code = reply["Code"].as_str().ok_or("no code in reply")?.to_string();
    let secret = reply["Secret"].as_str().ok_or("no secret in reply")?.to_string();
    Ok((code, secret))
}

/// Waits up to five minutes for the code to be approved, then signs in.
pub fn quick_connect_finish(secret: &str) -> Result<Session> {
    let deadline = Instant::now() + Duration::from_secs(300);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_secs(2));
        let state = get(&format!("/QuickConnect/Connect?secret={secret}"), None)?;
        if state["Authenticated"].as_bool() == Some(true) {
            let reply = post("/Users/AuthenticateWithQuickConnect", None, json!({ "Secret": secret }))?;
            let session = Session {
                token: reply["AccessToken"].as_str().ok_or("no token in reply")?.to_string(),
                user_id: reply["User"]["Id"].as_str().ok_or("no user in reply")?.to_string(),
            };
            session.save()?;
            return Ok(session);
        }
    }
    Err("The code was not approved in time".into())
}

// ---------------------------------------------------------------- library --

/// Something to watch.
#[derive(Clone, Debug)]
pub struct Media {
    pub id: String,
    /// Jellyfin's item type: Movie, Episode, Series, Season...
    pub kind: String,
    /// For episodes and seasons, the show they belong to.
    pub series_id: Option<String>,
    pub season_id: Option<String>,
    pub title: String,
    pub line: String,
    pub tile: Option<PathBuf>,
    pub hero: Option<PathBuf>,
    /// The file on this machine, when Jellyfin knows it; played directly.
    pub path: Option<String>,
    pub resume_ticks: u64,
    /// How far through it is, 0 to 1, when it was stopped part way.
    pub progress: Option<f32>,
    /// Chapter starts in seconds, with their names.
    pub chapters: Vec<(f64, String)>,
    pub trickplay: Option<Trickplay>,
    /// Where the tile and background pictures come from, for items read
    /// without their pictures (see `fetch_tile` and `fetch_hero`).
    pub art: Art,
}

/// The item and image type of a picture on the server: `(owner id, kind)`.
#[derive(Clone, Debug, Default)]
pub struct Art {
    pub tile: Option<(String, &'static str)>,
    pub hero: Option<(String, &'static str)>,
}

/// Jellyfin's seek preview pictures: sheets of small frames, one every
/// `interval` seconds, `columns` by `rows` to a sheet.
#[derive(Clone, Debug)]
pub struct Trickplay {
    pub width: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    pub columns: u32,
    pub rows: u32,
    pub count: u32,
    pub interval: f64,
}

pub struct MediaShelf {
    pub name: String,
    pub items: Vec<Media>,
    /// The library it shows in full, for a search of that library alone.
    pub library: Option<String>,
}

/// Reads the home screen's media shelves. Downloads their pictures into
/// `~/.cache/molcajete/jellyfin` the first time.
pub fn shelves(session: &Session) -> Result<Vec<MediaShelf>> {
    let user = &session.user_id;
    let token = Some(session.token.as_str());
    let fields = "Fields=Path,ParentId,Chapters,Trickplay";
    // All three asked at once: each is a round trip, and a server woken from
    // swap can take seconds over the first.
    let resume = ask(format!("/UserItems/Resume?userId={user}&limit=12&mediaTypes=Video&{fields}"), &session.token);
    let next = ask(format!("/Shows/NextUp?userId={user}&limit=12&{fields}"), &session.token);
    let latest = ask(format!("/Items/Latest?userId={user}&limit=16&{fields}"), &session.token);
    let shelves = [
        ("Continue watching", list(&answer(resume)?["Items"])),
        ("Next up", list(&answer(next)?["Items"])),
        ("Recently added", list(&answer(latest)?)),
    ];

    Ok(shelves
        .into_iter()
        .filter(|(_, items)| !items.is_empty())
        .map(|(name, items)| MediaShelf { name: name.into(), items: read_all(&items, token), library: None })
        .filter(|shelf| !shelf.items.is_empty())
        .collect())
}

/// `media` for each item, downloading pictures not yet kept a few at a time
/// rather than one after another.
fn read_all(items: &[Value], token: Option<&str>) -> Vec<Media> {
    items
        .chunks(8)
        .flat_map(|chunk| {
            std::thread::scope(|scope| {
                let reads: Vec<_> = chunk.iter().map(|item| scope.spawn(move || media(item, token, true))).collect();
                reads.into_iter().filter_map(|read| read.join().ok().flatten()).collect::<Vec<_>>()
            })
        })
        .collect()
}

fn list(value: &Value) -> Vec<Value> {
    value.as_array().cloned().unwrap_or_default()
}

/// Reads one item. With `download` false, pictures not yet in the cache are
/// left out (and can be fetched later from `Media::art`), so long lists read
/// quickly.
pub fn media(item: &Value, token: Option<&str>, download: bool) -> Option<Media> {
    let id = item["Id"].as_str()?.to_string();
    let kind = item["Type"].as_str().unwrap_or("");
    let name = item["Name"].as_str().unwrap_or("").to_string();
    let (title, line) = match kind {
        // The show's name as the title; the line says which episode, in
        // the same S1:E7 form as the details page.
        "Episode" => (
            item["SeriesName"].as_str().unwrap_or(&name).to_string(),
            match (item["ParentIndexNumber"].as_u64(), item["IndexNumber"].as_u64()) {
                (Some(season), Some(number)) => format!("S{season}:E{number}  ·  {name}"),
                (None, Some(number)) => format!("E{number}  ·  {name}"),
                _ => name.clone(),
            },
        ),
        "Series" => (
            name.clone(),
            match item["ProductionYear"].as_u64() {
                Some(year) => format!("Series  ·  {year}"),
                None => "Series".to_string(),
            },
        ),
        _ => (name.clone(), item["ProductionYear"].as_u64().map(|year| year.to_string()).unwrap_or_default()),
    };
    let resume_ticks = item["UserData"]["PlaybackPositionTicks"].as_u64().unwrap_or(0);
    let runtime_ticks = item["RunTimeTicks"].as_u64().unwrap_or(0);
    // Only something stopped part way has progress. (A series' own
    // PlayedPercentage counts its watched episodes, which is not that.)
    let progress = (resume_ticks > 0)
        .then(|| {
            item["UserData"]["PlayedPercentage"]
                .as_f64()
                .map(|percent| percent as f32 / 100.)
                .or_else(|| (runtime_ticks > 0).then(|| resume_ticks as f32 / runtime_ticks as f32))
        })
        .flatten()
        .filter(|done| *done > 0. && *done < 1.);
    // "24m left", as on the details page; the position when the length is unknown.
    let line = match resume_ticks {
        0 => line,
        _ if runtime_ticks > resume_ticks => {
            let left = format!("{} left", duration((runtime_ticks - resume_ticks) / 10_000_000));
            if line.is_empty() { left } else { format!("{line}  ·  {left}") }
        }
        _ => format!("{line}  ·  resume at {}", clock(resume_ticks)),
    };

    // A wide picture for the tile, a big one behind the screen.
    let has = |key: &str| item["ImageTags"][key].is_string();
    let backdrop = if item["BackdropImageTags"].as_array().is_some_and(|tags| !tags.is_empty()) {
        Some((id.clone(), "Backdrop"))
    } else {
        item["ParentBackdropItemId"].as_str().map(|parent| (parent.to_string(), "Backdrop"))
    };
    let thumb = if has("Thumb") {
        Some((id.clone(), "Thumb"))
    } else {
        item["ParentThumbItemId"].as_str().map(|parent| (parent.to_string(), "Thumb"))
    };
    // Thumb is made for wide tiles; a backdrop is wide too; a primary
    // picture (a poster, for movies) is cut down to 16:9 as a last resort.
    let primary = has("Primary").then(|| (id.clone(), "Primary"));
    let art = Art { tile: thumb.or_else(|| backdrop.clone()).or(primary), hero: backdrop };
    let tile = art.tile.as_ref().and_then(|(owner, kind)| tile(owner, kind, token, download));
    let hero = art.hero.as_ref().and_then(|(owner, kind)| picture(owner, kind, 1920, token, download));

    let chapters = item["Chapters"]
        .as_array()
        .map(|chapters| {
            chapters
                .iter()
                .map(|chapter| {
                    let start = chapter["StartPositionTicks"].as_u64().unwrap_or(0) as f64 / 10_000_000.;
                    (start, chapter["Name"].as_str().unwrap_or("").to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    // The first media source's smallest preview size.
    let trickplay = item["Trickplay"].as_object().and_then(|sources| sources.values().next()).and_then(|sizes| {
        let (width, info) = sizes.as_object()?.iter().filter_map(|(w, info)| Some((w.parse::<u32>().ok()?, info))).min_by_key(|(w, _)| *w)?;
        Some(Trickplay {
            width,
            tile_width: info["Width"].as_u64()? as u32,
            tile_height: info["Height"].as_u64()? as u32,
            columns: info["TileWidth"].as_u64()? as u32,
            rows: info["TileHeight"].as_u64()? as u32,
            count: info["ThumbnailCount"].as_u64()? as u32,
            interval: info["Interval"].as_f64()? / 1000.,
        })
    });
    Some(Media {
        id,
        kind: kind.to_string(),
        series_id: item["SeriesId"].as_str().map(String::from),
        season_id: item["SeasonId"].as_str().map(String::from),
        title,
        line,
        tile,
        hero,
        path: item["Path"].as_str().map(String::from),
        resume_ticks,
        progress,
        chapters,
        trickplay,
        art,
    })
}

fn tile(owner: &str, kind: &str, token: Option<&str>, download: bool) -> Option<PathBuf> {
    crate::library::tile_picture(&picture(owner, kind, 720, token, download)?)
}

/// Downloads a tile picture left out when the item was read.
pub fn fetch_tile(session: &Session, media: &Media) -> Option<PathBuf> {
    let (owner, kind) = media.art.tile.as_ref()?;
    tile(owner, kind, Some(&session.token), true)
}

/// Downloads a background picture left out when the item was read.
pub fn fetch_hero(session: &Session, media: &Media) -> Option<PathBuf> {
    let (owner, kind) = media.art.hero.as_ref()?;
    picture(owner, kind, 1920, Some(&session.token), true)
}

/// What library and search listings ask for. Not chapters or preview
/// pictures: the server looks those up item by item, and nothing on these
/// lists is played straight from them. A tile opens its details page, whose
/// own reading of the item has both (see `Detail::up_next`).
const LISTED_FIELDS: &str = "fields=Path,ParentId";

/// Every series and movie in each of the user's libraries, sorted by name,
/// one shelf per library. Pictures already in the cache are filled in; the
/// rest are left for `fetch_tile`, so this returns in a moment even for a
/// large library.
pub fn library_shelves(session: &Session) -> Result<Vec<MediaShelf>> {
    let user = &session.user_id;
    let token = Some(session.token.as_str());
    let views = get(&format!("/UserViews?userId={user}"), token)?;
    let mut shelves = Vec::new();
    for view in list(&views["Items"]) {
        // Music, photos, playlists and the like have no series or movies.
        if !matches!(view["CollectionType"].as_str(), None | Some("tvshows" | "movies" | "mixed")) {
            continue;
        }
        let (Some(id), Some(name)) = (view["Id"].as_str(), view["Name"].as_str()) else { continue };
        let items = get_within(
            &format!(
                "/Items?userId={user}&parentId={id}&recursive=true&includeItemTypes=Series,Movie\
                 &collapseBoxSetItems=false&sortBy=SortName&sortOrder=Ascending&{LISTED_FIELDS}"
            ),
            token,
            LIBRARY,
        )?;
        let items: Vec<Media> = list(&items["Items"]).iter().filter_map(|item| media(item, token, false)).collect();
        if !items.is_empty() {
            shelves.push(MediaShelf { name: name.to_string(), items, library: Some(id.to_string()) });
        }
    }
    Ok(shelves)
}

/// Each library's name and the folders it reads from, for Settings >
/// Storage. Jellyfin only tells an administrator's sign-in; others get an
/// error. A stuck server gives up after a few seconds.
pub fn library_folders(session: &Session) -> Result<Vec<(String, Vec<PathBuf>)>> {
    let folders: Value = ureq::get(format!("{}/Library/VirtualFolders", server()))
        .config()
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
        .header("Authorization", authorization(Some(&session.token)))
        .call()
        .map_err(|error| error.to_string())?
        .body_mut()
        .read_json()
        .map_err(|error| error.to_string())?;
    Ok(list(&folders)
        .iter()
        .filter_map(|folder| {
            let name = folder["Name"].as_str()?.to_string();
            let places: Vec<PathBuf> = list(&folder["Locations"]).iter().filter_map(|place| place.as_str().map(PathBuf::from)).collect();
            (!places.is_empty()).then_some((name, places))
        })
        .collect())
}

/// Whether Jellyfin can be asked about `term`. It matches everything for
/// text with no letters or digits (punctuation alone), so that is not asked.
pub fn searchable(term: &str) -> bool {
    term.chars().any(char::is_alphanumeric)
}

/// Series, movies and episodes whose name matches `term`, in one library
/// (by its id) or in all of them. Series and movies come first, then
/// episodes, each with its own picture and its place in the show
/// ("S1:E3  ·  Name"). Pictures not in the cache are left for `fetch_tile`.
pub fn search(session: &Session, term: &str, library: Option<&str>) -> Result<Vec<Media>> {
    if !searchable(term) {
        return Ok(Vec::new());
    }
    let user = &session.user_id;
    let token = Some(session.token.as_str());
    let reply = get(
        &format!(
            "/Items?userId={user}&searchTerm={}{}&recursive=true&includeItemTypes=Series,Movie,Episode\
             &limit=40&{LISTED_FIELDS}",
            encode(term),
            library.map(|id| format!("&parentId={}", encode(id))).unwrap_or_default(),
        ),
        token,
    )?;
    let mut found: Vec<Media> = list(&reply["Items"])
        .iter()
        .filter_map(|item| {
            let mut found = media(item, token, false)?;
            if found.kind == "Episode" {
                // Its own still rather than the show's picture, so a page of
                // episodes is not one picture over and over.
                if item["ImageTags"]["Primary"].is_string() {
                    found.art.tile = Some((found.id.clone(), "Primary"));
                    found.tile = tile(&found.id, "Primary", token, false);
                }
                let code = match (item["ParentIndexNumber"].as_u64(), item["IndexNumber"].as_u64()) {
                    (Some(season), Some(number)) => format!("S{season}:E{number}  ·  "),
                    (None, Some(number)) => format!("E{number}  ·  "),
                    _ => String::new(),
                };
                found.line = format!("{code}{}", item["Name"].as_str().unwrap_or(""));
            }
            Some(found)
        })
        .collect();
    found.sort_by_key(|media| media.kind == "Episode");
    Ok(found)
}

/// Percent-encodes text for a URL query.
fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// Downloads a picture once and returns where it is kept. With `download`
/// false, only a picture already kept is returned.
fn picture(owner: &str, kind: &str, width: u32, token: Option<&str>, download: bool) -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("HOME")?).join(".cache/molcajete/jellyfin");
    let path = dir.join(format!("{owner}-{kind}-{width}.jpg"));
    if path.exists() {
        return Some(path);
    }
    if !download {
        return None;
    }
    std::fs::create_dir_all(&dir).ok()?;
    let asked = Instant::now();
    let bytes = agent()
        .get(format!("{}/Items/{owner}/Images/{kind}?maxWidth={width}&quality=88", server()))
        .config()
        .timeout_global(Some(PICTURE))
        .build()
        .header("Authorization", authorization(token))
        .call()
        .ok()?
        .body_mut()
        .with_config()
        .limit(20 * 1024 * 1024)
        .read_to_vec();
    crate::timing::note(|| format!("picture {:.0} ms {}{owner} {kind} {width}", crate::timing::ms(asked), if bytes.is_ok() { "" } else { "FAILED " }));
    let bytes = bytes.ok()?;
    crate::library::write_atomic(&path, |temp| std::fs::write(temp, &bytes)).ok()?;
    Some(path)
}

// ---------------------------------------------------------------- details --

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
}

#[derive(Clone, Debug)]
pub struct Season {
    pub id: String,
    pub name: String,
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

const DETAIL_FIELDS: &str = "Fields=Overview,Path,ParentId,Chapters,Trickplay,Genres";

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
    let show_asks = || (ask(format!("/Shows/{root}/Seasons?userId={user}"), token), ask_up_next(session, &root, opened));
    let mut show = matches!(opened.kind.as_str(), "Series" | "Season" | "Episode").then(show_asks);
    // A show's seasons and what Play starts usually come back before the
    // show itself (the slowest of the three when the server is waking up),
    // so they are read first and the season to show is passed on at once.
    let mut early = None;
    if let Some((seasons, up_next)) = show.take() {
        let up_next = first_episode(up_next, token);
        let seasons = read_seasons(seasons);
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
        early = Some((read_seasons(seasons), first_episode(up_next, token)));
    }

    let (seasons, up_next) = match early.filter(|_| series) {
        Some((seasons, up_next)) => (seasons?, up_next),
        None => (Vec::new(), episode(&item, Some(token))),
    };
    let mut details = describe(&item, opened, seasons, up_next);
    words(&details);

    // The logo and the backdrop download side by side.
    let has_logo = item["ImageTags"]["Logo"].is_string();
    let has_backdrop = item["BackdropImageTags"].as_array().is_some_and(|tags| !tags.is_empty());
    let (logo, backdrop) = std::thread::scope(|scope| {
        let logo = scope.spawn(|| {
            let path = has_logo.then(|| picture(&root, "Logo", 800, Some(token), true)).flatten()?;
            let (aspect, light) = logo_look(&path)?;
            // A dark logo all but disappears on the black page; the title
            // is written out instead.
            light.then_some((path, aspect))
        });
        let backdrop = has_backdrop.then(|| picture(&root, "Backdrop", 1920, Some(token), true)).flatten();
        (logo.join().ok().flatten(), backdrop)
    });
    details.logo = logo;
    details.backdrop = backdrop;
    remember_details(generation, session, opened, &details);
    Ok(details)
}

fn read_seasons(asked: mpsc::Receiver<Result<Value>>) -> Result<Vec<Season>> {
    Ok(list(&answer(asked)?["Items"])
        .iter()
        .filter_map(|season| Some(Season { id: season["Id"].as_str()?.to_string(), name: season["Name"].as_str().unwrap_or("Season").to_string() }))
        .collect())
}

/// The first of the asks from `ask_up_next`, best first, that found an
/// episode. A better one that comes back empty means waiting for the next;
/// once one is found the slower ones are not waited for.
fn first_episode(asks: Vec<(mpsc::Receiver<Result<Value>>, bool)>, token: &str) -> Option<Episode> {
    asks.into_iter().find_map(|(reply, listed)| {
        let reply = answer(reply).ok()?;
        let item = if listed { list(&reply["Items"]).into_iter().next()? } else { reply };
        episode(&item, Some(token))
    })
}

/// The season a show's page shows first: the one opened, else the one with
/// what Play starts, else the first.
fn season_to_show(opened: &Media, seasons: &[Season], up_next: Option<&Episode>) -> Option<String> {
    if opened.kind == "Season" {
        return Some(opened.id.clone());
    }
    up_next.and_then(|next| next.media.season_id.clone()).or_else(|| seasons.first().map(|season| season.id.clone()))
}

/// The requests for what Play starts on a show's page, best first, each
/// with whether its answer is a list (rather than the item itself). All are
/// sent at once; `details` uses the first that finds an episode.
fn ask_up_next(session: &Session, root: &str, opened: &Media) -> Vec<(mpsc::Receiver<Result<Value>>, bool)> {
    let (user, token) = (&session.user_id, session.token.as_str());
    if opened.kind == "Episode" {
        return vec![(ask(format!("/Items/{}?userId={user}", opened.id), token), false)];
    }
    // The episode in progress, else the next one, else the first.
    [
        format!("/UserItems/Resume?userId={user}&parentId={root}&limit=1&mediaTypes=Video&{DETAIL_FIELDS}"),
        format!("/Shows/NextUp?userId={user}&seriesId={root}&limit=1&{DETAIL_FIELDS}"),
        format!("/Shows/{root}/Episodes?userId={user}&limit=1&{DETAIL_FIELDS}"),
    ]
    .into_iter()
    .map(|path| (ask(path, token), true))
    .collect()
}

/// The words of the details page for `item` (the show or the movie), with
/// its seasons and what Play starts. The pictures are left for `details`.
fn describe(item: &Value, opened: &Media, seasons: Vec<Season>, up_next: Option<Episode>) -> Details {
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
        let count = seasons.iter().filter(|season| season.name != "Specials").count().max(1);
        facts.push(if count == 1 { "1 season".into() } else { format!("{count} seasons") });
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
    }
}

/// A cache of the last `limit` things read, by user and id. Pages are read
/// ahead as focus rests on tiles, so without a limit an evening of browsing
/// would keep every show's page.
///
/// `clear` starts a new generation: a read that started before it (and so
/// may have the old watched marks) is not kept when it finishes after.
struct Kept<V> {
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
const PAGES_KEPT: usize = 64;
const SEASONS_KEPT: usize = 64;

type DetailsCache = Kept<Details>;

/// The details last read for each tile opened, by user and tile, so a page
/// opened again shows at once while it is read again behind it.
fn details_cache() -> std::sync::MutexGuard<'static, DetailsCache> {
    static CACHE: Mutex<DetailsCache> = Mutex::new(Kept::new(PAGES_KEPT));
    CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn remember_details(generation: u64, session: &Session, opened: &Media, details: &Details) {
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

type EpisodesCache = Kept<Vec<Episode>>;

/// The episodes last read for each season, by user and season, like the
/// details: a page opened again, or a season gone back to, shows at once.
fn episodes_cache() -> std::sync::MutexGuard<'static, EpisodesCache> {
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
        episode.still = kept_still(&episode.media.id);
    }
    Some(episodes)
}

/// A logo's width over its height, and whether it is light enough to read
/// on black: the mean luminance of its pixels, weighted by how opaque each
/// is, must be over `LIGHT_LOGO`. Worked out once per picture and kept.
fn logo_look(path: &std::path::Path) -> Option<(f32, bool)> {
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
const LIGHT_LOGO: f64 = 0.08;

/// The episodes of one season, with the pictures already downloaded (the
/// rest come from `still`). Kept for `cached_episodes`.
pub fn episodes(session: &Session, series_id: &str, season_id: &str) -> Result<Vec<Episode>> {
    let generation = episodes_cache().generation;
    let user = &session.user_id;
    let token = Some(session.token.as_str());
    let reply = get(&format!("/Shows/{series_id}/Episodes?userId={user}&seasonId={season_id}&{DETAIL_FIELDS}"), token)?;
    let mut episodes: Vec<Episode> = list(&reply["Items"]).iter().filter_map(|item| episode(item, token)).collect();
    for episode in &mut episodes {
        episode.still = kept_still(&episode.media.id);
    }
    episodes_cache().insert(generation, (user.clone(), season_id.to_string()), episodes.clone());
    Ok(episodes)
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
    let reply = get(&format!("/Shows/{series}/Episodes?userId={user}&startItemId={}&limit=3&{DETAIL_FIELDS}", current.id), token).ok()?;
    let items = list(&reply["Items"]);
    let after = items.iter().position(|item| item["Id"].as_str() == Some(current.id.as_str())).map_or(0, |at| at + 1);
    let mut next = episode(items.get(after)?, token)?;
    next.still = still(session, &next.media.id).or_else(|| fetch_tile(session, &next.media));
    Some(next)
}

/// An episode's own picture, cut to 16:9 and kept like the other pictures.
pub fn still(session: &Session, episode_id: &str) -> Option<PathBuf> {
    picture(episode_id, "Primary", 480, Some(&session.token), true).and_then(|path| crate::library::tile_picture(&path))
}

/// `still`, only if it has been downloaded before.
fn kept_still(episode_id: &str) -> Option<PathBuf> {
    picture(episode_id, "Primary", 480, None, false).and_then(|path| crate::library::tile_picture(&path))
}

fn episode(item: &Value, token: Option<&str>) -> Option<Episode> {
    let media = media(item, token, false)?;
    let episode = media.kind == "Episode";
    Some(Episode {
        season_number: if episode { item["ParentIndexNumber"].as_u64() } else { None },
        number: if episode { item["IndexNumber"].as_u64() } else { None },
        name: item["Name"].as_str().unwrap_or("").to_string(),
        overview: plain(item["Overview"].as_str().unwrap_or("")),
        runtime_ticks: item["RunTimeTicks"].as_u64().unwrap_or(0),
        played: item["UserData"]["Played"].as_bool().unwrap_or(false),
        still: None,
        media,
    })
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
fn plain(text: &str) -> String {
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

fn clock(ticks: u64) -> String {
    let seconds = ticks / 10_000_000;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

// --------------------------------------------------------------- playback --

/// The mpv window's app id, so the home screen can tell when it is in front.
pub const PLAYER_APP_ID: &str = "mpv";

/// The playback that owns the player (a number from `NEXT_PLAYBACK`) and its
/// mpv once there is one, so there is only ever one: a new video is loaded
/// into the mpv already open (or the old player is closed first, if it is
/// going), and stopping works even if its socket is gone.
static CURRENT_PLAYER: std::sync::Mutex<Option<(u64, Option<std::sync::Arc<Mpv>>)>> = std::sync::Mutex::new(None);
static NEXT_PLAYBACK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The player slot: busy from the moment an mpv is about to be spawned until
/// it has been reaped, with its process once there is one. A new player waits
/// for it to be free, so two mpv processes never overlap (they would fight
/// over the screen and the sound). Reaping does not wait on Jellyfin.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Slot {
    busy: bool,
    pid: Option<u32>,
}

static PLAYER_BUSY: (std::sync::Mutex<Slot>, std::sync::Condvar) =
    (std::sync::Mutex::new(Slot { busy: false, pid: None }), std::sync::Condvar::new());

/// How long an old player gets to quit when asked before it is killed.
const QUIT_GRACE: Duration = Duration::from_millis(500);
/// How often a player being ended is looked for in `/proc`.
const EXIT_POLL: Duration = Duration::from_millis(50);
/// How long a new video waits for the old player to be gone. It is killed
/// after `QUIT_GRACE` and reaped at once, so this is only reached when it is
/// stuck (in the kernel, under heavy disk load): it is killed once more and
/// given `SLOT_LAST_WAIT`, then the new video gives up rather than wait for
/// ever with nothing on screen.
const SLOT_WAIT: Duration = Duration::from_secs(3);
const SLOT_LAST_WAIT: Duration = Duration::from_secs(1);
/// How long a new mpv gets to open its control socket. Under heavy disk load
/// it can take several seconds. The video is loaded through the socket, so
/// an mpv that never opens one is given up on.
const SOCKET_WAIT: Duration = Duration::from_secs(15);
/// How long a command to mpv may take to write before mpv is taken for stuck.
const WRITE_WAIT: Duration = Duration::from_millis(500);
/// How long an mpv waits with nothing to play (the end of a file, with no
/// next episode sent) before it closes by itself. The home screen normally
/// closes it at once; this is only for when nobody does.
const IDLE_QUIT: Duration = Duration::from_secs(5);

/// Jellyfin reports go out in playback order: one playback's reports wait
/// until the previous playback's final report is done, so an old stop can
/// never land after a newer playback's position. (last registered, last done)
static REPORT_ORDER: (std::sync::Mutex<(u64, u64)>, std::sync::Condvar) =
    (std::sync::Mutex::new((0, 0)), std::sync::Condvar::new());

/// Starts the reporting thread for `playback`: it sends each report it is
/// given, in order, after the previous playback's reports, then `Stopped`.
fn reporter(
    playback: u64,
    item: String,
    session: Session,
    on_event: std::sync::Arc<dyn Fn(u64, PlayerEvent) + Send + Sync>,
) -> std::sync::mpsc::Sender<Report> {
    let (send, reports) = std::sync::mpsc::channel::<Report>();
    let previous = {
        let mut state = REPORT_ORDER.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::replace(&mut state.0, playback)
    };
    std::thread::spawn(move || {
        let (order, changed) = &REPORT_ORDER;
        {
            let mut state = order.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            while state.1 != previous {
                state = changed.wait(state).unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        }
        let mut waiting: Vec<Report> = Vec::new();
        loop {
            if waiting.is_empty() {
                match reports.recv() {
                    Ok(report) => waiting.push(report),
                    Err(_) => break,
                }
            }
            // Whatever piled up while the last one was out (a slow server):
            // only what is still news goes, looked at again before each.
            waiting.extend(reports.try_iter());
            waiting = still_news(waiting);
            let (path, position, paused) = waiting.remove(0);
            let ticks = (position * 10_000_000.) as u64;
            let body = json!({ "ItemId": item, "PositionTicks": ticks, "IsPaused": paused, "CanSeek": true, "PlayMethod": "DirectPlay" });
            send_report(path, &session.token, body);
        }
        order.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).1 = playback;
        changed.notify_all();
        on_event(playback, PlayerEvent::Stopped);
    });
    send
}

/// A report to Jellyfin: the endpoint, the position in seconds and whether
/// it is paused.
type Report = (&'static str, f64, bool);

const PLAYING: &str = "/Sessions/Playing";
const PROGRESS: &str = "/Sessions/Playing/Progress";
const STOPPED: &str = "/Sessions/Playing/Stopped";

/// How long a report may take. Jellyfin paged out to swap can take 10 s or
/// more to answer the first request, and a report cut off is lost.
const REPORT_WAIT: Duration = Duration::from_secs(30);
/// Pauses between tries of a report that must arrive: the start, and above
/// all the stop with the final position, which "Continue watching" and
/// "Next up" are made from.
const REPORT_RETRIES: [Duration; 3] = [Duration::from_secs(2), Duration::from_secs(5), Duration::from_secs(15)];

/// Of the reports waiting to go, those still worth sending, in order: a
/// progress report is stale once any later report is waiting (the stop
/// carries the final position anyway).
fn still_news(waiting: Vec<Report>) -> Vec<Report> {
    let last = waiting.len().saturating_sub(1);
    waiting.into_iter().enumerate().filter(|(at, (path, _, _))| *path != PROGRESS || *at == last).map(|(_, report)| report).collect()
}

/// Sends one report. A progress report is tried once, since another comes
/// soon; the start and the stop are tried again after `REPORT_RETRIES`.
fn send_report(path: &'static str, token: &str, body: Value) {
    let retries: &[Duration] = if path == PROGRESS { &[] } else { &REPORT_RETRIES };
    let mut pauses = retries.iter();
    loop {
        match post_within(path, Some(token), body.clone(), REPORT_WAIT) {
            Ok(_) => return,
            Err(error) => match pauses.next() {
                Some(pause) => {
                    eprintln!("molcajete: could not report playback ({path}), trying again: {error}");
                    std::thread::sleep(*pause);
                }
                None => return eprintln!("molcajete: could not report playback ({path}): {error}"),
            },
        }
    }
}

/// Waits for the player slot and takes it. False when it stayed busy (the old
/// player would not die), or the video stopped being `wanted` meanwhile: the
/// caller must not start mpv then.
fn take_player_slot(wanted: impl Fn() -> bool) -> bool {
    take_slot_within(SLOT_WAIT, SLOT_LAST_WAIT, wanted)
}

fn take_slot_within(first: Duration, last: Duration, wanted: impl Fn() -> bool) -> bool {
    let (slot, changed) = &PLAYER_BUSY;
    let wait = |slot: std::sync::MutexGuard<'static, Slot>, length: Duration| {
        let (slot, _) = changed
            .wait_timeout_while(slot, length, |slot| slot.busy)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        slot
    };
    let mut held = wait(slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()), first);
    if held.busy {
        // What holds it may be a newer video's player: only a video still
        // wanted kills a stuck one.
        if !wanted() {
            return false;
        }
        if let Some(pid) = held.pid {
            kill_mpv(pid);
        }
        held = wait(held, last);
    }
    if held.busy {
        return false;
    }
    *held = Slot { busy: true, pid: None };
    true
}

/// Notes the mpv now holding the slot, so a stuck one can be found.
fn slot_holder(pid: u32) {
    PLAYER_BUSY.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).pid = Some(pid);
}

fn free_player_slot() {
    let (slot, changed) = &PLAYER_BUSY;
    *slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Slot::default();
    changed.notify_all();
}

/// mpv's exit code when it quits because it was asked to, so a stopped
/// player can be told apart from one that reached the end of its file (0).
const QUIT_ASKED: i32 = 4;

/// Whether process `pid` has gone (been reaped) within `limit`, looking every
/// `EXIT_POLL`. Returns as soon as it has, so a player that quits at once is
/// not waited on.
fn gone_within(pid: u32, limit: Duration) -> bool {
    let proc = PathBuf::from(format!("/proc/{pid}"));
    let start = Instant::now();
    loop {
        if !proc.exists() {
            return true;
        }
        if start.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(EXIT_POLL.min(limit.saturating_sub(start.elapsed())));
    }
}

/// Kills `pid` if it is still an mpv: by the time this runs it may have been
/// reaped and its number given to something else. A zombie ignores it.
fn kill_mpv(pid: u32) {
    let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
    if name.trim() == "mpv" {
        // SAFETY: kill only sends a signal.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
    }
}

/// Asks a player to quit over its socket and kills it if it has not gone
/// after `QUIT_GRACE`. Its own thread reaps it.
fn end_player(mpv: &Mpv) {
    if !mpv.send(&json!(["quit", QUIT_ASKED])) || !gone_within(mpv.pid, QUIT_GRACE) {
        kill_mpv(mpv.pid);
    }
}

/// Ends the player this app started, if any. A playback still starting
/// sees it has been given up and does not start mpv.
pub fn stop_player() {
    let Some((_, mpv)) = CURRENT_PLAYER.lock().ok().and_then(|mut current| current.take()) else { return };
    if let Some(mpv) = mpv {
        std::thread::spawn(move || end_player(&mpv));
    }
}

/// Whether a video is starting or playing: true from the press that starts
/// one until its mpv has exited (or it was stopped before mpv started).
pub fn player_wanted() -> bool {
    CURRENT_PLAYER.lock().is_ok_and(|current| current.is_some())
}

/// Whether an mpv is open that a new video would be loaded into.
pub fn player_open() -> bool {
    CURRENT_PLAYER.lock().is_ok_and(|current| current.as_ref().is_some_and(|(_, mpv)| mpv.is_some()))
}

/// Whether `playback` still owns the player.
fn owns(playback: u64) -> bool {
    CURRENT_PLAYER.lock().is_ok_and(|current| current.as_ref().is_some_and(|(owner, _)| *owner == playback))
}

/// Each mpv gets its own control socket, named after the playback that
/// started it, so a command can only ever reach the player it was meant for.
fn player_socket(playback: u64) -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    dir.join(format!("molcajete-mpv-{playback}.sock"))
}

/// One mpv process. It stays open from one episode to the next: the next one
/// is loaded into it, so its full-screen window is never closed and opened
/// again (which showed the home screen in between), and Jellyfin hears the
/// first episode stop and the next one start, in that order.
pub struct Mpv {
    pid: u32,
    /// The playback of the last video loaded into it.
    last_load: std::sync::atomic::AtomicU64,
    /// Commands go over this connection; the reader hears mpv's replies.
    writer: Mutex<Option<UnixStream>>,
    queue: Mutex<Queue>,
}

#[derive(Default)]
struct Queue {
    /// mpv has exited, or is being closed: nothing more can be loaded into it.
    gone: bool,
    /// Videos sent to mpv, each taking over at its next `start-file`.
    waiting: std::collections::VecDeque<Video>,
    /// How many have been sent, so an idle mpv knows if one came since.
    loads: u64,
}

/// A video sent to mpv: its playback, and where its reports and events go.
struct Video {
    playback: u64,
    /// mpv's playlist entry for it, from its answer to the load.
    entry: Option<i64>,
    start: f64,
    choice: Option<crate::choices::Choice>,
    reports: std::sync::mpsc::Sender<Report>,
    on_event: std::sync::Arc<dyn Fn(u64, PlayerEvent) + Send + Sync>,
}

impl Video {
    /// It never started (given up on before mpv opened it, or mpv went):
    /// its controls can go, and there is nothing to tell Jellyfin.
    fn give_up(self) {
        (self.on_event)(self.playback, PlayerEvent::Exited { finished: false });
    }
}

/// What came of asking mpv to play a video.
enum Load {
    Sent,
    /// mpv has gone, is closing, or does not answer.
    Gone(Video),
    /// The player is no longer this video's: stopped, or another chosen.
    Superseded(Video),
}

impl Mpv {
    fn send(&self, command: &Value) -> bool {
        self.write(&json!({ "command": command }))
    }

    fn write(&self, message: &Value) -> bool {
        let mut writer = self.writer.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        writer.as_mut().is_some_and(|out| out.write_all(format!("{message}\n").as_bytes()).is_ok())
    }

    /// Has mpv open `source` for `video`, replacing what it plays, if the
    /// player is still that video's. The check and the load are one step
    /// under the queue lock, so an older video's load can never land after
    /// a newer one's. The answer (its playlist entry, or an error) comes to
    /// the reader, tagged with the playback's number.
    fn load(self: &std::sync::Arc<Self>, video: Video, source: &str, options: &str) -> Load {
        let mut queue = self.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if queue.gone {
            return Load::Gone(video);
        }
        let ours = CURRENT_PLAYER.lock().is_ok_and(|mut current| match current.as_mut() {
            Some((owner, slot)) if *owner == video.playback && slot.as_ref().is_none_or(|open| std::sync::Arc::ptr_eq(open, self)) => {
                *slot = Some(self.clone());
                true
            }
            _ => false,
        });
        if !ours {
            return Load::Superseded(video);
        }
        let load = json!({ "command": ["loadfile", source, "replace", -1, options], "request_id": video.playback });
        if !self.write(&load) {
            // Not answering: it is closed, and nothing else may be loaded
            // into it meanwhile.
            queue.gone = true;
            return Load::Gone(video);
        }
        self.last_load.store(video.playback, std::sync::atomic::Ordering::Relaxed);
        queue.waiting.push_back(video);
        queue.loads += 1;
        Load::Sent
    }

    /// Whether the player has this mpv: its video, or one being handed it.
    fn kept(self: &std::sync::Arc<Self>) -> bool {
        CURRENT_PLAYER.lock().is_ok_and(|current| {
            current.as_ref().is_some_and(|(_, open)| open.as_ref().is_some_and(|open| std::sync::Arc::ptr_eq(open, self)))
        })
    }

    /// The player's playback number, while it has this mpv.
    fn owner(self: &std::sync::Arc<Self>) -> Option<u64> {
        CURRENT_PLAYER.lock().ok().and_then(|current| match current.as_ref() {
            Some((owner, Some(open))) if std::sync::Arc::ptr_eq(open, self) => Some(*owner),
            _ => None,
        })
    }

    /// Closes mpv unless the player has it (a newer video was handed it).
    /// Deciding and marking it gone are one step under the queue lock, so no
    /// load can slip in between. True when it was kept.
    fn close_unless_kept(self: &std::sync::Arc<Self>) -> bool {
        let kept = {
            let mut queue = self.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let kept = self.kept();
            queue.gone |= !kept;
            kept
        };
        if !kept {
            end_player(self);
        }
        kept
    }

    /// Closes mpv after `IDLE_QUIT` unless something is loaded into it, or a
    /// newer video is handed it, meanwhile; once it decides, nothing more can
    /// be loaded (see `Queue::gone`). Called with the queue locked.
    fn close_when_idle(self: &std::sync::Arc<Self>, queue: &Queue) {
        let (loads, owner, mpv) = (queue.loads, self.owner(), self.clone());
        std::thread::spawn(move || {
            std::thread::sleep(IDLE_QUIT);
            let idle = {
                let mut queue = mpv.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                // A newer video handed it but not yet loaded is on its way.
                let now = mpv.owner();
                let handing_over = now.is_some_and(|owner| owner > mpv.last_load.load(std::sync::atomic::Ordering::Relaxed));
                let idle = !queue.gone && queue.loads == loads && queue.waiting.is_empty() && now == owner && !handing_over;
                queue.gone |= idle;
                idle
            };
            if idle {
                end_player(&mpv);
            }
        });
    }
}

/// mpv's options for one file, quoted as `%length%value` so commas and
/// brackets in a title cannot break them up: where to start, the title, and
/// the tracks picked for the show (choices.rs). They apply to that file only.
fn file_options(start: u64, title: &str, picks: &[(&str, String)]) -> String {
    let quote = |value: &str| format!("%{}%{value}", value.len());
    let mut options = vec![format!("start={}", quote(&start.to_string())), format!("force-media-title={}", quote(title))];
    options.extend(picks.iter().map(|(option, value)| format!("{option}={}", quote(value))));
    options.join(",")
}

/// What the player overlay needs to know, sent as it changes.
#[derive(Clone, Debug)]
pub enum PlayerEvent {
    /// Where the video is. The first one comes once mpv is really playing
    /// (it has a position), so it also says the video has started.
    Position { position: f64, duration: f64, paused: bool },
    /// The audio and subtitle tracks, sent when mpv has read them and again
    /// whenever the chosen one changes.
    Tracks(Vec<Track>),
    /// This video is over (it ended, was stopped or replaced, failed, or mpv
    /// exited): its controls can go. `finished` is true when it played to the
    /// end of the file. mpv itself may stay open for the next video.
    Exited { finished: bool },
    /// The final position has been reported (or the report gave up): watch
    /// data can be reloaded.
    Stopped,
    /// mpv could not be started.
    Failed(String),
}

/// The preview frame for a moment in a video, cut from Jellyfin's preview
/// sheets and kept in `~/.cache/molcajete/trickplay`. Downloads the sheet the
/// first time; call it off the interface thread.
pub fn preview(session: &Session, id: &str, trickplay: &Trickplay, at: f64) -> Option<PathBuf> {
    let index = ((at / trickplay.interval) as u32).min(trickplay.count.saturating_sub(1));
    // Jellyfin's numbers, so never divide by a zero from it.
    let per_sheet = trickplay.columns.checked_mul(trickplay.rows).filter(|count| *count > 0)?;
    let sheet = index / per_sheet;
    let dir = PathBuf::from(std::env::var_os("HOME")?).join(format!(".cache/molcajete/trickplay/{id}-{}", trickplay.width));
    let frame = dir.join(format!("{index}.jpg"));
    if frame.exists() {
        return Some(frame);
    }
    std::fs::create_dir_all(&dir).ok()?;
    let bytes = agent()
        .get(format!("{}/Videos/{id}/Trickplay/{}/{sheet}.jpg", server(), trickplay.width))
        .config()
        .timeout_global(Some(PICTURE))
        .build()
        .header("Authorization", authorization(Some(&session.token)))
        .call()
        .ok()?
        .body_mut()
        .with_config()
        .limit(20 * 1024 * 1024)
        .read_to_vec()
        .ok()?;
    let picture = image::load_from_memory(&bytes).ok()?;
    // Cut the whole sheet into frames at once; the next ones will be wanted soon.
    for slot in 0..per_sheet {
        let (x, y) = ((slot % trickplay.columns) * trickplay.tile_width, (slot / trickplay.columns) * trickplay.tile_height);
        if x + trickplay.tile_width > picture.width() || y + trickplay.tile_height > picture.height() {
            continue;
        }
        let tile = picture.crop_imm(x, y, trickplay.tile_width, trickplay.tile_height).to_rgb8();
        let _ = crate::library::save_jpeg(&tile, &dir.join(format!("{}.jpg", sheet * per_sheet + slot)));
    }
    frame.exists().then_some(frame)
}

/// Plays something in mpv, full screen, from where it was left, and reports
/// the position to Jellyfin until it ends. `on_event` hears the position
/// a few times a second, then `Exited` and `Stopped` (or `Failed`), each with
/// this playback's number, which is also returned; events from any other
/// playback should be ignored. An mpv already open plays it in the same
/// window.
pub fn play(session: Session, media: Media, on_event: impl Fn(u64, PlayerEvent) + Send + Sync + 'static) -> u64 {
    if crate::dry_launch() {
        eprintln!("molcajete: would play: {} ({})", media.title, media.id);
        let playback = NEXT_PLAYBACK.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        on_event(playback, PlayerEvent::Failed("Test copy: playback not started".into()));
        return playback;
    }
    let on_event: std::sync::Arc<dyn Fn(u64, PlayerEvent) + Send + Sync> = std::sync::Arc::new(on_event);
    // One player at a time: claim the player now, so a second press cannot
    // start another.
    let playback = NEXT_PLAYBACK.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    // An open mpv stays with the player while it is handed over, so nothing
    // closes it under the new video before that one is loaded.
    let previous = CURRENT_PLAYER.lock().ok().and_then(|mut current| {
        let open = current.as_ref().and_then(|(_, mpv)| mpv.clone());
        current.replace((playback, open))
    });
    // This playback's place in the report order is taken here, in the order
    // videos are chosen: its reports wait for the previous one's stop.
    let reports = reporter(playback, media.id.clone(), session.clone(), on_event.clone());
    std::thread::spawn(move || {
        // Off the interface thread: the file is looked for on disk, and
        // the saved tracks read the first time.
        let source = media
            .path
            .clone()
            .filter(|path| std::path::Path::new(path).exists())
            .unwrap_or_else(|| format!("{}/Videos/{}/stream?static=true&api_key={}", server(), media.id, session.token));
        let start = media.resume_ticks / 10_000_000;
        // The tracks last picked for this show, if any (choices.rs).
        let choice = media.series_id.as_deref().filter(|_| media.kind == "Episode").and_then(crate::choices::for_series);
        let picks = choice.as_ref().map(crate::choices::options).unwrap_or_default();
        let options = file_options(start, &media.title, &picks);
        let video = Video { playback, entry: None, start: start as f64, choice, reports, on_event: on_event.clone() };
        let video = match previous {
            // The mpv already open plays this one next, in the same window.
            Some((_, Some(mpv))) => match mpv.load(video, &source, &options) {
                Load::Sent => return,
                // Stopped, or another video chosen, meanwhile: that found
                // only this playback, without the mpv, which has to go now.
                Load::Superseded(video) => {
                    mpv.close_unless_kept();
                    return video.give_up();
                }
                // It is going (or not answering): start a new one.
                Load::Gone(video) => {
                    if let Ok(mut current) = CURRENT_PLAYER.lock()
                        && current.as_ref().is_some_and(|(owner, _)| *owner == playback)
                    {
                        *current = Some((playback, None));
                    }
                    std::thread::spawn(move || end_player(&mpv));
                    video
                }
            },
            _ => video,
        };
        start_mpv(playback, video, source, options, on_event);
    });
    playback
}

/// Starts a new mpv for `video`, once no other exists: it opens idle, and
/// the video is loaded through its socket, like every one after it.
fn start_mpv(
    playback: u64,
    video: Video,
    source: String,
    options: String,
    on_event: std::sync::Arc<dyn Fn(u64, PlayerEvent) + Send + Sync>,
) {
    // Wait until no mpv exists (the old one reaped; a stuck one is killed,
    // and given up on), then check this playback is still wanted.
    if !take_player_slot(|| owns(playback)) {
        if !owns(playback) {
            return video.give_up();
        }
        if let Ok(mut current) = CURRENT_PLAYER.lock()
            && current.as_ref().is_some_and(|(owner, _)| *owner == playback)
        {
            *current = None;
        }
        return on_event(playback, PlayerEvent::Failed("The last video would not close".into()));
    }
    if !owns(playback) {
        free_player_slot();
        // Stopped, or another video chosen, before this one started.
        return video.give_up();
    }
    let socket = player_socket(playback);
    let _ = std::fs::remove_file(&socket);
    let child = Command::new("mpv")
        .args([
            // Open before the first file and after the last, so the next
            // episode can be loaded into the same window.
            "--idle=yes",
            // Each video starts playing, with its own tracks (or the ones
            // picked for its show), as in a fresh mpv.
            "--reset-on-next-file=pause,aid,sid",
            "--fs",
            "--force-window=immediate",
            "--profile=high-quality",
            "--hwdec=auto-safe",
            // molcajete draws its own controls over the picture.
            "--osd-level=0",
            "--osd-on-seek=no",
            &format!("--input-ipc-server={}", socket.display()),
        ])
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) => {
            free_player_slot();
            if let Ok(mut current) = CURRENT_PLAYER.lock()
                && current.as_ref().is_some_and(|(owner, _)| *owner == playback)
            {
                *current = None;
            }
            return on_event(playback, PlayerEvent::Failed(format!("Could not start mpv: {error}")));
        }
    };
    let pid = child.id();
    slot_holder(pid);
    let mpv = std::sync::Arc::new(Mpv {
        pid,
        last_load: std::sync::atomic::AtomicU64::new(0),
        writer: Mutex::new(None),
        queue: Mutex::new(Queue::default()),
    });
    let still_ours = CURRENT_PLAYER.lock().is_ok_and(|mut current| match current.as_mut() {
        Some((owner, slot)) if *owner == playback => {
            *slot = Some(mpv.clone());
            true
        }
        _ => false,
    });
    if !still_ours {
        // Given up while mpv was starting.
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(&socket);
        free_player_slot();
        return video.give_up();
    }
    // Reap mpv on its own thread, so a slow Jellyfin report can never keep
    // the next player waiting.
    let (exited, on_exit) = std::sync::mpsc::channel::<()>();
    let gone = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let (gone, socket, mpv) = (gone.clone(), socket.clone(), mpv.clone());
        std::thread::spawn(move || {
            let _ = child.wait();
            // Said first, so a reader still waiting for the socket gives up.
            gone.store(true, std::sync::atomic::Ordering::Relaxed);
            if let Ok(mut current) = CURRENT_PLAYER.lock()
                && let Some((owner, open)) = current.as_mut()
                && open.as_ref().is_some_and(|open| std::sync::Arc::ptr_eq(open, &mpv))
            {
                // A video handed this mpv but not loaded into it yet is still
                // wanted: it starts a new one.
                if *owner > mpv.last_load.load(std::sync::atomic::Ordering::Relaxed) {
                    *open = None;
                } else {
                    *current = None;
                }
            }
            let _ = std::fs::remove_file(&socket);
            free_player_slot();
            let _ = exited.send(());
        });
    }

    // Wait for this mpv's control socket, giving up if it has exited.
    // Tried at once: a quick mpv is not kept waiting for a first sleep.
    let asked = Instant::now();
    let stream = loop {
        if let Ok(stream) = UnixStream::connect(&socket) {
            break Some(stream);
        }
        if gone.load(std::sync::atomic::Ordering::Relaxed) || asked.elapsed() >= SOCKET_WAIT {
            break None;
        }
        std::thread::sleep(EXIT_POLL);
    };
    let mut playing = None;
    let failed = match stream.and_then(|stream| Some((stream.try_clone().ok()?, stream))) {
        Some((mut out, stream)) => {
            let _ = out.write_all(
                b"{\"command\":[\"observe_property\",1,\"time-pos\"]}\n{\"command\":[\"observe_property\",2,\"pause\"]}\n{\"command\":[\"observe_property\",3,\"duration\"]}\n\
                  {\"command\":[\"observe_property\",4,\"track-list\"]}\n",
            );
            // An mpv that stops reading must not hold up whoever writes to it.
            let _ = out.set_write_timeout(Some(WRITE_WAIT));
            *mpv.writer.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(out);
            match mpv.load(video, &source, &options) {
                Load::Sent => {
                    playing = watch(&mpv, stream);
                    None
                }
                Load::Gone(video) => Some(video),
                Load::Superseded(video) => {
                    video.give_up();
                    // A newer video may have been handed this mpv.
                    if mpv.close_unless_kept() {
                        playing = watch(&mpv, stream);
                    }
                    None
                }
            }
        }
        None => Some(video),
    };
    // The socket closed with mpv still there (it gave up on its control
    // connection), or it never answered: it goes, so its videos can end.
    if failed.is_some() || !gone.load(std::sync::atomic::Ordering::Relaxed) {
        kill_mpv(pid);
    }
    let _ = on_exit.recv();
    // mpv has gone: what it was playing, and anything sent to it since, is over.
    let left = {
        let mut queue = mpv.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.gone = true;
        std::mem::take(&mut queue.waiting)
    };
    if let Some(now) = playing {
        now.finish(false);
    }
    left.into_iter().for_each(Video::give_up);
    if let Some(video) = failed {
        // The reaper keeps a claim on an mpv nothing was loaded into; give it up.
        if let Ok(mut current) = CURRENT_PLAYER.lock()
            && current.as_ref().is_some_and(|(owner, _)| *owner == video.playback)
        {
            *current = None;
        }
        (video.on_event)(video.playback, PlayerEvent::Failed("The player did not start".into()));
    }
}

/// The video mpv is playing, as the reader follows it.
struct Now {
    video: Video,
    position: f64,
    paused: bool,
    duration: f64,
    /// mpv has a position: the file is really playing.
    playing: bool,
    /// When the controls and Jellyfin were last told.
    told: Instant,
    reported: Instant,
    tracks: Vec<Track>,
    /// The saved tracks have been picked (choices.rs), or there are none.
    picked: bool,
}

impl Now {
    fn new(video: Video) -> Now {
        let _ = video.reports.send((PLAYING, video.start, false));
        let picked = video.choice.is_none();
        Now {
            position: video.start,
            video,
            paused: false,
            duration: 0.,
            playing: false,
            told: Instant::now(),
            reported: Instant::now(),
            tracks: Vec::new(),
            picked,
        }
    }

    /// The video is over: Jellyfin hears where it stopped, and the controls
    /// that it has.
    fn finish(self, finished: bool) {
        let _ = self.video.reports.send((STOPPED, self.position, self.paused));
        (self.video.on_event)(self.video.playback, PlayerEvent::Exited { finished });
    }
}

/// Follows mpv until it closes its socket: each video from its `start-file`
/// to its `end-file`. Returns the one still playing when mpv went, if any.
fn watch(mpv: &std::sync::Arc<Mpv>, stream: UnixStream) -> Option<Now> {
    let mut now: Option<Now> = None;
    // mpv can pass on a title that is not valid UTF-8: read bytes, so one
    // odd file cannot end the reader.
    for line in BufReader::new(stream).split(b'\n').map_while(|line| line.ok()) {
        let Ok(event) = serde_json::from_str::<Value>(&String::from_utf8_lossy(&line)) else { continue };
        // mpv's answer to a load: the playlist entry the video will start
        // as, or an error, and then the video will never start.
        if let Some(playback) = event["request_id"].as_u64().filter(|id| *id > 0) {
            let mut queue = mpv.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(at) = queue.waiting.iter().position(|video| video.playback == playback) {
                if event["error"] == "success" {
                    queue.waiting[at].entry = event["data"]["playlist_entry_id"].as_i64();
                } else if let Some(video) = queue.waiting.remove(at) {
                    eprintln!("molcajete: mpv would not open the video: {}", event["error"]);
                    if now.is_none() && queue.waiting.is_empty() {
                        mpv.close_when_idle(&queue);
                    }
                    drop(queue);
                    video.give_up();
                }
            }
            continue;
        }
        match event["event"].as_str() {
            Some("start-file") => {
                if let Some(old) = now.take() {
                    old.finish(false);
                }
                // Loads replaced before they started never get a start-file
                // of their own: they are over.
                let entry = event["playlist_entry_id"].as_i64();
                let (skipped, started) = {
                    let mut queue = mpv.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    let mut skipped = Vec::new();
                    while queue.waiting.front().is_some_and(|video| video.entry.is_some() && video.entry < entry) {
                        skipped.extend(queue.waiting.pop_front());
                    }
                    (skipped, queue.waiting.pop_front())
                };
                skipped.into_iter().for_each(Video::give_up);
                now = started.map(Now::new);
            }
            Some("end-file") => {
                if let Some(old) = now.take() {
                    old.finish(event["reason"] == "eof");
                }
                // Nothing more to play: closed unless something comes soon.
                let queue = mpv.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if queue.waiting.is_empty() {
                    mpv.close_when_idle(&queue);
                }
            }
            Some("property-change") => {
                let Some(now) = now.as_mut() else { continue };
                // mpv answers each observation at once, before the file has
                // opened. The first position goes out only once it has a
                // real one, which is how the controls know it is playing.
                match event["id"].as_u64() {
                    Some(1) => {
                        if let Some(at) = event["data"].as_f64() {
                            now.position = at;
                            if !now.playing {
                                now.playing = true;
                                now.told = Instant::now() - Duration::from_secs(1);
                            }
                        }
                    }
                    Some(2) => {
                        now.paused = event["data"].as_bool().unwrap_or(now.paused);
                        now.told = Instant::now() - Duration::from_secs(1);
                    }
                    Some(3) => now.duration = event["data"].as_f64().unwrap_or(now.duration),
                    Some(4) => {
                        // Empty once the file is closed; nothing to show then.
                        let tracks = tracks(&event["data"]);
                        if !tracks.is_empty() {
                            now.tracks = tracks.clone();
                            (now.video.on_event)(now.video.playback, PlayerEvent::Tracks(tracks));
                        }
                    }
                    _ => {}
                }
                // The saved tracks are picked once the file is playing and
                // its tracks are known.
                if now.playing && !now.picked && !now.tracks.is_empty() {
                    now.picked = true;
                    // Not once the next video has been sent: these tracks
                    // are this file's.
                    // Held while writing, so no load goes out in between.
                    let queue = mpv.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    if let Some(choice) = now.video.choice.as_ref().filter(|_| queue.waiting.is_empty()) {
                        for command in crate::choices::commands(choice, &now.tracks) {
                            mpv.send(&command);
                        }
                    }
                }
                if now.playing && event["id"].as_u64() != Some(4) && now.told.elapsed() >= Duration::from_millis(250) {
                    (now.video.on_event)(
                        now.video.playback,
                        PlayerEvent::Position { position: now.position, duration: now.duration, paused: now.paused },
                    );
                    now.told = Instant::now();
                }
            }
            _ => {}
        }
        if let Some(now) = now.as_mut()
            && now.reported.elapsed() >= Duration::from_secs(10)
        {
            let _ = now.video.reports.send((PROGRESS, now.position, now.paused));
            now.reported = Instant::now();
        }
    }
    now
}

/// An audio or subtitle track of the playing file, from mpv's `track-list`.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    /// mpv's track number, what `aid` and `sid` are set to.
    pub id: i64,
    pub audio: bool,
    pub title: Option<String>,
    /// The language code, such as `eng` or `jpn`.
    pub lang: Option<String>,
    pub channels: Option<u64>,
    pub forced: bool,
    pub selected: bool,
}

fn tracks(list: &Value) -> Vec<Track> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|track| {
            let audio = match track["type"].as_str()? {
                "audio" => true,
                "sub" => false,
                _ => return None,
            };
            let text = |key: &str| track[key].as_str().map(str::trim).filter(|text| !text.is_empty()).map(String::from);
            Some(Track {
                id: track["id"].as_i64()?,
                audio,
                title: text("title"),
                lang: text("lang"),
                channels: track["demux-channel-count"].as_u64(),
                forced: track["forced"].as_bool().unwrap_or(false),
                selected: track["selected"].as_bool().unwrap_or(false),
            })
        })
        .collect()
}

/// Sends a command to the playing mpv, if there is one.
pub fn player_command(command: Value) {
    if let Some(mpv) = CURRENT_PLAYER.lock().ok().and_then(|current| current.as_ref().and_then(|(_, mpv)| mpv.clone())) {
        mpv.send(&command);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            .map(|(at, name)| Season { id: format!("s{at}"), name: name.to_string() })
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
    fn a_test_copy_never_starts_mpv() {
        // Nothing else in the tests reads these. A server nobody answers on,
        // in case the switch were ever ignored.
        unsafe {
            std::env::set_var("MOLCAJETE_DRY_LAUNCH", "1");
            std::env::set_var("MOLCAJETE_JELLYFIN", "http://127.0.0.1:9");
        }
        assert!(crate::dry_launch(), "refusing to try playback without the dry switch");
        let media = Media {
            id: "test".into(),
            kind: "Movie".into(),
            series_id: None,
            season_id: None,
            title: "Test".into(),
            line: String::new(),
            tile: None,
            hero: None,
            path: Some("/nonexistent".into()),
            resume_ticks: 0,
            progress: None,
            chapters: Vec::new(),
            trickplay: None,
            art: Art::default(),
        };
        let session = Session { token: "none".into(), user_id: "none".into() };
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let heard = events.clone();
        let playback = play(session, media, move |playback, event| heard.lock().unwrap().push((playback, event)));
        // Refused at once, on this thread, and no player was claimed.
        let events = events.lock().unwrap();
        assert!(matches!(events.as_slice(), [(number, PlayerEvent::Failed(_))] if *number == playback));
        assert!(CURRENT_PLAYER.lock().unwrap().is_none());
    }

    #[test]
    fn an_ended_process_is_seen_at_once_and_a_stuck_one_is_given_up_on() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        let reaper = std::thread::spawn(move || child.wait());
        let start = Instant::now();
        assert!(!gone_within(pid, Duration::from_millis(200)));
        let waited = start.elapsed();
        assert!(waited >= Duration::from_millis(200) && waited < Duration::from_millis(600), "{waited:?}");
        // Not an mpv: left alone.
        kill_mpv(pid);
        assert!(!gone_within(pid, Duration::from_millis(100)));
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
        let start = Instant::now();
        assert!(gone_within(pid, Duration::from_secs(5)));
        assert!(start.elapsed() < Duration::from_millis(500), "seen within a poll or two: {:?}", start.elapsed());
        let _ = reaper.join();
    }

    #[test]
    fn a_new_player_waits_for_the_old_one_but_not_for_ever() {
        // Nothing else in the tests takes the slot.
        assert!(take_slot_within(Duration::ZERO, Duration::ZERO, || true), "free: taken at once");
        let start = Instant::now();
        assert!(!take_slot_within(Duration::from_millis(100), Duration::from_millis(50), || true), "still busy: given up on");
        // A video no longer wanted gives up without killing what holds it.
        let start = Instant::now();
        assert!(!take_slot_within(Duration::from_millis(50), Duration::from_secs(5), || false));
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(start.elapsed() < Duration::from_millis(500));
        // Freed while waiting: taken as soon as it is.
        let freer = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(100));
            free_player_slot();
        });
        let start = Instant::now();
        assert!(take_slot_within(Duration::from_secs(5), Duration::ZERO, || true));
        assert!(start.elapsed() < Duration::from_secs(2));
        freer.join().unwrap();
        free_player_slot();
        assert_eq!(*PLAYER_BUSY.0.lock().unwrap(), Slot::default());
    }

    #[test]
    fn reports_that_piled_up_send_only_what_is_still_news() {
        let progress = |at: f64| (PROGRESS, at, false);
        assert_eq!(still_news(vec![progress(10.), progress(20.), progress(30.)]), [progress(30.)]);
        assert_eq!(still_news(vec![(PLAYING, 0., false), progress(10.), (STOPPED, 15., true)]), [(PLAYING, 0., false), (STOPPED, 15., true)]);
        assert_eq!(still_news(vec![(PLAYING, 0., false)]), [(PLAYING, 0., false)]);
        assert!(still_news(Vec::new()).is_empty());
    }

    #[test]
    fn file_options_survive_commas_and_brackets() {
        assert_eq!(
            file_options(95, "Me, Myself [and I]", &[("alang", "eng,en".into()), ("sid", "no".into())]),
            "start=%2%95,force-media-title=%18%Me, Myself [and I],alang=%6%eng,en,sid=%2%no"
        );
        // Lengths are in bytes, as mpv counts them.
        assert_eq!(file_options(0, "Café", &[]), "start=%1%0,force-media-title=%5%Café");
    }

    #[test]
    fn reads_mpv_track_list() {
        // As mpv 0.40 sends it for a file with one video, two audio and two
        // subtitle tracks.
        let list: Value = serde_json::from_str(
            r#"[{"id":1,"type":"video","selected":true,"codec":"h264"},
                {"id":1,"type":"audio","title":"Stereo","lang":"eng","selected":true,"default":true,"forced":false,"demux-channel-count":2},
                {"id":2,"type":"audio","lang":"jpn","selected":false,"forced":false,"demux-channel-count":6},
                {"id":1,"type":"sub","lang":"eng","selected":false,"forced":true},
                {"id":2,"type":"sub","title":"Latin America","lang":"spa","selected":true,"forced":false}]"#,
        )
        .unwrap();
        let tracks = tracks(&list);
        assert_eq!(tracks.len(), 4);
        assert_eq!(
            tracks[0],
            Track { id: 1, audio: true, title: Some("Stereo".into()), lang: Some("eng".into()), channels: Some(2), forced: false, selected: true }
        );
        assert_eq!(tracks[1].channels, Some(6));
        assert!(!tracks[2].audio && tracks[2].forced && !tracks[2].selected);
        assert_eq!((tracks[3].id, tracks[3].selected), (2, true));
        assert!(super::tracks(&Value::Null).is_empty());
    }
}
