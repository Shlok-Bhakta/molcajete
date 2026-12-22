//! A show's episodes as Sonarr has them, beside what Jellyfin has: the ones
//! not in the library (out and not downloaded, or still to come, with the
//! day they come out), and Sonarr's names for episodes Jellyfin only knows
//! by their file's name. The details page puts the missing ones in its row,
//! dimmed (detail/missing.rs), and a version of one that is out can be
//! taken there as for any other episode (versions.rs).
//!
//! The show is found in Sonarr by its folder, as versions.rs finds an
//! episode: Jellyfin says where the show's files are, and Sonarr's show is
//! the one whose folder holds them.

use std::path::PathBuf;

use serde_json::Value;

use crate::{
    jellyfin::{self, Session},
    requests::{
        api,
        servers::{self, Service},
    },
    trash::arr,
    versions::Place,
};

/// A show in Sonarr.
#[derive(Clone, Debug, PartialEq)]
pub struct Show {
    pub id: u64,
    pub title: String,
    pub tvdb: Option<u64>,
    /// Its original language ("Japanese"), for release names that do not
    /// say theirs.
    pub original: Option<String>,
}

/// One episode as Sonarr has it.
#[derive(Clone, Debug, PartialEq)]
pub struct Planned {
    /// Sonarr's id for it.
    pub id: u64,
    pub season: u64,
    pub number: u64,
    pub name: String,
    pub overview: String,
    /// When it comes out (or came out), as Sonarr says: `airDateUtc`, in
    /// seconds since 1970. None for one not announced yet ("TBA").
    pub airs: Option<u64>,
    pub has_file: bool,
}

/// What Sonarr has of a show.
#[derive(Clone, Debug, PartialEq)]
pub struct Schedule {
    pub show: Show,
    pub episodes: Vec<Planned>,
}

impl Schedule {
    /// The episodes of `season` that are not in the library, in order:
    /// those out and missing, then those to come. `here` are the numbers
    /// Jellyfin has, which count even when Sonarr has not seen the file yet.
    pub fn missing(&self, season: u64, here: &[u64]) -> Vec<&Planned> {
        let mut missing: Vec<&Planned> =
            self.episodes.iter().filter(|planned| planned.season == season && !planned.has_file && !here.contains(&planned.number)).collect();
        missing.sort_by_key(|planned| planned.number);
        missing
    }

    /// Sonarr's name for an episode, where it has a real one.
    pub fn name_of(&self, season: u64, number: u64) -> Option<&str> {
        self.episodes
            .iter()
            .find(|planned| planned.season == season && planned.number == number)
            .map(|planned| planned.name.as_str())
            .filter(|name| !name.is_empty() && *name != "TBA" && !name.starts_with("Episode "))
    }

    /// Where an episode is, for versions.rs to look for releases of it.
    pub fn place(&self, planned: &Planned) -> Place {
        Place {
            service: Service::Sonarr,
            id: self.show.id,
            episode: Some(planned.id),
            season: Some(planned.season),
            number: Some(planned.number),
            title: self.show.title.clone(),
            tvdb: self.show.tvdb,
            tmdb: None,
            year: None,
            original: self.show.original.clone(),
        }
    }
}

/// Sonarr's show for the Jellyfin show `series` (its id), found by folder.
pub fn show_of(session: &Session, series: &str) -> Result<Show, String> {
    let sonarr = servers::load().resolve(Service::Sonarr);
    if sonarr.key.is_empty() {
        return Err("Sonarr is not set up".into());
    }
    let files = jellyfin::files(session, series)?;
    let paths: Vec<PathBuf> = files.path.iter().chain(&files.episodes).cloned().collect();
    if paths.is_empty() {
        return Err("Jellyfin does not say where the show's files are".into());
    }
    let shows = api::call(&sonarr, "GET", "/api/v3/series", None).map_err(|error| format!("Sonarr: {error}"))?;
    let show = arr::owner(&shows, &paths).ok_or_else(|| crate::versions::unknown("Sonarr", "show"))?;
    parse_show(show).ok_or_else(|| "Sonarr: a show with no id".into())
}

fn parse_show(show: &Value) -> Option<Show> {
    Some(Show {
        id: show["id"].as_u64()?,
        title: show["title"].as_str().unwrap_or("").to_string(),
        tvdb: show["tvdbId"].as_u64().filter(|id| *id > 0),
        original: show["originalLanguage"]["name"].as_str().map(str::to_string),
    })
}

