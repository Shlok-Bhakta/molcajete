//! Episodes on their way: one swapped for another version stays in its row,
//! dimmed, saying which version is coming and how far it has got, until it
//! is in the library; then the season is read again and the new one takes
//! its place. Sonarr is asked every few seconds while anything is coming.

use super::*;
use crate::{
    trash::Ask,
    versions::{self, Coming as State, Place},
};

/// How often Sonarr or Radarr is asked how a version on its way is doing.
const ASK_EVERY: Duration = Duration::from_secs(4);

pub(super) struct OnTheWay {
    /// The episode as it was, standing in for the new one.
    pub(super) episode: Episode,
    pub(super) season: String,
    /// Which version is coming ("English + Japanese").
    pub(super) words: String,
    pub(super) state: State,
}

impl Detail {
    /// `ask`'s episode is being swapped for `words` (found at `place`).
    pub(super) fn expect(&mut self, ask: &Ask, place: Place, words: String) {
        let Some(season) = self.season_id() else { return };
        let Some(episode) = self.current_episodes().iter().find(|episode| episode.media.id == ask.id).cloned() else { return };
        self.coming.retain(|coming| coming.episode.media.id != ask.id);
        self.coming.push(OnTheWay { episode, season, words, state: State::Waiting });
        self.places.push((ask.id.clone(), place));
    }

    /// The swap has started (the old file is gone, the new one handed
    /// over): now its progress can be asked about. Not before, when the old
    /// file would still answer "in the library".
    pub fn swap_started(&mut self, id: &str) {
        let Some(at) = self.places.iter().position(|(watched, _)| watched == id) else { return };
        let place = self.places.remove(at);
        if let Ok(mut watched) = self.watched.lock() {
            watched.retain(|(id, _)| id != &place.0);
            watched.push(place);
        }
        self.start_watching();
    }

    /// Asks how each version on its way is doing, every few seconds, until
    /// none is or the page is gone.
    fn start_watching(&self) {
        // Checked after the place went on the list, and cleared by the
        // watcher only under the list's lock: a place added as it stops
        // always finds the flag down and starts another.
        if self.watching.swap(true, Ordering::SeqCst) {
            return;
        }
        let (page, send, watched, alive, watching) = (self.page, self.send.clone(), self.watched.clone(), self.alive.clone(), self.watching.clone());
        let flag = self.watching.clone();
        let started = std::thread::Builder::new().name("on-its-way".into()).spawn(move || {
            loop {
                let list = {
                    let Ok(list) = watched.lock() else {
                        watching.store(false, Ordering::SeqCst);
                        return;
                    };
                    if list.is_empty() || !alive.load(Ordering::Relaxed) {
                        watching.store(false, Ordering::SeqCst);
                        return;
                    }
                    list.clone()
                };
                for (id, place) in list {
                    if let Ok(state) = versions::coming(&place) {
                        send(Update::Coming(page, id, state));
                    }
                }
                std::thread::sleep(ASK_EVERY);
            }
        });
        if started.is_err() {
            flag.store(false, Ordering::SeqCst);
        }
    }

    pub(super) fn coming_news(&mut self, id: &str, state: State) {
        let Some(at) = self.coming.iter().position(|coming| coming.episode.media.id == id) else { return };
        if state == State::Arrived {
            let season = self.coming.remove(at).season;
            if let Ok(mut watched) = self.watched.lock() {
                watched.retain(|(watched, _)| watched != id);
            }
            // Read again now and once more in a moment: Jellyfin lists a new
            // file a few seconds after it lands.
            self.load_season(season.clone(), Duration::from_secs(1));
            self.load_season(season, Duration::from_secs(8));
            // Sonarr has the file now too.
            self.load_schedule(Duration::from_secs(8));
        } else {
            self.coming[at].state = state;
        }
    }

    /// The swap could not start: the episode is what it was.
    pub fn swap_failed(&mut self, id: &str) {
        self.coming.retain(|coming| coming.episode.media.id != id);
        self.places.retain(|(watched, _)| watched != id);
        if let Ok(mut watched) = self.watched.lock() {
            watched.retain(|(watched, _)| watched != id);
        }
    }

    pub(super) fn on_the_way(&self, id: &str) -> Option<&OnTheWay> {
        self.coming.iter().find(|coming| coming.episode.media.id == id)
    }

    /// Puts back into a season's fresh list the episodes on their way that
    /// it no longer has (their old file has gone, the new one is not in yet).
    pub(super) fn keep_coming(&self, season: &str, list: &mut Vec<Episode>) {
        let mut added = false;
        for coming in self.coming.iter().filter(|coming| coming.season == season) {
            let there = list.iter().any(|episode| episode.media.id == coming.episode.media.id || episode.number.is_some() && episode.number == coming.episode.number);
            if !there {
                list.push(coming.episode.clone());
                added = true;
            }
        }
        if added {
            list.sort_by_key(|episode| episode.number.unwrap_or(u64::MAX));
        }
    }

    /// Over an episode's picture while its other version is on its way.
    pub(super) fn coming_overlay(&self, episode: &Episode, k: f32) -> Option<AnyElement> {
        let coming = self.on_the_way(&episode.media.id)?;
        let u = |x: f32| px(x * k);
        let (words, done) = match coming.state {
            State::Along(done) => (format!("On its way  ·  {:.0}%", done * 100.), Some(done)),
            State::Waiting => ("On its way".to_string(), None),
            State::Arrived => ("Arrived".to_string(), Some(1.)),
        };
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .rounded(u(14.))
                .bg(hsla(0., 0., 0., 0.62))
                .flex()
                .flex_col()
                .justify_center()
                .items_center()
                .gap(u(6.))
                .child(div().text_size(u(30.)).text_color(rgb(TEXT)).child(words))
                .child(div().text_size(u(24.)).text_color(rgb(GREEN)).child(coming.words.clone()))
                .children(done.map(|done| {
                    div()
                        .absolute()
                        .bottom(u(10.))
                        .left(u(12.))
                        .right(u(12.))
                        .h(u(6.))
                        .rounded_full()
                        .bg(hsla(0., 0., 1., 0.15))
                        .child(div().h_full().w(gpui::relative(done.max(0.03))).rounded_full().bg(rgb(LAVENDER)))
                }))
                .into_any_element(),
        )
    }
}
