//! The trash for the Jellyfin libraries. A movie, a show, one of its
//! seasons or one episode goes in from its details page; Downloads > Trash
//! puts it back as it was or deletes it now, and anything left in for
//! `KEEP` is deleted on its own.
//!
//! Putting something in moves its files (pick.rs) into `.trash` in the
//! library folder they are in. That is a rename on the same drive, so it is
//! instant whatever the size, and nothing is lost until the trash is
//! emptied. A `.ignore` file in `.trash` keeps Jellyfin from listing it.
//! Sonarr or Radarr stop watching for what went in, or they would download
//! it again; taking it out puts that back (arr.rs).
//!
//! Each thing in the trash is a folder of its own, `.trash/<id>/`:
//! `entry.json` says what it is and where every file came from, and the
//! files are in `files/<n>/`. The entry is written before anything moves,
//! so a move cut short (a crash, the power) can still be put back.

use std::{
    io::Write,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

pub mod arr;
mod jobs;
pub mod pick;

pub use jobs::{Ask, delete_now, put_away, take_out, throw_away};

pub use arr::Held;

/// How long something stays in the trash before it is deleted.
pub const KEEP: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// How often the trash is looked through for what has been in too long.
const SWEEP_EVERY: Duration = Duration::from_secs(60 * 60);
/// The trash folder's name in each library folder.
pub const FOLDER: &str = ".trash";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Movie,
    Show,
    Season,
    Episode,
}

/// A file or folder in the trash: where it was, and where it is now
/// (relative to its entry's folder).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Moved {
    pub from: PathBuf,
    pub stored: PathBuf,
}

/// One thing in the trash.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub kind: Kind,
    /// The show's or movie's name.
    pub title: String,
    /// Which part of it, for a season or episode ("Season 2", "S1:E5 ·
    /// Pilot"); empty for a whole show or movie.
    pub part: String,
    /// When it went in, in seconds since 1970.
    pub trashed: u64,
    pub bytes: u64,
    pub files: Vec<Moved>,
    #[serde(default)]
    pub held: Held,
    /// Its picture, kept in the entry's folder (the picture cache is
    /// trimmed, the trash is not).
    #[serde(default)]
    pub picture: Option<String>,
    /// The Jellyfin item to look through again when it comes back (its
    /// show, or its library).
    #[serde(default)]
    pub refresh: Option<String>,
    /// The entry's folder: where it was read from, not saved.
    #[serde(skip)]
    pub folder: PathBuf,
}

impl Entry {
    /// When it will be deleted on its own.
    pub fn deleted_at(&self) -> u64 {
        self.trashed + KEEP.as_secs()
    }

    /// Whole days left before it is deleted on its own, as of `now`.
    pub fn days_left(&self, now: u64) -> u64 {
        self.deleted_at().saturating_sub(now).div_ceil(24 * 60 * 60)
    }

    /// Its picture's file, when it has one.
    pub fn picture_file(&self) -> Option<PathBuf> {
        self.picture.as_ref().map(|name| self.folder.join(name))
    }

    /// "Breaking Bad · Season 2", or the name alone for a whole thing.
    pub fn name(&self) -> String {
        // "S3:E10 · Episode 10" is an episode from before it had a name.
        let unnamed = |piece: &str| piece.strip_prefix("Episode ").is_some_and(|number| self.part.starts_with('S') && self.part.contains(&format!(":E{number}  ·")));
        let part = self.part.split("  ·  ").filter(|piece| !piece.is_empty() && !unnamed(piece));
        std::iter::once(self.title.as_str()).chain(part).collect::<Vec<_>>().join("  ·  ")
    }
}

