//! The Trash tab: what was put in the trash from a details page (trash/),
//! the newest first, each with its size and the days it has left. A on one
//! puts it back or deletes it now; the first row empties the whole trash.

use super::*;
use crate::trash::{self, Entry};

/// What the question on the Trash tab is about.
#[derive(Clone, Debug, PartialEq)]
pub enum TrashWhat {
    /// One thing, by its folder in the trash.
    One(PathBuf),
    All,
}

impl TrashWhat {
    pub fn choices(&self) -> &'static [&'static str] {
        match self {
            TrashWhat::One(_) => &["Put it back", "Delete it now", "Cancel"],
            TrashWhat::All => &["Delete everything in it", "Cancel"],
        }
    }

    /// The choice it opens on: what is deleted here is gone for good, so one
    /// press too many deletes nothing.
    fn start(&self) -> usize {
        match self {
            TrashWhat::One(_) => 0,
            TrashWhat::All => 1,
        }
    }
}

enum Job {
    PutBack,
    Delete,
}

impl Requests {
    /// Reads what is in the trash, on a thread of its own.
    pub(super) fn read_trash(&self) {
        let send = self.send.clone();
        std::thread::spawn(move || send(Update::Trash(trash::list())));
    }

    pub(super) fn trash_entries(&self) -> &[Entry] {
        self.trash.as_deref().unwrap_or(&[])
    }

    /// Rows: "Empty the trash", then each thing in it; none when empty.
    pub(super) fn trash_rows(&self) -> usize {
        match self.trash_entries().len() {
            0 => 0,
            count => count + 1,
        }
    }

    pub(super) fn trash_nav(&mut self, nav: Nav) -> Outcome {
        let rows = self.trash_rows();
        match nav {
            Nav::Up if self.trash_row > 0 => self.trash_row -= 1,
            Nav::Down if self.trash_row + 1 < rows => self.trash_row += 1,
            Nav::Select if rows > 0 => {
                let what = match self.trash_row.checked_sub(1).and_then(|at| self.trash_entries().get(at)) {
                    Some(entry) => TrashWhat::One(entry.folder.clone()),
                    None => TrashWhat::All,
                };
                let choice = what.start();
                self.open_popup(Popup::Trash { what, choice });
            }
            Nav::Back | Nav::Left => self.in_tab = false,
            _ => {}
        }
        Outcome::Stay
    }

    pub(super) fn trash_popup_nav(&mut self, nav: Nav) -> Outcome {
        let Some(Popup::Trash { what, choice }) = self.popup.as_mut() else { return Outcome::Stay };
        let count = what.choices().len();
        match nav {
            Nav::Up | Nav::Left if *choice > 0 => {
                *choice -= 1;
                sound::play(Sound::Move);
            }
            Nav::Down | Nav::Right if *choice + 1 < count => {
                *choice += 1;
                sound::play(Sound::Move);
            }
            Nav::Select => {
                let (what, choice) = (what.clone(), *choice);
                self.popup = None;
                self.trash_job(what, choice);
            }
            Nav::Back => {
                self.popup = None;
                sound::play(Sound::Back);
            }
            _ => {}
        }
        Outcome::Stay
    }

    /// Does what was chosen, on a thread of its own, then reads the trash
    /// again.
    fn trash_job(&mut self, what: TrashWhat, choice: usize) {
        let job = match (&what, choice) {
            (TrashWhat::One(_), 0) => Job::PutBack,
            (TrashWhat::One(_), 1) | (TrashWhat::All, 0) => Job::Delete,
            _ => {
                sound::play(Sound::Back);
                return;
            }
        };
        let entries: Vec<Entry> = match &what {
            TrashWhat::One(folder) => self.trash_entries().iter().filter(|entry| &entry.folder == folder).cloned().collect(),
            TrashWhat::All => self.trash_entries().to_vec(),
        };
        if entries.is_empty() {
            return;
        }
        sound::play(Sound::Select);
        self.say(if matches!(job, Job::PutBack) { "Putting it back…" } else { "Deleting…" }, false);
        let send = self.send.clone();
        std::thread::spawn(move || {
            let said = match job {
                Job::PutBack => put_back_words(&entries[0], trash::take_out(&entries[0])),
                Job::Delete => delete_words(&entries, entries.iter().map(trash::delete_now).collect()),
            };
            send(Update::TrashDone(said.0, said.1));
            send(Update::Trash(trash::list()));
        });
    }
}

/// What putting `entry` back comes to, and whether it is an error.
fn put_back_words(entry: &Entry, result: Result<trash::Restored, String>) -> (String, bool) {
    match result {
        Ok(restored) if restored.left == 0 => (format!("Put back: {}", entry.name()), false),
        Ok(restored) => (format!("Put back, but {} already there again stayed in the trash", plural(restored.left, "file", "files")), false),
        Err(error) => (in_short(&error), true),
    }
}

