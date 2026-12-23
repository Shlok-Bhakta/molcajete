//! What to move for each kind of thing: a whole folder when the thing has
//! one to itself, else its files and the files named after them (subtitles,
//! .nfo, pictures, `-trailer`s). Never a library's own folder, nor anything
//! outside one.

use std::path::{Path, PathBuf};

use super::Kind;

/// Endings of the files Jellyfin plays, to tell whether a movie's folder
/// holds another movie too.
const VIDEO: [&str; 28] = [
    "mkv", "mp4", "m4v", "avi", "mov", "ts", "m2ts", "mts", "webm", "wmv", "mpg", "mpeg", "m2v", "flv", "f4v", "iso", "strm", "ogv", "ogm", "ogg", "3gp", "vob",
    "divx", "rmvb", "rm", "mk3d", "wtv", "dvr-ms",
];

/// The library folder `path` is in, when it is strictly inside one.
pub fn library_of<'a>(path: &Path, libraries: &'a [PathBuf]) -> Option<&'a PathBuf> {
    libraries.iter().filter(|library| path != library.as_path() && path.starts_with(library)).max_by_key(|library| library.as_os_str().len())
}

fn is_video(path: &Path) -> bool {
    path.extension().and_then(|extension| extension.to_str()).is_some_and(|extension| VIDEO.contains(&extension.to_ascii_lowercase().as_str()))
}

/// What Jellyfin calls a film's or episode's own extras when named
/// `<stem>-<kind>.<video>`.
const EXTRAS: [&str; 12] = ["trailer", "sample", "featurette", "behindthescenes", "deleted", "deletedscene", "interview", "scene", "short", "clip", "extra", "other"];

/// Folders inside a film's folder that hold its own extras.
const EXTRA_FOLDERS: [&str; 12] = [
    "extras", "trailers", "featurettes", "behind the scenes", "deleted scenes", "interviews", "scenes", "shorts", "samples", "clips", "other", "subs",
];

/// Whether `rest`, what follows a file's stem in a name beside it, makes
/// that file the first's own: any file but a video (`.en.srt`, `.nfo`,
/// `-thumb.jpg`), and a video only as one of its extras, in any of
/// Jellyfin's spellings (`-trailer.mkv`, `.trailer.mkv`, `_sample.mkv`,
/// ` trailer.mkv`). `Film-Other Film.mkv` is another film.
fn own_rest(rest: &str, video: bool) -> bool {
    if !video {
        return rest.starts_with('.') || rest.starts_with('-');
    }
    let Some(tail) = rest.strip_prefix(['-', '.', '_', ' ']) else { return false };
    let kind = tail.rsplit_once('.').map_or(tail, |(kind, _)| kind).to_ascii_lowercase();
    EXTRAS.contains(&kind.as_str())
}

/// The files next to `file` named after it (`own_rest`). `S01E1` is not the
/// stem of `S01E10`: the stem must be followed by a dot or a dash.
pub fn sidecars(file: &Path) -> Vec<PathBuf> {
    let (Some(folder), Some(stem)) = (file.parent(), file.file_stem().and_then(|stem| stem.to_str())) else { return Vec::new() };
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| !kind.is_dir()))
        .map(|entry| entry.path())
        .filter(|path| path != file)
        .filter(|path| path.file_name().and_then(|name| name.to_str()).and_then(|name| name.strip_prefix(stem)).is_some_and(|rest| own_rest(rest, is_video(path))))
        .collect();
    found.sort();
    found
}

/// Whether `file`'s folder holds no other film: no video beside it but its
/// own extras, and none in folders inside it but its extras folders.
fn alone_in_folder(file: &Path) -> bool {
    // A folder that cannot be read may hold another film: not alone.
    fn no_videos(folder: &Path) -> bool {
        let Ok(entries) = std::fs::read_dir(folder) else { return false };
        entries.map(|entry| entry.map(|entry| entry.path())).all(|path| {
            let Ok(path) = path else { return false };
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_dir() => no_videos(&path),
                Ok(_) => !is_video(&path),
                Err(_) => false,
            }
        })
    }
    let Some(folder) = file.parent() else { return false };
    let Ok(entries) = std::fs::read_dir(folder) else { return false };
    let own = sidecars(file);
    entries.flatten().map(|entry| entry.path()).filter(|path| path != file).all(|path| {
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("").to_ascii_lowercase();
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => EXTRA_FOLDERS.contains(&name.as_str()) || no_videos(&path),
            _ => !is_video(&path) || own.contains(&path),
        }
    })
}

