//! Stopping a download from the Downloads tab: taken out of Sonarr's or
//! Radarr's queue and out of the download client, with nothing asked for
//! again ("Stop and forget it"), or with another version looked for in its
//! place ("Get a different version", the one stopped never taken again).
//! That search is asked for here, not left to them: by themselves they look
//! for nothing in place of a movie or a season they are not watching for.
//! A movie forgotten with nothing of it on the drive is taken out of
//! Radarr and its request out of Jellyseerr, so it can be asked for again
//! from scratch; a show's episode is only no longer watched for.

use std::time::Duration;

use serde_json::{Value, json};

use super::{
    api,
    downloads::{Download, Queued},
    poll,
    servers::{Server, Servers, Service},
};

/// What to do with a download.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stop {
    Forget,
    Another,
}

/// Does it; what to say.
pub fn stop(download: &Download, servers: &Servers, how: Stop) -> Result<String, String> {
    let _hold = crate::update::hold();
    let another = how == Stop::Another;
    if download.queued.is_empty() {
        if another {
            return Err("Only Sonarr and Radarr can find another version".into());
        }
        let nzo = download.nzo.as_deref().ok_or("No service knows this download")?;
        let server = servers.resolve(Service::Sabnzbd);
        poll::sabnzbd(&server, &format!("queue&name=delete&value={}&del_files=1", api::encode(nzo)))?;
        return Ok(format!("Stopped {}", download.title));
    }
    let mut warnings = Vec::new();
    let mut found = None;
    for service in [Service::Sonarr, Service::Radarr] {
        let rows: Vec<_> = download.queued.iter().filter(|queued| queued.service == service.name()).collect();
        let Some(first) = rows.first() else { continue };
        let server = servers.resolve(service);
        let fail = |error: String| format!("{}: {error}", service.name());
        // One download, however many rows (a season pack has one per
        // episode): removed once, by its first row.
        api::call(&server, "DELETE", &format!("/api/v3/queue/{}?removeFromClient=true&blocklist={another}&skipRedownload=true", first.id), None).map_err(fail)?;
        if another {
            found = look_again(&server, service, &rows).map_err(|error| format!("Stopped it, but {} could not look for another: {error}", service.name()))?;
            continue;
        }
        let episodes: Vec<u64> = rows.iter().filter_map(|row| row.episode).collect();
        if !episodes.is_empty() {
            api::call(&server, "PUT", "/api/v3/episode/monitor", Some(json!({ "episodeIds": episodes, "monitored": false }))).map_err(fail)?;
        }
        let mut movies: Vec<u64> = rows.iter().filter_map(|row| row.movie).collect();
        movies.dedup();
        for movie in movies {
            if let Some(warning) = forget_movie(servers, movie)? {
                warnings.push(warning);
            }
        }
    }
    let done = match (another, found) {
        (false, _) => format!("Stopped {}", download.title),
        (true, Some(0)) => format!("Stopped it: there is no other version of {} to get now", download.title),
        (true, Some(_)) => format!("Another version of {} is on its way", download.title),
        (true, None) => format!("Looking for another version of {}", download.title),
    };
    Ok(if warnings.is_empty() { done } else { format!("{done}, but {}", warnings.join("; ")) })
}

/// Has Sonarr or Radarr look for another release of what was stopped: how
/// many it took, once it says (a search can take longer than is waited for).
fn look_again(server: &Server, service: Service, rows: &[&Queued]) -> Result<Option<u64>, String> {
    let search = |body: Value| api::command(server, body, Duration::from_secs(120)).map(|state| taken(&state));
    if service == Service::Radarr {
        let movies: Vec<u64> = rows.iter().filter_map(|row| row.movie).collect();
        return search(json!({ "name": "MoviesSearch", "movieIds": movies }));
    }
    let episodes: Vec<u64> = rows.iter().filter_map(|row| row.episode).collect();
    let Some((show, season)) = whole_season(server, &episodes)? else {
        return search(json!({ "name": "EpisodeSearch", "episodeIds": episodes }));
    };
    // Sonarr looks only for the episodes of a season it is watching for.
    let paths = std::iter::once(format!("/api/v3/series/{show}")).chain(episodes.iter().map(|id| format!("/api/v3/episode/{id}")));
    let on = crate::watch::switch_on(server, service, paths)?;
    let found = search(json!({ "name": "SeasonSearch", "seriesId": show, "seasonNumber": season }));
    crate::watch::stop_watching(server, service, &on);
    found
}

