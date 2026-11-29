//! Keeps the game shelves (Jump back in, Downloads, Games) in step with
//! Steam's files, and says when a download or update has finished.
//!
//! A thread looks at Steam's download log every couple of seconds, which is
//! one `stat`. The manifests are read again only when the log has changed,
//! every two seconds while a download is moving, and every half minute
//! otherwise (Steam writes play times without logging them).

use std::{
    path::Path,
    time::{Duration, Instant, SystemTime},
};

use futures::channel::mpsc::UnboundedSender;

use super::{Event, GREEN, Home};
use crate::{
    library::{self, Kind, Shelf},
    steam::{self, Game},
};

/// How often the log is looked at, and the manifests read while a download moves.
const LOOK_EVERY: Duration = Duration::from_secs(2);
/// How often the manifests are read when nothing is moving.
const READ_EVERY: Duration = Duration::from_secs(30);

/// Starts the thread. It sends fresh game shelves whenever something in
/// them changes, and once at the start.
pub(super) fn watch(events: UnboundedSender<Event>) {
    std::thread::spawn(move || {
        let log = steam::content_log();
        let mut seen: Option<(Vec<Game>, i64)> = None;
        let mut log_seen = None;
        let mut read_at = Instant::now();
        loop {
            let log_now = log.as_deref().and_then(modified);
            let moving = seen.as_ref().is_some_and(|(games, _)| games.iter().any(|game| game.download.running()));
            if seen.is_none() || moving || log_now != log_seen || read_at.elapsed() >= READ_EVERY {
                log_seen = log_now;
                read_at = Instant::now();
                let now = steam::now();
                // The day is part of it, so "Played today" turns into
                // "Played yesterday" overnight.
                let fresh = (steam::games(), steam::local_day(now));
                if seen.as_ref() != Some(&fresh) {
                    let finished = seen.as_ref().map(|(old, _)| finished(old, &fresh.0)).unwrap_or_default();
                    let shelves = library::game_shelves(&fresh.0, now);
                    if events.unbounded_send(Event::Games(shelves, finished)).is_err() {
                        return;
                    }
                    seen = Some(fresh);
                }
            }
            std::thread::sleep(LOOK_EVERY);
        }
    });
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

/// Games that had a download or update going (or waiting) before and are
/// ready to play now, each with whether it was an update.
fn finished(before: &[Game], now: &[Game]) -> Vec<(String, bool)> {
    now.iter()
        .filter(|game| game.installed && game.download == steam::Download::None)
        .filter_map(|game| {
            let old = before.iter().find(|old| old.id == game.id)?;
            (old.download != steam::Download::None || !old.installed).then(|| (game.name.clone(), old.installed))
        })
        .collect()
}

impl Home {
    /// Puts in the newest game shelves, and says which games became ready.
    pub(super) fn set_game_shelves(&mut self, shelves: Vec<Shelf>, finished: Vec<(String, bool)>) {
        self.replace_shelves(|kind| matches!(kind, Kind::Games | Kind::GameLibrary), shelves);
        match finished.as_slice() {
            [] => {}
            [(name, update)] => {
                self.notify(format!("{name} is ready"), if *update { "Update installed" } else { "Download finished" }, GREEN)
            }
            many => {
                let names: Vec<&str> = many.iter().map(|(name, _)| name.as_str()).collect();
                self.notify(format!("{} games are ready", many.len()), names.join(", "), GREEN)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use steam::{Bytes, Download};

    fn game(id: &str, installed: bool, download: Download) -> Game {
        Game { id: id.into(), name: format!("Game {id}"), installed, last_played: 0, minutes: 0, download }
    }

    #[test]
    fn says_which_downloads_finished() {
        let moving = Download::Running(Bytes { downloaded: 1, to_download: 2, staged: 0, to_stage: 0 });
        let before = [
            game("1", true, moving),
            game("2", false, moving),
            game("3", true, Download::Waiting(5)),
            game("4", true, Download::None),
            game("5", true, moving),
        ];
        let now = [
            game("1", true, Download::None),
            game("2", true, Download::None),
            game("3", true, Download::None),
            game("4", true, Download::None),
            game("5", true, moving),
            // Installed while nobody was looking: no notice for a game never seen.
            game("6", true, Download::None),
        ];
        let names = |list: &[(&str, bool)]| list.iter().map(|(name, update)| (name.to_string(), *update)).collect::<Vec<_>>();
        // Game 2 was a first download; the others were updates.
        assert_eq!(finished(&before, &now), names(&[("Game 1", true), ("Game 2", false), ("Game 3", true)]));
    }
}
