//! What uses each drive's space: the Jellyfin libraries, downloads, Steam,
//! the home screen's pictures, and the rest ("System and other"), so the
//! parts add up to what the drive has used.
//!
//! Counting means walking every file in the media folders, which takes
//! a minute or more on a cold disk, so it runs on a thread of its own,
//! at low priority, and the last count is kept in memory and on disk. The
//! page shows the last count at once and asks for a new one when it is
//! more than a few minutes old.

use std::{
    collections::{HashMap, HashSet},
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use crate::{jellyfin, steam};

/// A count younger than this is not counted again.
const FRESH: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum What {
    Library,
    Downloads,
    Steam,
    Pictures,
}

/// One kind of thing on one drive.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Part {
    pub name: String,
    pub what: What,
    /// Where it was counted, for the row's small print.
    pub folders: Vec<String>,
    /// The drive it is on (`st_dev`).
    pub device: u64,
    pub bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Breakdown {
    pub parts: Vec<Part>,
    /// When it was counted, in seconds since 1970.
    pub counted: u64,
    /// The Jellyfin libraries and their folders, as last told by the
    /// server: used again when it cannot be asked.
    #[serde(default)]
    pub libraries: Vec<(String, Vec<PathBuf>)>,
}

impl Breakdown {
    /// The parts on one drive, in the order they were counted.
    pub fn on(&self, device: u64) -> Vec<&Part> {
        self.parts.iter().filter(|part| part.device == device && part.bytes > 0).collect()
    }
}

/// A thing to count: its name and the folders it lives in.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub name: String,
    pub what: What,
    pub folders: Vec<PathBuf>,
}

static LAST: Mutex<Option<Breakdown>> = Mutex::new(None);
static COUNTING: AtomicBool = AtomicBool::new(false);
/// Counts finished, so a page can tell when to read again.
static ROUNDS: AtomicU64 = AtomicU64::new(0);

pub fn rounds() -> u64 {
    ROUNDS.load(Ordering::SeqCst)
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

/// The last count, and whether a new one is running. Starts one when the
/// last is missing or old.
pub fn current() -> (Option<Breakdown>, bool) {
    let mut last = LAST.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if last.is_none() {
        *last = load();
    }
    let stale = last.as_ref().is_none_or(|breakdown| now().saturating_sub(breakdown.counted) > FRESH.as_secs());
    if stale && !COUNTING.swap(true, Ordering::SeqCst) {
        let previous = last.clone();
        let started = std::thread::Builder::new().name("storage-count".into()).spawn(move || {
            // Below everything else: this is bookkeeping, not urgent.
            unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 19) };
            let libraries = match jellyfin::Session::load().map(|session| jellyfin::library_folders(&session)) {
                Some(Ok(libraries)) => libraries,
                _ => previous.map(|previous| previous.libraries).unwrap_or_default(),
            };
            let breakdown = Breakdown { parts: count(&sources(&libraries)), counted: now(), libraries };
            save(&breakdown);
            *LAST.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(breakdown);
            COUNTING.store(false, Ordering::SeqCst);
            ROUNDS.fetch_add(1, Ordering::SeqCst);
        });
        if started.is_err() {
            COUNTING.store(false, Ordering::SeqCst);
        }
    }
    (last.clone(), COUNTING.load(Ordering::SeqCst))
}

pub(crate) fn cache_file() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state/molcajete/storage.json"))
}

fn load() -> Option<Breakdown> {
    serde_json::from_str(&fs::read_to_string(cache_file()?).ok()?).ok()
}

fn save(breakdown: &Breakdown) {
    let Some(path) = cache_file() else { return };
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(text) = serde_json::to_string(breakdown) {
        let _ = crate::library::write_cache(&path, |temp| fs::write(temp, text));
    }
}