/// An error of the trash's as a TV says it: a file by its name rather than
/// the whole way to it, and without the system's number for what went wrong.
fn in_short(error: &str) -> String {
    let (what, why) = error.split_once(": ").unwrap_or((error, ""));
    let what = match what.split_once(" /") {
        Some((said, path)) => format!("{said} {}", path.rsplit('/').next().unwrap_or(path)),
        None => what.to_string(),
    };
    let why = match why.split_once(" (os error ") {
        Some((why, rest)) => format!("{why}{}", rest.split_once(')').map_or("", |(_, rest)| rest)),
        None => why.to_string(),
    };
    if why.is_empty() { what } else { format!("{what}: {why}") }
}

/// What deleting `entries` came to.
fn delete_words(entries: &[Entry], results: Vec<Result<(), String>>) -> (String, bool) {
    let freed: u64 = entries.iter().zip(&results).filter(|(_, result)| result.is_ok()).map(|(entry, _)| entry.bytes).sum();
    match (entries, results.iter().find_map(|result| result.as_ref().err())) {
        (_, Some(error)) => (in_short(error), true),
        ([one], None) => (format!("Deleted {}  ·  {} freed", one.name(), downloads::size_words(freed)), false),
        (all, None) => (format!("Deleted {}  ·  {} freed", plural(all.len(), "thing", "things"), downloads::size_words(freed)), false),
    }
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_says_which_file_and_why_in_short() {
        let long = "Could not move /srv/media/library/tv/Show/Season 1/Show - S01E01.mkv: Permission denied (os error 13). Part of it is in the trash; put it back from there";
        assert_eq!(in_short(long), "Could not move Show - S01E01.mkv: Permission denied. Part of it is in the trash; put it back from there");
        assert_eq!(in_short("Could not delete Breaking Bad  ·  S1:E7: Permission denied (os error 13)"), "Could not delete Breaking Bad  ·  S1:E7: Permission denied");
        assert_eq!(in_short("Already gone"), "Already gone");
    }

    fn entry(name: &str, bytes: u64) -> Entry {
        Entry {
            kind: trash::Kind::Movie,
            title: name.into(),
            part: String::new(),
            trashed: 0,
            bytes,
            files: vec![],
            held: trash::Held::Nothing,
            picture: None,
            refresh: None,
            folder: PathBuf::from(format!("/lib/.trash/{name}")),
        }
    }

    #[test]
    fn what_each_job_says() {
        let gb = 1024 * 1024 * 1024;
        let film = entry("Brave", 2 * gb);
        assert_eq!(put_back_words(&film, Ok(trash::Restored { paths: vec![], left: 0 })), ("Put back: Brave".to_string(), false));
        assert_eq!(put_back_words(&film, Ok(trash::Restored { paths: vec![], left: 1 })).0, "Put back, but 1 file already there again stayed in the trash");
        assert_eq!(put_back_words(&film, Err("Sonarr: down".into())), ("Sonarr: down".to_string(), true));
        assert_eq!(delete_words(std::slice::from_ref(&film), vec![Ok(())]).0, "Deleted Brave  ·  2.0 GB freed");
        let both = [film.clone(), entry("Bolt", gb)];
        assert_eq!(delete_words(&both, vec![Ok(()), Ok(())]).0, "Deleted 2 things  ·  3.0 GB freed");
        assert_eq!(delete_words(&both, vec![Ok(()), Err("busy".into())]), ("busy".to_string(), true));
    }

    #[test]
    fn the_first_row_empties_the_trash_and_the_rest_are_its_things() {
        let mut page = Requests::new(|_| {});
        page.tab = Tab::Trash.index();
        page.in_tab = true;
        // Empty: nothing to choose.
        page.trash = Some(vec![]);
        let _ = page.nav(Nav::Select, false);
        assert!(page.popup.is_none());
        page.trash = Some(vec![entry("Brave", 1), entry("Bolt", 1)]);
        let _ = page.nav(Nav::Select, false);
        assert_eq!(page.popup, Some(Popup::Trash { what: TrashWhat::All, choice: 1 }));
        let _ = page.nav(Nav::Back, false);
        let _ = page.nav(Nav::Down, false);
        let _ = page.nav(Nav::Down, false);
        let _ = page.nav(Nav::Down, false);
        let _ = page.nav(Nav::Select, false);
        assert_eq!(page.popup, Some(Popup::Trash { what: TrashWhat::One(PathBuf::from("/lib/.trash/Bolt")), choice: 0 }));
        // Cancel is last; B or Cancel leaves everything as it was.
        let _ = page.nav(Nav::Down, false);
        let _ = page.nav(Nav::Down, false);
        let _ = page.nav(Nav::Down, false);
        assert_eq!(page.popup, Some(Popup::Trash { what: TrashWhat::One(PathBuf::from("/lib/.trash/Bolt")), choice: 2 }));
        let _ = page.nav(Nav::Select, false);
        assert!(page.popup.is_none());
        assert_eq!(page.trash_entries().len(), 2);
    }
}