/// The show and season these episodes are all of, if they are: a season
/// that came as one is looked for as one.
fn whole_season(sonarr: &Server, episodes: &[u64]) -> Result<Option<(u64, u64)>, String> {
    let [first, _, ..] = episodes else { return Ok(None) };
    let one = api::call(sonarr, "GET", &format!("/api/v3/episode/{first}"), None)?;
    let (Some(show), Some(season)) = (one["seriesId"].as_u64(), one["seasonNumber"].as_u64()) else { return Ok(None) };
    let all = api::call(sonarr, "GET", &format!("/api/v3/episode?seriesId={show}&seasonNumber={season}"), None)?;
    let whole = all.as_array().is_some_and(|all| all.iter().filter_map(|episode| episode["id"].as_u64()).all(|id| episodes.contains(&id)));
    Ok(whole.then_some((show, season)))
}

/// How many releases a finished search took: "Season search completed. 1
/// reports downloaded."
fn taken(state: &Value) -> Option<u64> {
    let before = state["message"].as_str()?.split(" reports downloaded").next()?;
    before.rsplit(' ').next()?.parse().ok()
}

/// A movie no longer wanted: not watched for; and with nothing of it on the
/// drive, out of Radarr and Jellyseerr altogether. What could not be
/// cleared up, if anything.
fn forget_movie(servers: &Servers, movie: u64) -> Result<Option<String>, String> {
    let radarr = servers.resolve(Service::Radarr);
    let fail = |error: String| format!("Radarr: {error}");
    let item = api::call(&radarr, "GET", &format!("/api/v3/movie/{movie}"), None).map_err(fail)?;
    if item["hasFile"].as_bool() == Some(true) {
        api::call(&radarr, "PUT", "/api/v3/movie/editor", Some(json!({ "movieIds": [movie], "monitored": false }))).map_err(fail)?;
        return Ok(None);
    }
    api::call(&radarr, "DELETE", &format!("/api/v3/movie/{movie}?deleteFiles=false&addImportExclusion=false"), None).map_err(fail)?;
    let Some(tmdb) = item["tmdbId"].as_u64() else { return Ok(None) };
    let jellyseerr = servers.resolve(Service::Jellyseerr);
    let Ok(found) = api::call(&jellyseerr, "GET", &format!("/api/v1/movie/{tmdb}"), None) else {
        return Ok(Some("Jellyseerr could not be asked about it".into()));
    };
    let info = &found["mediaInfo"];
    let Some(media) = info["id"].as_u64() else { return Ok(None) };
    // Its record is shared with a 4K copy, which this does not touch.
    if info["status4k"].as_u64().is_some_and(|status| status > 1) {
        return Ok(None);
    }
    Ok(api::call(&jellyseerr, "DELETE", &format!("/api/v1/media/{media}"), None).err().map(|_| "Jellyseerr still lists it as asked for".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::requests::downloads::Queued;

    fn download(queued: Vec<Queued>, nzo: Option<&str>) -> Download {
        Download {
            id: "x".into(),
            tmdb: None,
            title: "Film".into(),
            detail: String::new(),
            sources: vec![],
            size: 10,
            left: 5,
            speed: None,
            time_left: None,
            status: String::new(),
            queued,
            nzo: nzo.map(str::to_string),
        }
    }

    #[test]
    fn a_finished_search_says_how_many_it_took() {
        let said = |words: &str| taken(&json!({ "message": words }));
        assert_eq!(said("Season search completed. 0 reports downloaded."), Some(0));
        assert_eq!(said("Completed search for 1 movies. 2 reports downloaded."), Some(2));
        assert_eq!(said("Searching indexers for [Film]"), None);
        assert_eq!(taken(&json!({ "id": 1 })), None);
    }

    #[test]
    fn only_what_a_service_knows_can_be_stopped_or_swapped() {
        let servers = Servers::default();
        assert_eq!(stop(&download(vec![], None), &servers, Stop::Forget), Err("No service knows this download".into()));
        assert_eq!(stop(&download(vec![], Some("SABnzbd_nzo_1")), &servers, Stop::Another), Err("Only Sonarr and Radarr can find another version".into()));
    }
}