/// What to put in the trash, as read from Jellyfin.
#[derive(Clone, Debug)]
pub struct Target {
    pub kind: Kind,
    pub title: String,
    pub part: String,
    /// A season's number, or an episode's season's.
    pub season: Option<u64>,
    pub library: PathBuf,
    pub paths: Vec<PathBuf>,
    pub picture: Option<PathBuf>,
    pub refresh: Option<String>,
    /// Whether Sonarr or Radarr stop watching for it. Not when it is set
    /// aside for another version of itself.
    pub hold: bool,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

/// Whether a path is inside a trash folder (never put in twice, never
/// picked from it).
pub fn in_trash(path: &Path) -> bool {
    path.components().any(|part| part.as_os_str() == FOLDER)
}

// --- Where the trash folders are ----------------------------------------------

fn places_file() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("MOLCAJETE_TRASH_PLACES") {
        return Some(PathBuf::from(path));
    }
    Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state/molcajete/trash-places.json"))
}

/// Every trash folder there has been, so the trash can be listed and swept
/// without asking Jellyfin where the libraries are.
pub fn places() -> Vec<PathBuf> {
    places_file().and_then(|file| std::fs::read_to_string(file).ok()).and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

fn remember_place(place: &Path) -> Result<(), String> {
    // One change to the list at a time.
    static CHANGING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _changing = CHANGING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut known = places();
    if known.iter().any(|known| known == place) {
        return Ok(());
    }
    known.push(place.to_path_buf());
    let file = places_file().ok_or("no home folder")?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    }
    let text = serde_json::to_string_pretty(&known).map_err(|error| error.to_string())?;
    crate::library::write_atomic(&file, |temp| std::fs::write(temp, text.as_bytes())).map_err(|error| error.to_string())
}

/// Whether `path` is a folder itself, not a link to one: a trash folder or
/// entry that is a link could point anywhere, and is never used.
fn real_folder(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// The trash folder in `library`, made (with its `.ignore`) when missing.
fn trash_in(library: &Path) -> Result<PathBuf, String> {
    let place = library.join(FOLDER);
    std::fs::create_dir_all(&place).map_err(|error| format!("Could not make the trash folder: {error}"))?;
    if !real_folder(&place) {
        return Err(format!("{} is not a folder", place.display()));
    }
    let ignore = place.join(".ignore");
    if !ignore.exists() {
        std::fs::write(&ignore, b"").map_err(|error| format!("Could not make the trash folder: {error}"))?;
    }
    remember_place(&place)?;
    Ok(place)
}

// --- Reading -------------------------------------------------------------------

fn read_entry(folder: &Path) -> Option<Entry> {
    let mut entry: Entry = serde_json::from_str(&std::fs::read_to_string(folder.join("entry.json")).ok()?).ok()?;
    entry.folder = folder.to_path_buf();
    Some(entry)
}

/// Everything in these trash folders, the newest first.
pub fn list_in(places: &[PathBuf]) -> Vec<Entry> {
    let mut entries: Vec<Entry> = places
        .iter()
        .filter(|place| real_folder(place))
        .flat_map(|place| std::fs::read_dir(place).into_iter().flatten().flatten())
        .map(|item| item.path())
        .filter(|folder| real_folder(folder))
        .filter_map(|folder| read_entry(&folder))
        .collect();
    entries.sort_by(|a, b| b.trashed.cmp(&a.trashed).then_with(|| a.folder.cmp(&b.folder)));
    entries
}

pub fn list() -> Vec<Entry> {
    list_in(&places())
}

fn save(entry: &Entry) -> Result<(), String> {
    let text = serde_json::to_string_pretty(entry).map_err(|error| error.to_string())?;
    crate::library::write_atomic(&entry.folder.join("entry.json"), |temp| std::fs::File::create(temp)?.write_all(text.as_bytes()))
        .map_err(|error| format!("Could not write the trash entry: {error}"))
}

// --- Moving ----------------------------------------------------------------------

/// Space it takes on the drive, counting each file once.
pub fn size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return 0 };
    if meta.is_dir() {
        std::fs::read_dir(path).into_iter().flatten().flatten().map(|entry| size(&entry.path())).sum::<u64>() + meta.blocks() * 512
    } else {
        meta.blocks() * 512
    }
}

