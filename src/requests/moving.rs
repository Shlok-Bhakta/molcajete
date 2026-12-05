//! Presses on the Requests page: moving between tabs, results, requests
//! and servers, and the text box. The shelves' are in browse.rs, a title
//! page's in title.rs.

use super::*;

impl Requests {
    pub fn nav(&mut self, nav: Nav, keyboard: bool) -> Outcome {
        if self.closing.is_some() {
            return Outcome::Close;
        }
        if self.popup.is_some() {
            return self.popup_nav(nav, keyboard);
        }
        // A title's page is over the tabs: presses are its own.
        if self.title().is_some() {
            let outcome = self.title_nav(nav);
            // Opened for one title: its last page going takes the whole
            // page with it, back to where it was opened from.
            if self.alone && self.title().is_none() && self.closing.is_none() {
                self.closing = Some(Instant::now());
                self.stop();
                return Outcome::Close;
            }
            return outcome;
        }
        let place = |page: &Requests| (page.shelf, page.shelves.get(page.shelf).map_or(0, |shelf| shelf.at));
        let before = (self.tab, self.in_tab, self.search_focus, self.request_row, self.download_row, self.trash_row, self.server_row, place(self));
        let outcome = if !self.in_tab {
            match nav {
                Nav::Up | Nav::Down => {
                    let to = if nav == Nav::Up { self.tab.saturating_sub(1) } else { (self.tab + 1).min(TABS.len() - 1) };
                    if to != self.tab {
                        self.tab = to;
                        self.tab_at = Instant::now();
                        self.near_focus();
                        if self.tab() == Tab::Trash {
                            self.read_trash();
                        }
                    } else {
                        sound::play(Sound::Bump);
                    }
                    Outcome::Stay
                }
                Nav::Right | Nav::Select => {
                    self.in_tab = true;
                    self.rested = Instant::now();
                    Outcome::Stay
                }
                Nav::Back => return self.close(),
                _ => Outcome::Stay,
            }
        } else {
            match self.tab() {
                Tab::Discover => self.discover_nav(nav),
                Tab::Search => self.search_nav(nav),
                Tab::Requests => self.requests_nav(nav),
                Tab::Downloads => {
                    let count = self.downloads.as_ref().map_or(0, Vec::len);
                    match nav {
                        Nav::Up if self.download_row > 0 => self.download_row -= 1,
                        Nav::Down if self.download_row + 1 < count => self.download_row += 1,
                        Nav::Select if self.download_row < count => self.open_download_choice(),
                        Nav::Back | Nav::Left => self.in_tab = false,
                        _ => {}
                    }
                    Outcome::Stay
                }
                Tab::Trash => self.trash_nav(nav),
                Tab::Servers => self.servers_nav(nav),
            }
        };
        let after = (self.tab, self.in_tab, self.search_focus, self.request_row, self.download_row, self.trash_row, self.server_row, place(self));
        if after != before {
            self.moved_at = Instant::now();
            sound::play(if after.0 != before.0 || after.1 != before.1 { Sound::Shelf } else { Sound::Move });
        } else if bumped(nav, self.in_tab, self.tab()) {
            // An end of a list: it says so, as everywhere else.
            sound::play(Sound::Bump);
        }
        outcome
    }

