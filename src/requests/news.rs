//! What the page makes of news from its background threads: each `Update`
//! lands here, on the interface thread.

use super::*;

impl Requests {
    pub fn update(&mut self, update: Update) -> Outcome {
        match update {
            Update::Found(asked, result) => {
                if asked != self.asked.load(Ordering::Relaxed) {
                    return Outcome::Stay;
                }
                match result {
                    Ok(results) => {
                        // The first two rows now, the rest behind them.
                        for (index, found) in results.iter().enumerate() {
                            if let Some(poster) = &found.poster {
                                self.fetcher.want(Size::Poster, poster, index < COLUMNS * ROWS_SHOWN);
                            }
                        }
                        self.results = results;
                        self.looking = Looking::Found;
                        self.top_row = 0;
                        if std::mem::take(&mut self.preview_focus) && !self.visible().is_empty() {
                            self.search_focus = SearchFocus::Result(0);
                        } else if matches!(self.search_focus, SearchFocus::Result(_)) {
                            self.search_focus = SearchFocus::Genre;
                        }
                    }
                    Err(error) => self.looking = Looking::Failed(error),
                }
            }
            Update::Picture(key, file) => {
                // A title's page fades its wide picture in as it arrives.
                for page in self.pages.iter_mut().filter(|page| page.art_at.is_none()) {
                    if page.backdrop().is_some_and(|path| Size::Backdrop.key(path) == key) {
                        page.art_at = Some(Instant::now());
                    }
                }
                self.pictures.insert(key, file);
            }
            Update::Shelf(index, page, result) => self.on_shelf(index, page, result),
            Update::Info(page, result) => self.on_info(page, result),
            Update::Similar(page, similar) => self.on_similar(page, similar),
            Update::Streaming(tags) => {
                self.stream = tags;
                for page in &mut self.pages {
                    page.stream = tags.of(page.key().0);
                    page.settle();
                }
            }
            Update::Requested(key, title, stream, result) => {
                if let Some(page) = self.pages.iter_mut().find(|page| page.key() == key) {
                    page.busy = false;
                }
                match result {
                    Ok(()) => {
                        sound::play(Sound::Select);
                        self.say(if stream { format!("{title} will be ready to play in a minute or so") } else { format!("Asked for {title}") }, false);
                        self.poll_now.store(true, Ordering::Relaxed);
                        // It shows as asked for straight away; its page reads
                        // what became of it.
                        let lists = self.shelves.iter_mut().map(|shelf| &mut shelf.items).chain([&mut self.results]);
                        for found in lists.flatten().filter(|found| found.key() == key && found.state.requestable()) {
                            found.state = State::Pending;
                        }
                        self.refresh_title(key);
                    }
                    Err(error) => self.say(format!("Could not ask for {title}: {error}"), true),
                }
            }
            Update::Decided(key, title, approved, result) => {
                if let Some(page) = self.pages.iter_mut().find(|page| page.key() == key) {
                    page.busy = false;
                }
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
            }
            Update::Checked(service, result) => {
                self.checks.insert(service, result);
            }
            Update::Trash(entries) => {
                // Row 0 empties the trash; the last thing is row `len`.
                self.trash_row = self.trash_row.min(entries.len());
                self.trash = Some(entries);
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
}
