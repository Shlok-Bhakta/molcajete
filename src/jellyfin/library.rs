//! What there is to watch: the home screen's shelves, whole libraries,
//! search, and the pictures they show, downloaded once and kept.

use super::*;

/// Something to watch.
#[derive(Clone, Debug, Serialize, Deserialize)]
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
    /// Not kept with remembered shelves (`kept_shelves`): the next read
    /// has it again.
    #[serde(skip)]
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
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Trickplay {
    pub width: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    pub columns: u32,
    pub rows: u32,
    pub count: u32,
    pub interval: f64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct MediaShelf {
    pub name: String,
    pub items: Vec<Media>,
    /// The library it shows in full, for a search of that library alone.
    pub library: Option<String>,
}

/// The home screen's media shelves for `session`'s user, remembered
/// between starts, so it can show them at once after an update restarts
/// it, before the server has answered (`kept` names the set: the short
/// lists or the libraries).
pub fn kept_shelves(session: &Session, kept: &str) -> Option<Vec<MediaShelf>> {
    serde_json::from_slice(&std::fs::read(kept_shelves_file(session, kept)?).ok()?).ok()
}

/// Remembers `shelves` for `kept_shelves`, when they changed. Saves are
/// written by one thread of their own, in the order they were handed over,
/// so the caller (the interface thread) never waits on the disk and an
/// older set never lands after a newer one.
pub fn keep_shelves(session: &Session, kept: &'static str, shelves: Vec<MediaShelf>) {
    type Save = (Session, &'static str, Vec<MediaShelf>);
    static WRITER: OnceLock<mpsc::Sender<Save>> = OnceLock::new();
    let writer = WRITER.get_or_init(|| {
        let (send, saves) = mpsc::channel::<Save>();
        std::thread::spawn(move || {
            while let Ok(save) = saves.recv() {
                // Only the newest of a burst for each set is worth writing.
                let mut newest = vec![save];
                while let Ok(save) = saves.try_recv() {
                    newest.retain(|(session, kept, _)| (&session.user_id, *kept) != (&save.0.user_id, save.1));
                    newest.push(save);
                }
                for (session, kept, shelves) in newest {
                    write_kept(&session, kept, &shelves);
                }
            }
        });
        send
    });
    let _ = writer.send((session.clone(), kept, shelves));
}

fn write_kept(session: &Session, kept: &str, shelves: &[MediaShelf]) {
    use std::{io::Write as _, os::unix::fs::OpenOptionsExt as _};
    let (Some(path), Ok(json)) = (kept_shelves_file(session, kept), serde_json::to_vec(shelves)) else { return };
    if std::fs::read(&path).ok().as_ref() == Some(&json) {
        return;
    }
    // What has been watched is nobody else's business.
    let _ = crate::library::write_atomic(&path, |temp| {
        std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(temp)?.write_all(&json)
    });
}

fn kept_shelves_file(session: &Session, kept: &str) -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("HOME")?).join(".cache/molcajete");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join(format!("shelves-{kept}-{}.json", encode(&session.user_id))))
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
pub(super) fn read_all(items: &[Value], token: Option<&str>) -> Vec<Media> {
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

pub(super) fn list(value: &Value) -> Vec<Value> {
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

pub(super) fn tile(owner: &str, kind: &str, token: Option<&str>, download: bool) -> Option<PathBuf> {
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
pub(super) const LISTED_FIELDS: &str = "fields=Path,ParentId";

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
pub(super) fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// Downloads a picture once and returns where it is kept. With `download`
/// false, only a picture already kept is returned.
pub(super) fn picture(owner: &str, kind: &str, width: u32, token: Option<&str>, download: bool) -> Option<PathBuf> {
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