/// What to count on this machine, in the order it is counted: a file
/// reachable from two places counts for the first (a download hard-linked
/// into a library is the library's).
pub fn sources(libraries: &[(String, Vec<PathBuf>)]) -> Vec<Source> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mounts = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let mut sources: Vec<Source> =
        libraries.iter().map(|(name, folders)| Source { name: name.clone(), what: What::Library, folders: folders.clone() }).collect();
    let mut downloads: Vec<PathBuf> = home.iter().map(|home| home.join("Downloads")).collect();
    for folder in libraries.iter().flat_map(|(_, folders)| folders) {
        downloads.extend(downloads_beside(folder, &mounts));
    }
    let mut once = HashSet::new();
    downloads.retain(|path| once.insert(path.clone()));
    sources.push(Source { name: "Downloads".into(), what: What::Downloads, folders: downloads });
    sources.push(Source { name: "Steam games".into(), what: What::Steam, folders: steam_folders() });
    if let Some(home) = &home {
        sources.push(Source { name: "Pictures kept by the home screen".into(), what: What::Pictures, folders: vec![home.join(".cache/molcajete")] });
    }
    sources
}

/// A "downloads" folder next to a library's folder, where the *arr apps and
/// download clients usually keep theirs (`/srv/media/downloads` beside
/// `/srv/media/movies`). A library folder that is a bind mount is looked
/// beside at its real place too.
fn downloads_beside(folder: &Path, mounts: &str) -> Vec<PathBuf> {
    let mut places = vec![folder.to_path_buf()];
    places.extend(bind_source(folder, mounts));
    places
        .iter()
        .filter_map(|place| place.parent())
        .flat_map(|parent| ["downloads", "Downloads"].map(|name| parent.join(name)))
        .filter(|path| path.is_dir())
        .collect()
}

/// Where a bind mount's folder really is, from `/proc/self/mountinfo`: the
/// line mounted at `folder` names the folder inside its filesystem, and the
/// line that mounts that filesystem's top says where that is.
pub fn bind_source(folder: &Path, mountinfo: &str) -> Option<PathBuf> {
    // id parent major:minor root mountpoint ...
    let lines: Vec<Vec<&str>> = mountinfo.lines().map(|line| line.split(' ').collect()).filter(|fields: &Vec<&str>| fields.len() > 4).collect();
    let target = folder.to_str()?;
    let mount = lines.iter().rev().find(|fields| fields[4] == target)?;
    if mount[3] == "/" {
        return None;
    }
    let top = lines.iter().find(|fields| fields[2] == mount[2] && fields[3] == "/")?;
    let inside = mount[3].trim_start_matches('/');
    Some(Path::new(top[4]).join(inside))
}

/// Steam's own folder (the client, its games, Proton prefixes and shader
/// caches) and the game folders of any other Steam libraries.
fn steam_folders() -> Vec<PathBuf> {
    let Some(root) = steam::root() else { return Vec::new() };
    let vdf = steam::Vdf::parse(&fs::read_to_string(root.join("steamapps/libraryfolders.vdf")).unwrap_or_default());
    let others = steam::library_folders(&vdf).into_iter().filter(|path| *path != root).map(|path| path.join("steamapps"));
    std::iter::once(root.clone()).chain(others).collect()
}

/// Counts what each source takes on disk (allocated blocks, as `du` and
/// `df` count), split by drive. A folder or hard-linked file reached twice
/// counts once.
pub fn count(sources: &[Source]) -> Vec<Part> {
    let mut seen: HashSet<(u64, u64)> = HashSet::new();
    let mut parts = Vec::new();
    for source in sources {
        let mut by_device: HashMap<u64, u64> = HashMap::new();
        let mut counted_in: Vec<String> = Vec::new();
        for folder in &source.folders {
            if walk(folder, &mut seen, &mut |device, bytes| *by_device.entry(device).or_default() += bytes) {
                counted_in.push(folder.display().to_string());
            }
        }
        let mut devices: Vec<(u64, u64)> = by_device.into_iter().collect();
        devices.sort();
        for (device, bytes) in devices {
            parts.push(Part { name: source.name.clone(), what: source.what, folders: counted_in.clone(), device, bytes });
        }
    }
    parts
}

/// Adds up a folder without following links. False if it is not a folder,
/// or was already counted.
fn walk(folder: &Path, seen: &mut HashSet<(u64, u64)>, add: &mut dyn FnMut(u64, u64)) -> bool {
    let Ok(meta) = fs::metadata(folder) else { return false };
    if !meta.is_dir() || !seen.insert((meta.dev(), meta.ino())) {
        return false;
    }
    add(meta.dev(), meta.blocks() * 512);
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            let id = (meta.dev(), meta.ino());
            if meta.is_dir() {
                if seen.insert(id) {
                    add(meta.dev(), meta.blocks() * 512);
                    stack.push(entry.path());
                }
            } else if meta.nlink() <= 1 || seen.insert(id) {
                add(meta.dev(), meta.blocks() * 512);
            }
        }
    }
    true
}

