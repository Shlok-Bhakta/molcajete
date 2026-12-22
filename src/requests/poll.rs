//! The page's background reading: requests, counts and downloads every few
//! seconds while it is open, and the check of each service's address and key.

use super::*;

/// Reads requests and downloads now and every few seconds until the page
/// closes.
pub(super) fn poll_loop(
    send: Arc<dyn Fn(Update) + Send + Sync>,
    alive: Arc<AtomicBool>,
    poll_now: Arc<AtomicBool>,
    servers: Arc<Mutex<Servers>>,
    filter: Arc<AtomicUsize>,
    known: Arc<Mutex<HashMap<Key, Found>>>,
) {
    let mut speeds = downloads::Speeds::default();
    let mut adult: HashSet<(MediaType, u64)> = HashSet::new();
    // Lookups that failed, tried again a minute later so they do not keep
    // the others waiting.
    let mut failed: HashMap<(MediaType, u64), Instant> = HashMap::new();
    // Download ids held back, kept through a failed read of the requests.
    let mut excluded: HashSet<String> = HashSet::new();
    while alive.load(Ordering::Relaxed) {
        poll_now.store(false, Ordering::Relaxed);
        let servers = servers.lock().map(|servers| servers.clone()).unwrap_or_default();
        let seerr = servers.resolve(Service::Jellyseerr);
        let filter_at = filter.load(Ordering::Relaxed);
        let (_, filter_name) = api::FILTERS[filter_at.min(api::FILTERS.len() - 1)];

        // Requests first, so they show at once, then the titles the list
        // leaves out. What TMDB marks adult is never listed.
        let all = api::requests(&seerr, "all");
        let shown = if filter_name == "all" { all.clone() } else { api::requests(&seerr, filter_name) };
        let tracked = api::counts(&seerr).and_then(|counts| Ok((counts, shown?)));
        let processing = match (&tracked, filter_name) {
            (Ok((_, list)), "processing") => Ok(list.clone()),
            _ => api::requests(&seerr, "processing"),
        };
        let publish = |adult: &HashSet<(MediaType, u64)>| {
            send(Update::Tracked(filter_at, tracked.clone().map(|(counts, list)| (counts, without(list, adult)))));
            if let Ok(all) = &all {
                send(Update::Snapshot(without(all.clone(), adult)));
            }
        };
        publish(&adult);
        let mut wanted: Vec<(MediaType, u64)> = Vec::new();
        for request in all.iter().flatten().chain(tracked.iter().flat_map(|(_, list)| list)).chain(processing.iter().flatten()) {
            let key = (request.kind, request.tmdb_id);
            let resting = failed.get(&key).is_some_and(|at| at.elapsed() < Duration::from_secs(60));
            if !wanted.contains(&key) && !adult.contains(&key) && !resting && known.lock().is_ok_and(|known| !known.contains_key(&key)) {
                wanted.push(key);
            }
        }
        let mut found = Vec::new();
        let mut hidden = false;
        // A few a round, so a slow server cannot hold up the downloads.
        wanted.truncate(10);
        for (kind, id) in wanted {
            match discover::info(&seerr, kind, id) {
                Ok(info) if info.details.adult => hidden |= adult.insert((kind, id)),
                Ok(info) => found.push(((kind, id), info.brief())),
                Err(_) => {
                    failed.insert((kind, id), Instant::now());
                }
            }
        }
        if !found.is_empty() {
            if let Ok(mut known) = known.lock() {
                known.extend(found.iter().cloned());
            }
            send(Update::Known);
        }
        if hidden {
            publish(&adult);
        }
        // A request's downloads show only once its details were read and it
        // is not adult; until then they stay out, whichever service lists them.
        let known = known.lock().map(|known| known.clone()).unwrap_or_default();
        let held_ids = |list: &[Tracked]| -> Vec<String> {
            list.iter()
                .filter(|request| !known.contains_key(&(request.kind, request.tmdb_id)))
                .flat_map(|request| request.downloads.iter().filter_map(|entry| entry["downloadId"].as_str().map(String::from)))
                .collect()
        };
        let processing = match processing {
            Ok(list) => {
                excluded = held_ids(&list).into_iter().collect();
                Ok(list.into_iter().filter(|request| known.contains_key(&(request.kind, request.tmdb_id))).collect::<Vec<_>>())
            }
            // Without the processing list, the full one still says what to hold.
            Err(error) => {
                if let Ok(all) = &all {
                    excluded.extend(held_ids(all));
                }
                Err(error)
            }
        };

        // Downloads: Jellyseerr first, then each queue that has a key.
        let mut errors = Vec::new();
        let mut lists = Vec::new();
        match processing {
            Ok(list) => lists.push(
                list.iter()
                    .flat_map(|request| {
                        let key = (request.kind, request.tmdb_id);
                        downloads::from_jellyseerr(known.get(&key).map_or("", |found| found.title.as_str()), key, &request.downloads)
                    })
                    .collect(),
            ),
            Err(error) => errors.push(format!("Jellyseerr: {error}")),
        }
        for service in [Service::Sonarr, Service::Radarr, Service::Sabnzbd] {
            let server = servers.resolve(service);
            if server.key.is_empty() {
                continue;
            }
            match queue(service, &server) {
                Ok(list) => lists.push(list),
                Err(error) => errors.push(format!("{}: {error}", service.name())),
            }
        }
        let mut items = downloads::merge(lists);
        items.retain(|item| !excluded.contains(&item.id));
        speeds.fill(&mut items, Instant::now());
        send(Update::Downloads(items, errors));

        let waited = Instant::now();
        while alive.load(Ordering::Relaxed) && waited.elapsed() < POLL_EVERY && !poll_now.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// The requests, less those for what TMDB marks adult.
pub(super) fn without(list: Vec<Tracked>, adult: &HashSet<(MediaType, u64)>) -> Vec<Tracked> {
    list.into_iter().filter(|request| !adult.contains(&(request.kind, request.tmdb_id))).collect()
}

/// A service's own download queue.
pub(super) fn queue(service: Service, server: &servers::Server) -> Result<Vec<Download>, String> {
    match service {
        Service::Sonarr => api::call(server, "GET", "/api/v3/queue?page=1&pageSize=50&includeSeries=true&includeEpisode=true", None)
            .map(|body| downloads::from_arr("Sonarr", &body)),
        Service::Radarr => {
            api::call(server, "GET", "/api/v3/queue?page=1&pageSize=50&includeMovie=true", None).map(|body| downloads::from_arr("Radarr", &body))
        }
        Service::Sabnzbd => sabnzbd(server, "queue").map(|body| downloads::from_sabnzbd(&body)),
        Service::Jellyseerr | Service::Prowlarr => Ok(Vec::new()),
    }
}

/// SABnzbd only takes its key in the address, so no error repeats it.
pub(super) fn sabnzbd(server: &servers::Server, mode: &str) -> Result<serde_json::Value, String> {
    let url = format!("{}/api?mode={mode}&output=json&limit=50&apikey={}", server.url, api::encode(&server.key));
    let response = api::agent().get(&url).call();
    // A fixed error: the real one could quote the address, key and all.
    let mut response = response.map_err(|_| api::no_answer(server, ureq::Error::ConnectionFailed))?;
    let status = response.status().as_u16();
    let body: serde_json::Value = response.body_mut().read_json().unwrap_or_default();
    // Fixed messages: SABnzbd's own could quote the address.
    if let Some(error) = body["error"].as_str() {
        return Err(if error.to_lowercase().contains("key") { "The API key was not accepted".into() } else { "SABnzbd answered with an error".into() });
    }
    if !(200..300).contains(&status) {
        return Err(if status == 401 || status == 403 { "The API key was not accepted".into() } else { format!("The server answered {status}") });
    }
    Ok(body)
}

/// Whether a service answers with its key: a few words either way.
pub(super) fn check(service: Service, server: &servers::Server) -> Result<String, String> {
    if server.key.is_empty() {
        return Err("No API key".into());
    }
    match service {
        Service::Jellyseerr => api::counts(server).map(|counts| format!("Connected  ·  {} requests", counts.total)),
        Service::Prowlarr => api::call(server, "GET", "/api/v1/system/status", None)
            .map(|body| format!("Connected  ·  version {}", body["version"].as_str().unwrap_or("?"))),
        Service::Sonarr | Service::Radarr => api::call(server, "GET", "/api/v3/system/status", None)
            .map(|body| format!("Connected  ·  version {}", body["version"].as_str().unwrap_or("?"))),
        Service::Sabnzbd => sabnzbd(server, "queue").map(|body| {
            let slots = body["queue"]["slots"].as_array().map_or(0, Vec::len);
            format!("Connected  ·  {slots} in the queue")
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// A server on a port of its own that answers one request with `status`
    /// and `body` (or, with none, hangs up without answering); its address.
    /// It waits at most a few seconds for the request, then goes.
    fn answering(answer: Option<(u16, &'static str)>) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        std::thread::spawn(move || {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(_) if std::time::Instant::now() < until => std::thread::sleep(std::time::Duration::from_millis(10)),
                    Err(_) => return,
                }
            };
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request);
            if let Some((status, body)) = answer {
                let _ = write!(stream, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        url
    }

    const KEY: &str = "0123456789abcdef0123456789abcdef";

    fn sabnzbd_at(url: String) -> Result<serde_json::Value, String> {
        sabnzbd(&servers::Server { url, key: KEY.into() }, "queue")
    }

    #[test]
    fn sabnzbd_says_what_went_wrong_in_its_own_words_never_with_the_key() {
        // SABnzbd takes its key in the address, and its errors (and a
        // failed request's) can quote the address: every message is fixed.
        let cases = [
            (answering(Some((200, r#"{"queue": {"slots": []}}"#))), Ok(())),
            (answering(Some((200, r#"{"error": "API Key Incorrect"}"#))), Err("The API key was not accepted".to_string())),
            (
                answering(Some((200, r#"{"error": "Not available for 0123456789abcdef0123456789abcdef"}"#))),
                Err("SABnzbd answered with an error".to_string()),
            ),
            (answering(Some((401, "{}"))), Err("The API key was not accepted".to_string())),
            (answering(Some((500, "{}"))), Err("The server answered 500".to_string())),
        ];
        for (url, want) in cases {
            let got = sabnzbd_at(url).map(|_| ());
            assert_eq!(got, want);
            if let Err(error) = got {
                assert!(!error.contains(KEY), "{error}");
            }
        }
        // No answer at all (a server that hangs up): the address at most,
        // never the key, and not even that for one on this machine.
        assert_eq!(sabnzbd_at(answering(None)).unwrap_err(), "No answer");
        let error = sabnzbd_at("http://media.invalid:8080".into()).unwrap_err();
        assert_eq!(error, "No answer from media.invalid:8080");
    }
}
