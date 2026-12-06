//! Switching a show to English once its dub is out. Turned on for a show
//! from its details page (X, "Switch to English when it's out") or from the
//! tracks panel over one of its episodes (Y); kept per show in
//! `~/.local/state/molcajete/english.json`.
//!
//! The `english` thread looks every half hour, and at once when a show is
//! turned on or the home screen signs in. For each show turned on, it reads
//! the episodes in the library whose sound Jellyfin knows, and takes those
//! with none of it in English. Each of those is looked for through the
//! indexers (versions.rs). A version with English sound that names that very
//! episode is taken instead, downloaded, as Other versions would (the old
//! file goes in the trash, and comes back if the new one cannot be asked
//! for). The home screen says so twice (home/english.rs): once it is on its
//! way, and once it is in, with Y to open the show.
//!
//! Dubs come out a week or a few after the original, so most looks find
//! nothing. An episode looked for in vain is not asked about again for six
//! hours, and only a few are asked about each round, so a show that is
//! never dubbed costs a few searches a day.

use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{
    jellyfin::{self, Episode, Session},
    schedule,
    trash::{Ask, Kind},
    versions,
};

/// How often the shows turned on are looked through.
const EVERY: Duration = Duration::from_secs(30 * 60);
/// How long an episode looked for in vain is left before it is looked for again.
const LOOK_AGAIN: u64 = 6 * 3600;
/// Episodes asked about at most in one round, over every show.
const PER_ROUND: usize = 6;
/// Releases tried for one episode, best first, when Sonarr reads one as
/// something else.
const TRIES: usize = 3;
/// How often an English version on its way is asked about, and for how long.
const FOLLOW_EVERY: Duration = Duration::from_secs(15);
const FOLLOW_FOR: Duration = Duration::from_secs(6 * 3600);

/// A show turned on: its name, and the episodes looked for in vain, by
/// code ("S3E8"), with when.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Show {
    title: String,
    #[serde(default)]
    looked: BTreeMap<String, u64>,
}

/// Everything kept, by the show's Jellyfin id.
type Shows = BTreeMap<String, Show>;

static SHOWS: Mutex<Option<Shows>> = Mutex::new(None);

/// Episodes with an English version on its way (`series/S3E8`): left alone
/// until it is in.
static ON_ITS_WAY: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn file() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))?;
    Some(state.join("molcajete/english.json"))
}

fn load(path: &Path) -> Shows {
    std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

/// Whole or not at all (`write_atomic`).
fn save(path: &Path, shows: &Shows) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(shows).map_err(std::io::Error::other)?;
    crate::library::write_atomic(path, |temp| std::fs::write(temp, text))
}

/// Runs `change` on what is kept, read first if it has not been, and saves
/// it after when `change` says it changed.
fn with_shows<T>(change: impl FnOnce(&mut Shows) -> (T, bool)) -> T {
    let mut kept = SHOWS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let path = file();
    let shows = kept.get_or_insert_with(|| path.as_deref().map(load).unwrap_or_default());
    let (answer, changed) = change(shows);
    if changed && let Some(path) = &path {
        let _ = save(path, shows);
    }
    answer
}

/// Whether the show (its Jellyfin id) is turned on.
pub fn is_on(series: &str) -> bool {
    with_shows(|shows| (shows.contains_key(series), false))
}

/// Turns the show on or off.
pub fn set(series: &str, title: &str, on: bool) {
    with_shows(|shows| {
        let changed = if on {
            // Turned on (again): everything is worth a look at once.
            shows.insert(series.to_string(), Show { title: title.to_string(), looked: BTreeMap::new() });
            true
        } else {
            shows.remove(series).is_some()
        };
        ((), changed)
    });
}

/// What the home screen hears.
#[derive(Clone, Debug, PartialEq)]
pub enum News {
    /// An English version is on its way for an episode (`part`: "S3:E8 ·
    /// Hemp and Folk Religion"), `words` saying which ("English + Japanese").
    Coming { series: String, title: String, part: String, words: String },
    /// It is in the library.
    Arrived { series: String, title: String, part: String },
    /// One was found but could not be taken.
    Failed { title: String, part: String, why: String },
    /// Looked at once after being turned on: how many episodes still have
    /// no English sound and none to switch to yet.
    Waiting { title: String, episodes: usize },
}

/// Where news goes: false once nobody is listening (the home screen has
/// gone), which ends the thread.
type Tell = Arc<dyn Fn(News) -> bool + Send + Sync>;

/// Asks the thread to look now.
#[derive(Clone)]
pub struct Watcher {
    poke: mpsc::Sender<(Session, Option<String>)>,
}

impl Watcher {
    /// Looks through every show now with `session`; `asked` is a show just
    /// turned on, which hears back even when nothing is found.
    pub fn look_now(&self, session: Session, asked: Option<String>) {
        let _ = self.poke.send((session, asked));
    }
}

