//! Putting a show, season, episode or movie in the trash from its details
//! page (trash/): done on a thread of its own, then said in a notice, the
//! page told, and the shelves read again once Jellyfin has caught up.

use super::*;
use crate::trash;

/// How long Jellyfin is given to look through the show or library again
/// before the shelves are read once more.
const JELLYFIN_CATCHES_UP: Duration = Duration::from_secs(5);

impl Home {
    pub(super) fn trash_media(&mut self, session: Session, ask: trash::Ask) {
        let events = self.events.clone();
        let _ = std::thread::Builder::new().name("trash-put".into()).spawn(move || {
            let result = trash::throw_away(&session, &ask).map(|entry| entry.name());
            let _ = events.unbounded_send(Event::Trashed(Box::new(ask), result));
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
}