    pub(super) fn search_nav(&mut self, nav: Nav) -> Outcome {
        let visible = self.visible();
        match (self.search_focus, nav) {
            (SearchFocus::Field, Nav::Select) => {
                self.open_popup(Popup::Text { purpose: TextFor::Query, text: self.query.clone() });
                return Outcome::OpenKeyboard;
            }
            (SearchFocus::Field, Nav::Down) => self.search_focus = SearchFocus::Kind,
            (SearchFocus::Kind, Nav::Up) => self.search_focus = SearchFocus::Field,
            (SearchFocus::Kind, Nav::Down) => self.search_focus = SearchFocus::Genre,
            (SearchFocus::Genre, Nav::Up) => self.search_focus = SearchFocus::Kind,
            (SearchFocus::Genre, Nav::Down) if !visible.is_empty() => {
                self.search_focus = SearchFocus::Result(0);
                self.top_row = 0;
            }
            (SearchFocus::Kind, Nav::Left | Nav::Right | Nav::Select) => {
                self.kind = step(self.kind, api::KINDS.len(), nav, self.repeating);
                sound::play(Sound::Move);
            }
            (SearchFocus::Genre, Nav::Left | Nav::Right | Nav::Select) => {
                self.genre = step(self.genre, api::GENRES.len(), nav, self.repeating);
                sound::play(Sound::Move);
            }
            (SearchFocus::Result(at), Nav::Left) if at % COLUMNS > 0 => self.search_focus = SearchFocus::Result(at - 1),
            (SearchFocus::Result(at), Nav::Right) if at + 1 < visible.len() && (at + 1) % COLUMNS > 0 => {
                self.search_focus = SearchFocus::Result(at + 1)
            }
            (SearchFocus::Result(at), Nav::Up) if at < COLUMNS => self.search_focus = SearchFocus::Genre,
            (SearchFocus::Result(at), Nav::Up) => self.search_focus = SearchFocus::Result(at - COLUMNS),
            (SearchFocus::Result(at), Nav::Down) if (at / COLUMNS + 1) * COLUMNS < visible.len() => {
                self.search_focus = SearchFocus::Result((at + COLUMNS).min(visible.len() - 1))
            }
            (SearchFocus::Result(at), Nav::Select) => {
                if let Some(found) = visible.get(at).and_then(|index| self.results.get(*index)).cloned() {
                    self.open_title(found);
                }
            }
            (SearchFocus::Result(_), Nav::Back) => self.search_focus = SearchFocus::Field,
            (_, Nav::Back | Nav::Left) => self.in_tab = false,
            _ => {}
        }
        // The focused row stays on screen.
        if let SearchFocus::Result(at) = self.search_focus {
            let row = at / COLUMNS;
            self.top_row = self.top_row.min(row).max((row + 1).saturating_sub(ROWS_SHOWN));
        }
        // A filter that hides the focused result moves focus back up.
        if let SearchFocus::Result(at) = self.search_focus
            && at >= self.visible().len()
        {
            self.search_focus = SearchFocus::Genre;
        }
        Outcome::Stay
    }

    pub(super) fn requests_nav(&mut self, nav: Nav) -> Outcome {
        let count = self.tracked.as_ref().and_then(|tracked| tracked.as_ref().ok()).map_or(0, Vec::len);
        // Row 0 is the filter, then one row per request.
        match nav {
            Nav::Up if self.request_row > 0 => self.request_row -= 1,
            Nav::Down if self.request_row < count => self.request_row += 1,
            Nav::Left | Nav::Right if self.request_row == 0 => {
                let filter = step(self.filter.load(Ordering::Relaxed), api::FILTERS.len(), nav, self.repeating);
                self.filter.store(filter, Ordering::Relaxed);
                self.tracked = None;
                self.poll_now.store(true, Ordering::Relaxed);
                sound::play(Sound::Move);
            }
            Nav::Select if self.request_row > 0 => {
                if let Some(request) = self.tracked.as_ref().and_then(|tracked| tracked.as_ref().ok()).and_then(|tracked| tracked.get(self.request_row - 1)).cloned() {
                    // With what is known of it, so the page shows at once.
                    let key = (request.kind, request.tmdb_id);
                    let brief = self.known_of(key).unwrap_or_else(|| title::unknown(request.kind, request.tmdb_id));
                    self.open_title(Found { state: request.state, ..brief });
                }
            }
            Nav::Back | Nav::Left => self.in_tab = false,
            _ => {}
        }
        Outcome::Stay
    }

