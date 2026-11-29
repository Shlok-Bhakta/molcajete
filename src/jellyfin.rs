//! Jellyfin: sign in by Quick Connect code, read what to show on the home
//! screen, and play it in mpv while reporting progress back, so "continue
//! watching" stays the same on every device.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    process::Command,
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

fn get(path: &str, token: Option<&str>) -> Result<Value> {
    ureq::get(format!("{}{path}", server()))
        .header("Authorization", authorization(token))
        .call()
        .map_err(|error| error.to_string())?
        .body_mut()
        .read_json()
        .map_err(|error| error.to_string())
}

fn post(path: &str, token: Option<&str>, body: Value) -> Result<Value> {
    let mut response = ureq::post(format!("{}{path}", server()))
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
    /// Jellyfin's item type: `Series`, `Movie`, `Episode`...
    pub kind: String,
    pub title: String,
    pub line: String,
    pub tile: Option<PathBuf>,
    pub hero: Option<PathBuf>,
    /// The file on this machine, when Jellyfin knows it; played directly.
    pub path: Option<String>,
    pub resume_ticks: u64,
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
}

/// Reads the home screen's media shelves. Downloads their pictures into
/// `~/.cache/molcajete/jellyfin` the first time.
pub fn shelves(session: &Session) -> Result<Vec<MediaShelf>> {
    let user = &session.user_id;
    let token = Some(session.token.as_str());
    let fields = "Fields=Path,ParentId,Chapters,Trickplay";
    let mut shelves = Vec::new();

    let resume = get(&format!("/UserItems/Resume?userId={user}&limit=12&mediaTypes=Video&{fields}"), token)?;
    shelves.push(("Continue watching", list(&resume["Items"])));
    let next = get(&format!("/Shows/NextUp?userId={user}&limit=12&{fields}"), token)?;
    shelves.push(("Next up", list(&next["Items"])));
    let latest = get(&format!("/Items/Latest?userId={user}&limit=16&{fields}"), token)?;
    shelves.push(("Recently added", list(&latest)));

    Ok(shelves
        .into_iter()
        .filter(|(_, items)| !items.is_empty())
        .map(|(name, items)| MediaShelf {
            name: name.into(),
            items: items.iter().filter_map(|item| media(item, token, true)).collect(),
        })
        .filter(|shelf| !shelf.items.is_empty())
        .collect())
}

fn list(value: &Value) -> Vec<Value> {
    value.as_array().cloned().unwrap_or_default()
}