fn writable(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
    // SAFETY: a valid C string, and access only reads it.
    unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
}

/// The first folder in the way of moving `path` now and deleting it later:
/// its own folder must be writable, and so must every folder in it (moving
/// a folder rewrites its `..`; deleting empties each one).
fn blocked(path: &Path) -> Option<PathBuf> {
    fn folders(path: &Path, found: &mut Vec<PathBuf>) {
        if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) {
            found.push(path.to_path_buf());
            for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
                folders(&entry.path(), found);
            }
        }
    }
    let mut check: Vec<PathBuf> = path.parent().map(Path::to_path_buf).into_iter().collect();
    folders(path, &mut check);
    check.into_iter().find(|folder| !writable(folder))
}

/// One change to the trash at a time (putting in, taking out, deleting, the
/// sweep), so none acts on an entry another is halfway through.
fn busy() -> std::sync::MutexGuard<'static, ()> {
    static BUSY: std::sync::Mutex<()> = std::sync::Mutex::new(());
    BUSY.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Renames `from` to `to`, failing (`AlreadyExists`) rather than replacing
/// anything that is there, even something that arrived a moment ago.
fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c = |path: &Path| std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput));
    let (from, to) = (c(from)?, c(to)?);
    // SAFETY: two valid C strings, read only.
    let done = unsafe { libc::renameat2(libc::AT_FDCWD, from.as_ptr(), libc::AT_FDCWD, to.as_ptr(), libc::RENAME_NOREPLACE) };
    if done == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// Whether any folder between `library` and `path` is a link: putting a
/// file back through one would put it somewhere else entirely.
fn through_link(path: &Path, library: &Path) -> bool {
    path.ancestors().skip(1).take_while(|folder| folder.starts_with(library) && *folder != library).any(|folder| {
        std::fs::symlink_metadata(folder).is_ok_and(|meta| meta.file_type().is_symlink())
    })
}

/// Moves `from` to `to` (in `library`); where `to` is already a folder,
/// moves what is in `from` into it, one by one. What is already there stays,
/// and what could not be moved for that is returned (left where it was).
fn merge(from: &Path, to: &Path, library: &Path, left: &mut Vec<PathBuf>) -> std::io::Result<()> {
    if through_link(to, library) {
        left.push(from.to_path_buf());
        return Ok(());
    }
    match std::fs::symlink_metadata(to) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)?;
            }
            match rename_new(from, to) {
                // Something arrived there just now: it stays.
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    left.push(from.to_path_buf());
                    Ok(())
                }
                other => other,
            }
        }
        Err(error) => Err(error),
        Ok(there) if there.is_dir() && std::fs::symlink_metadata(from)?.is_dir() => {
            for entry in std::fs::read_dir(from)?.flatten() {
                merge(&entry.path(), &to.join(entry.file_name()), library, left)?;
            }
            // Gone only if all of it went.
            let _ = std::fs::remove_dir(from);
            Ok(())
        }
        Ok(_) => {
            left.push(from.to_path_buf());
            Ok(())
        }
    }
}

fn fresh_id(now: u64) -> String {
    let noise = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.subsec_nanos()) ^ std::process::id().rotate_left(16);
    format!("{now}-{noise:08x}")
}

