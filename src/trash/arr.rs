//! Keeping Sonarr and Radarr from downloading again what was put in the
//! trash: whatever of it they were watching for (monitoring) they stop
//! watching for, and taking it out of the trash puts back exactly what was
//! changed. Things they do not know are left to the trash alone.
//!
//! Their folders are matched by the folder itself (device and inode), not
//! by name: Jellyfin may see a library through a bind mount (`/data/tv`)
//! that Sonarr knows by its real place (`/srv/media/shows`).

use std::{
    collections::HashSet,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Kind;
use crate::requests::{api, servers::Server};

/// What Sonarr or Radarr stopped watching for, to be put back.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Held {
    /// Neither knows it, or neither is set up.
    #[default]
    Nothing,
    /// Sonarr's show `id`: the show itself (`show`), these season numbers
    /// and these episodes, each only if it had been watched for. `quiet`:
    /// the season's episodes that were not watched for, which Sonarr turns
    /// on with their season and are turned off again after it.
    Show {
        id: u64,
        show: bool,
        seasons: Vec<u64>,
        episodes: Vec<u64>,
        #[serde(default)]
        quiet: Vec<u64>,
    },
    /// Radarr's movie `id`, and whether it had been watched for.
    Movie { id: u64, monitored: bool },
}

pub(crate) type Identity = (u64, u64);

pub(crate) fn identity(path: &Path) -> Option<Identity> {
    std::fs::metadata(path).ok().map(|meta| (meta.dev(), meta.ino()))
}

/// The folders (and files) on the way down to each path, as identities.
fn on_the_way(paths: &[PathBuf]) -> HashSet<Identity> {
    paths.iter().flat_map(|path| path.ancestors()).filter_map(identity).collect()
}

/// Every file at or under the paths, as identities.
pub(crate) fn under(paths: &[PathBuf]) -> HashSet<Identity> {
    fn walk(path: &Path, found: &mut HashSet<Identity>) {
        let Ok(meta) = std::fs::symlink_metadata(path) else { return };
        if meta.is_dir() {
            for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
                walk(&entry.path(), found);
            }
        } else {
            found.insert((meta.dev(), meta.ino()));
        }
    }
    let mut found = HashSet::new();
    for path in paths {
        walk(path, &mut found);
    }
    found
}

/// The entry of `list` (Sonarr's shows, Radarr's movies) whose folder the
/// paths are in.
pub(crate) fn owner<'a>(list: &'a Value, paths: &[PathBuf]) -> Option<&'a Value> {
    let around = on_the_way(paths);
    list.as_array()?.iter().find(|entry| entry["path"].as_str().and_then(|path| identity(Path::new(path))).is_some_and(|id| around.contains(&id)))
}

fn id_of(value: &Value) -> Option<u64> {
    value["id"].as_u64()
}

/// What Sonarr or Radarr is watching for of what is about to be moved: only
/// asks, changes nothing (`hold` does, once this is saved). Fails when one
/// is set up but cannot be asked: moving the files anyway would have it
/// download them again.
pub fn plan(kind: Kind, season: Option<u64>, paths: &[PathBuf], sonarr: &Server, radarr: &Server) -> Result<Held, String> {
    match kind {
        Kind::Movie => {
            if radarr.key.is_empty() {
                return Ok(Held::Nothing);
            }
            let movies = api::call(radarr, "GET", "/api/v3/movie", None).map_err(|error| format!("Radarr: {error}"))?;
            let Some(movie) = owner(&movies, paths) else { return Ok(Held::Nothing) };
            let (id, monitored) = (id_of(movie).ok_or("Radarr: a movie with no id")?, movie["monitored"].as_bool() == Some(true));
            Ok(Held::Movie { id, monitored })
        }
        Kind::Show | Kind::Season | Kind::Episode => {
            if sonarr.key.is_empty() {
                return Ok(Held::Nothing);
            }
            let shows = api::call(sonarr, "GET", "/api/v3/series", None).map_err(|error| format!("Sonarr: {error}"))?;
            let Some(show) = owner(&shows, paths) else { return Ok(Held::Nothing) };
            let id = id_of(show).ok_or("Sonarr: a show with no id")?;
            let mut held = (false, Vec::new(), Vec::new(), Vec::new());
            match kind {
                Kind::Show => held.0 = show["monitored"].as_bool() == Some(true),
                Kind::Season => {
                    let number = season.ok_or("Jellyfin did not say which season it is")?;
                    let watched = show["seasons"].as_array().into_iter().flatten().any(|s| s["seasonNumber"].as_u64() == Some(number) && s["monitored"].as_bool() == Some(true));
                    let (on, off) = season_episodes(sonarr, id, number)?;
                    held.2 = on;
                    // Only a season turned back on brings its quiet episodes
                    // on with it.
                    if watched {
                        held.1.push(number);
                        held.3 = off;
                    }
                }
                _ => {
                    let moved = under(paths);
                    let files = api::call(sonarr, "GET", &format!("/api/v3/episodefile?seriesId={id}"), None).map_err(|error| format!("Sonarr: {error}"))?;
                    let ours: HashSet<u64> = files
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|file| file["path"].as_str().and_then(|path| identity(Path::new(path))).is_some_and(|file| moved.contains(&file)))
                        .filter_map(id_of)
                        .collect();
                    held.2 = watched_episodes(sonarr, id, |episode| episode["episodeFileId"].as_u64().is_some_and(|file| ours.contains(&file)))?;
                }
            }
            Ok(Held::Show { id, show: held.0, seasons: held.1, episodes: held.2, quiet: held.3 })
        }
    }
}

