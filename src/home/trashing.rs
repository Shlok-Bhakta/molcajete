//! Putting a show, season, episode or movie in the trash from its details
//! page (trash/), or taking another version of it instead (versions.rs):
//! done on a thread of its own, then said in a notice, the page told, and
//! the shelves read again once Jellyfin has caught up.

use super::*;
use crate::trash;

/// How long Jellyfin is given to look through the show or library again
/// before the shelves are read once more.
const JELLYFIN_CATCHES_UP: Duration = Duration::from_secs(5);
/// How long something takes before it is said to be on its way.
const SLOW: Duration = Duration::from_millis(1200);
/// When a streamed version is usually in the library, to read it again.
const NEW_VERSION_IN: Duration = Duration::from_secs(90);

impl Home {
    pub(super) fn trash_media(&mut self, session: Session, ask: trash::Ask) {
        self.do_apart("trash-put", ("Moving it to the trash…", ask.title.clone()), move || {
            let result = trash::throw_away(&session, &ask).map(|entry| entry.name());
            Event::Trashed(Box::new(ask), result)
        });
    }

    /// Does `work` on a thread of its own, whose outcome is its event. Where
    /// it takes its time (a Jellyfin that does not answer is waited for),
    /// `said` is, meanwhile.
    pub(super) fn do_apart(&self, name: &str, said: (&'static str, String), work: impl FnOnce() -> Event + Send + 'static) {
        let (events, slow) = (self.events.clone(), self.events.clone());
        let done = Arc::new(AtomicBool::new(false));
        let is_done = done.clone();
        let _ = std::thread::Builder::new().name(name.into()).spawn(move || {
            let event = work();
            done.store(true, Ordering::Relaxed);
            let _ = events.unbounded_send(event);
        });
        std::thread::spawn(move || {
            std::thread::sleep(SLOW);
            if !is_done.load(Ordering::Relaxed) {
                let _ = slow.unbounded_send(Event::Slow(said.0, said.1));
            }
        });
    }

    pub(super) fn on_trashed(&mut self, ask: trash::Ask, result: Result<String, String>, cx: &mut Context<Self>) {
        match result {
            Ok(name) => {
                self.notify("Moved to the trash", name, LAVENDER);
                if let Some(page) = self.detail.as_mut().filter(|page| page.is_open()) {
                    page.trashed(&ask);
                }
                // A search it was opened from would still offer it.
                if let Some(search) = self.search.as_mut() {
                    search.drop_results(|item| item.media.as_ref().is_some_and(|media| ask.covers(media)));
                }
                // At once (no page offers it), and again once Jellyfin has
                // dropped it from its own lists.
                self.reload_watch_data();
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(JELLYFIN_CATCHES_UP).await;
                    let _ = this.update(cx, |home, _| home.reload_watch_data());
                })
                .detach();
            }
            Err(why) => self.notify("Could not move it to the trash", why, RED),
        }
    }

    pub(super) fn swap_media(&mut self, session: Session, swap: crate::detail::Swap) {
        let events = self.events.clone();
        self.show_notice("Getting the other version…", swap.version.sound.words(), LAVENDER);
        let _ = std::thread::Builder::new().name("swap".into()).spawn(move || {
            let result = crate::versions::take(&session, &swap.ask, &swap.found, &swap.version, swap.stream);
            let _ = events.unbounded_send(Event::Swapped(Box::new(swap.ask), result));
        });
    }

    pub(super) fn on_swapped(&mut self, ask: trash::Ask, result: Result<String, String>, cx: &mut Context<Self>) {
        match result {
            Ok(words) => {
                // An episode that was not in the library had no version before.
                let after = if crate::detail::is_missing(&ask.id) { "It plays from its row once it is in" } else { "The version before is in Downloads > Trash" };
                self.notify(words, after, LAVENDER);
                // An episode stays on its page, on its way (coming.rs).
                if let Some(page) = self.detail.as_mut().filter(|page| page.is_open()) {
                    if ask.kind == trash::Kind::Episode {
                        page.swap_started(&ask.id);
                    } else {
                        page.trashed(&ask);
                    }
                }
                self.reload_watch_data();
                cx.spawn(async move |this, cx| {
                    for wait in [JELLYFIN_CATCHES_UP, NEW_VERSION_IN, NEW_VERSION_IN] {
                        cx.background_executor().timer(wait).await;
                        let _ = this.update(cx, |home, _| home.reload_watch_data());
                    }
                })
                .detach();
            }
            Err(why) => {
                if let Some(page) = self.detail.as_mut() {
                    page.swap_failed(&ask.id);
                }
                self.notify("Could not get the other version", why, RED)
            }
        }
    }
}
