//! The home screen's side of switching shows to English when it's out
//! (english.rs): the thread started with the home screen and told of the
//! sign-in, the switch turned on or off from a details page or the tracks
//! panel, and notices as episodes switch. Once one is in, Y opens its show
//! while the notice is up.

use super::*;
use crate::english::{self, News};

/// How long after "Now in English" Y opens the show.
const OPEN_WITHIN: Duration = Duration::from_secs(20);

impl Home {
    /// Starts the thread; it waits for the sign-in.
    pub(super) fn start_english(&mut self) {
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
                self.notify("Now in English", format!("{title}  ·  {part}  ·  Y opens it"), GREEN);
                self.english_ready = Some((series.clone(), title, Instant::now()));
                // Its page, if open, shows the new version.
                if let Some(page) = self.detail.as_ref().filter(|page| page.is_open() && page.shows(&series)) {
                    page.refresh();
                }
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

    /// Y on the shelves just after "Now in English": opens that show.
    pub(super) fn open_english_ready(&mut self) -> bool {
        let Some((series, title, at)) = self.english_ready.clone() else { return false };
        if at.elapsed() > OPEN_WITHIN {
            self.english_ready = None;
            return false;
        }
        let Some(session) = self.jellyfin.clone() else { return false };
        let item = serde_json::json!({ "Id": series, "Type": "Series", "Name": title });
        let Some(media) = jellyfin::media(&item, None, false) else { return false };
        self.english_ready = None;
        sound::play(Sound::Select);
        self.open_detail(session, media);
        true
    }
}
