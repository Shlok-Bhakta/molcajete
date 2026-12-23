//! Tests of the Requests page as a whole: moving through it, and what it
//! makes of the news from its background threads.

use super::*;
use super::poll::without;

fn page() -> Requests {
    let mut page = Requests::new(|_| {});
    // Every server at a closed port, with a key of its own so none comes
    // from the environment: what the pages ask (or approve) on their own
    // threads never reaches a real Jellyseerr, Sonarr or Radarr.
    let offline = || servers::Server { url: "http://127.0.0.1:9".into(), key: "offline".into() };
    let servers = Servers { jellyseerr: offline(), sonarr: offline(), radarr: offline(), sabnzbd: offline(), prowlarr: offline() };
    page.servers = Arc::new(Mutex::new(servers));
    page
}

fn results() -> Vec<Found> {
    api::parse_search(&serde_json::from_str(include_str!("fixtures/search.json")).unwrap())
}

#[test]
fn the_page_starts_at_downloads_and_a_opens_a_request() {
    let mut page = page();
    assert_eq!(page.tab(), Tab::Downloads);
    // A request's page, with what the list knew of it.
    page.tab = Tab::Requests.index();
    page.in_tab = true;
    let list = api::parse_requests(&serde_json::from_str(include_str!("fixtures/requests.json")).unwrap());
    page.known.lock().unwrap().insert((MediaType::Movie, 707), Found { title: "Night Ferry".into(), poster: Some("/ferry.jpg".into()), ..title::unknown(MediaType::Movie, 707) });
    page.update(Update::Tracked(0, Ok((Counts::default(), list))));
    assert!(page.fetcher.asked(Size::Poster, "/ferry.jpg"));
    page.request_row = 1;
    page.nav(Nav::Select, false);
    let title = page.title().unwrap();
    assert_eq!((title.key(), title.title(), title.state()), ((MediaType::Movie, 707), "Night Ferry", State::Processing));
    // While a title's page is up, the tabs under it do not move.
    page.nav(Nav::Down, false);
    assert_eq!(page.request_row, 1);
}

#[test]
fn downloads_are_told_apart_by_title() {
    let mut page = page();
    let download = |id: &str, tmdb, left| Download {
        id: id.into(),
        tmdb,
        title: id.into(),
        detail: String::new(),
        sources: vec!["Sonarr"],
        size: 1000,
        left,
        speed: Some(10.),
        time_left: None,
        status: "Downloading".into(),
        queued: Vec::new(),
        nzo: None,
    };
    page.update(Update::Downloads(
        vec![download("a", Some((MediaType::Tv, 606)), 500), download("b", Some((MediaType::Tv, 606)), 100), download("c", Some((MediaType::Movie, 707)), 900), download("d", None, 0)],
        Vec::new(),
    ));
    let show = page.progress_of((MediaType::Tv, 606)).unwrap();
    assert_eq!((show.count, show.size, show.left, show.speed, show.eta), (2, 2000, 600, Some(20.), Some(50)));
    assert_eq!(show.words(), "2 downloads  ·  70%  ·  0 KB/s  ·  50 s left");
    assert_eq!(page.progress_of((MediaType::Movie, 707)).map(|progress| progress.count), Some(1));
    assert_eq!(page.progress_of((MediaType::Movie, 1)), None);
}

#[test]
fn ready_requests_raise_one_notice() {
    let mut page = page();
    let list = api::parse_requests(&serde_json::from_str(include_str!("fixtures/requests.json")).unwrap());
    page.known.lock().unwrap().insert((MediaType::Movie, 707), Found { title: "Night Ferry".into(), ..title::unknown(MediaType::Movie, 707) });
    page.update(Update::Snapshot(list.clone()));
    assert!(page.notices().is_empty());
    // A failed read and another filter in between keep the comparison.
    page.filter.store(2, Ordering::Relaxed);
    page.update(Update::Tracked(2, Err("offline".into())));
    let mut later = list.clone();
    later[0].state = State::Available;
    page.update(Update::Snapshot(later.clone()));
    assert_eq!(page.notices(), [("Night Ferry is ready".to_string(), "Downloaded and in Jellyfin".to_string(), false)]);
    page.update(Update::Snapshot(later.clone()));
    assert!(page.notices().is_empty());
    // An answer for a filter no longer chosen is dropped.
    page.update(Update::Tracked(2, Ok((Counts::default(), later))));
    page.update(Update::Tracked(0, Err("old".into())));
    assert!(matches!(page.tracked, Some(Ok(_))));
    assert!(page.seen.is_some());
}

#[test]
fn adult_requests_are_left_out_of_the_lists() {
    let list = api::parse_requests(&serde_json::from_str(include_str!("fixtures/requests.json")).unwrap());
    let adult = HashSet::from([(MediaType::Movie, 808)]);
    let kept: Vec<u64> = without(list, &adult).iter().map(|request| request.tmdb_id).collect();
    assert_eq!(kept, [707, 606, 101, 202]);
}

#[test]
fn keys_are_typed_into_a_blank_box() {
    let mut page = page();
    page.tab = Tab::Servers.index();
    page.in_tab = true;
    page.server_row = 1; // Jellyseerr's key.
    assert_eq!(page.nav(Nav::Select, false), Outcome::OpenKeyboard);
    assert_eq!(page.popup, Some(Popup::Text { purpose: TextFor::Key(Service::Jellyseerr), text: String::new() }));
    page.type_text(Some("abc"));
    page.type_text(None);
    assert_eq!(page.popup, Some(Popup::Text { purpose: TextFor::Key(Service::Jellyseerr), text: "ab".into() }));
}

