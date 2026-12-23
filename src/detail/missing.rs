//! Episodes not in the library, in their place in a show's row: what
//! Sonarr has (schedule.rs) and Jellyfin does not. One still to come says
//! when ("Friday", "Fri, Dec 18"); one out and not downloaded says so, and A
//! on it watches it, streamed in about twenty seconds (watch.rs). X's Other
//! versions lists every version to stream or download, as for any episode. Both are drawn dimmed, as a frame with words in
//! it rather than a picture.
//!
//! A season Sonarr has and Jellyfin has nothing of yet is added to the
//! show's seasons, its episodes all missing, so any episode of the show can
//! be watched from its page.
//!
//! Sonarr also names episodes Jellyfin knows only by their file's name
//! ("Episode 8" becomes "Hemp and Folk Religion"), and gives an overview
//! where Jellyfin has none.

use serde_json::json;

use super::*;
use crate::{
    jellyfin::Missing,
    schedule::{self, Planned, Schedule},
};

/// What a missing episode's Jellyfin-like id starts with. Nothing on the
/// server has an id like it.
pub(super) const PREFIX: &str = "sonarr-";

/// Whether an episode id is one of these (not on the server).
pub fn is_missing(id: &str) -> bool {
    id.starts_with(PREFIX) && !is_sonarr_season(id)
}

/// What the id of a season only Sonarr has starts with.
const SEASON_PREFIX: &str = "sonarr-season-";

/// Whether a season id is one only Sonarr has (nothing of it on the server).
pub fn is_sonarr_season(id: &str) -> bool {
    id.starts_with(SEASON_PREFIX)
}

/// A season's number from its name ("Season 3" is 3, "Specials" 0).
fn number_of(season: &jellyfin::Season) -> Option<u64> {
    season.number.or_else(|| season_number(&season.name))
}

fn season_number(name: &str) -> Option<u64> {
    if name.eq_ignore_ascii_case("specials") {
        return Some(0);
    }
    name.rsplit(' ').next()?.parse().ok()
}

impl Detail {
    /// Reads what Sonarr has of the show, after `delay`.
    pub(super) fn load_schedule(&self, delay: Duration) {
        let Some(series) = self.series_id() else { return };
        let (page, session, send) = (self.page, self.session.clone(), self.send.clone());
        let _ = std::thread::Builder::new().name("schedule".into()).spawn(move || {
            std::thread::sleep(delay);
            send(Update::Schedule(page, schedule::read(&session, &series).map(Box::new)));
        });
    }

    /// Sonarr's answer: every season read so far takes in its missing
    /// episodes, focus staying on the episode it was on.
    pub(super) fn schedule_arrived(&mut self, schedule: Result<Box<Schedule>, String>) {
        // Not in Sonarr, or Sonarr not set up: the rows stay as Jellyfin has them.
        let Ok(schedule) = schedule else { return };
        let focused = self.current_episodes().get(self.episode).map(|episode| episode.media.id.clone());
        self.schedule = Some(*schedule);
        let mut lists = std::mem::take(&mut self.episodes);
        for (season, list) in lists.iter_mut() {
            // Those made from Sonarr are made again below.
            if !is_sonarr_season(season) {
                self.fill_in(season, list);
            }
        }
        self.episodes = lists;
        self.add_sonarr_seasons();
        if let Some(at) = focused.and_then(|id| self.current_episodes().iter().position(|episode| episode.media.id == id)) {
            self.episode = at;
        }
        self.show_episodes(false);
    }