/// Starts the `english` thread. It waits for a session (`look_now`).
pub fn start(tell: impl Fn(News) -> bool + Send + Sync + 'static) -> Option<Watcher> {
    let tell: Tell = Arc::new(tell);
    let (poke, poked) = mpsc::channel::<(Session, Option<String>)>();
    std::thread::Builder::new()
        .name("english".into())
        .spawn(move || {
            let mut session: Option<Session> = None;
            loop {
                let asked = match poked.recv_timeout(EVERY) {
                    Ok((new, asked)) => {
                        session = Some(new);
                        asked
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                };
                if let Some(session) = &session
                    && look(session, asked.as_deref(), &tell).is_err()
                {
                    return;
                }
            }
        })
        .ok()?;
    Some(Watcher { poke })
}

/// Whether an episode's sound is known and none of it is English.
pub fn lacks_english(audio: &[String]) -> bool {
    !audio.is_empty() && !audio.iter().any(|language| language == "English")
}

/// "S3E8": what an episode is kept under.
fn code(episode: &Episode) -> Option<String> {
    Some(format!("S{}E{}", episode.season_number?, episode.number?))
}

/// The episodes of a show worth looking for now: no English sound, not on
/// their way, and not looked for in vain lately. Also how many were looked
/// for lately (still waiting).
fn worth_looking(series: &str, show: &Show, episodes: &[Episode], on_its_way: &HashSet<String>, now: u64) -> (Vec<Episode>, usize) {
    let mut waiting = 0;
    let mut wanted = Vec::new();
    for episode in episodes.iter().filter(|episode| lacks_english(&episode.audio)) {
        let Some(code) = code(episode) else { continue };
        if on_its_way.contains(&format!("{series}/{code}")) {
            continue;
        }
        if show.looked.get(&code).is_some_and(|when| now.saturating_sub(*when) < LOOK_AGAIN) {
            waiting += 1;
            continue;
        }
        wanted.push(episode.clone());
    }
    (wanted, waiting)
}

/// One round over every show turned on. Errs only when the home screen has
/// gone (its events cannot be sent).
fn look(session: &Session, asked: Option<&str>, tell: &Tell) -> Result<(), ()> {
    let shows = with_shows(|shows| (shows.clone(), false));
    let mut budget = PER_ROUND;
    for (series, show) in shows {
        let Ok(episodes) = jellyfin::all_episodes(session, &series) else { continue };
        let on_its_way = ON_ITS_WAY.lock().ok().and_then(|set| set.clone()).unwrap_or_default();
        let (wanted, mut waiting) = worth_looking(&series, &show, &episodes, &on_its_way, schedule::now());
        let mut switched = 0;
        for episode in wanted {
            // Turned off while this round was searching: nothing more of it.
            if !is_on(&series) {
                break;
            }
            if budget == 0 {
                waiting += 1;
                continue;
            }
            budget -= 1;
            let Some(code) = code(&episode) else { continue };
            match switch(session, &series, &show.title, &episode, tell) {
                Ok(true) => switched += 1,
                Ok(false) => {
                    waiting += 1;
                    looked_in_vain(&series, &code);
                }
                Err(why) => {
                    looked_in_vain(&series, &code);
                    let part = part_of(&episode);
                    if !tell(News::Failed { title: show.title.clone(), part, why }) {
                        return Err(());
                    }
                }
            }
        }
        if asked == Some(series.as_str()) && switched == 0 && !tell(News::Waiting { title: show.title.clone(), episodes: waiting }) {
            return Err(());
        }
    }
    Ok(())
}

fn looked_in_vain(series: &str, code: &str) {
    let now = schedule::now();
    with_shows(|shows| match shows.get_mut(series) {
        Some(show) => {
            show.looked.insert(code.to_string(), now);
            ((), true)
        }
        None => ((), false),
    });
}

/// "S3:E8  ·  Hemp and Folk Religion".
fn part_of(episode: &Episode) -> String {
    let code = episode.code();
    if code.is_empty() { episode.name.clone() } else { format!("{code}  ·  {}", episode.name) }
}

/// Looks for an English version of `episode` and takes the best one Sonarr
/// accepts as that episode. True when one is on its way.
fn switch(session: &Session, series: &str, title: &str, episode: &Episode, tell: &Tell) -> Result<bool, String> {
    let part = part_of(episode);
    let ask = Ask { id: episode.media.id.clone(), kind: Kind::Episode, title: title.to_string(), part: part.clone(), picture: None };
    let found = versions::find(session, &ask)?;
    for version in versions::english_first(&found.place, &found.versions).into_iter().take(TRIES) {
        // The search takes a minute or two: turned off meanwhile, the old
        // file stays where it is.
        if !is_on(series) {
            return Ok(false);
        }
        match versions::take(session, &ask, &found, version, false) {
            Ok(_) => {
                let key = code(episode).map(|code| format!("{series}/{code}")).unwrap_or_default();
                if let Ok(mut set) = ON_ITS_WAY.lock() {
                    set.get_or_insert_with(HashSet::new).insert(key.clone());
                }
                let news = News::Coming { series: series.to_string(), title: title.to_string(), part: part.clone(), words: version.sound.words() };
                tell(news);
                let coming = Following { session: session.clone(), place: found.place.clone(), key, series: series.to_string(), title: title.to_string(), part, episode: episode.clone() };
                follow(coming, tell.clone());
                return Ok(true);
            }
            // Another show's or episode's release under a matching name:
            // nothing was changed, so the next one is tried.
            Err(why) if why.contains(versions::SOMETHING_ELSE) => continue,
            Err(why) => return Err(why),
        }
    }
    Ok(false)
}

/// An English version on its way, as `follow` keeps track of it.
struct Following {
    session: Session,
    place: versions::Place,
    /// `series/S3E8`, in `ON_ITS_WAY` until it is in or given up on.
    key: String,
    series: String,
    title: String,
    part: String,
    episode: Episode,
}

/// Asks how the version on its way is doing until Jellyfin has the episode
/// without other sound alone (then says it arrived) or the wait is too long (then
/// says where the version before is). Sonarr having the file is not enough:
/// Jellyfin may not have read it yet, and the name may have promised a dub
/// the file does not have.
fn follow(coming: Following, tell: Tell) {
    let _ = std::thread::Builder::new().name("english-coming".into()).spawn(move || {
        let start = std::time::Instant::now();
        let mut arrived = false;
        while start.elapsed() < FOLLOW_FOR {
            std::thread::sleep(FOLLOW_EVERY);
            if matches!(versions::coming(&coming.place), Ok(versions::Coming::Arrived)) && in_english(&coming) {
                arrived = true;
                break;
            }
        }
        if let Ok(mut set) = ON_ITS_WAY.lock() {
            set.get_or_insert_with(HashSet::new).remove(&coming.key);
        }
        let Following { series, title, part, .. } = coming;
        tell(if arrived {
            News::Arrived { series, title, part }
        } else {
            News::Failed { title, part, why: "it did not arrive in English in six hours; the version before is in Downloads > Trash".into() }
        });
    });
}

/// Whether Jellyfin has the episode `coming` is for, its sound English or
/// not named (a track with no language is left alone here, as in a round).
fn in_english(coming: &Following) -> bool {
    let Ok(episodes) = jellyfin::all_episodes(&coming.session, &coming.series) else { return false };
    episodes.iter().any(|episode| episode.season_number == coming.episode.season_number && episode.number == coming.episode.number && !lacks_english(&episode.audio))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn episode(season: u64, number: u64, audio: &[&str]) -> Episode {
        let item = json!({ "Id": format!("e{season}x{number}"), "Type": "Episode", "Name": "Name", "ParentIndexNumber": season, "IndexNumber": number });
        let mut episode = jellyfin::episode_of(&item).unwrap();
        episode.audio = audio.iter().map(|language| language.to_string()).collect();
        episode
    }

    #[test]
    fn only_episodes_known_to_lack_english_are_looked_for() {
        assert!(lacks_english(&["Japanese".into()]));
        assert!(!lacks_english(&["Japanese".into(), "English".into()]));
        // Not read yet: left alone rather than replaced blindly.
        assert!(!lacks_english(&[]));
    }

    #[test]
    fn an_episode_looked_for_in_vain_waits_six_hours_and_one_on_its_way_is_left_alone() {
        let now = 1_000_000;
        let episodes = [episode(3, 7, &["Japanese", "English"]), episode(3, 8, &["Japanese"]), episode(3, 9, &["Japanese"]), episode(3, 10, &["Japanese"]), episode(3, 11, &[])];
        let mut show = Show { title: "Show".into(), looked: BTreeMap::new() };
        show.looked.insert("S3E8".into(), now - 60);
        show.looked.insert("S3E9".into(), now - LOOK_AGAIN - 1);
        let on_its_way: HashSet<String> = ["show/S3E10".to_string()].into();
        let (wanted, waiting) = worth_looking("show", &show, &episodes, &on_its_way, now);
        let codes: Vec<String> = wanted.iter().filter_map(code).collect();
        assert_eq!(codes, ["S3E9"]);
        assert_eq!(waiting, 1, "S3E8 was looked for a minute ago");
    }

    #[test]
    fn what_is_kept_reads_back_and_damage_reads_as_nothing() {
        let dir = std::env::temp_dir().join(format!("molcajete-english-{}", std::process::id()));
        let path = dir.join("english.json");
        let mut shows = Shows::new();
        shows.insert("abc".into(), Show { title: "The Apothecary Diaries".into(), looked: [("S3E8".to_string(), 5)].into() });
        save(&path, &shows).unwrap();
        assert_eq!(load(&path), shows);
        std::fs::write(&path, "{ not json").unwrap();
        assert!(load(&path).is_empty());
        for text in crate::fuzz::texts(r#"{"abc":{"title":"T","looked":{"S3E8":5}}}"#) {
            let _ = serde_json::from_str::<Shows>(&text);
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
