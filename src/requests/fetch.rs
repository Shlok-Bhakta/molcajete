//! Downloading the page's pictures: posters for the shelves, results and
//! requests, and the wide picture behind whatever has focus. A few threads
//! take them from one queue while the page is open; a picture wanted now
//! (the first screen of a shelf, a backdrop) goes to the front. Each is
//! fetched once and kept in `~/.cache/molcajete/tmdb`, which is trimmed of
//! its oldest pictures when it grows large.

use std::{
    collections::{HashSet, VecDeque},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};

use super::{
    Update,
    api::{self, Size},
};

const WORKERS: usize = 4;
/// The cache folder is brought back under this, oldest pictures first.
const CACHE_LIMIT: u64 = 400 * 1024 * 1024;
const CACHE_AGE: Duration = Duration::from_secs(45 * 86_400);

type Queue = Arc<(Mutex<VecDeque<(Size, String)>>, Condvar)>;

pub struct Fetcher {
    queue: Queue,
    /// Everything asked for so far: nothing is fetched twice.
    asked: HashSet<String>,
    /// False in a page that never reads anything (tests).
    running: bool,
}

impl Fetcher {
    /// Takes requests but fetches nothing.
    pub fn idle() -> Fetcher {
        Fetcher { queue: Arc::default(), asked: HashSet::new(), running: false }
    }

    /// Fetches on a few threads until `alive` turns false.
    pub fn start(send: Arc<dyn Fn(Update) + Send + Sync>, alive: Arc<AtomicBool>) -> Fetcher {
        let queue: Queue = Arc::default();
        for index in 0..WORKERS {
            let (queue, send, alive) = (queue.clone(), send.clone(), alive.clone());
            let _ = std::thread::Builder::new().name(format!("requests-pictures-{index}")).spawn(move || {
                if index == 0 {
                    trim_cache();
                }
                while alive.load(Ordering::Relaxed) {
                    let job = {
                        let Ok(mut jobs) = queue.0.lock() else { return };
                        match jobs.pop_front() {
                            Some(job) => Some(job),
                            None => {
                                // Woken by a new job, or to see whether the page is still open.
                                let _ = queue.1.wait_timeout(jobs, Duration::from_millis(250));
                                None
                            }
                        }
                    };
                    if let Some((size, path)) = job
                        && let Some(file) = api::picture(size, &path)
                    {
                        send(Update::Picture(size.key(&path), file));
                    }
                }
            });
        }
        Fetcher { queue, asked: HashSet::new(), running: true }
    }

    /// Asks for the picture at `path`, ahead of the others when `now`.
    pub fn want(&mut self, size: Size, path: &str, now: bool) {
        if !self.asked.insert(size.key(path)) || !self.running {
            return;
        }
        if let Ok(mut jobs) = self.queue.0.lock() {
            if now {
                jobs.push_front((size, path.to_string()));
            } else {
                jobs.push_back((size, path.to_string()));
            }
        }
        self.queue.1.notify_one();
    }

    #[cfg(test)]
    pub fn asked(&self, size: Size, path: &str) -> bool {
        self.asked.contains(&size.key(path))
    }
}

/// Which of `files` (name, bytes, last written) to delete: those older
/// than `CACHE_AGE`, then the oldest until the rest fit in `limit`.
fn to_trim(mut files: Vec<(String, u64, SystemTime)>, now: SystemTime, limit: u64) -> Vec<String> {
    files.sort_by_key(|(_, _, written)| *written);
    let mut total: u64 = files.iter().map(|(_, bytes, _)| bytes).sum();
    let mut gone = Vec::new();
    for (name, bytes, written) in files {
        let old = now.duration_since(written).is_ok_and(|age| age > CACHE_AGE);
        if old || total > limit {
            total -= bytes;
            gone.push(name);
        }
    }
    gone
}

fn trim_cache() {
    let Some(dir) = api::cache_dir() else { return };
    let files: Vec<(String, u64, SystemTime)> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let meta = entry.metadata().ok().filter(|meta| meta.is_file())?;
            Some((entry.file_name().to_str()?.to_string(), meta.len(), meta.modified().ok()?))
        })
        .collect();
    for name in to_trim(files, SystemTime::now(), CACHE_LIMIT) {
        let _ = std::fs::remove_file(dir.join(name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_asked_for_twice() {
        let mut fetcher = Fetcher::idle();
        fetcher.want(Size::Poster, "/a.jpg", false);
        fetcher.want(Size::Poster, "/a.jpg", true);
        assert!(fetcher.asked(Size::Poster, "/a.jpg") && !fetcher.asked(Size::Backdrop, "/a.jpg"));
        // An idle one keeps no queue.
        assert!(fetcher.queue.0.lock().unwrap().is_empty());
        // A running one puts what is wanted now in front.
        fetcher.running = true;
        fetcher.want(Size::Poster, "/b.jpg", false);
        fetcher.want(Size::Backdrop, "/c.jpg", true);
        let jobs: Vec<(Size, String)> = fetcher.queue.0.lock().unwrap().iter().cloned().collect();
        assert_eq!(jobs, [(Size::Backdrop, "/c.jpg".to_string()), (Size::Poster, "/b.jpg".to_string())]);
    }

    #[test]
    fn the_cache_loses_its_oldest_pictures_first() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(400 * 86_400);
        let days_ago = |days: u64| now - Duration::from_secs(days * 86_400);
        let files = vec![("new".to_string(), 40, days_ago(1)), ("ancient".to_string(), 10, days_ago(100)), ("older".to_string(), 40, days_ago(20)), ("old".to_string(), 40, days_ago(10))];
        // Past its age whatever the room; then the oldest until it fits.
        assert_eq!(to_trim(files.clone(), now, 1000), ["ancient"]);
        assert_eq!(to_trim(files.clone(), now, 90), ["ancient", "older"]);
        assert_eq!(to_trim(files, now, 0), ["ancient", "older", "old", "new"]);
    }
}
