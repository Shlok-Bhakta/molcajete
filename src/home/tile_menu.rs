//! X on a show, movie or episode: a small menu over the shelves or the
//! search page, to mark it watched or not without opening its page (which
//! is how something begun and given up on leaves Continue watching). Its
//! page has the same in X's menu there (detail/versions.rs). X on an app
//! that is not open, on the Home row or under All apps, has one to put it
//! on that row, first on it, or to take it off (on_row.rs), and under All
//! apps to close one that is open.

use super::*;
use crate::{
    detail::{PANEL_W, ROW, panel_row, side_panel},
    jellyfin::{Mark, Media, Seen},
    spot,
};
use on_row::Change;

pub(super) struct TileMenu {
    about: About,
    choice: usize,
}

enum About {
    Media(Box<Media>),
    /// An app, whether it is open, and what can be done about its place on
    /// the Home row.
    App(Box<Item>, bool, Vec<Change>),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Choice {
    Mark(bool),
    Page,
    Close,
    Row(Change),
}

fn choices(media: &Media) -> Vec<Choice> {
    media.seen.marks().iter().map(|watched| Choice::Mark(*watched)).chain([Choice::Page]).collect()
}

impl About {
    fn choices(&self) -> Vec<Choice> {
        match self {
            About::Media(media) => choices(media),
            About::App(_, open, changes) => open.then_some(Choice::Close).into_iter().chain(changes.iter().copied().map(Choice::Row)).collect(),
        }
    }

    fn name(&self) -> String {
        match self {
            About::Media(media) => name_of(media),
            About::App(item, ..) => item.title.clone(),
        }
    }

    /// A choice's name, and a line about it.
    fn words(&self, choice: Choice) -> (&'static str, &'static str) {
        match (choice, self) {
            (Choice::Mark(watched), About::Media(media)) => media.seen.mark_words(whole(media), watched),
            (Choice::Page, About::Media(media)) if media.kind == "Movie" => ("More about it", "Other versions, or the trash"),
            (Choice::Page | Choice::Mark(_), _) => ("More about it", "Its episodes, other versions, or the trash"),
            (Choice::Close, _) => ("Close it", "Anything not saved is lost"),
            (Choice::Row(Change::First), _) => ("Put it first", "Before the other apps on the Home row"),
            (Choice::Row(Change::On), _) => ("Put it on the Home row", "After the apps already there"),
            (Choice::Row(Change::Off), _) => ("Take it off the Home row", "It stays under All apps"),
        }
    }
}

impl TileMenu {
    /// Clicked on: whether there is such a one, to press A on.
    pub(super) fn point(&mut self, row: usize) -> bool {
        let there = row < self.about.choices().len();
        if there {
            self.choice = row;
        }
        there
    }
}

/// Whether it stands for all its episodes.
fn whole(media: &Media) -> bool {
    matches!(media.kind.as_str(), "Series" | "Season")
}

/// What the menu and the notice call it: the show with which episode or
/// season, without the year of a movie or how much is left.
fn name_of(media: &Media) -> String {
    match (media.kind.as_str(), media.line.split("  ·  ").next()) {
        ("Episode" | "Season", Some(which)) if !which.is_empty() => format!("{}  ·  {which}", media.title),
        _ => media.title.clone(),
    }
}

impl Home {
    /// Opens it for `media`, a tile's or a search result's.
    pub(super) fn open_tile_menu(&mut self, media: Media) {
        if self.jellyfin.is_none() {
            return self.jellyfin_not_yet();
        }
        sound::play(Sound::Open);
        self.tile_menu.open(TileMenu { about: About::Media(Box::new(media)), choice: 0 });
    }

    /// Opens it for `item`, if that is an app: whether it is.
    pub(super) fn open_app_menu(&mut self, item: Item) -> bool {
        let changes = self.row_changes(&item);
        if changes.is_empty() {
            return false;
        }
        sound::play(Sound::Open);
        let open = self.running(&item);
        self.tile_menu.open(TileMenu { about: About::App(Box::new(item), open, changes), choice: 0 });
        true
    }