/// Reads one item. With `download` false, pictures not yet in the cache are
/// left out (and can be fetched later from `Media::art`), so long lists read
/// quickly.
fn media(item: &Value, token: Option<&str>, download: bool) -> Option<Media> {
    let id = item["Id"].as_str()?.to_string();
    let kind = item["Type"].as_str().unwrap_or("");
    let name = item["Name"].as_str().unwrap_or("").to_string();
    let (title, line) = match kind {
        "Episode" => (
            item["SeriesName"].as_str().unwrap_or(&name).to_string(),
            format!(
                "Season {}, episode {}  ·  {name}",
                item["ParentIndexNumber"].as_u64().unwrap_or(0),
                item["IndexNumber"].as_u64().unwrap_or(0)
            ),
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
    let line = if resume_ticks > 0 { format!("{line}  ·  resume at {}", clock(resume_ticks)) } else { line };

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
        title,
        line,
        tile,
        hero,
        path: item["Path"].as_str().map(String::from),
        resume_ticks,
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
        let items = get(
            &format!(
                "/Items?userId={user}&parentId={id}&recursive=true&includeItemTypes=Series,Movie\
                 &sortBy=SortName&sortOrder=Ascending&fields=Path,ParentId,Chapters,Trickplay"
            ),
            token,
        )?;
        let items: Vec<Media> = list(&items["Items"]).iter().filter_map(|item| media(item, token, false)).collect();
        if !items.is_empty() {
            shelves.push(MediaShelf { name: name.to_string(), items });
        }
    }
    Ok(shelves)
}

/// Series, movies and episodes whose name matches `term`. Series and movies
/// come first. Pictures not in the cache are left for `fetch_tile`.
pub fn search(session: &Session, term: &str) -> Result<Vec<Media>> {
    let user = &session.user_id;
    let token = Some(session.token.as_str());
    let reply = get(
        &format!(
            "/Items?userId={user}&searchTerm={}&recursive=true&includeItemTypes=Series,Movie,Episode\
             &limit=40&fields=Path,ParentId,Chapters,Trickplay",
            encode(term)
        ),
        token,
    )?;
    let mut found: Vec<Media> = list(&reply["Items"]).iter().filter_map(|item| media(item, token, false)).collect();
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
    let bytes = ureq::get(format!("{}/Items/{owner}/Images/{kind}?maxWidth={width}&quality=88", server()))
        .header("Authorization", authorization(token))
        .call()
        .ok()?
        .body_mut()
        .with_config()
        .limit(20 * 1024 * 1024)
        .read_to_vec()
        .ok()?;
    std::fs::write(&path, bytes).ok()?;
    Some(path)
}

fn clock(ticks: u64) -> String {
    let seconds = ticks / 10_000_000;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

// --------------------------------------------------------------- playback --

/// The mpv window's app id, so the home screen can tell when it is in front.
pub const PLAYER_APP_ID: &str = "mpv";

/// The mpv this app started, so there is only ever one: a new video closes
/// the old player first, and stopping works even if its socket is gone.
static CURRENT_PLAYER: std::sync::Mutex<Option<u32>> = std::sync::Mutex::new(None);

/// Ends the player this app started, if it is still running: politely over
/// its socket, then for good a moment later.
pub fn stop_player() {
    let Some(pid) = CURRENT_PLAYER.lock().ok().and_then(|mut current| current.take()) else { return };
    player_command(json!(["quit"]));
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        if std::path::Path::new(&format!("/proc/{pid}")).exists() {
            let _ = Command::new("kill").arg("-KILL").arg(pid.to_string()).status();
        }
    });
}

fn player_socket() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    dir.join("molcajete-mpv.sock")
}

/// What the player overlay needs to know, sent as it changes.
#[derive(Clone, Debug)]
pub enum PlayerEvent {
    Position { position: f64, duration: f64, paused: bool },
    Stopped,
}

/// The preview frame for a moment in a video, cut from Jellyfin's preview
/// sheets and kept in `~/.cache/molcajete/trickplay`. Downloads the sheet the
/// first time; call it off the interface thread.
pub fn preview(session: &Session, id: &str, trickplay: &Trickplay, at: f64) -> Option<PathBuf> {
    let index = ((at / trickplay.interval) as u32).min(trickplay.count.saturating_sub(1));
    let per_sheet = trickplay.columns * trickplay.rows;
    let sheet = index / per_sheet;
    let dir = PathBuf::from(std::env::var_os("HOME")?).join(format!(".cache/molcajete/trickplay/{id}-{}", trickplay.width));
    let frame = dir.join(format!("{index}.jpg"));
    if frame.exists() {
        return Some(frame);
    }
    std::fs::create_dir_all(&dir).ok()?;
    let bytes = ureq::get(format!("{}/Videos/{id}/Trickplay/{}/{sheet}.jpg", server(), trickplay.width))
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
        let _ = tile.save(dir.join(format!("{}.jpg", sheet * per_sheet + slot)));
    }
    frame.exists().then_some(frame)
}

