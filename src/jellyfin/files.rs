//! Where an item's files are on this machine, for the trash (trash/), and
//! telling the server when they have gone or come back.

use super::*;

/// An item as the trash needs it: what it is, its own path (a movie's or
/// episode's file, a season's or show's folder), and for seasons and shows
/// the files of every episode in them.
#[derive(Clone, Debug, Default)]
pub struct Files {
    pub kind: String,
    pub path: Option<PathBuf>,
    /// Every version of a movie or episode (one file each), with `path`.
    pub versions: Vec<PathBuf>,
    /// What TMDB knows a movie as.
    pub tmdb: Option<u64>,
    /// A season's number; for an episode, its season's.
    pub season: Option<u64>,
    /// An episode's number in its season.
    pub number: Option<u64>,
    /// The show's own folder, for a season (whose folder may be the show's).
    pub series_path: Option<PathBuf>,
    pub episodes: Vec<PathBuf>,
    /// For a season: episodes listed with it, or in its folder, that are
    /// another season's, or specials. They stay when it goes.
    pub strays: Vec<PathBuf>,
    /// The folders each library reads from (an administrator's sign-in
    /// only; empty otherwise).
    pub libraries: Vec<PathBuf>,
    /// What to have the server look through again once the files have gone
    /// or come back: an episode's or season's show, else the library.
    pub refresh: Option<String>,
}

/// The folders the libraries read from.
fn libraries(session: &Session) -> Result<Vec<PathBuf>> {
    let folders = get_within("/Library/VirtualFolders", Some(&session.token), Duration::from_secs(5))?;
    Ok(list(&folders).iter().flat_map(|folder| list(&folder["Locations"])).filter_map(|place| path_of(&place)).collect())
}

fn path_of(value: &Value) -> Option<PathBuf> {
    value.as_str().filter(|path| path.starts_with('/')).map(PathBuf::from)
}

/// Its own path, then every version's.
fn versions(item: &Value) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = path_of(&item["Path"]).into_iter().collect();
    for source in list(&item["MediaSources"]) {
        if let Some(path) = path_of(&source["Path"])
            && !paths.contains(&path)
        {
            paths.push(path);
        }
    }
    paths
}

/// Reads where `id` and everything in it is.
pub fn files(session: &Session, id: &str) -> Result<Files> {
    if !safe_id(id) {
        return Err(NOT_FOUND.into());
    }
    let token = Some(session.token.as_str());
    let item = get(&format!("/Users/{}/Items/{id}", session.user_id), token)?;
    let kind = item["Type"].as_str().unwrap_or("").to_string();
    let mut files = Files {
        path: path_of(&item["Path"]),
        versions: versions(&item),
        season: match kind.as_str() {
            "Season" => item["IndexNumber"].as_u64(),
            "Episode" => item["ParentIndexNumber"].as_u64(),
            _ => None,
        },
        number: (kind == "Episode").then(|| item["IndexNumber"].as_u64()).flatten(),
        tmdb: item["ProviderIds"]["Tmdb"].as_str().filter(|_| kind == "Movie").and_then(|id| id.trim().parse().ok()),
        kind,
        ..Files::default()
    };
    if matches!(files.kind.as_str(), "Season" | "Series") {
        let episodes = get_within(
            &format!("/Items?userId={}&parentId={id}&recursive=true&includeItemTypes=Episode&fields=Path,MediaSources", session.user_id),
            token,
            LIBRARY,
        )?;
        // Episodes the server only knows of (not yet out, or missing) have no file.
        // Nor is a special shown among a season's episodes, or a stray of
        // another season's, part of it.
        let own = |episode: &Value| files.season.is_none() || episode["ParentIndexNumber"].as_u64().is_none_or(|number| Some(number) == files.season);
        let (ours, strays): (Vec<Value>, Vec<Value>) = list(&episodes["Items"]).into_iter().partition(own);
        files.episodes = ours.iter().flat_map(versions).collect();
        files.strays = strays.iter().flat_map(versions).collect();
    }
    if files.kind == "Season"
        && let Some(series) = item["SeriesId"].as_str().filter(|series| safe_id(series))
    {
        files.series_path = path_of(&get(&format!("/Users/{}/Items/{series}", session.user_id), token)?["Path"]);
    }
    files.libraries = libraries(session).unwrap_or_default();
    // A season or episode is looked for again in its show; a show or movie
    // in what holds it (its library).
    let series = item["SeriesId"].as_str().filter(|_| files.kind != "Series");
    files.refresh = series.or(item["ParentId"].as_str()).filter(|id| safe_id(id)).map(str::to_string);
    Ok(files)
}

/// Tells the server these paths have gone (or, with `back`, come back), so
/// it does not wait for its next scan to notice.
pub fn files_changed(session: &Session, paths: &[PathBuf], back: bool) -> Result<()> {
    let kind = if back { "Created" } else { "Deleted" };
    let updates: Vec<Value> = paths.iter().map(|path| json!({ "Path": path, "UpdateType": kind })).collect();
    post("/Library/Media/Updated", Some(&session.token), json!({ "Updates": updates })).map(|_| ())
}

/// Has the server look through an item (a show, a library) again now,
/// for files that have gone or come back.
pub fn refresh(session: &Session, id: &str) -> Result<()> {
    if !safe_id(id) {
        return Err(NOT_FOUND.into());
    }
    post(&format!("/Items/{id}/Refresh?Recursive=true&MetadataRefreshMode=Default&ImageRefreshMode=Default"), Some(&session.token), json!({})).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_version_counts_once_and_only_real_paths() {
        let item = json!({
            "Path": "/data/movies/A (2001)/A.mkv",
            "MediaSources": [{ "Path": "/data/movies/A (2001)/A.mkv" }, { "Path": "/data/movies/A (2001)/A - 4K.mkv" }, { "Path": "http://elsewhere" }],
        });
        assert_eq!(versions(&item), vec![PathBuf::from("/data/movies/A (2001)/A.mkv"), PathBuf::from("/data/movies/A (2001)/A - 4K.mkv")]);
        assert!(versions(&json!({ "Name": "Virtual episode" })).is_empty());
    }
}