    pub(super) fn servers_nav(&mut self, nav: Nav) -> Outcome {
        let rows = server_rows();
        match nav {
            Nav::Up if self.server_row > 0 => self.server_row -= 1,
            Nav::Down if self.server_row + 1 < rows.len() => self.server_row += 1,
            Nav::Select => match rows[self.server_row] {
                ServerRow::Url(service) => {
                    let text = self.servers.lock().map(|servers| servers.resolve(service).url).unwrap_or_default();
                    self.open_popup(Popup::Text { purpose: TextFor::Url(service), text });
                    return Outcome::OpenKeyboard;
                }
                // A key is never shown again, only replaced.
                ServerRow::Key(service) => {
                    self.open_popup(Popup::Text { purpose: TextFor::Key(service), text: String::new() });
                    return Outcome::OpenKeyboard;
                }
                ServerRow::Check => self.check(),
            },
            Nav::Back | Nav::Left => self.in_tab = false,
            _ => {}
        }
        Outcome::Stay
    }

    pub(super) fn popup_nav(&mut self, nav: Nav, keyboard: bool) -> Outcome {
        let Some(popup) = self.popup.as_ref() else { return Outcome::Stay };
        match popup {
            Popup::Text { .. } => match nav {
                Nav::Select => self.submit_text(),
                Nav::Back if keyboard => Outcome::CloseKeyboard,
                Nav::Back => {
                    sound::play(Sound::Back);
                    self.popup = None;
                    Outcome::CloseKeyboard
                }
                _ => Outcome::Stay,
            },
            Popup::Trash { .. } => self.trash_popup_nav(nav),
            Popup::Download { .. } => self.download_popup_nav(nav),
            Popup::Quality { .. } => self.quality_popup_nav(nav),
        }
    }

    pub(super) fn submit_text(&mut self) -> Outcome {
        let Some(Popup::Text { purpose, text }) = self.popup.take() else { return Outcome::Stay };
        let text = text.trim().to_string();
        match purpose {
            TextFor::Query => {
                self.query = text;
                self.search_focus = SearchFocus::Field;
                self.search();
            }
            TextFor::Url(service) | TextFor::Key(service) => {
                let saved = self.servers.lock().map(|mut servers| {
                    let server = servers.saved_mut(service);
                    match purpose {
                        TextFor::Url(_) => server.url = text,
                        _ => server.key = text,
                    }
                    servers.clone()
                });
                let saved = match saved.map_err(|_| ()) {
                    // A test copy keeps its changes to itself, unless told where to save.
                    Ok(_) if crate::dry_launch() && std::env::var_os("MOLCAJETE_MEDIA_SERVERS").is_none() => Ok(()),
                    Ok(servers) => servers::save(&servers),
                    Err(_) => Err("could not save".into()),
                };
                match saved {
                    Ok(()) => {
                        sound::play(Sound::Select);
                        self.say(format!("Saved {}", service.name()), false);
                        self.checks.remove(&service);
                        self.poll_now.store(true, Ordering::Relaxed);
                    }
                    Err(error) => self.say(format!("Could not save: {error}"), true),
                }
            }
        }
        Outcome::CloseKeyboard
    }

    /// Typed text for the text box: `None` is Backspace.
    pub fn type_text(&mut self, typed: Option<&str>) {
        let Some(Popup::Text { text, .. }) = self.popup.as_mut() else { return };
        match typed {
            None => {
                text.pop();
            }
            Some(typed) if text.chars().count() + typed.chars().count() <= MAX_TEXT => text.push_str(typed),
            Some(_) => {}
        }
    }

    pub fn clear_text(&mut self) {
        if let Some(Popup::Text { text, .. }) = self.popup.as_mut() {
            text.clear();
        }
    }
}

/// The next or previous of `count` choices, going round.
/// The next filter: A and a fresh press go round, a held one stops at the
/// end (`input::cycle`).
pub(super) fn step(at: usize, count: usize, nav: Nav, held: bool) -> usize {
    crate::input::cycle(at, count, nav != Nav::Left, held && nav != Nav::Select)
}

/// Whether a press that moved nothing hit an end: up and down in the lists
/// of a tab (Discover's shelves say so themselves; left and right there
/// change filters), and left on the list of tabs, where nothing is.
fn bumped(nav: Nav, in_tab: bool, tab: Tab) -> bool {
    match nav {
        Nav::Up | Nav::Down => in_tab && tab != Tab::Discover,
        Nav::Left => !in_tab,
        _ => false,
    }
}
