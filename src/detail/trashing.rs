//! Putting what is on the page in the trash: X on the buttons (or the Trash
//! button) for the whole show or movie, on a season's tab for that season,
//! on an episode for that episode. A question comes up first; the home
//! screen does the rest (`Action::Trash`) and tells the page how it went
//! (`trashed`).

use super::*;
use crate::{
    icons,
    trash::{self, Ask, Kind},
};

const RED: u32 = 0xf38ba8;

/// The question on screen: what would go, and whether "Move to trash" (as
/// against "Cancel") is focused.
pub(super) struct Asking {
    pub(super) ask: Ask,
    pub(super) yes: bool,
    pub(super) at: Instant,
}

impl Detail {
    /// What X would put in the trash where focus is.
    pub(super) fn trash_target(&self) -> Option<Ask> {
        let details = self.details.as_ref()?;
        let backdrop = details.backdrop.clone().or_else(|| self.opened.hero.clone()).or_else(|| self.opened.tile.clone());
        match self.row {
            Row::Buttons if details.series => Some(Ask {
                id: self.series_id()?,
                kind: Kind::Show,
                title: details.title.clone(),
                part: String::new(),
                picture: backdrop,
            }),
            Row::Buttons => Some(Ask { id: self.opened.id.clone(), kind: Kind::Movie, title: details.title.clone(), part: String::new(), picture: backdrop }),
            Row::Seasons => {
                // A season only Sonarr has has nothing to put in the trash.
                let season = details.seasons.get(self.season).filter(|season| !is_sonarr_season(&season.id))?;
                Some(Ask { id: season.id.clone(), kind: Kind::Season, title: details.title.clone(), part: season.name.clone(), picture: backdrop })
            }
            Row::Episodes => {
                let episode = self.current_episodes().get(self.episode)?;
                let code = episode.code();
                let part = if code.is_empty() { episode.name.clone() } else { format!("{code}  ·  {}", episode.name) };
                Some(Ask { id: episode.media.id.clone(), kind: Kind::Episode, title: details.title.clone(), part, picture: episode.still.clone().or(backdrop) })
            }
        }
    }

    /// X, or the Trash button: asks first.
    pub(super) fn ask_to_trash(&mut self, ask: Option<Ask>) -> Action {
        match ask {
            Some(ask) => {
                sound::play(Sound::Open);
                self.asking = Some(Asking { ask, yes: true, at: Instant::now() });
                Action::None
            }
            None => {
                sound::play(Sound::Bump);
                Action::None
            }
        }
    }

    /// Presses while the question is up.
    pub(super) fn asking_nav(&mut self, nav: Nav) -> Action {
        let Some(asking) = self.asking.as_mut() else { return Action::None };
        match nav {
            Nav::Left | Nav::Right | Nav::Up | Nav::Down => {
                asking.yes = !asking.yes;
                sound::play(Sound::Move);
                Action::None
            }
            Nav::Select if asking.yes => {
                let ask = asking.ask.clone();
                self.asking = None;
                sound::play(Sound::Select);
                Action::Trash(Box::new(ask))
            }
            Nav::Select | Nav::Back | Nav::Secondary => {
                self.asking = None;
                sound::play(Sound::Back);
                Action::None
            }
            _ => Action::None,
        }
    }

    /// It went in: a show or movie closes its page; a season or episode
    /// leaves it, and the page is read again.
    pub fn trashed(&mut self, ask: &Ask) {
        match ask.kind {
            Kind::Show | Kind::Movie => self.close(Instant::now()),
            Kind::Season => {
                if let Some(details) = self.details.as_mut()
                    && let Some(at) = details.seasons.iter().position(|season| season.id == ask.id)
                {
                    details.seasons.remove(at);
                    self.episodes.remove(&ask.id);
                    if details.seasons.is_empty() {
                        self.close(Instant::now());
                        return;
                    }
                    self.season = self.season.min(details.seasons.len() - 1);
                    if self.row == Row::Seasons && details.seasons.len() < 2 {
                        self.row = Row::Buttons;
                    }
                    if let Some(season) = self.season_id() {
                        self.show_cached_season(&season);
                        self.load_season(season, Duration::ZERO);
                    }
                }
                self.refresh();
            }
            Kind::Episode => {
                for list in self.episodes.values_mut() {
                    list.retain(|episode| episode.media.id != ask.id);
                }
                self.episode = self.episode.min(self.current_episodes().len().saturating_sub(1));
                if self.current_episodes().is_empty() && self.row == Row::Episodes {
                    self.row = Row::Buttons;
                }
                self.tiles_scroll.set(self.tiles_offset());
                self.refresh();
            }
        }
    }