/// Plays something in mpv, full screen, from where it was left, and reports
/// the position to Jellyfin until mpv closes. `on_event` hears the position
/// a few times a second, then `Stopped`.
pub fn play(session: Session, media: Media, on_event: impl Fn(PlayerEvent) + Send + 'static) {
    // One player at a time: the old one would lose the shared socket and
    // keep running out of reach.
    stop_player();
    std::thread::spawn(move || {
        // Give the old player a moment to let go of the socket.
        std::thread::sleep(Duration::from_millis(300));
        let socket = player_socket();
        let _ = std::fs::remove_file(&socket);
        let source = media
            .path
            .clone()
            .filter(|path| std::path::Path::new(path).exists())
            .unwrap_or_else(|| format!("{}/Videos/{}/stream?static=true&api_key={}", server(), media.id, session.token));
        let start = media.resume_ticks / 10_000_000;
        let child = Command::new("mpv")
            .args([
                "--fs",
                "--force-window=immediate",
                "--profile=high-quality",
                "--hwdec=auto-safe",
                // molcajete draws its own controls over the picture.
                "--osd-level=0",
                "--osd-on-seek=no",
                &format!("--input-ipc-server={}", socket.display()),
                &format!("--start={start}"),
                &format!("--title={}", media.title),
                "--",
                &source,
            ])
            .spawn();
        let mut child = match child {
            Ok(child) => child,
            Err(error) => return eprintln!("molcajete: could not start mpv: {error}"),
        };
        let pid = child.id();
        if let Ok(mut current) = CURRENT_PLAYER.lock() {
            *current = Some(pid);
        }
        let token = Some(session.token.as_str());
        let report = |path: &str, position: f64, paused: bool| {
            let ticks = (position * 10_000_000.) as u64;
            let body = json!({ "ItemId": media.id, "PositionTicks": ticks, "IsPaused": paused, "CanSeek": true, "PlayMethod": "DirectPlay" });
            if let Err(error) = post(path, token, body) {
                eprintln!("molcajete: could not report playback: {error}");
            }
        };

        // Wait for mpv's control socket.
        let stream = (0..50).find_map(|_| {
            std::thread::sleep(Duration::from_millis(100));
            UnixStream::connect(&socket).ok()
        });
        let (mut position, mut paused) = (start as f64, false);
        report("/Sessions/Playing", position, paused);
        if let Some(mut stream) = stream {
            let _ = stream.write_all(
                b"{\"command\":[\"observe_property\",1,\"time-pos\"]}\n{\"command\":[\"observe_property\",2,\"pause\"]}\n{\"command\":[\"observe_property\",3,\"duration\"]}\n",
            );
            let mut last = Instant::now();
            let mut told = Instant::now();
            let mut duration = 0f64;
            for line in BufReader::new(stream).lines().map_while(|line| line.ok()) {
                let Ok(event) = serde_json::from_str::<Value>(&line) else { continue };
                if event["event"] == "property-change" {
                    match event["id"].as_u64() {
                        Some(1) => position = event["data"].as_f64().unwrap_or(position),
                        Some(2) => {
                            paused = event["data"].as_bool().unwrap_or(paused);
                            told = Instant::now() - Duration::from_secs(1);
                        }
                        Some(3) => duration = event["data"].as_f64().unwrap_or(duration),
                        _ => {}
                    }
                    if told.elapsed() >= Duration::from_millis(250) {
                        on_event(PlayerEvent::Position { position, duration, paused });
                        told = Instant::now();
                    }
                }
                if last.elapsed() >= Duration::from_secs(10) {
                    report("/Sessions/Playing/Progress", position, paused);
                    last = Instant::now();
                }
            }
        }
        let _ = child.wait();
        if let Ok(mut current) = CURRENT_PLAYER.lock()
            && *current == Some(pid)
        {
            *current = None;
        }
        on_event(PlayerEvent::Stopped);
        report("/Sessions/Playing/Stopped", position, paused);
    });
}

/// Sends a command to the playing mpv, if there is one.
pub fn player_command(command: Value) {
    if let Ok(mut stream) = UnixStream::connect(player_socket()) {
        let _ = stream.write_all(format!("{}\n", json!({ "command": command })).as_bytes());
    }
}
