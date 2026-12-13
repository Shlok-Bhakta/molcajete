//! Stopping a download from the Downloads tab: taken out of Sonarr's or
//! Radarr's queue and out of the download client, with nothing asked for
//! again ("Stop and forget it"), or with another version asked for in its
//! place ("Get a different version", the one stopped never taken again).
//! A movie forgotten with nothing of it on the drive is taken out of
//! Radarr and its request out of Jellyseerr, so it can be asked for again
//! from scratch; a show's episode is only no longer watched for.

use serde_json::json;

use super::{
    api,
    downloads::Download,
    poll,
    servers::{Servers, Service},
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
    for service in [Service::Sonarr, Service::Radarr] {
        let rows: Vec<_> = download.queued.iter().filter(|queued| queued.service == service.name()).collect();
        let Some(first) = rows.first() else { continue };
        let server = servers.resolve(service);
        let fail = |error: String| format!("{}: {error}", service.name());
        // One download, however many rows (a season pack has one per
        // episode): removed once, by its first row.
        api::call(&server, "DELETE", &format!("/api/v3/queue/{}?removeFromClient=true&blocklist={another}&skipRedownload={}", first.id, !another), None).map_err(fail)?;
        if another {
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
    let done = if another { format!("Looking for another version of {}", download.title) } else { format!("Stopped {}", download.title) };
    Ok(if warnings.is_empty() { done } else { format!("{done}, but {}", warnings.join("; ")) })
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
    fn only_what_a_service_knows_can_be_stopped_or_swapped() {
        let servers = Servers::default();
        assert_eq!(stop(&download(vec![], None), &servers, Stop::Forget), Err("No service knows this download".into()));
        assert_eq!(stop(&download(vec![], Some("SABnzbd_nzo_1")), &servers, Stop::Another), Err("Only Sonarr and Radarr can find another version".into()));
    }
}