/// Puts `target` in the trash: Sonarr or Radarr stop watching for it, then
/// its files move. Either all of it goes in or, as far as it can be undone,
/// nothing does.
pub fn put(target: &Target, sonarr: &crate::requests::servers::Server, radarr: &crate::requests::servers::Server) -> Result<Entry, String> {
    let _hold = crate::update::hold();
    if target.paths.is_empty() {
        return Err("There are no files for it on this machine".into());
    }
    let _busy = busy();
    for path in &target.paths {
        if !path.starts_with(&target.library) || path == &target.library || in_trash(path) || std::fs::symlink_metadata(path).is_err() {
            return Err(format!("{} is not in the library folder", path.display()));
        }
        if let Some(folder) = blocked(path) {
            return Err(format!("This user cannot change {}", folder.display()));
        }
    }
    let place = trash_in(&target.library)?;
    let device = std::fs::metadata(&place).map_err(|error| error.to_string())?.dev();
    if target.paths.iter().any(|path| std::fs::symlink_metadata(path).is_ok_and(|meta| meta.dev() != device)) {
        return Err("Its files are on another drive than the library folder".into());
    }
    let trashed = now();
    let folder = place.join(fresh_id(trashed));
    std::fs::create_dir(&folder).map_err(|error| format!("Could not make the trash entry: {error}"))?;
    let picture = target.picture.as_ref().and_then(|picture| std::fs::copy(picture, folder.join("picture.jpg")).ok()).map(|_| "picture.jpg".to_string());
    let files: Vec<Moved> = target
        .paths
        .iter()
        .enumerate()
        .map(|(n, path)| Moved { from: path.clone(), stored: Path::new("files").join(n.to_string()).join(path.file_name().unwrap_or_default()) })
        .collect();
    let mut entry = Entry {
        kind: target.kind,
        title: target.title.clone(),
        part: target.part.clone(),
        trashed,
        bytes: target.paths.iter().map(|path| size(path)).sum(),
        files,
        held: Held::Nothing,
        picture,
        refresh: target.refresh.clone(),
        folder,
    };
    let give_up = |entry: &Entry, error: String| {
        let _ = std::fs::remove_dir_all(&entry.folder);
        Err(error)
    };
    // What Sonarr or Radarr is watching for, asked before anything changes.
    let planned = if target.hold { arr::plan(target.kind, target.season, &target.paths, sonarr, radarr) } else { Ok(Held::Nothing) };
    entry.held = match planned {
        Ok(held) => held,
        Err(error) => return give_up(&entry, format!("{error}. Nothing was moved")),
    };
    // Written before anything changes, so whatever happens next can be undone.
    if let Err(error) = save(&entry) {
        return give_up(&entry, error);
    }
    if let Err(error) = arr::hold(&entry.held, sonarr, radarr) {
        // Turning back on what was on is harmless for what never went off.
        // If even that fails, the entry stays: "Put it back" tries again.
        if arr::release(&entry.held, sonarr, radarr).is_err() {
            return Err(format!("{error}. Nothing was moved; Put it back in Downloads > Trash once it answers"));
        }
        return give_up(&entry, format!("{error}. Nothing was moved"));
    }
    for (done, moved) in entry.files.iter().enumerate() {
        let to = entry.folder.join(&moved.stored);
        let result = to.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| rename_new(&moved.from, &to));
        if let Err(error) = result {
            // Back where they were, as if it never happened, but never over
            // something that has appeared in their place meanwhile.
            let stuck = entry.files[..done].iter().filter(|earlier| rename_new(&entry.folder.join(&earlier.stored), &earlier.from).is_err()).count();
            if stuck > 0 {
                // Those stay in the trash, with the entry that says where they go.
                arr::rescan(&entry.held, sonarr, radarr);
                return Err(format!("Could not move {}: {error}. Part of it is in the trash; put it back from there", moved.from.display()));
            }
            let _ = arr::release(&entry.held, sonarr, radarr);
            return give_up(&entry, format!("Could not move {}: {error}", moved.from.display()));
        }
    }
    arr::rescan(&entry.held, sonarr, radarr);
    Ok(entry)
}

/// What taking something out of the trash did.
#[derive(Debug, PartialEq)]
pub struct Restored {
    /// Where its files went back to.
    pub paths: Vec<PathBuf>,
    /// Files left in the trash because something was already in their place.
    pub left: usize,
}

