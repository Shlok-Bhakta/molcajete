use std::{
    io::Read,
    sync::{Arc, Mutex, Once},
};

use serde_json::{Value, json};

use super::*;
use crate::requests::servers::Server;

/// Every test's trash folders are remembered in one file of its own, not
/// the real list.
fn private_places() {
    static SET: Once = Once::new();
    SET.call_once(|| {
        let file = std::env::temp_dir().join(format!("molcajete-trash-places-{}.json", std::process::id()));
        // Set once, before any test reads it.
        unsafe { std::env::set_var("MOLCAJETE_TRASH_PLACES", file) };
    });
}

fn library(name: &str) -> PathBuf {
    private_places();
    let dir = std::env::temp_dir().join(format!("molcajete-trash-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn touch(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A stand-in Sonarr or Radarr: `state` holds what it knows ("series",
/// "episode", "episodefile", "movie" lists), changed by PUTs as the real
/// ones are; every request is noted in `asked` as "METHOD path".
struct Arr {
    server: Server,
    state: Arc<Mutex<Value>>,
    asked: Arc<Mutex<Vec<String>>>,
}

fn read_request(stream: &mut std::net::TcpStream) -> (String, String, Value) {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let read = stream.read(&mut chunk).unwrap_or(0);
        if read == 0 {
            break bytes.len();
        }
        bytes.extend_from_slice(&chunk[..read]);
        if let Some(at) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = String::from_utf8_lossy(&bytes[..head_end.min(bytes.len())]).to_string();
    let length = head.lines().find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|n| n.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0);
    while bytes.len() < head_end + length {
        let read = stream.read(&mut chunk).unwrap_or(0);
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
    let mut first = head.lines().next().unwrap_or("").split(' ');
    let (method, path) = (first.next().unwrap_or("").to_string(), first.next().unwrap_or("").to_string());
    let body = serde_json::from_slice(&bytes[head_end.min(bytes.len())..]).unwrap_or(Value::Null);
    (method, path, body)
}

fn answer(state: &mut Value, method: &str, path: &str, body: Value) -> Value {
    let (route, query) = path.split_once('?').unwrap_or((path, ""));
    let series_id = query.strip_prefix("seriesId=").and_then(|id| id.parse::<u64>().ok());
    let of_series = |list: &Value| Value::Array(list.as_array().unwrap().iter().filter(|item| item["seriesId"].as_u64() == series_id).cloned().collect());
    match (method, route) {
        ("GET", "/api/v3/series") => state["series"].clone(),
        ("GET", "/api/v3/movie") => state["movie"].clone(),
        ("GET", "/api/v3/episode") => of_series(&state["episode"]),
        ("GET", "/api/v3/episodefile") => of_series(&state["episodefile"]),
        ("GET", route) if route.starts_with("/api/v3/series/") => {
            let id: u64 = route.rsplit('/').next().unwrap().parse().unwrap();
            state["series"].as_array().unwrap().iter().find(|show| show["id"].as_u64() == Some(id)).cloned().unwrap_or(Value::Null)
        }
        ("PUT", route) if route.starts_with("/api/v3/series/") => {
            let id = body["id"].as_u64();
            // As Sonarr does: a season turned on or off takes all its episodes with it.
            let before = state["series"].as_array().unwrap().iter().find(|show| show["id"].as_u64() == id).cloned().unwrap_or(Value::Null);
            for season in body["seasons"].as_array().into_iter().flatten() {
                let number = season["seasonNumber"].as_u64();
                let was = before["seasons"].as_array().into_iter().flatten().find(|old| old["seasonNumber"].as_u64() == number).map(|old| old["monitored"].clone());
                if was.is_some_and(|was| was != season["monitored"]) {
                    for episode in state["episode"].as_array_mut().unwrap() {
                        if episode["seasonNumber"].as_u64() == number {
                            episode["monitored"] = season["monitored"].clone();
                        }
                    }
                }
            }
            for show in state["series"].as_array_mut().unwrap() {
                if show["id"].as_u64() == id {
                    *show = body.clone();
                }
            }
            body
        }
        ("PUT", "/api/v3/episode/monitor") => {
            let ids: Vec<u64> = body["episodeIds"].as_array().unwrap().iter().filter_map(Value::as_u64).collect();
            for episode in state["episode"].as_array_mut().unwrap() {
                if ids.contains(&episode["id"].as_u64().unwrap()) {
                    episode["monitored"] = body["monitored"].clone();
                }
            }
            json!([])
        }
        ("PUT", "/api/v3/movie/editor") => {
            let ids: Vec<u64> = body["movieIds"].as_array().unwrap().iter().filter_map(Value::as_u64).collect();
            for movie in state["movie"].as_array_mut().unwrap() {
                if ids.contains(&movie["id"].as_u64().unwrap()) {
                    movie["monitored"] = body["monitored"].clone();
                }
            }
            json!([])
        }
        ("POST", "/api/v3/command") => json!({ "id": 1 }),
        _ => Value::Null,
    }
}

fn arr(state: Value) -> Arr {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let server = Server { url: format!("http://{}", listener.local_addr().unwrap()), key: "0123456789abcdef".into() };
    let (state, asked) = (Arc::new(Mutex::new(state)), Arc::new(Mutex::new(Vec::new())));
    let (its_state, its_asked) = (state.clone(), asked.clone());
    listener.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        let until = std::time::Instant::now() + Duration::from_secs(30);
        while std::time::Instant::now() < until {
            let Ok((mut stream, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let (method, path, body) = read_request(&mut stream);
            its_asked.lock().unwrap().push(format!("{method} {path}"));
            let reply = answer(&mut its_state.lock().unwrap(), &method, &path, body).to_string();
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len());
        }
    });
    Arr { server, state, asked }
}

fn target(kind: Kind, library: &Path, paths: Vec<PathBuf>, season: Option<u64>) -> Target {
    Target { kind, title: "Show".into(), part: String::new(), season, library: library.to_path_buf(), paths, picture: None, refresh: None, hold: true }
}

fn monitored(state: &Mutex<Value>, list: &str, id: u64) -> bool {
    state.lock().unwrap()[list].as_array().unwrap().iter().find(|item| item["id"].as_u64() == Some(id)).unwrap()["monitored"] == json!(true)
}

/// A show with two seasons of two episodes each, watched for throughout,
/// and Sonarr knowing its folder by another name.
fn show_with_sonarr(lib: &Path) -> (PathBuf, Arr) {
    let show = lib.join("Show");
    for (season, episode) in [(1, 1), (1, 2), (2, 1), (2, 2)] {
        touch(&show.join(format!("Season {season}/Show S0{season}E0{episode}.mkv")), "video");
    }
    touch(&show.join("Season 1/Show S01E01.en.srt"), "subs");
    let alias = lib.with_extension("alias");
    let _ = std::fs::remove_file(&alias);
    std::os::unix::fs::symlink(lib, &alias).unwrap();
    let file = |season: u64, episode: u64| alias.join(format!("Show/Season {season}/Show S0{season}E0{episode}.mkv"));
    let state = json!({
        "series": [{ "id": 3, "path": alias.join("Show"), "monitored": true,
                     "seasons": [{ "seasonNumber": 1, "monitored": true }, { "seasonNumber": 2, "monitored": true }] }],
        "episodefile": [
            { "id": 11, "seriesId": 3, "path": file(1, 1) }, { "id": 12, "seriesId": 3, "path": file(1, 2) },
            { "id": 21, "seriesId": 3, "path": file(2, 1) }, { "id": 22, "seriesId": 3, "path": file(2, 2) },
        ],
        "episode": [
            { "id": 101, "seriesId": 3, "seasonNumber": 1, "episodeFileId": 11, "monitored": true },
            { "id": 102, "seriesId": 3, "seasonNumber": 1, "episodeFileId": 12, "monitored": true },
            { "id": 201, "seriesId": 3, "seasonNumber": 2, "episodeFileId": 21, "monitored": true },
            { "id": 202, "seriesId": 3, "seasonNumber": 2, "episodeFileId": 22, "monitored": false },
        ],
    });
    (show, arr(state))
}

#[test]
fn an_episode_goes_in_unwatched_for_and_comes_back_as_it_was() {
    let lib = library("episode");
    let (show, sonarr) = show_with_sonarr(&lib);
    let episode = show.join("Season 1/Show S01E01.mkv");
    let subs = show.join("Season 1/Show S01E01.en.srt");
    let entry = put(&target(Kind::Episode, &lib, vec![episode.clone(), subs.clone()], Some(1)), &sonarr.server, &Server::default()).unwrap();
    // Out of the library, in its trash, which Jellyfin is told to ignore.
    assert!(!episode.exists() && !subs.exists());
    assert!(lib.join(".trash/.ignore").exists());
    assert_eq!(std::fs::read_to_string(entry.folder.join(&entry.files[0].stored)).unwrap(), "video");
    assert_eq!(entry.held, Held::Show { id: 3, show: false, seasons: vec![], episodes: vec![101], quiet: vec![] });
    assert!(!monitored(&sonarr.state, "episode", 101));
    assert!(monitored(&sonarr.state, "episode", 102), "only its own episode");
    assert!(sonarr.asked.lock().unwrap().iter().any(|asked| asked == "POST /api/v3/command"));
    // Listed from the remembered trash folders, read back whole.
    let listed = list_in(&places());
    let found = listed.iter().find(|listed| listed.folder == entry.folder).unwrap();
    assert_eq!(found, &entry);
    let restored = restore(found, &sonarr.server, &Server::default()).unwrap();
    assert_eq!(restored, Restored { paths: vec![episode.clone(), subs.clone()], left: 0 });
    assert_eq!(std::fs::read_to_string(&episode).unwrap(), "video");
    assert!(subs.exists());
    assert!(monitored(&sonarr.state, "episode", 101));
    assert!(!entry.folder.exists());
    let _ = std::fs::remove_dir_all(&lib);
}

#[test]
fn a_season_and_its_watched_episodes_are_let_go_and_only_those_come_back() {
    let lib = library("season");
    let (show, sonarr) = show_with_sonarr(&lib);
    let season = show.join("Season 2");
    let entry = put(&target(Kind::Season, &lib, vec![season.clone()], Some(2)), &sonarr.server, &Server::default()).unwrap();
    assert!(!season.exists() && show.join("Season 1").exists());
    // Episode 202 was not watched for: not on the list to put back, and
    // turned off again once its season comes back on.
    assert_eq!(entry.held, Held::Show { id: 3, show: false, seasons: vec![2], episodes: vec![201], quiet: vec![202] });
    let seasons = |state: &Mutex<Value>| state.lock().unwrap()["series"][0]["seasons"].clone();
    assert_eq!(seasons(&sonarr.state), json!([{ "seasonNumber": 1, "monitored": true }, { "seasonNumber": 2, "monitored": false }]));
    restore(&entry, &sonarr.server, &Server::default()).unwrap();
    assert!(season.join("Show S02E02.mkv").exists());
    assert_eq!(seasons(&sonarr.state), json!([{ "seasonNumber": 1, "monitored": true }, { "seasonNumber": 2, "monitored": true }]));
    assert!(monitored(&sonarr.state, "episode", 201) && !monitored(&sonarr.state, "episode", 202));
    let _ = std::fs::remove_dir_all(&lib);
}

#[test]
fn a_show_no_one_watched_for_is_not_watched_for_after_either() {
    let lib = library("unwatched");
    let (show, sonarr) = show_with_sonarr(&lib);
    sonarr.state.lock().unwrap()["series"][0]["monitored"] = json!(false);
    let entry = put(&target(Kind::Show, &lib, vec![show.clone()], None), &sonarr.server, &Server::default()).unwrap();
    assert_eq!(entry.held, Held::Show { id: 3, show: false, seasons: vec![], episodes: vec![], quiet: vec![] });
    restore(&entry, &sonarr.server, &Server::default()).unwrap();
    assert!(!monitored(&sonarr.state, "series", 3));
    assert!(show.join("Season 2/Show S02E01.mkv").exists());
    // Watched for: stopped, and started again on the way out.
    sonarr.state.lock().unwrap()["series"][0]["monitored"] = json!(true);
    let entry = put(&target(Kind::Show, &lib, vec![show.clone()], None), &sonarr.server, &Server::default()).unwrap();
    assert!(!monitored(&sonarr.state, "series", 3));
    restore(&entry, &sonarr.server, &Server::default()).unwrap();
    assert!(monitored(&sonarr.state, "series", 3));
    let _ = std::fs::remove_dir_all(&lib);
}

#[test]
fn a_movie_is_let_go_by_radarr() {
    let lib = library("movie");
    let folder = lib.join("Film (2001)");
    touch(&folder.join("Film.mkv"), "video");
    let radarr = arr(json!({ "movie": [{ "id": 9, "path": folder, "monitored": true }] }));
    let entry = put(&target(Kind::Movie, &lib, vec![folder.clone()], None), &Server::default(), &radarr.server).unwrap();
    assert_eq!(entry.held, Held::Movie { id: 9, monitored: true });
    assert!(!monitored(&radarr.state, "movie", 9));
    restore(&entry, &Server::default(), &radarr.server).unwrap();
    assert!(monitored(&radarr.state, "movie", 9) && folder.join("Film.mkv").exists());
    let _ = std::fs::remove_dir_all(&lib);
}

#[test]
fn nothing_moves_when_sonarr_is_set_up_but_away() {
    let lib = library("away");
    let (show, _sonarr) = show_with_sonarr(&lib);
    // Nothing listens here.
    let away = Server { url: "http://127.0.0.1:9".into(), key: "0123456789abcdef".into() };
    let error = put(&target(Kind::Show, &lib, vec![show.clone()], None), &away, &Server::default()).unwrap_err();
    assert!(error.starts_with("Sonarr: ") && error.ends_with("Nothing was moved"), "{error}");
    assert!(show.join("Season 1/Show S01E01.mkv").exists());
    assert_eq!(std::fs::read_dir(lib.join(".trash")).unwrap().count(), 1, "only the .ignore");
    let _ = std::fs::remove_dir_all(&lib);
}

#[test]
fn nothing_outside_the_library_or_already_in_the_trash_goes_in() {
    let lib = library("refused");
    touch(&lib.join("Film/Film.mkv"), "video");
    let none = Server::default();
    assert!(put(&target(Kind::Movie, &lib, vec![lib.clone()], None), &none, &none).is_err());
    assert!(put(&target(Kind::Movie, &lib, vec![PathBuf::from("/etc")], None), &none, &none).is_err());
    assert!(put(&target(Kind::Movie, &lib, vec![lib.join("Nothing here")], None), &none, &none).is_err());
    assert!(put(&target(Kind::Movie, &lib, vec![], None), &none, &none).is_err());
    let entry = put(&target(Kind::Movie, &lib, vec![lib.join("Film")], None), &none, &none).unwrap();
    let inside = entry.folder.join(&entry.files[0].stored);
    assert!(put(&target(Kind::Movie, &lib, vec![inside], None), &none, &none).is_err());
    assert!(delete(&Entry { folder: lib.join("Film"), ..entry.clone() }).is_err(), "only ever deletes inside a trash folder");
    delete(&entry).unwrap();
    assert!(!entry.folder.exists());
    let _ = std::fs::remove_dir_all(&lib);
}

#[test]
fn what_was_downloaded_again_meanwhile_stays_and_the_rest_merges_back() {
    let lib = library("merge");
    let show = lib.join("Show");
    touch(&show.join("Season 1/e1.mkv"), "old one");
    touch(&show.join("Season 1/e2.mkv"), "old two");
    let none = Server::default();
    let entry = put(&target(Kind::Show, &lib, vec![show.clone()], None), &none, &none).unwrap();
    // Asked for again and partly downloaded since.
    touch(&show.join("Season 1/e1.mkv"), "new one");
    touch(&show.join("Season 2/e1.mkv"), "new season");
    let restored = restore(&entry, &none, &none).unwrap();
    assert_eq!(restored.left, 1);
    assert_eq!(std::fs::read_to_string(show.join("Season 1/e1.mkv")).unwrap(), "new one");
    assert_eq!(std::fs::read_to_string(show.join("Season 1/e2.mkv")).unwrap(), "old two");
    assert!(show.join("Season 2/e1.mkv").exists());
    // The one that was in the way is still in the trash, and says so.
    let rest = list_in(&places()).into_iter().find(|rest| rest.folder == entry.folder).unwrap();
    assert_eq!(rest.held, Held::Nothing);
    assert_eq!(std::fs::read_to_string(rest.folder.join(&rest.files[0].stored).join("Season 1/e1.mkv")).unwrap(), "old one");
    let _ = std::fs::remove_dir_all(&lib);
}

#[test]
fn a_move_cut_short_is_undone() {
    let lib = library("cut");
    touch(&lib.join("A/a.mkv"), "a");
    let none = Server::default();
    // Both pass the checks, but the second has gone with the first by the
    // time its turn comes: the first goes back and no entry is left.
    let entry = put(&target(Kind::Movie, &lib, vec![lib.join("A"), lib.join("A/a.mkv")], None), &none, &none);
    assert!(entry.unwrap_err().starts_with("Could not move"));
    assert_eq!(std::fs::read_to_string(lib.join("A/a.mkv")).unwrap(), "a");
    assert_eq!(std::fs::read_dir(lib.join(FOLDER)).unwrap().count(), 1, "only the .ignore");
    let _ = std::fs::remove_dir_all(&lib);
}

#[test]
fn only_what_has_been_in_long_enough_is_swept() {
    let lib = library("sweep");
    touch(&lib.join("Old/old.mkv"), "x");
    touch(&lib.join("New/new.mkv"), "x");
    let none = Server::default();
    let old = put(&target(Kind::Movie, &lib, vec![lib.join("Old")], None), &none, &none).unwrap();
    let new = put(&target(Kind::Movie, &lib, vec![lib.join("New")], None), &none, &none).unwrap();
    let place = vec![lib.join(FOLDER)];
    // A day short of the time: nothing.
    assert!(sweep(&place, old.trashed + KEEP.as_secs() - 86400).is_empty());
    assert_eq!(old.days_left(old.trashed + KEEP.as_secs() - 86400), 1);
    assert_eq!(old.days_left(old.trashed), 30);
    let mut aged = old.clone();
    aged.trashed -= KEEP.as_secs();
    save(&aged).unwrap();
    let swept = sweep(&place, now());
    assert_eq!(swept.len(), 1);
    assert_eq!(swept[0].folder, old.folder);
    assert!(!old.folder.exists() && new.folder.exists());
    let _ = std::fs::remove_dir_all(&lib);
}

#[test]
fn names_say_which_part() {
    let entry = Entry {
        kind: Kind::Season,
        title: "Breaking Bad".into(),
        part: "Season 2".into(),
        trashed: 0,
        bytes: 0,
        files: vec![],
        held: Held::Nothing,
        picture: None,
        refresh: None,
        folder: PathBuf::new(),
    };
    assert_eq!(entry.name(), "Breaking Bad  ·  Season 2");
    let of = |part: &str| Entry { part: part.into(), ..entry.clone() }.name();
    assert_eq!(of(""), "Breaking Bad");
    assert_eq!(of("S2:E3  ·  Bit by a Dead Bee  ·  the version before"), "Breaking Bad  ·  S2:E3  ·  Bit by a Dead Bee  ·  the version before");
    // Put there before it had a name.
    assert_eq!(of("S2:E3  ·  Episode 3  ·  the version before"), "Breaking Bad  ·  S2:E3  ·  the version before");
    assert_eq!(of("S2:E3  ·  Episode 4"), "Breaking Bad  ·  S2:E3  ·  Episode 4");
}

#[test]
fn a_season_or_show_takes_its_episodes_with_it() {
    let episode = |id: &str, season: &str, series: &str| {
        crate::jellyfin::media(&json!({ "Id": id, "Type": "Episode", "Name": id, "SeasonId": season, "SeriesId": series }), None, false).unwrap()
    };
    let ask = |kind: Kind, id: &str| Ask { id: id.into(), kind, title: String::new(), part: String::new(), picture: None };
    let (one, other) = (episode("e1", "s1", "show"), episode("e2", "s2", "show"));
    assert!(ask(Kind::Episode, "e1").covers(&one) && !ask(Kind::Episode, "e1").covers(&other));
    assert!(ask(Kind::Season, "s1").covers(&one) && !ask(Kind::Season, "s1").covers(&other));
    assert!(ask(Kind::Show, "show").covers(&one) && ask(Kind::Show, "show").covers(&other));
    assert!(!ask(Kind::Movie, "show").covers(&one));
}

#[test]
fn nothing_is_ever_moved_over_something_already_there() {
    let lib = library("noreplace");
    touch(&lib.join("a"), "mine");
    touch(&lib.join("b"), "arrived");
    let error = rename_new(&lib.join("a"), &lib.join("b")).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read_to_string(lib.join("b")).unwrap(), "arrived");
    assert_eq!(std::fs::read_to_string(lib.join("a")).unwrap(), "mine");
    let _ = std::fs::remove_dir_all(&lib);
}

#[test]
fn a_trash_folder_that_is_a_link_is_never_used() {
    let lib = library("linked");
    let elsewhere = library("linked-elsewhere");
    touch(&elsewhere.join("keep/entry.json"), "{}");
    std::os::unix::fs::symlink(&elsewhere, lib.join(FOLDER)).unwrap();
    touch(&lib.join("Film/Film.mkv"), "video");
    let none = Server::default();
    assert!(put(&target(Kind::Movie, &lib, vec![lib.join("Film")], None), &none, &none).is_err());
    assert!(lib.join("Film/Film.mkv").exists());
    assert!(list_in(&[lib.join(FOLDER)]).is_empty());
    let fake = Entry { kind: Kind::Movie, title: "x".into(), part: String::new(), trashed: 0, bytes: 0, files: vec![], held: Held::Nothing, picture: None, refresh: None, folder: lib.join(FOLDER).join("keep") };
    assert!(delete(&fake).is_err());
    assert!(elsewhere.join("keep/entry.json").exists());
    let _ = std::fs::remove_dir_all(&lib);
    let _ = std::fs::remove_dir_all(&elsewhere);
}

#[test]
fn what_is_no_longer_in_the_trash_cannot_be_put_back() {
    let lib = library("gone");
    touch(&lib.join("Film/Film.mkv"), "video");
    let none = Server::default();
    let entry = put(&target(Kind::Movie, &lib, vec![lib.join("Film")], None), &none, &none).unwrap();
    // Deleted meanwhile (the sweep, or another press).
    delete(&entry).unwrap();
    assert_eq!(restore(&entry, &none, &none).unwrap_err(), "It is no longer in the trash");
    assert!(!lib.join("Film").exists());
    let _ = std::fs::remove_dir_all(&lib);
}

#[test]
fn what_sonarr_was_watching_for_is_kept_when_it_stops_answering_halfway() {
    let lib = library("halfway");
    let (show, sonarr) = show_with_sonarr(&lib);
    let held = arr::plan(Kind::Show, None, std::slice::from_ref(&show), &sonarr.server, &Server::default()).unwrap();
    assert_eq!(held, Held::Show { id: 3, show: true, seasons: vec![], episodes: vec![], quiet: vec![] });
    // Asked fine, then gone before the change: the entry stays to put back later.
    let mut gone = sonarr.server.clone();
    let entry_count = || std::fs::read_dir(lib.join(FOLDER)).map_or(0, |entries| entries.count());
    gone.url = "http://127.0.0.1:9".into();
    assert!(arr::hold(&held, &gone, &Server::default()).is_err());
    assert!(arr::release(&held, &gone, &Server::default()).is_err());
    assert_eq!(entry_count(), 0);
    assert!(show.join("Season 1/Show S01E01.mkv").exists());
    let _ = std::fs::remove_dir_all(&lib);
}