#[test]
fn a_title_opened_alone_takes_the_page_with_it_when_it_goes() {
    let mut page = page();
    page.alone = true;
    page.open_title(results().remove(0));
    assert!(page.title().is_some());
    // B on its page closes the whole page, back to the search it came from.
    assert_eq!(page.nav(Nav::Back, false), Outcome::Close);
    assert!(page.closing.is_some());
}

#[test]
fn an_empty_list_leaves_the_focus_on_the_tabs() {
    let mut page = page();
    // As opened: in the downloads, not read yet.
    page.in_tab = true;
    page.update(Update::Downloads(Vec::new(), Vec::new()));
    assert_eq!((page.tab(), page.in_tab), (Tab::Downloads, false));
    page.nav(Nav::Select, false);
    assert!(!page.in_tab, "there is nothing in there to be on");
    page.nav(Nav::Down, false);
    assert_eq!(page.tab(), Tab::Requests);
    // Down before the queues are read goes to the next tab as well.
    let mut page = self::page();
    page.in_tab = true;
    page.nav(Nav::Down, false);
    assert_eq!((page.tab(), page.in_tab), (Tab::Requests, false));
}

#[test]
fn the_shoulder_buttons_change_tab_from_inside_one_too() {
    let mut page = page();
    page.tab = 0;
    page.downloads = Some(vec![Download {
        id: "a".into(),
        tmdb: None,
        title: "A".into(),
        detail: String::new(),
        sources: vec!["Sonarr"],
        size: 1000,
        left: 10,
        speed: None,
        time_left: None,
        status: "Downloading".into(),
        queued: Vec::new(),
        nzo: None,
    }]);
    page.nav(Nav::Right, false);
    assert!(page.in_tab);
    page.nav(Nav::Jump { on: true }, false);
    assert_eq!((page.tab, page.in_tab), (1, false));
    page.nav(Nav::Jump { on: false }, false);
    page.nav(Nav::Jump { on: false }, false);
    assert_eq!(page.tab, 0);
}

#[test]
fn a_title_over_the_tabs_goes_back_to_them() {
    let mut page = page();
    page.open_title(results().remove(0));
    assert_eq!(page.nav(Nav::Back, false), Outcome::Stay);
    assert!(page.closing.is_none());
}

/// Jellyseerr's, Sonarr's, Radarr's and SABnzbd's answers, damaged every
/// way `fuzz` knows, read and put on the page, then moved through.
#[test]
fn bad_answers_from_the_servers_never_panic() {
    use crate::fuzz;
    let fixture = |text: &str| -> serde_json::Value { serde_json::from_str(text).unwrap() };
    let navs = [Nav::Down, Nav::Right, Nav::Select, Nav::Down, Nav::Right, Nav::Right, Nav::Select, Nav::Left, Nav::Up, Nav::Back, Nav::Back];
    // Requests.
    for value in fuzz::values(&fixture(include_str!("fixtures/requests.json"))) {
        let list = api::parse_requests(&value);
        let mut page = page();
        page.tab = Tab::Requests.index();
        page.in_tab = true;
        page.update(Update::Tracked(0, Ok((api::parse_counts(&value), list.clone()))));
        page.update(Update::Snapshot(list));
        for nav in navs {
            page.nav(nav, false);
        }
    }
    for value in fuzz::values(&fixture(include_str!("fixtures/request_count.json"))) {
        api::parse_counts(&value);
    }
    for value in fuzz::values(&fixture(include_str!("fixtures/search.json"))) {
        api::parse_search(&value);
    }
    for (name, text) in [("tv", include_str!("fixtures/tv_info.json")), ("movie", include_str!("fixtures/movie_info.json")), ("tv0", include_str!("fixtures/tv.json")), ("movie0", include_str!("fixtures/movie.json"))] {
        let kind = if name.starts_with("tv") { MediaType::Tv } else { MediaType::Movie };
        for value in fuzz::values(&fixture(text)) {
            api::parse_details(kind, &value);
            if let Some(info) = discover::parse_info(kind, &value, "2026-12-04") {
                info.brief();
                info.open_seasons();
                info.requestable();
                let mut page = page();
                let brief = info.brief();
                page.open_title(brief);
                let id = page.pages.last().map(|page| page.id).unwrap_or(0);
                page.update(Update::Info(id, Ok(Box::new(info))));
                page.update(Update::Episodes(id, 1, Ok(discover::parse_season(&value))));
                for nav in navs {
                    page.nav(nav, false);
                }
            }
            discover::parse_season(&value);
        }
    }
    for value in fuzz::values(&fixture(include_str!("fixtures/discover.json"))) {
        discover::parse_page(&value, None);
        discover::parse_page(&value, Some(MediaType::Tv));
    }
    // Downloads.
    for (source, text) in [("Sonarr", include_str!("fixtures/sonarr_queue.json")), ("Radarr", include_str!("fixtures/radarr_queue.json")), ("Sab", include_str!("fixtures/sab_queue.json"))] {
        for value in fuzz::values(&fixture(text)) {
            let list = if source == "Sab" { downloads::from_sabnzbd(&value) } else { downloads::from_arr(if source == "Sonarr" { "Sonarr" } else { "Radarr" }, &value) };
            let mut page = page();
            page.update(Update::Downloads(list, Vec::new()));
            page.in_tab = true;
            for nav in navs {
                page.nav(nav, false);
            }
        }
    }
    for value in fuzz::values(&fixture(include_str!("fixtures/requests.json"))) {
        if let Some(entries) = value.as_array() {
            downloads::from_jellyseerr("x", (MediaType::Tv, 1), entries);
        }
    }
    for text in fuzz::texts("1.02:03:04") {
        downloads::parse_time_left(&text);
    }
    for value in fuzz::values(&fixture(include_str!("fixtures/service.json"))) {
        discover::default_service(&value);
        discover::parse_stream_tag(&value);
    }
}
