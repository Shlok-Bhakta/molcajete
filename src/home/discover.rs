//! Shelves of what is popular and not in the library yet, after the
//! libraries: Trending, Popular movies and Popular shows, from Jellyseerr
//! (the lists the Requests page's Discover tab had; that page is the
//! Downloads page now). A on one opens its
//! page to stream it or ask for it (`open_request_title`), as a search
//! result does.
//!
//! One thread reads them at start and every half hour (sooner again after a
//! failure), leaving out what the library has; their wide pictures come
//! after, a few at a time, into TMDB's picture cache. Nothing happens when
//! Jellyseerr is not set up.

use std::{path::PathBuf, time::Duration};

use futures::channel::mpsc::UnboundedSender;

use super::{Event, Home};
use crate::{
    library::{self, Kind, Shelf},
    requests::{
        api::{self, Found, State},
        discover, servers,
    },
};

/// How many tiles a shelf has at most.
const PER_SHELF: usize = 20;
/// How often they are read again, and how soon after a failure.
const READ_EVERY: Duration = Duration::from_secs(30 * 60);
const RETRY: Duration = Duration::from_secs(2 * 60);
/// Pictures sent to the home screen in batches of this many.
const BATCH: usize = 6;

/// Of a list, what can be streamed or asked for: not in the library (those
/// are on its own shelves), at most `PER_SHELF`.
pub(super) fn not_in_library(found: Vec<Found>) -> Vec<Found> {
    found.into_iter().filter(|found| found.jellyfin_id.is_none() && !matches!(found.state, State::Available | State::Partial)).take(PER_SHELF).collect()
}

/// Reads the shelves at start and every half hour, then their pictures.
pub(super) fn watch(events: UnboundedSender<Event>) {
    let _ = std::thread::Builder::new().name("discover".into()).spawn(move || {
        loop {
            let server = servers::load().resolve(servers::Service::Jellyseerr);
            if server.key.is_empty() {
                // Not set up (yet): looked at again later, as the Servers
                // tab can set it.
                std::thread::sleep(READ_EVERY);
                continue;
            }
            let mut shelves = Vec::new();
            let mut failed = false;
            for spec in discover::SHELVES {
                match discover::page(&server, &spec, 1) {
                    Ok(page) => shelves.push((spec.name.to_string(), not_in_library(page.items))),
                    Err(_) => failed = true,
                }
            }
            shelves.retain(|(_, found)| !found.is_empty());
            if !shelves.is_empty() {
                let wanted: Vec<(u64, String)> = shelves
                    .iter()
                    .flat_map(|(_, found)| found.iter())
                    .filter_map(|found| Some((found.tmdb_id, found.backdrop.clone()?)))
                    .collect();
                if events.unbounded_send(Event::Discover(shelves)).is_err() {
                    return;
                }
                send_pictures(&wanted, &events);
            }
            std::thread::sleep(if failed { RETRY } else { READ_EVERY });
        }
    });
}

/// Downloads the wide pictures (or finds them in the cache) and sends them
/// in batches, so the tiles fill in as they come.
fn send_pictures(wanted: &[(u64, String)], events: &UnboundedSender<Event>) {
    let mut seen = std::collections::HashSet::new();
    let mut batch = Vec::new();
    for (id, path) in wanted {
        if !seen.insert(*id) {
            continue;
        }
        if let Some(file) = api::picture(api::Size::Backdrop, path) {
            batch.push((*id, file));
        }
        if batch.len() >= BATCH && events.unbounded_send(Event::DiscoverPictures(std::mem::take(&mut batch))).is_err() {
            return;
        }
    }
    if !batch.is_empty() {
        let _ = events.unbounded_send(Event::DiscoverPictures(batch));
    }
}

impl Home {
    /// New lists: their shelves replace the last ones, after the libraries.
    /// Pictures already in the cache come with them.
    pub(super) fn on_discover(&mut self, lists: Vec<(String, Vec<Found>)>) {
        let shelves = lists
            .into_iter()
            .map(|(name, found)| Shelf {
                name,
                items: found
                    .into_iter()
                    .map(|found| {
                        let tile = found.backdrop.as_deref().and_then(super::search::cached_backdrop);
                        library::request_item(found, tile)
                    })
                    .collect(),
                kind: Kind::Discover,
                library: None,
            })
            .collect();
        self.replace_shelves(|kind| kind == Kind::Discover, shelves);
    }

    /// Their pictures, by TMDB id, as they download.
    pub(super) fn on_discover_pictures(&mut self, pictures: Vec<(u64, PathBuf)>) {
        let items = self.shelves.iter_mut().filter(|shelf| shelf.kind == Kind::Discover).flat_map(|shelf| shelf.items.iter_mut());
        for item in items {
            let Some(found) = &item.request else { continue };
            if let Some((_, file)) = pictures.iter().find(|(id, _)| *id == found.tmdb_id) {
                item.tile = Some(file.clone());
                item.hero = Some(file.clone());
            }
        }
        // The focused one's picture behind the screen, now it has one.
        self.want_hero();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::requests::api::MediaType;

    fn found(title: &str, state: State, jellyfin: Option<&str>) -> Found {
        Found {
            tmdb_id: title.len() as u64,
            kind: MediaType::Movie,
            title: title.into(),
            year: None,
            overview: String::new(),
            poster: None,
            backdrop: None,
            rating: None,
            genres: Vec::new(),
            state,
            jellyfin_id: jellyfin.map(String::from),
        }
    }

    #[test]
    fn only_what_the_library_lacks_is_shelved() {
        let shelved = not_in_library(vec![
            found("New", State::New, None),
            found("Here", State::Available, Some("a")),
            found("Some of it", State::Partial, Some("b")),
            found("Asked for", State::Pending, None),
        ]);
        let names: Vec<_> = shelved.iter().map(|found| found.title.as_str()).collect();
        assert_eq!(names, ["New", "Asked for"]);
        assert_eq!(not_in_library((0..50).map(|at| found(&"x".repeat(at + 1), State::New, None)).collect()).len(), PER_SHELF);
    }
}
