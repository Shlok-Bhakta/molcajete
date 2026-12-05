//! Tests of the Requests page as a whole: moving through it, and what it
//! makes of the news from its background threads.

use super::*;
use super::poll::without;

fn page() -> Requests {
    let mut page = Requests::new(|_| {});
    page.servers = Arc::new(Mutex::new(Servers::default()));
    page
}

fn results() -> Vec<Found> {
    api::parse_search(&serde_json::from_str(include_str!("fixtures/search.json")).unwrap())
}

#[test]
fn moving_through_the_search_tab() {
    let mut page = page();
    page.tab = Tab::Search.index();
    page.nav(Nav::Right, false);
    assert!(page.in_tab);
    page.results = results();
    page.looking = Looking::Found;
    assert_eq!(page.search_focus, SearchFocus::Field);
    for nav in [Nav::Down, Nav::Down, Nav::Down] {
        page.nav(nav, false);
    }
    assert_eq!(page.search_focus, SearchFocus::Result(0));
    page.nav(Nav::Right, false);
    page.nav(Nav::Right, false);
    page.nav(Nav::Right, false);
    page.nav(Nav::Right, false);
    // Four results: the last one is as far as it goes.
    assert_eq!(page.search_focus, SearchFocus::Result(3));
    // Movies only: two left, so focus goes back up to the filters.
    page.kind = 1;
    page.nav(Nav::Right, false);
    assert_eq!(page.search_focus, SearchFocus::Genre);
    assert_eq!(page.visible(), [0, 3]);
    // Left and right go round the choices.
    page.nav(Nav::Up, false);
    page.nav(Nav::Left, false);
    assert_eq!(page.kind, 0);
    page.nav(Nav::Left, false);
    assert_eq!(page.kind, 2);
}

#[test]
fn the_tabs_start_at_discover_and_a_opens_a_title_from_any_list() {
    let mut page = page();
    assert_eq!((page.tab(), page.in_tab), (Tab::Discover, false));
    // A result's page.
    page.tab = Tab::Search.index();
    page.in_tab = true;
    page.update(Update::Found(0, Ok(results())));
    // Its posters are asked for as the results come.
    assert!(page.fetcher.asked(Size::Poster, "/harbor.jpg"));
    page.search_focus = SearchFocus::Result(1);
    page.nav(Nav::Select, false);
    assert_eq!(page.title().map(|title| (title.key(), title.title().to_string())), Some(((MediaType::Tv, 202), "Fog Over the Bay".into())));
    page.nav(Nav::Back, false);
    // A request's page, with what the list knew of it.
    page.tab = Tab::Requests.index();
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
    assert_eq!(page.notices(), [("Night Ferry is ready".to_string(), "Downloaded and in Jellyfin".to_string())]);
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
fn stale_search_answers_are_dropped() {
    let mut page = page();
    page.asked.store(3, Ordering::Relaxed);
    page.update(Update::Found(2, Ok(results())));
    assert!(page.results.is_empty());
    page.update(Update::Found(3, Ok(results())));
    assert_eq!(page.results.len(), 4);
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
fn a_title_over_the_tabs_goes_back_to_them() {
    let mut page = page();
    page.open_title(results().remove(0));
    assert_eq!(page.nav(Nav::Back, false), Outcome::Stay);
    assert!(page.closing.is_none());
}