    /// Adds the seasons Sonarr has and the server has nothing of, in order
    /// among the others, each with its episodes; focus stays on the season
    /// it was on. Called again whenever the details are read again.
    pub(super) fn add_sonarr_seasons(&mut self) {
        let (Some(schedule), Some(series)) = (&self.schedule, self.series_id()) else { return };
        let Some(details) = self.details.as_mut() else { return };
        let focused = details.seasons.get(self.season).map(|season| season.id.clone());
        let counted = jellyfin::seasons_fact(&details.seasons);
        details.seasons.retain(|season| !is_sonarr_season(&season.id));
        let here: Vec<u64> = details.seasons.iter().filter_map(number_of).collect();
        let mut numbers: Vec<u64> = schedule.episodes.iter().map(|planned| planned.season).filter(|season| !here.contains(season)).collect();
        numbers.sort_unstable();
        numbers.dedup();
        for number in numbers {
            let id = format!("{SEASON_PREFIX}{number}");
            let at = details.seasons.iter().position(|season| number_of(season).is_some_and(|other| other > number)).unwrap_or(details.seasons.len());
            details.seasons.insert(at, jellyfin::Season { id: id.clone(), name: format!("Season {number}"), number: Some(number), ..Default::default() });
            let list: Vec<Episode> = schedule.missing(number, &[]).into_iter().filter_map(|planned| episode_for(&series, planned)).collect();
            self.episodes.insert(id, list);
        }
        // As many in the facts as there are tabs.
        if let Some(fact) = details.facts.iter_mut().find(|fact| **fact == counted) {
            *fact = jellyfin::seasons_fact(&details.seasons);
        }
        if let Some(at) = focused.and_then(|id| details.seasons.iter().position(|season| season.id == id)) {
            self.season = at;
        }
    }

    /// Puts a season's missing episodes in its list, in order, and Sonarr's
    /// names where Jellyfin has only a file's. A season Jellyfin has no
    /// episode of and gives no number is left.
    pub(super) fn fill_in(&self, season: &str, list: &mut Vec<Episode>) {
        let (Some(schedule), Some(series)) = (&self.schedule, self.series_id()) else { return };
        let number = self.details.as_ref().and_then(|details| details.seasons.iter().find(|other| other.id == season)).and_then(number_of);
        fill(schedule, &series, number, list);
    }

    /// The Sonarr episode behind a missing episode's id.
    fn planned(&self, id: &str) -> Option<&Planned> {
        let sonarr = id.strip_prefix(PREFIX)?.parse::<u64>().ok()?;
        self.schedule.as_ref()?.episodes.iter().find(|planned| planned.id == sonarr)
    }

    /// Where a missing episode is, for its versions.
    pub(super) fn place_of_missing(&self, id: &str) -> Option<crate::versions::Place> {
        let planned = self.planned(id)?;
        Some(self.schedule.as_ref()?.place(planned))
    }

    /// Whether a missing episode is out already. One with no date yet is
    /// not (Sonarr leaves the date out of those still to be announced).
    pub(super) fn missing_is_out(&self, missing: &Missing) -> bool {
        missing.airs.is_some_and(|airs| airs <= schedule::now())
    }

    /// A on a missing episode: one that is out is watched, streamed; one
    /// still to come says when.
    pub(super) fn missing_pressed(&mut self, missing: Missing) -> Action {
        if self.missing_is_out(&missing) {
            let Some(schedule) = &self.schedule else { return Action::None };
            let Some(planned) = schedule.episodes.iter().find(|planned| planned.id == missing.sonarr) else { return Action::None };
            sound::play(Sound::Select);
            let show = crate::watch::Show { title: schedule.show.title.clone(), tvdb: schedule.show.tvdb, tmdb: None, anime: false };
            return Action::Watch(crate::watch::What::Episode { show, season: planned.season, number: planned.number, aired: None });
        }
        sound::play(Sound::Bump);
        match missing.airs {
            Some(airs) => Action::Tell(format!("Comes out {}: Sonarr gets it then", schedule::when_words(airs, schedule::now()).mid_sentence())),
            None => Action::Say("No date yet: Sonarr gets it once it is out"),
        }
    }