    pub(super) fn asking_moving(&self) -> bool {
        self.asking.as_ref().is_some_and(|asking| asking.at.elapsed() < motion::QUICK)
    }

    /// The question, as a panel like quick settings'.
    pub(super) fn asking_view(&self, k: f32) -> Option<AnyElement> {
        let asking = self.asking.as_ref()?;
        let what = match asking.ask.kind {
            Kind::Show => "The whole show, every episode",
            Kind::Movie => "The movie",
            Kind::Season => "The whole season",
            Kind::Episode => "This episode",
        };
        let days = trash::KEEP.as_secs() / 86400;
        let name = if asking.ask.part.is_empty() { asking.ask.title.clone() } else { format!("{}  ·  {}", asking.ask.title, asking.ask.part) };
        let rows = vec![
            super::versions::panel_row("Move to the trash".into(), Some(format!("{what}. Put back from Downloads > Trash for {days} days")), asking.yes, RED, None, k),
            super::versions::panel_row("Cancel".into(), None, !asking.yes, LAVENDER, None, k),
        ];
        Some(super::versions::side_panel(
            super::versions::PANEL_W,
            "Move to the trash?",
            Some(name),
            rows,
            &[(icons::Button::A, "choose"), (icons::Button::B, "back")],
            ease(asking.at, motion::QUICK),
            k,
        ))
    }

    /// The clock in the corner, as on every full page, and what the
    /// buttons do along the bottom: A for what is focused, X for other
    /// versions or the trash, B back. Not while a panel is up (it has its
    /// own).
    pub(super) fn corner_and_hints(&self, k: f32, dx: f32, dy: f32) -> Vec<AnyElement> {
        let u = |x: f32| px(x * k);
        let clock = div()
            .absolute()
            .right(u(96. - dx))
            .top(u(48. + dy))
            .text_size(u(40.))
            .text_color(rgb(SUBTEXT))
            .child(crate::home::wall_clock())
            .into_any_element();
        if self.asking.is_some() || self.menu.is_some() || self.versions.is_some() {
            return vec![clock];
        }
        use icons::Button as Pad;
        let mut hints: Vec<(&[Pad], &str)> = Vec::new();
        // An episode not in the library: A watches it, streamed, once it is out.
        let missing = self.current_episodes().get(self.episode).and_then(|episode| episode.missing).filter(|_| self.row == Row::Episodes);
        match (self.row, missing) {
            (Row::Buttons, _) => hints.push((&[Pad::A], "choose")),
            (Row::Seasons, _) => hints.push((&[Pad::LeftRight], "season")),
            (Row::Episodes, Some(missing)) if self.missing_is_out(&missing) => hints.push((&[Pad::A], "watch")),
            (Row::Episodes, Some(_)) => {}
            (Row::Episodes, None) => hints.push((&[Pad::A], "play")),
        }
        if missing.is_some() {
            hints.push((&[Pad::X], "more"));
        } else if self.trash_target().is_some() {
            hints.push((&[Pad::X], "other versions or the trash"));
        }
        hints.push((&[Pad::B], "back"));
        let foot = div()
            .absolute()
            .right(u(96. - dx))
            .top(u(1000. + dy))
            .child(icons::hints(hints, u(26.), rgb(SUBTEXT)))
            .into_any_element();
        vec![clock, foot]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_question_comes_first_and_only_yes_goes_on() {
        let ask = Ask { id: "abc".into(), kind: Kind::Episode, title: "Show".into(), part: "S1:E1".into(), picture: None };
        let session = Session { token: String::new(), user_id: String::new() };
        let opened = crate::detail::tests::media("Movie", "m1", None);
        let mut page = Detail::open(session, opened, |_| {});
        let _ = page.ask_to_trash(Some(ask.clone()));
        // Moving between the two answers, then B: nothing.
        let _ = page.nav(Nav::Right);
        assert!(page.asking.as_ref().is_some_and(|asking| !asking.yes));
        assert!(matches!(page.nav(Nav::Back), Action::None));
        assert!(page.asking.is_none());
        // Asked again: A on "Move to trash" goes on, with what was asked about.
        let _ = page.ask_to_trash(Some(ask.clone()));
        match page.nav(Nav::Select) {
            Action::Trash(asked) => assert_eq!(*asked, ask),
            _ => panic!("A on Move to trash should put it in"),
        }
        assert!(page.asking.is_none());
    }
}
