//! What the page makes of news from its background threads: each `Update`
//! lands here, on the interface thread.

use super::*;

impl Update {
    /// How something asked for here turned out, for a notice once the page
    /// that would say it is gone: the title, the detail, and whether it went
    /// wrong. None for what only the page is about.
    pub fn told(&self) -> Option<(String, String, bool)> {
        let (went_well, not, title, result) = match self {
            Update::Requested(_, _, title, true, result) => ("In a minute or so it is ready to play", "Could not ask for it", title, result),
            Update::Requested(_, _, title, false, result) => ("Asked for", "Could not ask for it", title, result),
            Update::Decided(_, _, title, true, result) => ("Approved", "Could not approve it", title, result),
            Update::Decided(_, _, title, false, result) => ("Declined", "Could not decline it", title, result),
            Update::TrashDone(text, error) => return Some((text.clone(), String::new(), *error)),
            _ => return None,
        };
        Some(match result {
            Ok(()) => (title.clone(), went_well.to_string(), false),
            Err(error) => (title.clone(), format!("{not}: {error}"), true),
        })
    }
}

impl Requests {
    pub fn update(&mut self, update: Update) -> Outcome {
        match update {
            Update::Picture(key, file) => {
                // A title's page fades its wide picture in as it arrives.
                for page in self.pages.iter_mut().filter(|page| page.art_at.is_none()) {
                    if page.backdrop().is_some_and(|path| Size::Backdrop.key(path) == key) {
                        page.art_at = Some(Instant::now());
                    }
                }
                self.pictures.insert(key, file);
            }
            Update::Info(page, result) => self.on_info(page, result),
            Update::Similar(page, similar) => self.on_similar(page, similar),
            Update::Episodes(page, season, result) => self.on_episodes(page, season, result),
            Update::Streaming(tags) => {
                self.stream = tags;
                for page in &mut self.pages {
                    let could = page.stream.is_some();
                    page.stream = tags.of(page.key().0);
                    // Where episodes can be watched streamed, no season of
                    // several is downloaded unless it is ticked.
                    if !could && page.stream.is_some() && page.chosen.len() > 1 {
                        page.chosen.clear();
                    }
                    page.settle();
                }
            }
            Update::Requested(from, key, title, stream, result) => {
                // The page asked from, not the first of its title: with a
                // title open twice (A, then one like it, then A again) that
                // was the other one, and this one stayed "Asking…" for good.
                self.done_asking(from);
                match result {
                    Ok(()) => {
                        sound::play(Sound::Select);
                        self.say(if stream { format!("{title} will be ready to play in a minute or so") } else { format!("Asked for {title}") }, false);
                        self.poll_now.store(true, Ordering::Relaxed);
                        // It shows as asked for straight away; its page reads
                        // what became of it.
                        self.refresh_title(key);
                    }
                    Err(error) => self.say(format!("Could not ask for {title}: {error}"), true),
                }
            }
            Update::Decided(from, key, title, approved, result) => {
                self.done_asking(from);
                match result {
                    Ok(()) => {
                        sound::play(Sound::Select);
                        self.say(if approved { format!("Approved {title}") } else { format!("Declined {title}") }, false);
                        self.poll_now.store(true, Ordering::Relaxed);
                        self.refresh_title(key);
                    }
                    Err(error) => self.say(format!("Could not {} {title}: {error}", if approved { "approve" } else { "decline" }), true),
                }
            }
            Update::Tracked(filter, result) => {
                if filter != self.filter.load(Ordering::Relaxed) {
                    return Outcome::Stay;
                }
                match result {
                    Ok((counts, tracked)) => {
                        self.counts = Some(counts);
                        self.request_row = self.request_row.min(tracked.len());
                        self.tracked = Some(Ok(tracked));
                        self.want_request_posters();
                    }
                    Err(error) => self.tracked = Some(Err(error)),
                }
            }
            Update::Snapshot(all) => {
                for id in api::newly_available(self.seen.as_deref(), &all) {
                    if let Some(request) = all.iter().find(|request| request.id == id) {
                        let title = self.title_of(request.kind, request.tmdb_id).unwrap_or_else(|| request.kind.word().to_string());
                        self.notices.push((format!("{title} is ready"), "Downloaded and in Jellyfin".into()));
                    }
                }
                self.seen = Some(all);
                // A title's page that is waiting on something reads it again.
                self.refresh_open_title();
            }
            // The poll has put them in the shared map already: their posters
            // are fetched, and the page drawn again.
            Update::Known => self.want_request_posters(),
            Update::Downloads(items, errors) => {
                self.download_row = self.download_row.min(items.len().saturating_sub(1));
                self.downloads = Some(items);
                self.download_errors = errors;
                self.leave_empty();
            }
            Update::Checked(service, result) => {
                self.checks.insert(service, result);
            }
            Update::Trash(entries) => {
                // Row 0 empties the trash; the last thing is row `len`.
                self.trash_row = self.trash_row.min(entries.len());
                self.trash = Some(entries);
                self.leave_empty();
            }
            Update::TrashDone(text, error) => {
                if !error {
                    sound::play(Sound::Select);
                }
                self.say(text, error);
            }
        }
        // Opened for one title that is gone (not offered here): the page
        // goes too, rather than stay as black with hidden tabs.
        if self.alone && self.title().is_none() && self.closing.is_none() && self.pages.iter().all(|page| page.closing.is_some()) {
            self.closing = Some(Instant::now());
            self.stop();
            return Outcome::Close;
        }
        Outcome::Stay
    }

    /// Title page number `from` has its answer: it takes presses again.
    fn done_asking(&mut self, from: Option<u64>) {
        if let Some(page) = self.pages.iter_mut().find(|page| Some(page.id) == from) {
            page.busy = false;
        }
    }
}