/// Stops Sonarr or Radarr watching for what `plan` found.
pub fn hold(held: &Held, sonarr: &Server, radarr: &Server) -> Result<(), String> {
    match held {
        Held::Nothing => Ok(()),
        Held::Movie { id, monitored } => if *monitored { set_movie(radarr, *id, false) } else { Ok(()) },
        Held::Show { .. } => set_show(sonarr, held, false),
    }
}

/// A season's episodes: those watched for, and those not.
fn season_episodes(sonarr: &Server, id: u64, number: u64) -> Result<(Vec<u64>, Vec<u64>), String> {
    let episodes = api::call(sonarr, "GET", &format!("/api/v3/episode?seriesId={id}"), None).map_err(|error| format!("Sonarr: {error}"))?;
    let (mut on, mut off) = (Vec::new(), Vec::new());
    for episode in episodes.as_array().into_iter().flatten().filter(|episode| episode["seasonNumber"].as_u64() == Some(number)) {
        if let Some(episode_id) = id_of(episode) {
            if episode["monitored"].as_bool() == Some(true) { on.push(episode_id) } else { off.push(episode_id) }
        }
    }
    Ok((on, off))
}

/// The show's episodes that `wanted` picks and that are watched for.
fn watched_episodes(sonarr: &Server, id: u64, wanted: impl Fn(&Value) -> bool) -> Result<Vec<u64>, String> {
    let episodes = api::call(sonarr, "GET", &format!("/api/v3/episode?seriesId={id}"), None).map_err(|error| format!("Sonarr: {error}"))?;
    Ok(episodes.as_array().into_iter().flatten().filter(|episode| episode["monitored"].as_bool() == Some(true) && wanted(episode)).filter_map(id_of).collect())
}

fn set_movie(radarr: &Server, id: u64, monitored: bool) -> Result<(), String> {
    api::call(radarr, "PUT", "/api/v3/movie/editor", Some(json!({ "movieIds": [id], "monitored": monitored }))).map(|_| ()).map_err(|error| format!("Radarr: {error}"))
}

/// Turns what `held` names off (or back on): the show and its seasons in
/// one change to the show, then the episodes.
fn set_show(sonarr: &Server, held: &Held, monitored: bool) -> Result<(), String> {
    let Held::Show { id, show, seasons, episodes, quiet } = held else { return Ok(()) };
    let fail = |error: String| format!("Sonarr: {error}");
    if *show || !seasons.is_empty() {
        let mut series = api::call(sonarr, "GET", &format!("/api/v3/series/{id}"), None).map_err(fail)?;
        if *show {
            series["monitored"] = json!(monitored);
        }
        for season in series["seasons"].as_array_mut().into_iter().flatten() {
            if season["seasonNumber"].as_u64().is_some_and(|number| seasons.contains(&number)) {
                season["monitored"] = json!(monitored);
            }
        }
        api::call(sonarr, "PUT", &format!("/api/v3/series/{id}"), Some(series)).map_err(fail)?;
    }
    if !episodes.is_empty() {
        api::call(sonarr, "PUT", "/api/v3/episode/monitor", Some(json!({ "episodeIds": episodes, "monitored": monitored }))).map_err(fail)?;
    }
    // Sonarr turns every episode of a season on with it: those that were
    // off before go off again.
    if monitored && !quiet.is_empty() {
        api::call(sonarr, "PUT", "/api/v3/episode/monitor", Some(json!({ "episodeIds": quiet, "monitored": false }))).map_err(fail)?;
    }
    Ok(())
}

/// Puts back what `hold` changed.
pub fn release(held: &Held, sonarr: &Server, radarr: &Server) -> Result<(), String> {
    match held {
        Held::Nothing => Ok(()),
        Held::Movie { id, monitored } => if *monitored { set_movie(radarr, *id, true) } else { Ok(()) },
        Held::Show { .. } => set_show(sonarr, held, true),
    }
}

/// Has Sonarr or Radarr look at the folder again, so it sees the files
/// gone (or back) now rather than at its next scan.
pub fn rescan(held: &Held, sonarr: &Server, radarr: &Server) {
    let _ = match held {
        Held::Nothing => return,
        Held::Show { id, .. } => api::call(sonarr, "POST", "/api/v3/command", Some(json!({ "name": "RescanSeries", "seriesId": id }))),
        Held::Movie { id, .. } => api::call(radarr, "POST", "/api/v3/command", Some(json!({ "name": "RescanMovie", "movieId": id }))),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_known_by_itself_not_its_name() {
        let dir = std::env::temp_dir().join(format!("molcajete-arr-{}", std::process::id()));
        let show = dir.join("Show");
        std::fs::create_dir_all(show.join("Season 1")).unwrap();
        std::fs::write(show.join("Season 1/e1.mkv"), b"x").unwrap();
        // The same folder under another name, as a bind mount would give.
        let other = dir.join("other-name");
        std::os::unix::fs::symlink(&show, &other).unwrap();
        let list = json!([{ "id": 1, "path": "/nowhere" }, { "id": 7, "path": other }]);
        assert_eq!(owner(&list, &[show.join("Season 1/e1.mkv")]).and_then(id_of), Some(7));
        assert_eq!(owner(&list, std::slice::from_ref(&dir)), None);
        assert_eq!(under(std::slice::from_ref(&show)).len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn nothing_is_held_without_the_service() {
        let none = Server::default();
        assert_eq!(plan(Kind::Movie, None, &[], &none, &none), Ok(Held::Nothing));
        assert_eq!(plan(Kind::Episode, Some(1), &[], &none, &none), Ok(Held::Nothing));
        assert_eq!(hold(&Held::Nothing, &none, &none), Ok(()));
        assert_eq!(release(&Held::Nothing, &none, &none), Ok(()));
    }
}