/// Files with the files named after them, each once.
fn with_sidecars(files: &[PathBuf]) -> Vec<PathBuf> {
    let mut all = Vec::new();
    for file in files {
        for path in std::iter::once(file.clone()).chain(sidecars(file)) {
            if !all.contains(&path) {
                all.push(path);
            }
        }
    }
    all
}

/// What to move for this thing, and the library folder it is in. `path` is
/// the item's own (a movie's or episode's file, a season's or show's
/// folder), `versions` every file of a movie or episode, `episodes` every
/// episode file of a season or show and then those of other seasons beside a
/// season's, `series` a season's show folder.
pub fn pick(kind: Kind, path: Option<&Path>, versions: &[PathBuf], [episodes, strays]: [&[PathBuf]; 2], series: Option<&Path>, libraries: &[PathBuf]) -> Result<(PathBuf, Vec<PathBuf>), String> {
    let first = path.map(Path::to_path_buf).or_else(|| versions.first().cloned()).or_else(|| episodes.first().cloned()).ok_or("Jellyfin does not say where its files are")?;
    let library = library_of(&first, libraries).ok_or("Its files are not in one of the library folders")?.clone();
    let folder_to_itself = |folder: &Path| folder != library.as_path() && folder.starts_with(&library);
    let chosen: Vec<PathBuf> = match kind {
        Kind::Show => match path {
            Some(folder) if folder.is_dir() && folder_to_itself(folder) => vec![folder.to_path_buf()],
            _ => with_sidecars(episodes),
        },
        Kind::Season => match (path, series) {
            // A season folder of its own; not the show's folder, which a
            // show with no season folders gives as each season's, nor one
            // with another season's episodes or a special in it.
            (Some(folder), Some(series))
                if folder.is_dir()
                    && folder != series
                    && folder.starts_with(series)
                    && folder_to_itself(folder)
                    && !strays.iter().any(|stray| stray.starts_with(folder)) =>
            {
                // And its episodes that are in another folder.
                let others: Vec<PathBuf> = episodes.iter().filter(|episode| !episode.starts_with(folder)).cloned().collect();
                std::iter::once(folder.to_path_buf()).chain(with_sidecars(&others)).collect()
            }
            _ => with_sidecars(episodes),
        },
        Kind::Movie => match path {
            // A disc's folder.
            Some(folder) if folder.is_dir() && folder_to_itself(folder) => vec![folder.to_path_buf()],
            Some(file) if file.parent().is_some_and(folder_to_itself) && alone_in_folder(file) => vec![file.parent().unwrap_or(file).to_path_buf()],
            _ => with_sidecars(versions),
        },
        Kind::Episode => with_sidecars(versions),
    };
    let chosen = outermost(chosen);
    if chosen.is_empty() {
        return Err("There are no files for it on this machine".into());
    }
    // Never a library's folder, nor a folder with one inside it (libraries
    // can nest).
    // Compared as written and as resolved, for a library reached by a link.
    let resolved = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let holds = |path: &Path, library: &Path| library.starts_with(path) || resolved(library).starts_with(resolved(path));
    if let Some(root) = chosen.iter().find(|path| libraries.iter().any(|library| holds(path, library))) {
        return Err(format!("{} holds a whole library", root.display()));
    }
    if let Some(stray) = chosen.iter().find(|path| library_of(path, std::slice::from_ref(&library)).is_none() || super::in_trash(path)) {
        return Err(format!("{} is not in the library folder", stray.display()));
    }
    Ok((library, chosen))
}

