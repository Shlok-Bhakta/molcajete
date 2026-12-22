//! The Downloads tab: what is downloading, how far along, how fast and
//! when it should be done, with the services that know about each item.
//!
//! Jellyseerr comes first: each processing request carries what Sonarr or
//! Radarr is downloading for it. When Sonarr, Radarr or SABnzbd have keys
//! too, their queues are read directly: they add what was not requested
//! through Jellyseerr, fresher numbers, and SABnzbd adds the speed. Items
//! are matched by download id (SABnzbd's `nzo_id`, which Sonarr and Radarr
//! report as `downloadId`).

use std::{collections::HashMap, time::Instant};

use serde_json::Value;

use super::api::MediaType;

#[derive(Clone, Debug, PartialEq)]
pub struct Download {
    /// The download id, or the title when there is none.
    pub id: String,
    /// The show or movie it is for, where a service says (SABnzbd alone
    /// does not).
    pub tmdb: Option<(MediaType, u64)>,
    pub title: String,
    /// The episode, or the release's name.
    pub detail: String,
    /// The services that know about it, in the order they were read.
    pub sources: Vec<&'static str>,
    pub size: u64,
    pub left: u64,
    /// Bytes a second, when known.
    pub speed: Option<f64>,
    /// Seconds left, as the service says.
    pub time_left: Option<u64>,
    pub status: String,
    /// Where Sonarr or Radarr have it in their queues, to stop it there.
    pub queued: Vec<Queued>,
    /// SABnzbd's job, for one no service knows.
    pub nzo: Option<String>,
}

/// A download in Sonarr's or Radarr's queue.
#[derive(Clone, Debug, PartialEq)]
pub struct Queued {
    /// "Sonarr" or "Radarr".
    pub service: &'static str,
    pub id: u64,
    pub movie: Option<u64>,
    pub episode: Option<u64>,
}

impl Download {
    /// 0 to 1.
    pub fn progress(&self) -> f32 {
        if self.size == 0 { 0. } else { (1. - self.left as f64 / self.size as f64).clamp(0., 1.) as f32 }
    }

    /// Seconds until done: from the speed when it is moving, else what the
    /// service said.
    pub fn eta(&self) -> Option<u64> {
        eta(self.left, self.speed, self.time_left)
    }

    fn add_source(&mut self, source: &'static str) {
        if !self.sources.contains(&source) {
            self.sources.push(source);
        }
    }
}

/// Seconds left for `left` bytes at `speed` bytes a second, else the
/// service's own estimate. Nothing left means done.
pub fn eta(left: u64, speed: Option<f64>, time_left: Option<u64>) -> Option<u64> {
    if left == 0 {
        return Some(0);
    }
    match speed {
        Some(speed) if speed >= 1. => Some((left as f64 / speed).ceil() as u64),
        _ => time_left,
    }
}

/// `hh:mm:ss`, `d.hh:mm:ss` (Sonarr, Radarr, Jellyseerr) or `d:hh:mm:ss`
/// (SABnzbd) as seconds.
pub fn parse_time_left(text: &str) -> Option<u64> {
    let text = text.trim();
    let (days, rest) = match text.split_once('.') {
        Some((days, rest)) if !rest.contains('.') => (days.parse::<u64>().ok()?, rest),
        Some(_) => return None,
        None => (0, text),
    };
    let parts: Vec<u64> = rest.split(':').map(|part| part.parse().ok()).collect::<Option<_>>()?;
    // Checked: a nonsense time left (a huge count of days) is no time at all.
    let total = |d: u64, h: u64, m: u64, s: u64| d.checked_mul(86_400)?.checked_add(h.checked_mul(3600)?)?.checked_add(m.checked_mul(60)?)?.checked_add(s);
    let seconds = match parts[..] {
        [m, s] => total(0, 0, m, s)?,
        [h, m, s] => total(0, h, m, s)?,
        [d, h, m, s] => total(d, h, m, s)?,
        _ => return None,
    };
    days.checked_mul(86_400)?.checked_add(seconds)
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok())
}

fn bytes(value: &Value) -> u64 {
    number(value).unwrap_or(0.).max(0.) as u64
}