/// Everything Sonarr has of the Jellyfin show `series`. Call it off the
/// interface thread.
pub fn read(session: &Session, series: &str) -> Result<Schedule, String> {
    let show = show_of(session, series)?;
    let sonarr = servers::load().resolve(Service::Sonarr);
    let list = api::call(&sonarr, "GET", &format!("/api/v3/episode?seriesId={}", show.id), None).map_err(|error| format!("Sonarr: {error}"))?;
    Ok(Schedule { show, episodes: parse_episodes(&list) })
}

/// Sonarr's episode list, specials (season 0) left out.
pub fn parse_episodes(list: &Value) -> Vec<Planned> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|episode| {
            let season = episode["seasonNumber"].as_u64().filter(|season| *season > 0)?;
            Some(Planned {
                id: episode["id"].as_u64()?,
                season,
                number: episode["episodeNumber"].as_u64()?,
                name: episode["title"].as_str().unwrap_or("").trim().to_string(),
                overview: episode["overview"].as_str().unwrap_or("").trim().to_string(),
                airs: episode["airDateUtc"].as_str().and_then(seconds_of),
                has_file: episode["hasFile"].as_bool().unwrap_or(false),
            })
        })
        .collect()
}

/// Seconds since 1970 now.
pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

/// An ISO time in UTC ("2026-12-11T14:00:00Z") as seconds since 1970.
pub fn seconds_of(time: &str) -> Option<u64> {
    let number = |range: std::ops::Range<usize>| time.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13).unwrap_or(0), number(14..16).unwrap_or(0), number(17..19).unwrap_or(0));
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || time.get(4..5) != Some("-") {
        return None;
    }
    let days = days_from_civil(year, month as u32, day as u32);
    u64::try_from(days * 86_400 + hour * 3600 + minute * 60 + second).ok()
}

/// Days since 1970 of a date (Howard Hinnant's days_from_civil).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let mp = (i64::from(month) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The local time zone's offset from UTC, in seconds, as `date` says it
/// (`+0100` and the like); none when it cannot be asked.
fn local_offset() -> i64 {
    static OFFSET: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *OFFSET.get_or_init(|| {
        let out = std::process::Command::new("date").arg("+%z").output().ok();
        let text = out.map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string()).unwrap_or_default();
        offset_of(&text)
    })
}

fn offset_of(text: &str) -> i64 {
    let (sign, digits) = match text.split_at_checked(1) {
        Some(("-", digits)) => (-1, digits),
        Some(("+", digits)) => (1, digits),
        _ => return 0,
    };
    match (digits.get(0..2).and_then(|h| h.parse::<i64>().ok()), digits.get(2..4).and_then(|m| m.parse::<i64>().ok())) {
        (Some(hours), Some(minutes)) => sign * (hours * 3600 + minutes * 60),
        _ => 0,
    }
}

/// A day, in words, by the day here: "Yesterday", "Today", "Tomorrow",
/// "Friday" within the week to come, else "Fri, Dec 11", with its year when
/// that was long ago.
pub fn when_words(airs: u64, now: u64) -> String {
    when_words_at(airs, now, local_offset())
}