/// Puts an entry's files back where they were, merging into folders made
/// since, and has Sonarr or Radarr watch for it again. Files whose place
/// has been taken (downloaded again since) stay in the trash.
pub fn restore(entry: &Entry, sonarr: &crate::requests::servers::Server, radarr: &crate::requests::servers::Server) -> Result<Restored, String> {
    let _hold = crate::update::hold();
    let _busy = busy();
    // As it is now: the sweep or another job may have changed it.
    let entry = &current(entry)?;
    let library = entry.folder.parent().and_then(Path::parent).ok_or("That is not in the trash")?.to_path_buf();
    let mut left = Vec::new();
    let mut paths = Vec::new();
    for moved in &entry.files {
        let stored = entry.folder.join(&moved.stored);
        if std::fs::symlink_metadata(&stored).is_err() {
            continue;
        }
        if !moved.from.starts_with(&library) {
            left.push(stored);
            continue;
        }
        let before = left.len();
        merge(&stored, &moved.from, &library, &mut left).map_err(|error| format!("Could not put back {}: {error}", moved.from.display()))?;
        if left.len() == before || moved.from.is_dir() {
            paths.push(moved.from.clone());
        }
    }
    arr::release(&entry.held, sonarr, radarr)?;
    arr::rescan(&entry.held, sonarr, radarr);
    if left.is_empty() {
        let _ = std::fs::remove_dir_all(&entry.folder);
    } else {
        // What is left stays, owing nothing more to Sonarr or Radarr.
        let mut rest = entry.clone();
        rest.held = Held::Nothing;
        rest.files.retain(|moved| std::fs::symlink_metadata(entry.folder.join(&moved.stored)).is_ok());
        rest.bytes = rest.files.iter().map(|moved| size(&entry.folder.join(&moved.stored))).sum();
        save(&rest)?;
    }
    Ok(Restored { paths, left: left.len() })
}

/// The entry as it is on the disk now, if it is still a real entry in a
/// real trash folder.
fn current(entry: &Entry) -> Result<Entry, String> {
    let place = entry.folder.parent().filter(|place| place.file_name().is_some_and(|name| name == FOLDER));
    match place {
        Some(place) if real_folder(place) => match std::fs::symlink_metadata(&entry.folder) {
            Ok(meta) if meta.is_dir() => read_entry(&entry.folder).ok_or_else(|| "It is no longer in the trash".to_string()),
            Ok(_) => Err("That is not in the trash".into()),
            Err(_) => Err("It is no longer in the trash".into()),
        },
        _ => Err("That is not in the trash".into()),
    }
}

fn delete_now_locked(entry: &Entry) -> Result<(), String> {
    let entry = current(entry)?;
    std::fs::remove_dir_all(&entry.folder).map_err(|error| format!("Could not delete {}: {error}", entry.name()))
}

/// Deletes an entry and its files for good.
pub fn delete(entry: &Entry) -> Result<(), String> {
    let _hold = crate::update::hold();
    let _busy = busy();
    delete_now_locked(entry)
}

/// Deletes what has been in the trash for `KEEP`, as of `now`; what it
/// deleted.
pub fn sweep(places: &[PathBuf], now: u64) -> Vec<Entry> {
    let _busy = busy();
    list_in(places).into_iter().filter(|entry| entry.deleted_at() <= now).filter(|entry| delete_now_locked(entry).is_ok()).collect()
}

/// Sweeps the trash now and every hour, on a thread of its own. Not in a
/// test copy, which must leave the real trash alone.
pub fn start_sweeping() {
    if crate::test_copy() {
        return;
    }
    let _ = std::thread::Builder::new().name("trash-sweep".into()).spawn(|| {
        loop {
            for entry in sweep(&places(), now()) {
                eprintln!("molcajete: trash: deleted {} after {} days", entry.name(), KEEP.as_secs() / 86400);
            }
            std::thread::sleep(SWEEP_EVERY);
        }
    });
}

#[cfg(test)]
mod tests;