/// Each part's colour, Catppuccin Mocha: libraries in blues and purples,
/// then one each for downloads, Steam and pictures. "System and other" is
/// grey (`OTHER`).
pub fn color(what: What, index: usize) -> u32 {
    const LIBRARIES: [u32; 5] = [0x89b4fa, 0xcba6f7, 0x74c7ec, 0xf5c2e7, 0xb4befe];
    match what {
        What::Library => LIBRARIES[index % LIBRARIES.len()],
        What::Downloads => 0xfab387,
        What::Steam => 0xa6e3a1,
        What::Pictures => 0xf9e2af,
    }
}

pub const OTHER: u32 = 0x7f849c;

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTINFO: &str = "\
22 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw
24 22 0:21 / /proc rw,nosuid shared:5 - proc proc rw
61 22 259:2 /srv/media/movies /data/movies rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw
62 22 259:2 /srv/media/shows /data/tvshows rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw
";

    #[test]
    fn bind_mounts_lead_back_to_their_folder() {
        assert_eq!(bind_source(Path::new("/data/movies"), MOUNTINFO), Some(PathBuf::from("/srv/media/movies")));
        assert_eq!(bind_source(Path::new("/data/tvshows"), MOUNTINFO), Some(PathBuf::from("/srv/media/shows")));
        // A plain folder and a filesystem's own top are where they are.
        assert_eq!(bind_source(Path::new("/srv/media/movies"), MOUNTINFO), None);
        assert_eq!(bind_source(Path::new("/"), MOUNTINFO), None);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("molcajete-storage-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn counts_each_file_once() {
        let dir = scratch("once");
        fs::create_dir_all(dir.join("media/movies")).unwrap();
        fs::create_dir_all(dir.join("media/downloads/complete")).unwrap();
        fs::write(dir.join("media/movies/film.mkv"), vec![1u8; 200_000]).unwrap();
        // The download client's copy is a hard link to the library's file.
        fs::hard_link(dir.join("media/movies/film.mkv"), dir.join("media/downloads/complete/film.mkv")).unwrap();
        fs::write(dir.join("media/downloads/complete/other.part"), vec![1u8; 100_000]).unwrap();
        let sources = [
            Source { name: "Movies".into(), what: What::Library, folders: vec![dir.join("media/movies")] },
            Source { name: "Downloads".into(), what: What::Downloads, folders: vec![dir.join("media/downloads"), dir.join("media/downloads/complete")] },
            Source { name: "Steam games".into(), what: What::Steam, folders: vec![dir.join("no-steam")] },
        ];
        let parts = count(&sources);
        assert_eq!(parts.len(), 2, "{parts:?}");
        let movies = &parts[0];
        let downloads = &parts[1];
        assert_eq!(movies.name, "Movies");
        // Blocks, not lengths, so at least the file, a little more for the folder.
        assert!((200_000..240_000).contains(&movies.bytes), "{}", movies.bytes);
        // Only the file that is not also in the library.
        assert!((100_000..150_000).contains(&downloads.bytes), "{}", downloads.bytes);
        // The nested folder was counted with its parent, not again.
        assert_eq!(downloads.folders.len(), 1);
        let device = movies.device;
        let breakdown = Breakdown { parts, counted: 0, libraries: Vec::new() };
        assert_eq!(breakdown.on(device).len(), 2);
        assert!(breakdown.on(u64::MAX).is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn finds_downloads_beside_a_library() {
        let dir = scratch("beside");
        fs::create_dir_all(dir.join("media/movies")).unwrap();
        fs::create_dir_all(dir.join("media/downloads")).unwrap();
        assert_eq!(downloads_beside(&dir.join("media/movies"), ""), vec![dir.join("media/downloads")]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_bad_mountinfo_never_panics() {
        for text in crate::fuzz::texts(MOUNTINFO) {
            bind_source(Path::new("/srv/media"), &text);
            bind_source(Path::new("/"), &text);
            bind_source(Path::new(""), &text);
        }
    }
}