/// Without any path inside another on the list.
/// In their order, each once.
fn outermost(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut kept: Vec<PathBuf> = Vec::new();
    for path in &paths {
        if !kept.contains(path) && !paths.iter().any(|other| other != path && path.starts_with(other)) {
            kept.push(path.clone());
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("molcajete-pick-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }

    #[test]
    fn a_movie_in_its_own_folder_goes_folder_and_all() {
        let lib = place("movie");
        let film = lib.join("Brave (2012)/Brave.mkv");
        touch(&film);
        touch(&lib.join("Brave (2012)/Brave.en.srt"));
        touch(&lib.join("Brave (2012)/Brave-trailer.mp4"));
        let (library, chosen) = pick(Kind::Movie, Some(&film), std::slice::from_ref(&film), [&[], &[]], None, std::slice::from_ref(&lib)).unwrap();
        assert_eq!(library, lib);
        assert_eq!(chosen, vec![lib.join("Brave (2012)")]);
        let _ = std::fs::remove_dir_all(lib);
    }

    #[test]
    fn a_movie_sharing_its_folder_takes_only_its_own_files() {
        let lib = place("shared");
        let film = lib.join("Pixar/Brave.mkv");
        touch(&film);
        touch(&lib.join("Pixar/Brave.nfo"));
        touch(&lib.join("Pixar/Bolt.mkv"));
        touch(&lib.join("Pixar/Brave-Other Story.mkv"));
        let (_, chosen) = pick(Kind::Movie, Some(&film), std::slice::from_ref(&film), [&[], &[]], None, std::slice::from_ref(&lib)).unwrap();
        assert_eq!(chosen, vec![lib.join("Pixar/Brave.mkv"), lib.join("Pixar/Brave.nfo")]);
        // Loose in the library folder: never the library folder itself.
        let loose = lib.join("Loose.mkv");
        touch(&loose);
        let (_, chosen) = pick(Kind::Movie, Some(&loose), std::slice::from_ref(&loose), [&[], &[]], None, std::slice::from_ref(&lib)).unwrap();
        assert_eq!(chosen, vec![loose]);
        // A film whose folder has another film further in goes alone.
        let deep = lib.join("Deep/Deep.mkv");
        touch(&deep);
        touch(&lib.join("Deep/Extras/Deep-making of.mkv"));
        touch(&lib.join("Deep/Sequel/Sequel.mkv"));
        let (_, chosen) = pick(Kind::Movie, Some(&deep), std::slice::from_ref(&deep), [&[], &[]], None, std::slice::from_ref(&lib)).unwrap();
        assert_eq!(chosen, vec![deep]);
        let _ = std::fs::remove_dir_all(lib);
    }

    #[test]
    fn extras_folders_and_named_extras_belong_to_the_film() {
        let lib = place("extras");
        let film = lib.join("Film (2001)/Film.mkv");
        touch(&film);
        touch(&lib.join("Film (2001)/Film-trailer.mp4"));
        touch(&lib.join("Film (2001)/Extras/Making of.mkv"));
        let (_, chosen) = pick(Kind::Movie, Some(&film), std::slice::from_ref(&film), [&[], &[]], None, std::slice::from_ref(&lib)).unwrap();
        assert_eq!(chosen, vec![lib.join("Film (2001)")]);
        assert!(own_rest("-trailer.mp4", true) && own_rest(".en.srt", false) && own_rest("-thumb.jpg", false));
        assert!(own_rest(".trailer.mp4", true) && own_rest("_sample.mkv", true) && own_rest(" trailer.mkv", true));
        assert!(!own_rest("-Other Story.mkv", true) && !own_rest(" 2.mkv", true));
        let _ = std::fs::remove_dir_all(lib);
    }

    #[test]
    fn an_episode_takes_its_files_and_not_the_next_ones() {
        let lib = place("episode");
        let one = lib.join("Show/Season 1/Show S01E1.mkv");
        touch(&one);
        touch(&lib.join("Show/Season 1/Show S01E1-thumb.jpg"));
        touch(&lib.join("Show/Season 1/Show S01E10.mkv"));
        let (_, chosen) = pick(Kind::Episode, Some(&one), std::slice::from_ref(&one), [&[], &[]], None, std::slice::from_ref(&lib)).unwrap();
        assert_eq!(chosen, vec![one.clone(), lib.join("Show/Season 1/Show S01E1-thumb.jpg")]);
        let _ = std::fs::remove_dir_all(lib);
    }

    #[test]
    fn a_season_goes_by_its_folder_only_when_it_has_one() {
        let lib = place("season");
        let show = lib.join("Show");
        let season = show.join("Season 2");
        let episode = season.join("S02E01.mkv");
        touch(&episode);
        let (_, chosen) = pick(Kind::Season, Some(&season), &[], [std::slice::from_ref(&episode), &[]], Some(&show), std::slice::from_ref(&lib)).unwrap();
        assert_eq!(chosen, vec![season.clone()]);
        // Its other half in a folder of another name.
        let half = show.join("Show S02P02 1080p").join("S02E02.mkv");
        touch(&half);
        let (_, chosen) = pick(Kind::Season, Some(&season), &[], [&[episode.clone(), half.clone()], &[]], Some(&show), std::slice::from_ref(&lib)).unwrap();
        assert_eq!(chosen, vec![season.clone(), half.clone()]);
        // Another season's episode is in its folder: it stays, and so does
        // the folder.
        let stray = season.join("S01E01.mkv");
        touch(&stray);
        let (_, chosen) = pick(Kind::Season, Some(&season), &[], [&[episode.clone(), half.clone()], &[stray]], Some(&show), std::slice::from_ref(&lib)).unwrap();
        assert_eq!(chosen, vec![episode, half]);
        // Every episode loose in the show's folder: just that season's files.
        let flat = lib.join("Flat");
        let (a, b) = (flat.join("Flat 1x01.mkv"), flat.join("Flat 2x01.mkv"));
        touch(&a);
        touch(&b);
        touch(&flat.join("Flat 1x01.srt"));
        let (_, chosen) = pick(Kind::Season, Some(&flat), &[], [std::slice::from_ref(&a), &[]], Some(&flat), std::slice::from_ref(&lib)).unwrap();
        assert_eq!(chosen, vec![a, flat.join("Flat 1x01.srt")]);
        let _ = std::fs::remove_dir_all(lib);
    }

    #[test]
    fn nothing_outside_a_library_or_the_library_itself() {
        let lib = place("outside");
        touch(&lib.join("Show/S01E01.mkv"));
        // A show given as the library folder itself.
        assert!(pick(Kind::Show, Some(&lib), &[], [&[], &[]], None, std::slice::from_ref(&lib)).is_err());
        assert!(pick(Kind::Movie, Some(Path::new("/etc/passwd")), &[], [&[], &[]], None, std::slice::from_ref(&lib)).is_err());
        assert!(pick(Kind::Episode, None, &[], [&[], &[]], None, std::slice::from_ref(&lib)).is_err());
        let show = lib.join("Show");
        assert_eq!(pick(Kind::Show, Some(&show), &[], [&[], &[]], None, std::slice::from_ref(&lib)).unwrap().1, vec![show.clone()]);
        // A library inside another: neither it nor a folder holding it goes.
        let nested = [lib.clone(), show.clone()];
        assert!(pick(Kind::Show, Some(&show), &[], [&[], &[]], None, &nested).is_err());
        let _ = std::fs::remove_dir_all(lib);
    }

    #[test]
    fn the_deepest_library_wins_and_nested_paths_go_once() {
        let libraries = [PathBuf::from("/data"), PathBuf::from("/data/anime")];
        assert_eq!(library_of(Path::new("/data/anime/A/x.mkv"), &libraries), Some(&libraries[1]));
        assert_eq!(library_of(Path::new("/data/anime"), &libraries), Some(&libraries[0]));
        assert_eq!(library_of(Path::new("/elsewhere/x"), &libraries), None);
        assert_eq!(outermost(vec!["/a/b/c".into(), "/a/bc".into(), "/a/b".into(), "/a/bc".into()]), vec![PathBuf::from("/a/bc"), PathBuf::from("/a/b")]);
    }
}
