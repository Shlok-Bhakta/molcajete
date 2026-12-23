//! Marking what is on the page watched, or not, from X's menu
//! (versions.rs): the home screen tells Jellyfin (`Action::Mark`) and then
//! the page (`marked`), whose ticks and buttons change at once.

use super::*;
use crate::{
    jellyfin::{Mark, Seen},
    trash::{Ask, Kind},
};

impl Detail {
    /// How much of what the menu is for has been watched.
    pub(super) fn seen(&self, ask: &Ask) -> Seen {
        let of = |episodes: &[Episode]| Seen::of_all(episodes.iter().filter(|episode| episode.missing.is_none()).map(|episode| (episode.played, episode.media.resume_ticks > 0)));
        match ask.kind {
            Kind::Show => self.details.as_ref().map_or(Seen::No, |details| details.seen),
            Kind::Movie => self.up_next().map_or(Seen::No, |(media, _)| media.seen),
            // Not read yet: either may be right.
            Kind::Season => self.episodes.get(&ask.id).map_or(Seen::Partly, |episodes| of(episodes)),
            Kind::Episode => self.current_episodes().iter().find(|episode| episode.media.id == ask.id).map_or(Seen::No, |episode| of(std::slice::from_ref(episode))),
        }
    }

    /// It was marked: shown now, and everything read again shortly (what
    /// Play starts has probably changed too).
    pub fn marked(&mut self, mark: &Mark) {
        let show = self.series_id().is_some_and(|id| id == mark.id);
        let set = |episode: &mut Episode| {
            episode.played = mark.watched;
            episode.media.seen = if mark.watched { Seen::Yes } else { Seen::No };
            episode.media.resume_ticks = 0;
            episode.media.progress = None;
        };
        for (season, episodes) in &mut self.episodes {
            let whole = show || *season == mark.id;
            episodes.iter_mut().filter(|episode| episode.missing.is_none() && (whole || episode.media.id == mark.id)).for_each(set);
        }
        if let Some(details) = self.details.as_mut() {
            let season = details.seasons.iter().find(|season| season.id == mark.id).cloned().unwrap_or_default();
            if show {
                details.seen = if mark.watched { Seen::Yes } else { Seen::No };
            }
            if let Some(next) = details.up_next.as_mut().filter(|next| show || next.media.id == mark.id || next.media.season_id.as_deref().is_some_and(|id| season.is(id))) {
                set(next);
            }
        }
        // Resume and From the start may have become Play.
        self.button = self.button.min(self.buttons().len().saturating_sub(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jellyfin::{Session, episode_of};
    use serde_json::json;

    fn page() -> Detail {
        let session = Session { token: String::new(), user_id: String::new() };
        let mut page = Detail::open(session, crate::detail::tests::media("Series", "show", None), |_| {});
        let episode = |id: &str, ticks: u64, played: bool| {
            episode_of(&json!({ "Id": id, "Type": "Episode", "Name": id, "SeriesId": "show", "SeasonId": "s1", "RunTimeTicks": 100,
                "UserData": { "PlaybackPositionTicks": ticks, "Played": played } })).unwrap()
        };
        let mut details = crate::detail::tests::details(Some(episode("e2", 50, false)));
        details.seasons = ["s1", "s2"].map(|id| jellyfin::Season { id: id.into(), name: id.into(), ..Default::default() }).into();
        details.season_id = Some("s1".into());
        details.seen = Seen::Partly;
        let number = page.page;
        page.update(Update::Details(number, Box::new(details)));
        page.update(Update::Episodes(number, "s1".into(), vec![episode("e1", 0, true), episode("e2", 50, false), episode("e3", 0, false)]));
        page
    }

    fn ask(kind: Kind, id: &str) -> Ask {
        Ask { id: id.into(), kind, title: "Show".into(), part: String::new(), picture: None }
    }

    fn mark(id: &str, watched: bool) -> Mark {
        Mark { id: id.into(), series: None, name: "Show".into(), watched }
    }

    #[test]
    fn a_mark_shows_at_once() {
        let mut page = page();
        assert_eq!(["e1", "e2", "e3"].map(|id| page.seen(&ask(Kind::Episode, id))), [Seen::Yes, Seen::Partly, Seen::No]);
        assert_eq!(page.seen(&ask(Kind::Season, "s1")), Seen::Partly);
        // Not read: both are offered.
        assert_eq!(page.seen(&ask(Kind::Season, "s2")), Seen::Partly);
        assert_eq!(page.buttons()[..2], [Button::Resume, Button::FromStart]);

        // The one stopped part way: nothing to resume any more.
        page.button = page.buttons().len() - 1;
        page.marked(&mark("e2", true));
        assert_eq!(page.seen(&ask(Kind::Episode, "e2")), Seen::Yes);
        assert_eq!(page.buttons()[0], Button::Play);
        assert_eq!(page.button, page.buttons().len() - 1);

        page.marked(&mark("s1", true));
        assert_eq!(page.seen(&ask(Kind::Season, "s1")), Seen::Yes);
        assert_eq!(page.seen(&ask(Kind::Show, "show")), Seen::Partly);
        page.marked(&mark("show", false));
        assert_eq!(page.seen(&ask(Kind::Show, "show")), Seen::No);
        assert_eq!(page.seen(&ask(Kind::Season, "s1")), Seen::No);
    }

    #[test]
    fn the_menu_marks_the_focused_episode() {
        let mut page = page();
        page.row = Row::Episodes;
        page.episode = 1;
        let _ = page.nav(Nav::Secondary);
        // Other versions, then the marks.
        let _ = page.nav(Nav::Down);
        match page.nav(Nav::Select) {
            Action::Mark(mark) => assert_eq!((mark.id.as_str(), mark.series.as_deref(), mark.watched), ("e2", Some("show"), true)),
            _ => panic!("A on Mark as watched should mark it"),
        }
        assert!(page.menu.is_none());
    }
}