    /// The line beside a missing episode's name above the row.
    pub(super) fn missing_line(&self, missing: &Missing) -> String {
        if self.missing_is_out(missing) {
            "Not in the library  ·  A streams it".into()
        } else {
            match missing.airs {
                Some(airs) => format!("Comes out {}", schedule::when_words(airs, schedule::now()).mid_sentence()),
                None => "Not out yet, no date".into(),
            }
        }
    }

    /// What a missing episode's tile shows instead of a picture.
    pub(super) fn missing_face(&self, missing: &Missing, k: f32) -> gpui::Div {
        let u = |x: f32| px(x * k);
        let (big, small) = match missing.airs {
            _ if self.missing_is_out(missing) => ("Stream it".to_string(), "Not in the library".to_string()),
            Some(airs) => (schedule::when_words(airs, schedule::now()), "Comes out".to_string()),
            None => ("No date yet".to_string(), "Coming".to_string()),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(u(6.))
            .rounded(u(14.))
            .border_2()
            .border_color(rgb(SURFACE))
            .bg(hsla(0., 0., 1., 0.03))
            .child(div().text_size(u(22.)).text_color(rgb(OVERLAY)).child(small))
            .child(div().text_size(u(40.)).text_color(rgb(SUBTEXT)).child(big))
    }
}

/// `fill_in`, apart from the page: missing episodes in, Sonarr's names in
/// for the file-named ones. Missing episodes already in the list (an
/// earlier answer's) go first, so the list never has one twice.
fn fill(schedule: &Schedule, series: &str, season: Option<u64>, list: &mut Vec<Episode>) {
    list.retain(|episode| episode.missing.is_none());
    let Some(season) = season.or_else(|| list.iter().find_map(|episode| episode.season_number)) else { return };
    // A special shown among a season's episodes is not one of its own.
    let own = |episode: &Episode| episode.season_number.is_none_or(|number| number == season);
    for episode in list.iter_mut().filter(|episode| own(episode)) {
        let Some(number) = episode.number else { continue };
        if episode.name == format!("Episode {number}")
            && let Some(name) = schedule.name_of(season, number)
        {
            episode.name = name.to_string();
            // And over the video while it plays.
            let code = format!("S{season}:E{number}");
            if let Some(rest) = episode.media.line.strip_prefix(&code) {
                let rest = rest.strip_prefix(&format!("  ·  Episode {number}")).unwrap_or(rest);
                episode.media.line = format!("{code}  ·  {name}{rest}");
            }
        }
        if episode.overview.is_empty()
            && let Some(planned) = schedule.episodes.iter().find(|planned| planned.season == season && planned.number == number)
        {
            episode.overview.clone_from(&planned.overview);
        }
    }
    let here: Vec<u64> = list.iter().filter(|episode| own(episode)).filter_map(|episode| episode.number).collect();
    let missing: Vec<Episode> = schedule.missing(season, &here).into_iter().filter_map(|planned| episode_for(series, planned)).collect();
    if missing.is_empty() {
        return;
    }
    list.extend(missing);
    list.sort_by_key(|episode| episode.number.unwrap_or(u64::MAX));
}

/// A missing episode as the row holds one.
fn episode_for(series: &str, planned: &Planned) -> Option<Episode> {
    let name = schedule_name(planned);
    let item = json!({
        "Id": format!("{PREFIX}{}", planned.id),
        "Type": "Episode",
        "Name": name,
        "SeriesId": series,
        "ParentIndexNumber": planned.season,
        "IndexNumber": planned.number,
    });
    let media = jellyfin::media(&item, None, false)?;
    Some(Episode {
        media,
        season_number: Some(planned.season),
        number: Some(planned.number),
        name,
        overview: planned.overview.clone(),
        runtime_ticks: 0,
        played: false,
        still: None,
        audio: Vec::new(),
        missing: Some(Missing { sonarr: planned.id, airs: planned.airs }),
    })
}

/// Its name, or "Episode 12" when Sonarr has none yet ("TBA").
fn schedule_name(planned: &Planned) -> String {
    if planned.name.is_empty() || planned.name == "TBA" { format!("Episode {}", planned.number) } else { planned.name.clone() }
}

/// "Friday" as it reads mid-sentence: "comes out friday" would be wrong,
/// so only the words Today and Tomorrow lose their capital.
trait MidSentence {
    fn mid_sentence(&self) -> String;
}

impl MidSentence for String {
    fn mid_sentence(&self) -> String {
        match self.as_str() {
            "Today" => "today".into(),
            "Tomorrow" => "tomorrow".into(),
            "Yesterday" => "yesterday".into(),
            other => format!("on {other}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedule::{Show, parse_episodes};

    fn schedule() -> Schedule {
        let list = json!([
            { "id": 86, "seasonNumber": 3, "episodeNumber": 8, "title": "Hemp and Folk Religion", "overview": "Maomao goes west.", "airDateUtc": "2026-11-20T14:00:00Z", "hasFile": true },
            { "id": 89, "seasonNumber": 3, "episodeNumber": 11, "title": "The Banquet", "airDateUtc": "2026-12-11T14:00:00Z", "hasFile": false },
            { "id": 90, "seasonNumber": 3, "episodeNumber": 12, "title": "TBA", "airDateUtc": "2026-12-18T14:00:00Z", "hasFile": false },
            { "id": 70, "seasonNumber": 3, "episodeNumber": 9, "title": "Problems Accumulate", "airDateUtc": "2026-11-27T14:00:00Z", "hasFile": false },
        ]);
        Schedule { show: Show { id: 2, title: "Show".into(), tvdb: None, original: None }, episodes: parse_episodes(&list) }
    }

    fn here(number: u64, name: &str) -> Episode {
        let item = json!({ "Id": format!("j{number}"), "Type": "Episode", "Name": name, "ParentIndexNumber": 3, "IndexNumber": number });
        jellyfin::episode_of(&item).unwrap()
    }

    #[test]
    fn missing_episodes_go_in_their_place_once_and_file_names_get_sonarrs() {
        let mut list = vec![here(8, "Episode 8"), here(10, "The Western Capital")];
        fill(&schedule(), "show", None, &mut list);
        let row: Vec<(u64, &str, bool)> = list.iter().map(|episode| (episode.number.unwrap(), episode.name.as_str(), episode.missing.is_some())).collect();
        assert_eq!(
            row,
            [(8, "Hemp and Folk Religion", false), (9, "Problems Accumulate", true), (10, "The Western Capital", false), (11, "The Banquet", true), (12, "Episode 12", true)]
        );
        assert_eq!(list[0].media.line, "S3:E8  ·  Hemp and Folk Religion");
        assert_eq!(list[0].overview, "Maomao goes west.");
        assert!(is_missing(&list[1].media.id) && !is_missing(&list[0].media.id));
        assert_eq!(list[3].missing.unwrap().sonarr, 89);
        // Filled in again (a second answer): still one of each.
        fill(&schedule(), "show", None, &mut list);
        assert_eq!(list.len(), 5);
        // Episode 9 arrives in Jellyfin: its stand-in goes.
        list.retain(|episode| episode.number != Some(9));
        list.push(here(9, "Episode 9"));
        fill(&schedule(), "show", None, &mut list);
        assert!(list.iter().filter(|episode| episode.number == Some(9)).all(|episode| episode.missing.is_none()));
        assert_eq!(list.iter().filter(|episode| episode.number == Some(9)).count(), 1);
    }

    #[test]
    fn a_season_jellyfin_has_nothing_of_is_left_alone() {
        let mut list = Vec::new();
        fill(&schedule(), "show", None, &mut list);
        assert!(list.is_empty());
    }

    #[test]
    fn days_read_mid_sentence() {
        assert_eq!("Today".to_string().mid_sentence(), "today");
        assert_eq!("Friday".to_string().mid_sentence(), "on Friday");
        assert_eq!("Fri, Dec 18".to_string().mid_sentence(), "on Fri, Dec 18");
    }
}
