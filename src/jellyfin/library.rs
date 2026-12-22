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
    /// The tag of its own primary picture (an episode's still), which
    /// changes when the picture does.
    #[serde(default)]
    pub still_tag: Option<String>,
    /// Its title's logo, an episode's or season's its show's: whose it is,
    /// and its tag.
    #[serde(default)]
    pub logo: Option<(String, String)>,
    /// The file on this machine, when Jellyfin knows it; played directly.
    pub path: Option<String>,
    pub resume_ticks: u64,
    /// How far through it is, 0 to 1, when it was stopped part way.
    pub progress: Option<f32>,
    /// How much of it has been watched, as last read.
    #[serde(default)]
    pub seen: Seen,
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

impl Media {
    /// Its line without how much of it is left ("S1:E6  ·  The Hero of the
    /// Village", for an episode stopped part way).
    pub fn which(&self) -> &str {
        match self.resume_ticks {
            0 => &self.line,
            _ => self.line.rsplit_once("  ·  ").map_or("", |(which, _)| which),
        }
    }
}

/// A picture on the server: `(owner id, kind, tag)`. The tag changes when
/// the picture does.
pub type ImageRef = (String, &'static str, Option<String>);

/// Where an item's pictures come from.
#[derive(Clone, Debug, Default)]
pub struct Art {
    pub tile: Option<ImageRef>,
    pub hero: Option<ImageRef>,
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
    // Not after a start that died soon (health.rs): they may be why.
    if !crate::health::trust_kept() {
        return None;
    }
    let shelves: Vec<MediaShelf> = serde_json::from_slice(&std::fs::read(kept_shelves_file(session, kept)?).ok()?).ok()?;
    // Never written empty, but a file from another version, or damaged,
    // can say anything: an empty shelf would have nothing to focus.
    Some(shelves.into_iter().filter(|shelf| !shelf.items.is_empty()).collect())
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
    let _ = crate::library::write_cache(&path, |temp| {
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
pub fn shelves(session: &Session, previous: &[MediaShelf]) -> Result<Vec<MediaShelf>> {
    let user = &session.user_id;
    let token = Some(session.token.as_str());
    let fields = "Fields=Path,ParentId,Chapters,Trickplay";
    // All three asked at once: each is a round trip, and a server woken from
    // swap can take seconds over the first.
    let resume = ask(format!("/UserItems/Resume?userId={user}&limit=12&mediaTypes=Video&{fields}"), &session.token);
    let next = ask(format!("/Shows/NextUp?userId={user}&limit=12&{fields}"), &session.token);
    let latest = ask(format!("/Items/Latest?userId={user}&limit=16&{fields}"), &session.token);
    let resume = answer(resume).map(|reply| list(&reply["Items"]));
    let next = answer(next).map(|reply| not_among(list(&reply["Items"]), resume.as_deref().unwrap_or_default()));
    let lists = [
        ("Continue watching", resume),
        ("Next up", next),
        ("Recently added", answer(latest).map(|reply| list(&reply))),
    ];
    // Without waiting for pictures not kept yet: the shelves show at once,
    // and their pictures are fetched after (home/browse.rs).
    merge_lists(lists.map(|(name, answer)| (name, answer.map(|items| items.iter().filter_map(|item| media(item, token, false)).collect()))), previous)
}

/// The episodes that are next, less those already started: Jellyfin lists one
/// of these on both shelves.
fn not_among(next: Vec<Value>, started: &[Value]) -> Vec<Value> {
    next.into_iter().filter(|item| started.iter().all(|other| other["Id"] != item["Id"])).collect()
}

/// The short lists from what each read gave. One that could not be read
/// (Jellyfin's Next up failing on some show, say) keeps what it showed
/// before, rather than holding back the others or vanishing; only when none
/// could be read is it an error (the first). A sign-in that stopped working
/// is an error whichever list said so, so it is always seen. Empty lists
/// are left out.
fn merge_lists(read: [(&'static str, Result<Vec<Media>>); 3], previous: &[MediaShelf]) -> Result<Vec<MediaShelf>> {
    if let Some(error) = read.iter().find_map(|(_, items)| items.as_ref().err().filter(|error| super::signed_out(error))) {
        return Err(error.clone());
    }
    if read.iter().all(|(_, items)| items.is_err()) {
        let [(_, first), ..] = read;
        return Err(first.err().unwrap_or_default());
    }
    Ok(read
        .into_iter()
        .filter_map(|(name, items)| match items {
            Ok(items) => Some(MediaShelf { name: name.into(), items, library: None }),
            Err(error) => {
                eprintln!("molcajete: could not read {name} from Jellyfin, showing it as it was: {error}");
                previous.iter().find(|shelf| shelf.name == name && shelf.library.is_none()).cloned()
            }
        })
        .filter(|shelf| !shelf.items.is_empty())
        .collect())
}

pub(super) fn list(value: &Value) -> Vec<Value> {
    value.as_array().cloned().unwrap_or_default()
}

/// Which episode an item is: "S1:E7  ·  Its Name". Without the name where
/// Jellyfin has only the file's, before the episode's own details arrive,
/// or one that only counts ("Episode 7").
fn episode_line(item: &Value, name: &str) -> String {
    let code = match (item["ParentIndexNumber"].as_u64(), item["IndexNumber"].as_u64()) {
        (Some(season), Some(number)) => format!("S{season}:E{number}"),
        (None, Some(number)) => format!("E{number}"),
        _ => return name.to_string(),
    };
    let counts = item["IndexNumber"].as_u64().is_some_and(|number| episode_name(name, Some(number)).eq_ignore_ascii_case(&format!("Episode {number}")));
    if name.is_empty() || counts || looks_like_a_file(name) { code } else { format!("{code}  ·  {name}") }
}

/// Reads one item. With `download` false, pictures not yet in the cache are
/// left out (and can be fetched later from `Media::art`), so long lists read
/// quickly.
pub fn media(item: &Value, token: Option<&str>, download: bool) -> Option<Media> {
    let id = item["Id"].as_str().filter(|id| safe_id(id))?.to_string();
    let kind = item["Type"].as_str().unwrap_or("");
    // Nothing to call it by: still a name, never an empty tile.
    let name = item["Name"].as_str().map(str::trim).filter(|name| !name.is_empty()).unwrap_or("Untitled").to_string();
    let (title, line) = match kind {
        // The show's name as the title; the line says which episode, in
        // the same S1:E7 form as the details page.
        "Episode" => (
            item["SeriesName"].as_str().unwrap_or(&name).to_string(),
            episode_line(item, &name),
        ),
        // What Recently added has for several new episodes of one season,
        // by itself only "Season 3".
        "Season" if item["SeriesName"].is_string() => (
            item["SeriesName"].as_str().unwrap_or(&name).to_string(),
            match item["ProductionYear"].as_u64() {
                Some(year) => format!("{name}  ·  {year}"),
                None => name.clone(),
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
    let tag = |value: &Value| value.as_str().map(String::from);
    let own = |key: &str| tag(&item["ImageTags"][key]);
    let backdrop = match tag(&item["BackdropImageTags"][0]) {
        Some(own) => Some((id.clone(), "Backdrop", Some(own))),
        None => item["ParentBackdropItemId"].as_str().map(|parent| (parent.to_string(), "Backdrop", tag(&item["ParentBackdropImageTags"][0]))),
    };
    let thumb = match own("Thumb") {
        Some(own) => Some((id.clone(), "Thumb", Some(own))),
        None => item["ParentThumbItemId"].as_str().map(|parent| (parent.to_string(), "Thumb", tag(&item["ParentThumbImageTag"]))),
    };
    // Thumb is made for wide tiles; a backdrop is wide too; a primary
    // picture (a poster, for movies) is cut down to 16:9 as a last resort.
    let still_tag = own("Primary");
    let primary = still_tag.clone().map(|own| (id.clone(), "Primary", Some(own)));
    let logo = match own("Logo") {
        Some(own) => Some((id.clone(), own)),
        None => item["ParentLogoItemId"].as_str().map(String::from).zip(tag(&item["ParentLogoImageTag"])),
    };
    let art = Art { tile: thumb.or_else(|| backdrop.clone()).or(primary), hero: backdrop };
    let tile = art.tile.as_ref().and_then(|picture| tile(picture, token, download));
    let hero = art.hero.as_ref().and_then(|(owner, kind, tag)| self::picture(owner, kind, tag.as_deref(), 1920, token, download));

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
        series_id: item["SeriesId"].as_str().filter(|id| safe_id(id)).map(String::from),
        season_id: item["SeasonId"].as_str().filter(|id| safe_id(id)).map(String::from),
        title,
        line,
        tile,
        hero,
        still_tag,
        logo: logo.filter(|(owner, _)| safe_id(owner)),
        path: item["Path"].as_str().map(String::from),
        resume_ticks,
        progress,
        seen: Seen::of(item),
        chapters,
        trickplay,
        art,
    })
}

pub(super) fn tile((owner, kind, tag): &ImageRef, token: Option<&str>, download: bool) -> Option<PathBuf> {
    crate::library::tile_picture(&picture(owner, kind, tag.as_deref(), 720, token, download)?)
}

/// Downloads a tile picture left out when the item was read.
pub fn fetch_tile(session: &Session, media: &Media) -> Option<PathBuf> {
    tile(media.art.tile.as_ref()?, Some(&session.token), true)
}

/// The logo `logo` names (`Media::logo`), as a details page has it:
/// downloaded if it is not kept yet and there is a `token` to ask with.
pub fn fetch_logo((owner, tag): &(String, String), token: Option<&str>) -> Option<PathBuf> {
    picture(owner, "Logo", Some(tag), 800, token, token.is_some())
}

/// Downloads a background picture left out when the item was read.
pub fn fetch_hero(session: &Session, media: &Media) -> Option<PathBuf> {
    let (owner, kind, tag) = media.art.hero.as_ref()?;
    picture(owner, kind, tag.as_deref(), 1920, Some(&session.token), true)
}

/// One item by its id, as the Requests page knows it from Jellyseerr.
pub fn item(session: &Session, id: &str) -> Result<Media> {
    let body = get(&format!("/Users/{}/Items/{}", session.user_id, encode(id)), Some(&session.token))?;
    media(&body, Some(&session.token), true).ok_or_else(|| "Jellyfin does not have it yet".to_string())
}

/// The id Jellyfin has for a file (a movie, or an episode), found by the
/// file's name, which a library seen through another folder (a bind mount)
/// still shares: among the episodes of the shows named `title` (a movie by
/// its name), else among what it added last. None while it has not taken
/// it in yet, or does not know yet how long it is.
pub fn find_file(session: &Session, kind: &str, title: &str, file_name: &str) -> Result<Option<String>> {
    let user = &session.user_id;
    let token = Some(session.token.as_str());
    // Only once the server knows how long it is: played before that, a stop
    // anywhere counts as watched to the end (it cannot tell how far it got).
    let named = |items: &Value| {
        list(&items["Items"])
            .iter()
            .find(|item| item["Path"].as_str().is_some_and(|path| path.rsplit('/').next() == Some(file_name)) && item["RunTimeTicks"].as_u64().is_some_and(|ticks| ticks > 0))
            .and_then(|item| item["Id"].as_str())
            .map(str::to_string)
    };
    let titles = if kind == "Episode" { "Series" } else { kind };
    let found = get(&format!("/Items?userId={user}&recursive=true&includeItemTypes={titles}&searchTerm={}&limit=10&fields=Path,ParentId,RunTimeTicks", encode(title)), token)?;
    if kind != "Episode" {
        if let Some(id) = named(&found) {
            return Ok(Some(id));
        }
    } else {
        for show in list(&found["Items"]) {
            let Some(show) = show["Id"].as_str().filter(|id| safe_id(id)) else { continue };
            let episodes = get(&format!("/Items?userId={user}&parentId={show}&recursive=true&includeItemTypes=Episode&fields=Path,ParentId,RunTimeTicks"), token)?;
            if let Some(id) = named(&episodes) {
                return Ok(Some(id));
            }
        }
    }
    let latest = get(&format!("/Items?userId={user}&recursive=true&includeItemTypes={kind}&sortBy=DateCreated&sortOrder=Descending&limit=200&fields=Path,ParentId,RunTimeTicks"), token)?;
    Ok(named(&latest))
}

/// Has the server take in a file just added, now: its show looked through
/// again if the server has the show, else its whole library. Telling it of
/// the file alone (`files_changed`) waits out the server's own delay of a
/// minute or so.
pub fn take_in(session: &Session, file: &str, title: &str) -> Result<()> {
    let path = std::path::Path::new(file);
    // An episode's show folder is above its season folder; a movie's file
    // is its own item.
    let show = path.parent().filter(|season| season.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with("Season") || name.starts_with("Specials"))).and_then(std::path::Path::parent);
    let named = |item: &Value, wanted: &std::path::Path| item["Path"].as_str().is_some_and(|there| std::path::Path::new(there).file_name() == wanted.file_name());
    if let Some(show) = show {
        let reply = get(
            &format!("/Items?userId={}&recursive=true&includeItemTypes=Series&searchTerm={}&{LISTED_FIELDS}", session.user_id, encode(title)),
            Some(&session.token),
        )?;
        if let Some(id) = list(&reply["Items"]).iter().find(|item| named(item, show)).and_then(|item| item["Id"].as_str()) {
            return refresh(session, id);
        }
    }
    // Not there yet: the library whose folder it is in, by the folder's name
    // (the server may see it through another path).
    // A movie's folder is in the library's (or the file is, alone).
    let root = show.or(path.parent()).and_then(std::path::Path::parent).and_then(|root| root.file_name()).and_then(|name| name.to_str()).unwrap_or("").to_string();
    let folders = get("/Library/VirtualFolders", Some(&session.token))?;
    let library = list(&folders).into_iter().find(|folder| list(&folder["Locations"]).iter().any(|place| place.as_str().is_some_and(|place| place.trim_end_matches('/').rsplit('/').next() == Some(root.as_str()))));
    match library.as_ref().and_then(|folder| folder["ItemId"].as_str()) {
        Some(id) => refresh(session, id),
        None => files_changed(session, &[path.to_path_buf()], true),
    }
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
    // Music, photos, playlists and the like have no series or movies.
    let libraries: Vec<(String, String)> = list(&views["Items"])
        .iter()
        .filter(|view| matches!(view["CollectionType"].as_str(), None | Some("tvshows" | "movies" | "mixed")))
        .filter_map(|view| Some((view["Id"].as_str()?.to_string(), view["Name"].as_str()?.to_string())))
        .collect();
    // Every library asked at once: each is a round trip to the server.
    let read = |id: &str| {
        get_within(
            &format!(
                "/Items?userId={user}&parentId={id}&recursive=true&includeItemTypes=Series,Movie\
                 &collapseBoxSetItems=false&sortBy=SortName&sortOrder=Ascending&{LISTED_FIELDS}"
            ),
            token,
            LIBRARY,
        )
    };
    let answers: Vec<Result<Value>> = std::thread::scope(|scope| {
        let asked: Vec<_> = libraries.iter().map(|(id, _)| scope.spawn(|| read(id))).collect();
        asked.into_iter().map(|answer| answer.join().unwrap_or_else(|_| Err("a library read failed".to_string()))).collect()
    });
    let mut shelves = Vec::new();
    for ((id, name), answer) in libraries.into_iter().zip(answers) {
        let items: Vec<Media> = list(&answer?["Items"]).iter().filter_map(|item| media(item, token, false)).collect();
        if !items.is_empty() {
            shelves.push(MediaShelf { name, items, library: Some(id) });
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
///
/// Shows and movies are asked for apart from episodes, both at once: asked
/// together under one limit, a common word ("the") filled it with episodes
/// and no show came back at all.
pub fn search(session: &Session, term: &str, library: Option<&str>) -> Result<Vec<Media>> {
    if !searchable(term) {
        return Ok(Vec::new());
    }
    let user = &session.user_id;
    let token = Some(session.token.as_str());
    let ask = |types: &str, limit: u32| {
        get(
            &format!(
                "/Items?userId={user}&searchTerm={}{}&recursive=true&includeItemTypes={types}&isMissing=false\
                 &limit={limit}&{LISTED_FIELDS}",
                encode(term),
                library.map(|id| format!("&parentId={}", encode(id))).unwrap_or_default(),
            ),
            token,
        )
    };
    let (titles, episodes) = std::thread::scope(|scope| {
        let episodes = scope.spawn(|| ask("Episode", SEARCH_EPISODES));
        let titles = ask("Series,Movie", SEARCH_TITLES);
        (titles, episodes.join().unwrap_or_else(|_| Err("The search stopped".into())))
    });
    // Shows and movies are what is looked for: without them there is no
    // answer. Episodes that could not be read are left out.
    let titles = titles?;
    let episodes = episodes.unwrap_or(Value::Null);
    let mut found: Vec<Media> = list(&titles["Items"])
        .iter()
        .chain(list(&episodes["Items"]).iter())
        .filter_map(|item| {
            let mut found = media(item, token, false)?;
            if found.kind == "Episode" {
                // Its own still rather than the show's picture, so a page of
                // episodes is not one picture over and over.
                if found.still_tag.is_some() {
                    let still = (found.id.clone(), "Primary", found.still_tag.clone());
                    found.tile = tile(&still, token, false);
                    found.art.tile = Some(still);
                }
                found.line = episode_line(item, item["Name"].as_str().unwrap_or(""));
            }
            Some(found)
        })
        .collect();
    found.sort_by_key(|media| media.kind == "Episode");
    Ok(found)
}

/// How many shows and movies, and episodes, a search brings at most.
const SEARCH_TITLES: u32 = 30;
const SEARCH_EPISODES: u32 = 30;

/// Percent-encodes text for a URL query.
pub(super) fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// The file a picture is kept in: `<owner>-<tag>-<kind>-<width>.jpg`, or
/// without the tag when there is none (or one unfit for a file name; they
/// are hex).
fn picture_name(owner: &str, kind: &str, tag: Option<&str>, width: u32) -> String {
    match tag.filter(|tag| !tag.is_empty() && tag.bytes().all(|byte| byte.is_ascii_alphanumeric())) {
        Some(tag) => format!("{owner}-{tag}-{kind}-{width}.jpg"),
        None => format!("{owner}-{kind}-{width}.jpg"),
    }
}

/// Downloads a picture once and returns where it is kept. With `download`
/// false, only a picture already kept is returned. A picture's `tag`
/// (Jellyfin's, from the item) is in its file name, so one changed on the
/// server (a new episode's frame grab replaced by its real still, a poster
/// picked) is downloaded again rather than kept for good. Older copies are
/// left: the same picture can come with another tag from another list, and
/// shelves remembered from last time may still show them.
pub(super) fn picture(owner: &str, kind: &str, tag: Option<&str>, width: u32, token: Option<&str>, download: bool) -> Option<PathBuf> {
    if !safe_id(owner) {
        return None;
    }
    let dir = PathBuf::from(std::env::var_os("HOME")?).join(".cache/molcajete/jellyfin");
    let path = dir.join(picture_name(owner, kind, tag, width));
    if path.exists() {
        used(&path);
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
    // Kept only if it is a whole picture: one cut short or not a picture at
    // all would be kept, and shown empty, until the cache next filled up.
    if !whole_picture(&bytes) {
        return None;
    }
    crate::library::write_cache(&path, |temp| std::fs::write(temp, &bytes)).ok()?;
    Some(path)
}

/// Whether `bytes` are a picture that reads to its end.
pub(crate) fn whole_picture(bytes: &[u8]) -> bool {
    image::load_from_memory(bytes).is_ok()
}

/// The most the picture cache may hold; past it the pictures used longest
/// ago go first.
const PICTURES_CAP: u64 = 400 * 1024 * 1024;
/// How often a picture in use has its file's time brought up to date.
const MARK_USED_EVERY: Duration = Duration::from_secs(60 * 60);
/// An untagged copy unused this long goes: well past `MARK_USED_EVERY`, so
/// one in use is never taken for unused.
const UNTAGGED_UNUSED: Duration = Duration::from_secs(2 * 24 * 60 * 60);

/// Notes that a kept picture is still in use (its file's time, at most once
/// an hour), so pruning goes by when it was last wanted, not downloaded.
fn used(path: &std::path::Path) {
    let stale = std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| at.elapsed().ok())
        .is_some_and(|age| age > MARK_USED_EVERY);
    if stale {
        let _ = std::fs::File::options().write(true).open(path).and_then(|file| file.set_modified(std::time::SystemTime::now()));
    }
}

/// Trims the picture cache, on a thread of its own: the copies kept from
/// before pictures were named by their tag (unused for two days), then, past
/// `PICTURES_CAP`, the pictures used longest ago, each with its 16:9 cut.
pub fn prune_pictures() {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else { return };
    std::thread::spawn(move || {
        let removed = prune_in(&home.join(".cache/molcajete/jellyfin"), PICTURES_CAP, std::time::SystemTime::now());
        for path in &removed {
            crate::library::forget_tile_picture(path);
        }
        if !removed.is_empty() {
            eprintln!("molcajete: picture cache: {} old pictures removed", removed.len());
        }
    });
}

/// `prune_pictures` in `dir`, as of `now`; returns what it removed.
fn prune_in(dir: &std::path::Path, cap: u64, now: std::time::SystemTime) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut kept: Vec<(PathBuf, u64, std::time::SystemTime)> = Vec::new();
    let mut removed = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() || path.extension().is_none_or(|extension| extension != "jpg") {
            continue;
        }
        let at = meta.modified().unwrap_or(now);
        let idle = now.duration_since(at).unwrap_or_default();
        // "<owner>-<kind>-<width>": no tag in it.
        let untagged = path.file_stem().is_some_and(|stem| stem.to_string_lossy().split('-').count() == 3);
        // One that cannot be removed still counts against the cap.
        if untagged && idle > UNTAGGED_UNUSED && std::fs::remove_file(&path).is_ok() {
            removed.push(path);
        } else {
            kept.push((path, meta.len(), at));
        }
    }
    let mut total: u64 = kept.iter().map(|(_, len, _)| len).sum();
    kept.sort_by_key(|(_, _, at)| *at);
    for (path, len, _) in kept {
        if total <= cap {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total -= len;
            removed.push(path);
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{MediaShelf, encode, list, media, picture, picture_name, prune_in, searchable};

    /// Seconds in Jellyfin's ticks.
    fn ticks(seconds: u64) -> u64 {
        seconds * 10_000_000
    }

    #[test]
    fn what_is_started_is_not_next_too() {
        let of = |ids: &[&str]| ids.iter().map(|id| json!({ "Id": id })).collect::<Vec<_>>();
        assert_eq!(super::not_among(of(&["a", "b", "c"]), &of(&["b", "film"])), of(&["a", "c"]));
        assert_eq!(super::not_among(of(&["a"]), &[]), of(&["a"]));
    }

    #[test]
    fn an_episode_is_titled_by_its_show_and_says_which_one_it_is() {
        let item = json!({"Id": "e6", "Type": "Episode", "Name": "The Hero of the Village", "SeriesName": "Frieren", "ParentIndexNumber": 1, "IndexNumber": 6});
        let episode = media(&item, None, false).unwrap();
        assert_eq!(episode.title, "Frieren");
        assert_eq!(episode.line, "S1:E6  ·  The Hero of the Village");
        // Not its file's name, which is all there is at first.
        let item = json!({"Id": "e7", "Type": "Episode", "Name": "The.Apothecary.Diaries.S03E11.The.Banquet", "SeriesName": "The Apothecary Diaries", "ParentIndexNumber": 3, "IndexNumber": 11});
        assert_eq!(media(&item, None, false).unwrap().line, "S3:E11");
        let series = media(&json!({"Id": "s", "Type": "Series", "Name": "Frieren", "ProductionYear": 2023}), None, false).unwrap();
        assert_eq!((series.title.as_str(), series.line.as_str()), ("Frieren", "Series  ·  2023"));
        let season = |item| media(&item, None, false).map(|season| (season.title, season.line)).unwrap();
        let known = season(json!({"Id": "s2", "Type": "Season", "Name": "Season 2", "SeriesName": "Arcane", "ProductionYear": 2024}));
        assert_eq!(known, ("Arcane".into(), "Season 2  ·  2024".into()));
        assert_eq!(season(json!({"Id": "s3", "Type": "Season", "Name": "Season 3"})), ("Season 3".into(), String::new()));
        assert!(media(&json!({"Type": "Movie"}), None, false).is_none(), "no id, no tile");
    }

    #[test]
    fn something_stopped_part_way_shows_how_far_and_how_long_is_left() {
        let item = json!({"Id": "m", "Type": "Movie", "Name": "Film", "ProductionYear": 2016,
            "RunTimeTicks": ticks(2 * 3600), "UserData": {"PlaybackPositionTicks": ticks(30 * 60)}});
        let film = media(&item, None, false).unwrap();
        assert!((film.progress.unwrap() - 0.25).abs() < 1e-6);
        assert_eq!(film.line, "2016  ·  1h 30m left");
        assert_eq!(film.resume_ticks, ticks(30 * 60));
        // A series' own percentage counts watched episodes: not progress.
        let series = media(&json!({"Id": "s", "Type": "Series", "UserData": {"PlayedPercentage": 40.0}}), None, false).unwrap();
        assert_eq!(series.progress, None);
        // Watched to the end is not part way.
        let done = json!({"Id": "d", "Type": "Movie", "RunTimeTicks": ticks(60), "UserData": {"PlaybackPositionTicks": ticks(60), "PlayedPercentage": 100.0}});
        assert_eq!(media(&done, None, false).unwrap().progress, None);
    }

    #[test]
    fn a_tile_takes_the_wide_picture_first_then_a_backdrop_then_the_poster() {
        let art = |item: serde_json::Value| {
            let art = media(&item, None, false).unwrap().art;
            (art.tile.map(|(owner, kind, _)| (owner, kind)), art.hero.map(|(owner, kind, _)| (owner, kind)))
        };
        let thumb = json!({"Id": "a", "Type": "Movie", "ImageTags": {"Thumb": "t", "Primary": "p"}, "BackdropImageTags": ["b"]});
        assert_eq!(art(thumb), (Some(("a".into(), "Thumb")), Some(("a".into(), "Backdrop"))));
        let backdrop = json!({"Id": "a", "Type": "Movie", "ImageTags": {"Primary": "p"}, "BackdropImageTags": ["b"]});
        assert_eq!(art(backdrop).0, Some(("a".into(), "Backdrop")));
        let poster = json!({"Id": "a", "Type": "Movie", "ImageTags": {"Primary": "p"}});
        assert_eq!(art(poster), (Some(("a".into(), "Primary")), None));
        // An episode without its own wide picture borrows its show's.
        let episode = json!({"Id": "e", "Type": "Episode", "ParentThumbItemId": "show", "ParentThumbImageTag": "t",
            "ParentBackdropItemId": "show", "ParentBackdropImageTags": ["b"]});
        assert_eq!(art(episode), (Some(("show".into(), "Thumb")), Some(("show".into(), "Backdrop"))));
    }

    #[test]
    fn scrubbing_uses_the_smallest_preview_sheets() {
        let sheet = |width: u32| json!({"Width": width, "Height": width * 9 / 16, "TileWidth": 10, "TileHeight": 10, "ThumbnailCount": 120, "Interval": 10000});
        let item = json!({"Id": "a", "Type": "Movie", "Trickplay": {"source": {"640": sheet(640), "320": sheet(320)}},
            "Chapters": [{"StartPositionTicks": 0, "Name": "Opening"}, {"StartPositionTicks": ticks(90), "Name": "Part A"}]});
        let film = media(&item, None, false).unwrap();
        let trickplay = film.trickplay.unwrap();
        assert_eq!((trickplay.width, trickplay.tile_width, trickplay.count), (320, 320, 120));
        assert!((trickplay.interval - 10.).abs() < 1e-9);
        assert_eq!(film.chapters, [(0., "Opening".to_string()), (90., "Part A".to_string())]);
    }

    #[test]
    fn only_text_with_a_letter_or_digit_is_searched() {
        assert!(searchable("Pokémon") && searchable("2"));
        assert!(!searchable("") && !searchable("  -!? "));
    }

    #[test]
    fn the_cache_loses_old_untagged_copies_then_the_longest_unused() {
        let dir = std::env::temp_dir().join(format!("molcajete-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = std::time::SystemTime::now();
        let hours = |h: u64| now - std::time::Duration::from_secs(h * 3600);
        let file = |name: &str, len: usize, at: std::time::SystemTime| {
            let path = dir.join(name);
            std::fs::write(&path, vec![0u8; len]).unwrap();
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(at).unwrap();
        };
        file("a-Backdrop-1920.jpg", 10, hours(50)); // untagged, unused for over two days: goes
        file("b-Thumb-720.jpg", 10, hours(26)); // untagged, used yesterday: stays
        file("c-t1-Backdrop-1920.jpg", 100, hours(30)); // the longest unused: goes for the cap
        file("d-t2-Thumb-720.jpg", 100, hours(5));
        file("e-t3-Primary-480.jpg", 100, hours(1));
        file("notes.txt", 10, hours(100)); // not a picture: left alone
        let mut removed: Vec<String> =
            prune_in(&dir, 250, now).iter().map(|path| path.file_name().unwrap().to_string_lossy().into_owned()).collect();
        removed.sort();
        assert_eq!(removed, ["a-Backdrop-1920.jpg", "c-t1-Backdrop-1920.jpg"]);
        let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["b-Thumb-720.jpg", "d-t2-Thumb-720.jpg", "e-t3-Primary-480.jpg", "notes.txt"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_picture_is_kept_under_its_tag() {
        assert_eq!(picture_name("abc", "Backdrop", Some("4b76ce"), 1920), "abc-4b76ce-Backdrop-1920.jpg");
        // Another tag, another file: a changed picture is fetched again.
        assert_ne!(picture_name("abc", "Backdrop", Some("9f00aa"), 1920), picture_name("abc", "Backdrop", Some("4b76ce"), 1920));
        assert_eq!(picture_name("abc", "Backdrop", None, 1920), "abc-Backdrop-1920.jpg");
        assert_eq!(picture_name("abc", "Thumb", Some("../x"), 720), "abc-Thumb-720.jpg");
    }

    #[test]
    fn a_list_that_cannot_be_read_keeps_what_it_showed() {
        let movie = |id: &str| media(&json!({"Id": id, "Type": "Movie", "Name": id}), None, false).unwrap();
        let shelf = |name: &str, ids: &[&str]| MediaShelf { name: name.into(), items: ids.iter().map(|id| movie(id)).collect(), library: None };
        let names = |shelves: &[MediaShelf]| shelves.iter().map(|shelf| (shelf.name.clone(), shelf.items.iter().map(|m| m.id.clone()).collect::<Vec<_>>())).collect::<Vec<_>>();
        let previous = [shelf("Continue watching", &["a"]), shelf("Next up", &["b"]), shelf("Recently added", &["c"])];
        // Next up failed: the others are fresh, Next up as it was.
        let read = [
            ("Continue watching", Ok(vec![movie("a2")])),
            ("Next up", Err("json: expected value".to_string())),
            ("Recently added", Ok(vec![movie("c2")])),
        ];
        let merged = super::merge_lists(read, &previous).unwrap();
        assert_eq!(
            names(&merged),
            [("Continue watching".to_string(), vec!["a2".to_string()]), ("Next up".into(), vec!["b".into()]), ("Recently added".into(), vec!["c2".into()])]
        );
        // Nothing before to keep: left out.
        let read = [("Continue watching", Ok(vec![movie("a2")])), ("Next up", Err("x".to_string())), ("Recently added", Ok(vec![]))];
        assert_eq!(names(&super::merge_lists(read, &[]).unwrap()), [("Continue watching".to_string(), vec!["a2".to_string()])]);
        // None could be read: the first error, as before.
        let read = [("Continue watching", Err("timed out".to_string())), ("Next up", Err("x".to_string())), ("Recently added", Err("y".to_string()))];
        assert_eq!(super::merge_lists(read, &previous).err().as_deref(), Some("timed out"));
        // Signed out, said by any one of them, even with others read.
        let revoked = super::super::SIGNED_OUT.to_string();
        let read = [("Continue watching", Err("timed out".to_string())), ("Next up", Err(revoked.clone())), ("Recently added", Ok(vec![movie("c2")]))];
        assert_eq!(super::merge_lists(read, &previous).err(), Some(revoked));
    }

    #[test]
    fn only_a_whole_picture_is_kept() {
        let mut png = Vec::new();
        image::RgbImage::from_pixel(64, 36, image::Rgb([40, 90, 160]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        assert!(super::whole_picture(&png));
        assert!(!super::whole_picture(&png[..png.len() / 3]), "cut short");
        assert!(!super::whole_picture(b"<html>502 Bad Gateway</html>"));
        assert!(!super::whole_picture(b""));
    }

    #[test]
    fn something_with_no_name_is_still_called_something() {
        for item in [json!({"Id": "a", "Type": "Movie"}), json!({"Id": "a", "Type": "Movie", "Name": "  "}), json!({"Id": "a", "Type": "Movie", "Name": 42})] {
            assert_eq!(media(&item, None, false).unwrap().title, "Untitled", "{item}");
        }
    }

    #[test]
    fn bad_items_never_panic() {
        let sample = json!({
            "Id": "e6", "Type": "Episode", "Name": "The Hero of the Village", "SeriesName": "Frieren", "SeriesId": "s",
            "SeasonId": "s1", "ParentIndexNumber": 1, "IndexNumber": 6, "ProductionYear": 2023, "RunTimeTicks": 14_400_000_000u64,
            "UserData": {"PlaybackPositionTicks": 7_640_130_000u64, "PlayedPercentage": 53.0, "Played": false},
            "ImageTags": {"Thumb": "t", "Primary": "p"}, "BackdropImageTags": ["b"], "ParentThumbItemId": "show",
            "ParentThumbImageTag": "t", "Chapters": [{"StartPositionTicks": 0, "Name": "Opening"}],
            "Trickplay": {"x": {"320": {"Width": 320, "Height": 180, "TileWidth": 10, "TileHeight": 10, "ThumbnailCount": 400, "Interval": 10000}}},
        });
        for item in crate::fuzz::values(&sample) {
            for value in list(&item).iter().chain([&item]) {
                media(value, None, false);
            }
            list(&json!({ "Items": item }));
        }
        // Shelves remembered between starts, as read back from the cache.
        let shelf = MediaShelf { name: "Next up".into(), items: vec![media(&sample, None, false).unwrap()], library: None };
        let saved = serde_json::to_value(vec![shelf]).unwrap();
        for value in crate::fuzz::values(&saved) {
            let _ = serde_json::from_value::<Vec<MediaShelf>>(value);
        }
        for text in crate::fuzz::texts(&saved.to_string()) {
            let _ = serde_json::from_str::<Vec<MediaShelf>>(&text);
            searchable(&text);
            encode(&text);
        }
    }

    #[test]
    fn an_id_that_could_leave_the_cache_makes_no_tile_and_no_file() {
        let good = "c44023ab28dd496abd8bfea87dc06c11";
        assert!(media(&json!({"Id": good, "Type": "Movie"}), None, false).is_some());
        assert!(media(&json!({"Id": "0c419071-40d8-02bb-5843-0fed7e2cd79e", "Type": "Movie"}), None, false).is_some());
        for bad in ["../../.bashrc", "a/b", "x?api_key=1", "..", "", "a b", "é", &"a".repeat(65)] {
            assert!(media(&json!({"Id": bad, "Type": "Movie"}), None, false).is_none(), "{bad:?}");
            assert_eq!(picture(bad, "Primary", Some("t"), 480, None, true), None, "{bad:?}");
        }
        // A bad series or season id is dropped; the episode itself stays.
        let episode = media(&json!({"Id": good, "Type": "Episode", "SeriesId": "../s", "SeasonId": "s/1"}), None, false).unwrap();
        assert_eq!((episode.series_id, episode.season_id), (None, None));
    }
}