    /// A press while it is up: it takes them all.
    pub(super) fn tile_menu_nav(&mut self, nav: Nav, cx: &mut Context<Self>) {
        let Some(menu) = self.tile_menu.as_mut() else { return };
        self.last_input = Instant::now();
        let choices = menu.about.choices();
        match nav {
            Nav::Up | Nav::Left if menu.choice > 0 => {
                menu.choice -= 1;
                sound::play(Sound::Move);
            }
            Nav::Down | Nav::Right if menu.choice + 1 < choices.len() => {
                menu.choice += 1;
                sound::play(Sound::Move);
            }
            Nav::Up | Nav::Left | Nav::Down | Nav::Right => sound::play(Sound::Bump),
            Nav::Select => {
                let choice = choices[menu.choice];
                let media = match &menu.about {
                    About::Media(media) => media.as_ref().clone(),
                    About::App(item, ..) => {
                        let item = item.as_ref().clone();
                        self.tile_menu.close();
                        match choice {
                            Choice::Row(change) => {
                                sound::play(Sound::Select);
                                self.change_row(item, change);
                            }
                            _ => {
                                sound::play(Sound::Back);
                                self.stop_item(&item);
                            }
                        }
                        return cx.notify();
                    }
                };
                self.tile_menu.close();
                match (choice, self.jellyfin.clone()) {
                    (_, None) => self.jellyfin_not_yet(),
                    (Choice::Mark(watched), Some(session)) => {
                        sound::play(Sound::Select);
                        let mark = Mark { name: name_of(&media), id: media.id, series: media.series_id, watched };
                        self.mark_media(session, mark);
                    }
                    (Choice::Page | Choice::Close | Choice::Row(_), Some(session)) => {
                        sound::play(Sound::Select);
                        self.open_detail(session, media);
                    }
                }
            }
            Nav::Back | Nav::Secondary => {
                self.tile_menu.close();
                sound::play(Sound::Back);
            }
            // Y opens its page from the tile; from here too.
            Nav::Details => {
                let About::Media(media) = &menu.about else { return };
                let media = media.as_ref().clone();
                self.tile_menu.close();
                if let Some(session) = self.jellyfin.clone() {
                    sound::play(Sound::Select);
                    self.open_detail(session, media);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    pub(super) fn tile_menu_view(&self, window: &mut Window, k: f32) -> Option<gpui::AnyElement> {
        // Under a page, only one on its way out as that opened.
        if self.tile_menu.is_some() && self.detail.is_some() {
            return None;
        }
        let (menu, shown) = self.tile_menu.drawn()?;
        if self.tile_menu.moving() {
            window.request_animation_frame();
        }
        let rows = menu
            .about
            .choices()
            .into_iter()
            .enumerate()
            .map(|(index, choice)| {
                let (label, sub) = menu.about.words(choice);
                spot::row(panel_row(label.into(), Some(sub.to_string()), index == menu.choice, LAVENDER, None, ROW, k), index, k)
            })
            .collect();
        Some(side_panel(PANEL_W, "What to do", Some(menu.about.name()), rows, &[(Button::A, "choose"), (Button::B, "back")], shown, k))
    }

    /// Tells Jellyfin, on a thread of its own (a long show takes a moment).
    pub(super) fn mark_media(&mut self, session: Session, mark: Mark) {
        let said = (if mark.watched { "Marking it as watched…" } else { "Marking it as not watched…" }, mark.name.clone());
        self.do_apart("mark", said, move || {
            let result = jellyfin::mark(&session, &mark);
            Event::Marked(Box::new(mark), result)
        });
    }

    pub(super) fn on_marked(&mut self, mark: Mark, result: Result<(), String>) {
        if let Err(why) = result {
            return self.notify("Could not mark it", why, RED);
        }
        self.notify(if mark.watched { "Marked as watched" } else { "Marked as not watched" }, mark.name.clone(), LAVENDER);
        if let Some(page) = self.detail.as_mut() {
            page.marked(&mark);
        }
        // The libraries are not read again for this; the short lists are.
        let results = self.search.iter_mut().flat_map(|search| search.results_mut());
        for item in self.shelves.iter_mut().flat_map(|shelf| shelf.items.iter_mut()).chain(results) {
            if let Some(media) = item.media.as_mut() {
                set_mark(media, &mark);
                item.line = media.line.clone();
            }
        }
        self.reload_watch_data();
    }
}

/// What a tile knows of `mark`, which was made: itself, its show or season
/// whole, or one of its episodes.
fn set_mark(media: &mut Media, mark: &Mark) {
    let one_of = |id: &Option<String>| id.as_ref() == Some(&mark.id);
    if media.id == mark.id || one_of(&media.series_id) || one_of(&media.season_id) {
        media.seen = if mark.watched { Seen::Yes } else { Seen::No };
        media.line = media.which().to_string();
        media.resume_ticks = 0;
        media.progress = None;
    } else if mark.series.as_ref() == Some(&media.id) {
        media.seen = Seen::Partly;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn media(id: &str, kind: &str, data: serde_json::Value) -> Media {
        let show = (kind != "Movie" && kind != "Series").then_some("show");
        let season = (kind == "Episode").then_some("s1");
        jellyfin::media(
            &json!({ "Id": id, "Type": kind, "Name": id, "SeriesName": "Frieren", "SeriesId": show, "SeasonId": season,
                "ParentIndexNumber": 1, "IndexNumber": 6, "ProductionYear": 2016, "RunTimeTicks": 72_000_000_000u64, "UserData": data }),
            None,
            false,
        )
        .unwrap()
    }

    #[test]
    fn something_begun_can_leave_continue_watching_either_way() {
        let begun = media("hero", "Episode", json!({ "PlaybackPositionTicks": 36_000_000_000u64 }));
        assert_eq!(choices(&begun), [Choice::Mark(true), Choice::Mark(false), Choice::Page]);
        assert_eq!(name_of(&begun), "Frieren  ·  S1:E6");
        let movie = media("hacksaw", "Movie", json!({ "Played": true }));
        assert_eq!(choices(&movie), [Choice::Mark(false), Choice::Page]);
        assert_eq!(name_of(&movie), "hacksaw");
    }

    #[test]
    fn a_mark_reaches_every_tile_it_is_about() {
        let mark = |id: &str, series: Option<&str>, watched| Mark { id: id.into(), series: series.map(String::from), name: String::new(), watched };
        let begun = json!({ "PlaybackPositionTicks": 36_000_000_000u64 });
        let mut episode = media("hero", "Episode", begun.clone());
        assert_eq!(episode.line, "S1:E6  ·  hero  ·  1h left");
        let mut show = media("show", "Series", json!({}));
        for tile in [&mut episode, &mut show] {
            set_mark(tile, &mark("hero", Some("show"), true));
        }
        assert_eq!((episode.seen, episode.resume_ticks, episode.progress, episode.line.as_str()), (Seen::Yes, 0, None, "S1:E6  ·  hero"));
        assert_eq!(show.seen, Seen::Partly);
        // The whole show, or its season, takes its episodes along.
        set_mark(&mut episode, &mark("show", None, false));
        assert_eq!(episode.seen, Seen::No);
        set_mark(&mut episode, &mark("s1", Some("show"), true));
        assert_eq!(episode.seen, Seen::Yes);
        // A movie begun, back to its year; another is left alone.
        let mut movie = media("film", "Movie", begun);
        let mut other = movie.clone();
        set_mark(&mut movie, &mark("film", None, false));
        assert_eq!((movie.seen, movie.line.as_str()), (Seen::No, "2016"));
        set_mark(&mut other, &mark("film2", None, false));
        assert_eq!((other.seen, other.line.as_str()), (Seen::Partly, "2016  ·  1h left"));
    }
}