fn when_words_at(airs: u64, now: u64, offset: i64) -> String {
    const DAYS: [&str; 7] = ["Thursday", "Friday", "Saturday", "Sunday", "Monday", "Tuesday", "Wednesday"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let day_of = |seconds: u64| (seconds as i64 + offset).div_euclid(86_400);
    let (day, today) = (day_of(airs), day_of(now));
    let weekday = DAYS[day.rem_euclid(7) as usize];
    match day - today {
        -1 => "Yesterday".into(),
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        2..=6 => weekday.into(),
        _ => {
            let (year, month, date) = civil(day);
            let month = MONTHS[month as usize - 1];
            if today - day > 300 { format!("{month} {date}, {year}") } else { format!("{}, {month} {date}", &weekday[..3]) }
        }
    }
}

/// Days since 1970 as a date (Howard Hinnant's civil_from_days).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn schedule() -> Schedule {
        let list = json!([
            { "id": 79, "seasonNumber": 3, "episodeNumber": 1, "title": "Locusts", "airDateUtc": "2026-10-02T14:00:00Z", "hasFile": true },
            { "id": 86, "seasonNumber": 3, "episodeNumber": 8, "title": "Hemp and Folk Religion", "airDateUtc": "2026-11-20T14:00:00Z", "hasFile": true },
            { "id": 90, "seasonNumber": 3, "episodeNumber": 12, "title": "TBA", "airDateUtc": "2026-12-18T14:00:00Z", "hasFile": false },
            { "id": 89, "seasonNumber": 3, "episodeNumber": 11, "title": "The Banquet", "airDateUtc": "2026-12-11T14:00:00Z", "hasFile": false },
            { "id": 70, "seasonNumber": 3, "episodeNumber": 9, "title": "Problems Accumulate", "airDateUtc": "2026-11-27T14:00:00Z", "hasFile": false },
            { "id": 5, "seasonNumber": 0, "episodeNumber": 1, "title": "A special", "hasFile": false },
            { "seasonNumber": 3, "episodeNumber": 13 },
        ]);
        Schedule { show: Show { id: 2, title: "The Apothecary Diaries".into(), tvdb: Some(431162), original: Some("Japanese".into()) }, episodes: parse_episodes(&list) }
    }

    #[test]
    fn the_missing_episodes_are_those_without_a_file_that_jellyfin_lacks_too() {
        let schedule = schedule();
        let numbers = |list: Vec<&Planned>| list.iter().map(|planned| planned.number).collect::<Vec<_>>();
        // Specials and entries with no id are left out; in order.
        assert_eq!(numbers(schedule.missing(3, &[1, 8])), [9, 11, 12]);
        // Jellyfin has 9 already (Sonarr has not seen the file yet).
        assert_eq!(numbers(schedule.missing(3, &[1, 8, 9])), [11, 12]);
        assert!(schedule.missing(2, &[]).is_empty());
    }

    #[test]
    fn an_episode_is_found_where_sonarr_has_it() {
        let schedule = schedule();
        let eleven = schedule.episodes.iter().find(|planned| planned.number == 11).unwrap();
        assert_eq!(eleven.airs, seconds_of("2026-12-11T14:00:00Z"));
        assert_eq!(schedule.place(eleven).episode, Some(89));
        assert_eq!(schedule.place(eleven).tvdb, Some(431162));
    }

    #[test]
    fn sonarrs_names_are_used_only_when_they_are_real() {
        let schedule = schedule();
        assert_eq!(schedule.name_of(3, 8), Some("Hemp and Folk Religion"));
        assert_eq!(schedule.name_of(3, 12), None, "TBA is no name");
        assert_eq!(schedule.name_of(3, 40), None);
    }

    #[test]
    fn times_are_read_and_said_by_the_day_here() {
        assert_eq!(seconds_of("1970-01-02T00:00:00Z"), Some(86_400));
        assert_eq!(seconds_of("2026-12-11T14:00:00Z"), Some(1_796_997_600));
        assert_eq!(seconds_of("not a date"), None);
        assert_eq!(seconds_of("2026-13-11T14:00:00Z"), None);
        let now = seconds_of("2026-12-05T18:00:00Z").unwrap();
        let utc = |time: &str| when_words_at(seconds_of(time).unwrap(), now, 0);
        assert_eq!(utc("2026-12-05T23:00:00Z"), "Today");
        assert_eq!(utc("2026-12-06T01:00:00Z"), "Tomorrow");
        assert_eq!(utc("2026-12-11T14:00:00Z"), "Friday");
        assert_eq!(utc("2026-12-18T14:00:00Z"), "Fri, Dec 18");
        assert_eq!(utc("2026-12-04T14:00:00Z"), "Yesterday");
        assert_eq!(utc("2026-12-01T14:00:00Z"), "Tue, Dec 1");
        assert_eq!(utc("2025-12-07T14:00:00Z"), "Dec 7, 2025");
        // Six hours behind UTC, 01:00 UTC on the 6th is still the 5th.
        assert_eq!(when_words_at(seconds_of("2026-12-06T01:00:00Z").unwrap(), now, -6 * 3600), "Today");
        assert_eq!(offset_of("-0600"), -21_600);
        assert_eq!(offset_of("+0530"), 19_800);
        assert_eq!(offset_of(""), 0);
    }

    #[test]
    fn hostile_answers_are_read_without_panicking() {
        for text in crate::fuzz::texts("2026-12-11T14:00:00Z") {
            let _ = seconds_of(&text);
            let _ = offset_of(&text);
        }
        let sample = json!([{ "id": 89, "seasonNumber": 3, "episodeNumber": 11, "title": "The Banquet", "airDateUtc": "2026-12-11T14:00:00Z", "hasFile": false }]);
        for value in crate::fuzz::values(&sample) {
            let _ = parse_episodes(&value);
            let _ = parse_show(&value);
        }
    }
}
