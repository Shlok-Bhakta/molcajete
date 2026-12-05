//! Putting what is on the page in the trash: X on the buttons (or the Trash
//! button) for the whole show or movie, on a season's tab for that season,
//! on an episode for that episode. A question comes up first; the home
//! screen does the rest (`Action::Trash`) and tells the page how it went
//! (`trashed`).

use super::*;
use crate::{
    icons::{self, Icon},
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
                let season = details.seasons.get(self.season)?;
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
            Nav::Left | Nav::Right => {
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

    /// The question, over the page.
    pub(super) fn asking_view(&self, k: f32) -> Option<AnyElement> {
        let asking = self.asking.as_ref()?;
        let u = |x: f32| px(x * k);
        let shown = ease(asking.at, motion::QUICK);
        let what = match asking.ask.kind {
            Kind::Show => "this show and every episode of it",
            Kind::Movie => "this movie",
            Kind::Season => "this season",
            Kind::Episode => "this episode",
        };
        let days = trash::KEEP.as_secs() / 86400;
        let choice = |label: &'static str, focused: bool, tone: u32| {
            let ring: gpui::Hsla = if focused { rgb(tone).into() } else { rgb(SURFACE).into() };
            div()
                .flex()
                .items_center()
                .gap(u(14.))
                .h(u(72.))
                .px(u(34.))
                .rounded(u(36.))
                .border_4()
                .border_color(ring)
                .opacity(if focused { 1. } else { 0.7 })
                .children((tone == RED).then(|| icons::icon(Icon::Trash, u(28.), rgb(if focused { RED } else { TEXT }))))
                .child(div().text_size(u(30.)).text_color(rgb(TEXT)).whitespace_nowrap().child(label))
        };
        let name = if asking.ask.part.is_empty() { asking.ask.title.clone() } else { format!("{}  ·  {}", asking.ask.title, asking.ask.part) };
        let card = div()
            .w(u(1080.))
            .flex()
            .flex_col()
            .gap(u(22.))
            .p(u(56.))
            .rounded(u(32.))
            .bg(rgb(0x1e1e2e))
            .border_2()
            .border_color(rgb(SURFACE))
            .child(div().text_size(u(48.)).text_color(rgb(TEXT)).child(format!("Move {what} to the trash?")))
            .child(div().text_size(u(32.)).text_color(rgb(LAVENDER)).line_clamp(2).child(name))
            .child(
                div()
                    .text_size(u(27.))
                    .line_height(gpui::relative(1.3))
                    .text_color(rgb(SUBTEXT))
                    .child(format!("Its files leave the library now. Requests > Trash puts it back for {days} days; after that it is deleted for good.")),
            )
            .child(div().pt(u(18.)).flex().gap(u(20.)).child(choice("Move to trash", asking.yes, RED)).child(choice("Cancel", !asking.yes, LAVENDER)));
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(hsla(0., 0., 0., 0.72 * shown))
                .opacity(shown)
                .child(card)
                .into_any_element(),
        )
    }

    /// "(X) Move to trash" in the corner, for the season tabs and episodes
    /// (the buttons have the Trash button).
    pub(super) fn trash_hint(&self, k: f32, dx: f32, dy: f32) -> Option<AnyElement> {
        if self.asking.is_some() || self.row == Row::Buttons || self.trash_target().is_none() {
            return None;
        }
        let words = if self.row == Row::Seasons { "Move this season to the trash" } else { "Move this episode to the trash" };
        let u = |x: f32| px(x * k);
        Some(
            div()
                .absolute()
                .right(u(72. - dx))
                .top(u(40. + dy))
                .child(icons::hints([(&[icons::Button::X][..], words)], u(24.), rgb(SUBTEXT)))
                .into_any_element(),
        )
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