/// Lower case with the first letter up: "importPending" stays readable.
fn status_word(text: &str) -> String {
    let words: String = text.chars().flat_map(|c| if c.is_uppercase() { vec![' ', c.to_ascii_lowercase()] } else { vec![c] }).collect();
    let mut chars = words.trim().chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// What Jellyseerr knows: a request's `downloadStatus` entries, named after
/// the show or movie (`title`).
pub fn from_jellyseerr(title: &str, key: (MediaType, u64), entries: &[Value]) -> Vec<Download> {
    entries
        .iter()
        .map(|entry| {
            let release = entry["title"].as_str().unwrap_or("").to_string();
            Download {
                id: entry["downloadId"].as_str().filter(|id| !id.is_empty()).unwrap_or(&release).to_string(),
                tmdb: Some(key),
                title: if title.is_empty() { release.clone() } else { title.to_string() },
                detail: release,
                sources: vec!["Jellyseerr"],
                size: bytes(&entry["size"]),
                left: bytes(&entry["sizeLeft"]),
                speed: None,
                time_left: entry["timeLeft"].as_str().and_then(parse_time_left),
                status: status_word(entry["status"].as_str().unwrap_or("")),
                queued: Vec::new(),
                nzo: None,
            }
        })
        .collect()
}

/// A Sonarr or Radarr queue (`/api/v3/queue` with the series, episode or
/// movie included).
pub fn from_arr(source: &'static str, body: &Value) -> Vec<Download> {
    body["records"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|record| {
            let release = record["title"].as_str().unwrap_or("").to_string();
            let episode = &record["episode"];
            let (title, detail) = if let Some(series) = record["series"]["title"].as_str() {
                let code = match (episode["seasonNumber"].as_u64(), episode["episodeNumber"].as_u64()) {
                    (Some(season), Some(number)) => format!("S{season}:E{number}"),
                    _ => String::new(),
                };
                let name = episode["title"].as_str().unwrap_or("");
                (series.to_string(), [code.as_str(), name].iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join("  ·  "))
            } else if let Some(movie) = record["movie"]["title"].as_str() {
                (movie.to_string(), record["movie"]["year"].as_u64().map(|year| year.to_string()).unwrap_or_default())
            } else {
                (release.clone(), String::new())
            };
            let state = record["trackedDownloadState"].as_str().filter(|state| *state != "downloading");
            // Sonarr and Radarr both know the TMDB id of what they fetch.
            let tmdb = match (record["series"]["tmdbId"].as_u64(), record["movie"]["tmdbId"].as_u64()) {
                (Some(id), _) if id > 0 => Some((MediaType::Tv, id)),
                (_, Some(id)) if id > 0 => Some((MediaType::Movie, id)),
                _ => None,
            };
            Download {
                id: record["downloadId"].as_str().filter(|id| !id.is_empty()).unwrap_or(&release).to_string(),
                tmdb,
                title,
                detail,
                sources: vec![source],
                size: bytes(&record["size"]),
                left: bytes(&record["sizeleft"]),
                speed: None,
                time_left: record["timeleft"].as_str().and_then(parse_time_left),
                status: status_word(state.or(record["status"].as_str()).unwrap_or("")),
                queued: record["id"]
                    .as_u64()
                    .map(|id| Queued { service: source, id, movie: record["movieId"].as_u64(), episode: record["episodeId"].as_u64() })
                    .into_iter()
                    .collect(),
                nzo: None,
            }
        })
        .collect()
}

/// SABnzbd's queue (`mode=queue`): the slots, and the whole queue's speed,
/// which belongs to whatever is downloading.
pub fn from_sabnzbd(body: &Value) -> Vec<Download> {
    let queue = &body["queue"];
    let speed = number(&queue["kbpersec"]).map(|kb| kb * 1024.).filter(|speed| *speed > 0.);
    let paused = queue["paused"].as_bool() == Some(true);
    queue["slots"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|slot| !adult_category(slot["cat"].as_str().unwrap_or("")))
        .map(|slot| {
            let name = slot["filename"].as_str().unwrap_or("").to_string();
            let status = slot["status"].as_str().unwrap_or("");
            let mb = |field: &str| (number(&slot[field]).unwrap_or(0.).max(0.) * 1024. * 1024.) as u64;
            Download {
                id: slot["nzo_id"].as_str().filter(|id| !id.is_empty()).unwrap_or(&name).to_string(),
                tmdb: None,
                title: name.clone(),
                detail: String::new(),
                sources: vec!["SABnzbd"],
                size: mb("mb"),
                left: mb("mbleft"),
                speed: speed.filter(|_| status == "Downloading" && !paused),
                time_left: slot["timeleft"].as_str().and_then(parse_time_left),
                status: if paused { "Paused".into() } else { status.to_string() },
                queued: Vec::new(),
                nzo: slot["nzo_id"].as_str().filter(|id| !id.is_empty()).map(str::to_string),
            }
        })
        .collect()
}

/// A download category for adult content, whose jobs are never listed.
pub fn adult_category(category: &str) -> bool {
    let category = category.to_lowercase();
    ["xxx", "adult", "porn", "erotic"].iter().any(|word| category.contains(word))
}

/// One list from every source, Jellyseerr's first. A later source's item
/// with the same id updates the earlier one: fresher numbers, and SABnzbd's
/// speed and status, keeping the earlier, nicer name.
pub fn merge(sources: Vec<Vec<Download>>) -> Vec<Download> {
    let mut merged: Vec<Download> = Vec::new();
    for list in sources {
        for item in list {
            match merged.iter_mut().find(|known| known.id == item.id) {
                Some(known) => {
                    for source in &item.sources {
                        known.add_source(source);
                    }
                    if item.size > 0 {
                        known.size = item.size;
                        known.left = item.left;
                    }
                    known.tmdb = known.tmdb.or(item.tmdb);
                    known.time_left = item.time_left.or(known.time_left);
                    known.speed = item.speed.or(known.speed);
                    if item.sources.contains(&"SABnzbd") && !item.status.is_empty() {
                        known.status = item.status.clone();
                    }
                    if known.detail.is_empty() {
                        known.detail = item.detail;
                    }
                    for queued in item.queued {
                        if !known.queued.contains(&queued) {
                            known.queued.push(queued);
                        }
                    }
                    known.nzo = known.nzo.take().or(item.nzo);
                }
                None => merged.push(item),
            }
        }
    }
    // Moving ones first, then the rest in queue order.
    merged.sort_by_key(|item| !item.speed.is_some_and(|speed| speed > 0.));
    merged
}

/// The downloads for one show or movie taken together: a season comes as
/// many.
#[derive(Clone, Debug, PartialEq)]
pub struct Progress {
    pub count: usize,
    pub size: u64,
    pub left: u64,
    /// Bytes a second over all of them, when any is moving.
    pub speed: Option<f64>,
    /// Seconds until the last is done, when that can be told.
    pub eta: Option<u64>,
    /// What the one furthest behind is doing ("Downloading", "Queued").
    pub status: String,
}

impl Progress {
    /// 0 to 1.
    pub fn done(&self) -> f32 {
        if self.size == 0 { 0. } else { (1. - self.left as f64 / self.size as f64).clamp(0., 1.) as f32 }
    }

    /// "62%  ·  12.5 MB/s  ·  4 min left", with the count when there are several.
    pub fn words(&self) -> String {
        let mut facts = Vec::new();
        if self.count > 1 {
            facts.push(format!("{} downloads", self.count));
        }
        if self.size > 0 {
            facts.push(format!("{:.0}%", self.done() * 100.));
        }
        if let Some(speed) = self.speed.filter(|speed| *speed > 0.) {
            facts.push(speed_words(speed));
        }
        match self.eta {
            Some(0) if self.size > 0 => facts.push("finishing".into()),
            Some(seconds) if seconds > 0 => facts.push(format!("{} left", eta_words(seconds))),
            _ if facts.len() <= 1 && !self.status.is_empty() => facts.push(self.status.clone()),
            _ => {}
        }
        facts.join("  ·  ")
    }
}

/// `items` as one, or nothing when there are none.
pub fn progress(items: &[&Download]) -> Option<Progress> {
    let slowest = items.iter().max_by_key(|item| item.left)?;
    let speed: f64 = items.iter().filter_map(|item| item.speed).sum();
    let etas: Vec<Option<u64>> = items.iter().map(|item| item.eta()).collect();
    Some(Progress {
        count: items.len(),
        size: items.iter().fold(0u64, |sum, item| sum.saturating_add(item.size)),
        left: items.iter().fold(0u64, |sum, item| sum.saturating_add(item.left)),
        speed: (speed > 0.).then_some(speed),
        // Known only when every one of them says.
        eta: etas.iter().copied().collect::<Option<Vec<u64>>>().and_then(|all| all.into_iter().max()),
        status: slowest.status.clone(),
    })
}

/// Works out a speed for items no service gives one for, from how much
/// less was left since the last look.
#[derive(Default)]
pub struct Speeds {
    seen: HashMap<String, (u64, Instant)>,
}

impl Speeds {
    pub fn fill(&mut self, items: &mut [Download], now: Instant) {
        for item in items.iter_mut() {
            if item.speed.is_none()
                && let Some((left, at)) = self.seen.get(&item.id)
            {
                let seconds = now.duration_since(*at).as_secs_f64();
                if seconds >= 1. && *left > item.left {
                    item.speed = Some((*left - item.left) as f64 / seconds);
                }
            }
        }
        self.seen = items.iter().map(|item| (item.id.clone(), (item.left, now))).collect();
    }
}

/// `1.2 GB`, `340 MB`, and "under 1 MB" for what would round to none.
pub fn size_words(bytes: u64) -> String {
    if (1..512 * 1024).contains(&bytes) {
        return "under 1 MB".into();
    }
    let gb = bytes as f64 / (1024. * 1024. * 1024.);
    // "1.0 GB" rather than "1020 MB".
    if gb >= 0.95 { format!("{gb:.1} GB") } else { format!("{:.0} MB", bytes as f64 / (1024. * 1024.)) }
}

/// `12.5 MB/s`, `800 KB/s`.
pub fn speed_words(speed: f64) -> String {
    let mb = speed / (1024. * 1024.);
    if mb >= 1. { format!("{mb:.1} MB/s") } else { format!("{:.0} KB/s", speed / 1024.) }
}

/// `45 s`, `12 min`, `1 h 5 min`, `2 days`.
pub fn eta_words(seconds: u64) -> String {
    match seconds {
        0 => "done".into(),
        1..=59 => format!("{seconds} s"),
        60..=3599 => format!("{} min", seconds.div_ceil(60)),
        3600..=172_799 => {
            let minutes = (seconds % 3600) / 60;
            if minutes == 0 { format!("{} h", seconds / 3600) } else { format!("{} h {minutes} min", seconds / 3600) }
        }
        _ => format!("{} days", seconds / 86_400),
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_nonsense_time_left_is_none() {
        assert_eq!(parse_time_left("1.02:03:04"), Some(86_400 + 7384));
        assert_eq!(parse_time_left("18446744073709551615.00:00:00"), None);
        assert_eq!(parse_time_left("18446744073709551615:00:00:00"), None);
    }

    use super::*;
    use std::time::Duration;

    fn fixture(name: &str) -> Value {
        serde_json::from_str(match name {
            "sonarr" => include_str!("fixtures/sonarr_queue.json"),
            "radarr" => include_str!("fixtures/radarr_queue.json"),
            "sab" => include_str!("fixtures/sab_queue.json"),
            "requests" => include_str!("fixtures/requests.json"),
            _ => unreachable!(),
        })
        .unwrap()
    }

    const MB: u64 = 1024 * 1024;

    #[test]
    fn time_left_in_every_format() {
        assert_eq!(parse_time_left("00:01:20"), Some(80));
        assert_eq!(parse_time_left("1.02:03:04"), Some(86_400 + 7_384));
        assert_eq!(parse_time_left("0:05:12"), Some(312));
        assert_eq!(parse_time_left("1:00:05:00"), Some(86_400 + 300));
        assert_eq!(parse_time_left("12:30"), Some(750));
        assert_eq!(parse_time_left(""), None);
        assert_eq!(parse_time_left("soon"), None);
    }

    #[test]
    fn eta_comes_from_the_speed_when_moving() {
        // 600 MB at 10 MB/s is a minute, whatever the service guessed.
        assert_eq!(eta(600 * MB, Some(10. * MB as f64), Some(999)), Some(60));
        // A part of a second still counts as one.
        assert_eq!(eta(10 * MB + 1, Some(10. * MB as f64), None), Some(2));
        // Stalled or unknown speed: the service's estimate.
        assert_eq!(eta(600 * MB, Some(0.), Some(300)), Some(300));
        assert_eq!(eta(600 * MB, None, None), None);
        assert_eq!(eta(0, None, None), Some(0));
    }

    #[test]
    fn queues_are_read_with_their_service() {
        let sonarr = from_arr("Sonarr", &fixture("sonarr"));
        assert_eq!(sonarr[0].title, "Fog Over the Bay");
        assert_eq!(sonarr[0].detail, "S3:E4  ·  Low Tide");
        assert_eq!((sonarr[0].size, sonarr[0].left, sonarr[0].time_left), (1536 * MB, 768 * MB, Some(80)));
        assert_eq!(sonarr[0].progress(), 0.5);
        assert_eq!(sonarr[1].status, "Queued");
        let radarr = from_arr("Radarr", &fixture("radarr"));
        assert_eq!((radarr[0].title.as_str(), radarr[0].detail.as_str()), ("Night Ferry", "2025"));
        let sab = from_sabnzbd(&fixture("sab"));
        // The queue's speed goes to the slot downloading, no other.
        assert_eq!(sab[0].speed, Some(10_240. * 1024.));
        assert_eq!((sab[1].speed, sab[2].speed), (None, None));
        assert_eq!(sab[2].time_left, Some(86_400 + 300));
        // The job in the XXX category is left out.
        assert_eq!(sab.len(), 3);
        assert!(sab.iter().all(|item| item.id != "SABnzbd_nzo_adult"));
        assert!(adult_category("XXX") && adult_category("adult-hd") && !adult_category("movies"));
    }

    #[test]
    fn jellyseerr_first_then_the_queues_fill_in() {
        let requests = crate::requests::api::parse_requests(&fixture("requests"));
        let seerr = from_jellyseerr("Night Ferry", (MediaType::Movie, 707), &requests[0].downloads);
        let merged = merge(vec![
            seerr,
            from_arr("Sonarr", &fixture("sonarr")),
            from_arr("Radarr", &fixture("radarr")),
            from_sabnzbd(&fixture("sab")),
        ]);
        let rows: Vec<(&str, Vec<&str>)> = merged.iter().map(|item| (item.title.as_str(), item.sources.clone())).collect();
        assert_eq!(
            rows,
            [
                ("Night Ferry", vec!["Jellyseerr", "Radarr", "SABnzbd"]),
                ("Fog Over the Bay", vec!["Sonarr", "SABnzbd"]),
                ("Fog Over the Bay", vec!["Sonarr"]),
                ("Some.Linux.ISO", vec!["SABnzbd"]),
            ]
        );
        let ferry = &merged[0];
        // SABnzbd's speed: 1 GB left at 10 MB/s is 103 seconds (102.4 rounded up).
        assert_eq!(ferry.eta(), Some(103));
        assert_eq!(ferry.progress(), 0.75);
        assert_eq!(ferry.status, "Downloading");
        // SABnzbd says the second one is only queued.
        assert_eq!(merged[1].status, "Queued");
        // Each knows what it is for, where a service said: SABnzbd alone does not.
        let whose: Vec<Option<(MediaType, u64)>> = merged.iter().map(|item| item.tmdb).collect();
        assert_eq!(whose, [Some((MediaType::Movie, 707)), Some((MediaType::Tv, 202)), Some((MediaType::Tv, 202)), None]);
    }

    #[test]
    fn a_titles_downloads_read_as_one() {
        let items = from_arr("Sonarr", &fixture("sonarr"));
        let both: Vec<&Download> = items.iter().collect();
        let all = progress(&both).unwrap();
        assert_eq!((all.count, all.size, all.left), (2, items[0].size + items[1].size, items[0].left + items[1].left));
        assert!(all.done() > 0. && all.done() < 1.);
        assert!(all.words().starts_with("2 downloads  ·  "), "{}", all.words());
        // One that is only waiting says so; none at all is nothing.
        let waiting = Download { size: 0, left: 0, speed: None, time_left: None, status: "Queued".into(), ..items[0].clone() };
        assert_eq!(progress(&[&waiting]).unwrap().words(), "Queued");
        assert_eq!(progress(&[]), None);
        // A time left is only told when every download gives one.
        let unknown = Download { speed: None, time_left: None, ..items[0].clone() };
        let known = Download { speed: Some(1024.), left: 10 * 1024, ..items[0].clone() };
        assert_eq!(progress(&[&known]).unwrap().eta, Some(10));
        assert_eq!(progress(&[&known, &unknown]).unwrap().eta, None);
    }

    #[test]
    fn speed_from_two_looks_when_no_service_says() {
        let mut speeds = Speeds::default();
        let start = Instant::now();
        let mut items = from_arr("Sonarr", &fixture("sonarr"));
        speeds.fill(&mut items, start);
        assert_eq!(items[0].speed, None);
        let mut later = items.clone();
        later[0].left -= 100 * MB;
        later[0].speed = None;
        speeds.fill(&mut later, start + Duration::from_secs(10));
        assert_eq!(later[0].speed, Some(10. * MB as f64));
        // Nothing moved: no speed rather than zero.
        assert_eq!(later[1].speed, None);
    }

    #[test]
    fn words() {
        assert_eq!(size_words(1536 * MB), "1.5 GB");
        assert_eq!(size_words(340 * MB), "340 MB");
        assert_eq!(size_words(1020 * MB), "1.0 GB");
        assert_eq!((size_words(20_000), size_words(0)), ("under 1 MB".into(), "0 MB".into()));
        assert_eq!(speed_words(12.5 * MB as f64), "12.5 MB/s");
        assert_eq!(speed_words(800. * 1024.), "800 KB/s");
        assert_eq!(eta_words(45), "45 s");
        assert_eq!(eta_words(61), "2 min");
        assert_eq!(eta_words(3900), "1 h 5 min");
        assert_eq!(eta_words(7200), "2 h");
        assert_eq!(eta_words(3 * 86_400), "3 days");
        assert_eq!(status_word("importPending"), "Import pending");
    }
}
