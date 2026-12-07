//! The home screen's side of switching shows to English when it's out
//! (english.rs): the thread started with the home screen and told of the
//! sign-in, the switch turned on or off from a details page or the tracks
//! panel, and notices as episodes switch. Once one is in, Y opens its show
//! while the notice is up, whatever page is in front.

use super::*;
use crate::english::{self, News};

/// The notice an episode in English is announced with; Y opens its show
/// while it is up.
const ARRIVED: &str = "Now in English";

impl Home {
    /// Starts the thread; it waits for the sign-in.
    pub(super) fn start_english(&mut self) {
        // Also at start: what a copy that ended while starting a stream
        // left watched for in Sonarr or Radarr is switched off (watch.rs).
        let _ = std::thread::Builder::new().name("watch-tidy".into()).spawn(crate::watch::tidy);
        let events = self.events.clone();
        self.english = english::start(move |news| events.unbounded_send(Event::English(news)).is_ok());
    }

    /// Signed in: the shows turned on are looked through now.
    pub(super) fn english_signed_in(&self, session: &Session) {
        if let Some(watcher) = &self.english {
            watcher.look_now(session.clone(), None);
        }
    }

    /// The switch turned on or off for a show (already kept by the page or
    /// panel): said, and looked through at once when on.
    pub(super) fn english_turned(&mut self, series: String, title: String, on: bool) {
        if !on {
            self.show_notice("Not switching to English", title, LAVENDER);
            return;
        }
        self.show_notice("Switching to English when it's out", format!("{title}  ·  looking now"), LAVENDER);
        match (&self.english, self.jellyfin.clone()) {
            (Some(watcher), Some(session)) => watcher.look_now(session, Some(series)),
            _ => self.jellyfin_not_yet(),
        }
    }

    /// Y in the tracks panel over an episode with no English sound: its show
    /// switches when it's out (and now, if a dub is out already).
    pub(super) fn english_from_player(&mut self, media: &jellyfin::Media) {
        let Some(series) = media.series_id.clone() else { return };
        // An episode's title is its show's name (`jellyfin::media`).
        let title = media.title.clone();
        if english::is_on(&series) {
            self.show_notice("Already switching to English when it's out", title, LAVENDER);
            return;
        }
        english::set(&series, &title, true);
        self.english_turned(series, title, true);
    }

    pub(super) fn on_english(&mut self, news: News) {
        match news {
            News::Coming { title, part, words, .. } => self.notify(format!("A dub is out: getting {words}"), format!("{title}  ·  {part}"), LAVENDER),
            News::Arrived { series, title, part } => {
                // "Y opens it" is added as it is drawn (`english_hint`).
                self.notify(ARRIVED, format!("{title}  ·  {part}"), GREEN);
                self.english_ready = Some((series, title));
                // An open page shows the new version (reload_watch_data refreshes it).
                self.reload_watch_data();
            }
            News::Failed { title, part, why } => self.notify("Could not switch to English", format!("{title}  ·  {part}: {why}"), RED),
            News::Waiting { title, episodes: 0 } => self.show_notice("Everything is in English already", title, LAVENDER),
            News::Waiting { title, episodes } => {
                let count = if episodes == 1 { "1 episode".to_string() } else { format!("{episodes} episodes") };
                self.show_notice("No dub out yet", format!("{title}  ·  {count} switch once one is"), LAVENDER);
            }
        }
    }

    /// What the notice up adds to its words: "Y opens it", while Y would.
    pub(super) fn english_hint(&self) -> &'static str {
        if self.english_offered() { "  ·  Y opens it" } else { "" }
    }

    /// Whether Y opens the show now: "Now in English" is up (not on its way
    /// out), and no page that takes Y is in front (Settings, Quick settings,
    /// Downloads). The hint and the press both go by it.
    fn english_offered(&self) -> bool {
        let up = self.notice.as_ref().is_some_and(|notice| notice.title == ARRIVED && notice.since.elapsed() < NOTICE_TIME);
        let covered = self.quick_in_front() || self.settings_in_front() || self.requests_in_front();
        self.english_ready.is_some() && up && !covered
    }

    /// Y while "Now in English" is up: opens that show.
    pub(super) fn open_english_ready(&mut self) -> bool {
        if !self.english_offered() {
            return false;
        }
        let Some((series, title)) = self.english_ready.clone() else { return false };
        let Some(session) = self.jellyfin.clone() else { return false };
        let item = serde_json::json!({ "Id": series, "Type": "Series", "Name": title });
        let Some(media) = jellyfin::media(&item, None, false) else { return false };
        self.english_ready = None;
        sound::play(Sound::Select);
        self.open_detail(session, media);
        true
    }
}
