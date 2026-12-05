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
    for queued in &download.queued {
        let service = if queued.service == "Radarr" { Service::Radarr } else { Service::Sonarr };
        let server = servers.resolve(service);
        let fail = |error: String| format!("{}: {error}", service.name());
        api::call(&server, "DELETE", &format!("/api/v3/queue/{}?removeFromClient=true&blocklist={another}&skipRedownload={}", queued.id, !another), None).map_err(fail)?;
        if another {
            continue;
        }
        match (service, queued.movie, queued.episode) {
            (Service::Radarr, Some(movie), _) => forget_movie(servers, movie)?,
            (_, _, Some(episode)) => {
                api::call(&server, "PUT", "/api/v3/episode/monitor", Some(json!({ "episodeIds": [episode], "monitored": false }))).map_err(fail)?;
            }
            _ => {}
        }
    }
    Ok(if another { format!("Looking for another version of {}", download.title) } else { format!("Stopped {}", download.title) })
}

/// A movie no longer wanted: not watched for; and with nothing of it on the
/// drive, out of Radarr and Jellyseerr altogether.
fn forget_movie(servers: &Servers, movie: u64) -> Result<(), String> {
    let radarr = servers.resolve(Service::Radarr);
    let fail = |error: String| format!("Radarr: {error}");
    let item = api::call(&radarr, "GET", &format!("/api/v3/movie/{movie}"), None).map_err(fail)?;
    if item["hasFile"].as_bool() == Some(true) {
        api::call(&radarr, "PUT", "/api/v3/movie/editor", Some(json!({ "movieIds": [movie], "monitored": false }))).map_err(fail)?;
        return Ok(());
    }
    api::call(&radarr, "DELETE", &format!("/api/v3/movie/{movie}?deleteFiles=false&addImportExclusion=false"), None).map_err(fail)?;
    if let Some(tmdb) = item["tmdbId"].as_u64() {
        let jellyseerr = servers.resolve(Service::Jellyseerr);
        if let Ok(found) = api::call(&jellyseerr, "GET", &format!("/api/v1/movie/{tmdb}"), None)
            && let Some(media) = found["mediaInfo"]["id"].as_u64()
        {
            let _ = api::call(&jellyseerr, "DELETE", &format!("/api/v1/media/{media}"), None);
        }
    }
    Ok(())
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
