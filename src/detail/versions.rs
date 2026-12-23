//! Other versions, from a details page: X on an episode, a season's tab or
//! a movie's buttons brings up a menu (Other versions, Mark as watched,
//! Switch to English when it's out, Move to the trash); Other versions lists what Sonarr or
//! Radarr can find (versions.rs), and A on one asks whether to stream it or
//! download it. The home screen does the swap (`Action::Swap`). An episode
//! not in the library (missing.rs) has the same list, found from where
//! Sonarr has it, and nothing to put in the trash.

use super::*;
use crate::{
    icons::{self, Button},
    jellyfin::{Mark, Seen},
    requests::downloads::size_words,
    trash::{Ask, Kind},
    versions::{self, Found, Version},
};

const RED: u32 = 0xf38ba8;
/// Versions on screen at once.
const SHOWN: usize = 5;

/// The small menu X brings up.
pub(super) struct Menu {
    pub(super) ask: Ask,
    pub(super) choice: usize,
    /// On a show's page: the show (its id and name) and whether it switches
    /// to English when it's out (english.rs).
    pub(super) english: Option<(String, String, bool)>,
    /// For an episode not in the library, whether it is out: nothing to put
    /// in the trash, and versions only once it is out.
    pub(super) missing: Option<bool>,
    /// How much of it has been watched, for what it can be marked as.
    pub(super) seen: Seen,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Choice {
    Versions,
    /// Mark it watched, or not.
    Mark(bool),
    English,
    Trash,
}

impl Menu {
    /// Clicked on: whether there is such a one, to press A on.
    pub(super) fn point(&mut self, row: usize) -> bool {
        let there = row < self.choices().len();
        if there {
            self.choice = row;
        }
        there
    }

    fn choices(&self) -> Vec<Choice> {
        let mut choices = Vec::new();
        // A whole show has no versions of its own: its seasons do.
        if self.ask.kind != Kind::Show && self.missing != Some(false) {
            choices.push(Choice::Versions);
        }
        if self.missing.is_none() {
            choices.extend(self.seen.marks().iter().map(|watched| Choice::Mark(*watched)));
        }
        if self.english.is_some() {
            choices.push(Choice::English);
        }
        if self.missing.is_none() {
            choices.push(Choice::Trash);
        }
        choices
    }
}

pub(super) enum Shown {
    Looking,
    Failed(String),
    Found(Box<Found>),
}

/// The list of versions.
pub(super) struct Panel {
    pub(super) ask: Ask,
    pub(super) shown: Shown,
    pub(super) focus: usize,
    /// With a version chosen: 0 stream, 1 download, 2 cancel.
    pub(super) choosing: Option<usize>,
    pub(super) at: Instant,
}

impl Panel {
    /// Clicked on. With one chosen, the words beside it are what says what
    /// to do with it: a click on it again (the second of two) is nothing.
    pub(super) fn point(&mut self, row: usize) -> bool {
        let there = matches!(&self.shown, Shown::Found(found) if row < found.versions.len());
        if !there || (self.choosing.is_some() && self.focus == row) {
            return false;
        }
        (self.focus, self.choosing) = (row, None);
        true
    }
}

/// A version to take instead of what is there.
pub struct Swap {
    pub ask: Ask,
    pub found: Found,
    pub version: Version,
    pub stream: bool,
}

const TAKE: [&str; 3] = ["Stream it", "Download it", "Cancel"];

impl Detail {
    /// X: the menu for what focus is on.
    pub(super) fn open_menu(&mut self) -> Action {
        match self.trash_target() {
            Some(ask) => {
                sound::play(Sound::Open);
                let english = match (&self.details, self.series_id()) {
                    (Some(details), Some(series)) if details.series => {
                        let on = crate::english::is_on(&series);
                        Some((series, details.title.clone(), on))
                    }
                    _ => None,
                };
                let missing = match self.row {
                    Row::Episodes => self.current_episodes().get(self.episode).and_then(|episode| episode.missing).map(|missing| self.missing_is_out(&missing)),
                    _ => None,
                };
                let seen = self.seen(&ask);
                let menu = Menu { ask, choice: 0, english, missing, seen };
                if !menu.choices().is_empty() {
                    self.menu.open(menu);
                }
            }
            None => sound::play(Sound::Bump),
        }
        Action::None
    }

    pub(super) fn menu_nav(&mut self, nav: Nav) -> Action {
        let Some(menu) = self.menu.as_mut() else { return Action::None };
        let choices = menu.choices();
        match nav {
            Nav::Up | Nav::Left if menu.choice > 0 => {
                menu.choice -= 1;
                sound::play(Sound::Move);
            }
            Nav::Down | Nav::Right if menu.choice + 1 < choices.len() => {
                menu.choice += 1;
                sound::play(Sound::Move);
            }
            Nav::Select => {
                let ask = menu.ask.clone();
                let choice = choices[menu.choice];
                let english = menu.english.clone();
                self.menu.close();
                return match choice {
                    Choice::Versions => self.open_versions(ask),
                    Choice::Mark(watched) => {
                        sound::play(Sound::Select);
                        let series = matches!(ask.kind, Kind::Season | Kind::Episode).then(|| self.series_id()).flatten();
                        Action::Mark(Box::new(Mark { name: name_of(&ask), id: ask.id, series, watched }))
                    }
                    Choice::English => match english {
                        Some((series, title, on)) => {
                            sound::play(Sound::Select);
                            crate::english::set(&series, &title, !on);
                            Action::English { series, title, on: !on }
                        }
                        None => Action::None,
                    },
                    Choice::Trash => self.ask_to_trash(Some(ask)),
                };
            }
            Nav::Back | Nav::Secondary => {
                self.menu.close();
                sound::play(Sound::Back);
            }
            _ => {}
        }
        Action::None
    }

    /// Opens the list and asks Sonarr or Radarr for it (up to a minute).
    pub(super) fn open_versions(&mut self, ask: Ask) -> Action {
        sound::play(Sound::Open);
        let (page, session, send, asked) = (self.page, self.session.clone(), self.send.clone(), ask.clone());
        // Not in the library: found from where Sonarr has it.
        let missing = self.place_of_missing(&ask.id);
        std::thread::spawn(move || {
            let found = match missing {
                Some(place) => versions::find_missing(place),
                None => versions::find(&session, &asked),
            };
            send(Update::Versions(page, asked.id.clone(), found.map(Box::new)));
        });
        self.versions.open(Panel { ask, shown: Shown::Looking, focus: 0, choosing: None, at: Instant::now() });
        Action::None
    }

    pub(super) fn versions_arrived(&mut self, id: &str, found: Result<Box<Found>, String>) {
        if let Some(panel) = self.versions.as_mut().filter(|panel| panel.ask.id == id) {
            panel.shown = match found {
                Ok(found) => Shown::Found(found),
                Err(error) => Shown::Failed(error),
            };
            panel.focus = 0;
        }
    }

    pub(super) fn versions_nav(&mut self, nav: Nav) -> Action {
        let Some(panel) = self.versions.as_mut() else { return Action::None };
        let count = match &panel.shown {
            Shown::Found(found) => found.versions.len(),
            _ => 0,
        };
        match (panel.choosing, nav) {
            (Some(choice), Nav::Left) if choice > 0 => panel.choosing = Some(choice - 1),
            (Some(choice), Nav::Right) if choice + 1 < TAKE.len() => panel.choosing = Some(choice + 1),
            (Some(2), Nav::Select) | (Some(_), Nav::Back) => {
                panel.choosing = None;
                sound::play(Sound::Back);
                return Action::None;
            }
            (Some(choice), Nav::Select) => {
                let Shown::Found(found) = &panel.shown else { return Action::None };
                let Some(version) = found.versions.get(panel.focus).cloned() else { return Action::None };
                let swap = Swap { ask: panel.ask.clone(), found: (**found).clone(), version, stream: choice == 0 };
                self.versions.close();
                sound::play(Sound::Select);
                if swap.ask.kind == Kind::Episode {
                    self.expect(&swap.ask, swap.found.place.clone(), swap.version.sound.words());
                }
                return Action::Swap(Box::new(swap));
            }
            (None, Nav::Up) if panel.focus > 0 => panel.focus -= 1,
            (None, Nav::Down) if panel.focus + 1 < count => panel.focus += 1,
            (None, Nav::Select) if count > 0 => {
                panel.choosing = Some(0);
                sound::play(Sound::Select);
                return Action::None;
            }
            (None, Nav::Back | Nav::Secondary) => {
                self.versions.close();
                sound::play(Sound::Back);
                return Action::None;
            }
            _ => {
                sound::play(Sound::Bump);
                return Action::None;
            }
        }
        sound::play(Sound::Move);
        Action::None
    }

    pub(super) fn overlays_moving(&self) -> bool {
        self.menu.moving() || self.versions.moving() || self.versions.as_ref().is_some_and(|panel| matches!(panel.shown, Shown::Looking))
    }

    /// The panel that is up over the page: how wide it is, and how much of
    /// it shows.
    pub fn panel(&self) -> Option<(f32, f32)> {
        let versions = self.versions.drawn().map(|(_, shown)| (VERSIONS_W, shown));
        let menu = self.menu.drawn().map(|(_, shown)| (PANEL_W, shown));
        versions.or(menu).or(self.asking.drawn().map(|(_, shown)| (PANEL_W, shown)))
    }

    /// The menu, as a panel like quick settings'.
    pub(super) fn menu_view(&self, k: f32) -> Option<AnyElement> {
        let (menu, shown) = self.menu.drawn()?;
        let choices = menu.choices();
        // All there can be fits the panel only a little closer together.
        let height = if choices.len() > 4 { 104. } else { ROW };
        let whole = matches!(menu.ask.kind, Kind::Show | Kind::Season);
        let rows = choices
            .into_iter()
            .enumerate()
            .map(|(index, choice)| {
                let on = menu.english.as_ref().is_some_and(|(_, _, on)| *on);
                let (label, sub, tone) = match choice {
                    Choice::Versions if menu.missing.is_some() => ("Find a version", "Not downloaded yet: stream or download one", LAVENDER),
                    Choice::Versions => ("Other versions", "Another language, quality or size", LAVENDER),
                    Choice::Mark(watched) => {
                        let (label, sub) = menu.seen.mark_words(whole, watched);
                        (label, sub, LAVENDER)
                    }
                    Choice::English => ("Switch to English when it's out", "Swaps in each English dub as it comes out", LAVENDER),
                    Choice::Trash => ("Move to the trash", "Put back from Downloads > Trash for 30 days", RED),
                };
                let right = (choice == Choice::English).then(|| {
                    let u = |x: f32| px(x * k);
                    div().flex_none().text_size(u(32.)).text_color(rgb(if on { GREEN } else { OVERLAY })).child(if on { "On" } else { "Off" })
                });
                spot::row(panel_row(label.into(), Some(sub.to_string()), index == menu.choice, tone, right, height, k), index, k)
            })
            .collect();
        Some(side_panel(PANEL_W, "What to do", Some(name_of(&menu.ask)), rows, &[(Button::A, "choose"), (Button::B, "back")], shown, k))
    }

    /// The list of versions, as a wide panel like quick settings'.
    pub(super) fn versions_view(&self, k: f32) -> Option<AnyElement> {
        let (panel, shown) = self.versions.drawn()?;
        let u = |x: f32| px(x * k);
        let line = |text: String| div().text_size(u(30.)).text_color(rgb(SUBTEXT)).child(text);
        let mut rows: Vec<gpui::Div> = Vec::new();
        let mut hints: &[(Button, &str)] = &[(Button::B, "back")];
        // Of one not in the library, any version is the first.
        let first = panel.ask.id.starts_with(super::missing::PREFIX);
        match &panel.shown {
            Shown::Looking => {
                let dots = ".".repeat(1 + (panel.at.elapsed().as_millis() / 400 % 3) as usize);
                rows.push(line(format!("Looking for {}{dots}", if first { "versions" } else { "other versions" })));
            }
            Shown::Failed(error) => rows.push(line(format!("Could not look: {error}"))),
            Shown::Found(found) if found.versions.is_empty() => {
                // What taking one would do is nothing to say with none to take.
                rows.extend(found.now.clone().filter(|_| found.place.id != 0).map(line));
                rows.push(line(if first { "There is no version of it to be had right now." } else { "There are no other versions of it to be had right now." }.into()));
            }
            Shown::Found(found) => {
                rows.extend(found.now.clone().map(|now| div().pb(u(10.)).text_size(u(28.)).text_color(rgb(SUBTEXT)).child(now)));
                let top = panel.focus.saturating_sub(SHOWN - 1).min(found.versions.len().saturating_sub(SHOWN));
                for (index, version) in found.versions.iter().enumerate().skip(top).take(SHOWN) {
                    rows.push(version_row(version, index, index == panel.focus, panel.choosing.filter(|_| index == panel.focus), k));
                }
                if found.versions.len() > top + SHOWN {
                    rows.push(div().text_size(u(24.)).text_color(rgb(OVERLAY)).child(format!("{} more below", found.versions.len() - top - SHOWN)));
                }
                hints = if panel.choosing.is_some() {
                    &[(Button::LeftRight, "stream or download"), (Button::A, "go"), (Button::B, "back")]
                } else {
                    &[(Button::A, "choose"), (Button::B, "back")]
                };
            }
        }
        Some(side_panel(VERSIONS_W, if first { "Find a version" } else { "Other versions" }, Some(name_of(&panel.ask)), rows, hints, shown, k))
    }
}

/// Width of the menu's panel (quick settings') and the versions'.
pub(crate) const PANEL_W: f32 = 680.;
/// Height of a panel's row with a line under its words.
pub(crate) const ROW: f32 = 112.;
const VERSIONS_W: f32 = 1180.;

fn name_of(ask: &Ask) -> String {
    if ask.part.is_empty() { ask.title.clone() } else { format!("{}  ·  {}", ask.title, ask.part) }
}

/// A panel on the right, drawn as quick settings' is: true black, a thin
/// line round it, the title at the top and what the buttons do at the
/// bottom; the page steps back behind it.
pub(crate) fn side_panel(width: f32, title: &str, sub: Option<String>, rows: Vec<gpui::Div>, hints: &[(Button, &str)], shown: f32, k: f32) -> AnyElement {
    let u = |x: f32| px(x * k);
    let panel = spot::panel(div())
        .absolute()
        .top(u(64.))
        .right(u(1920. - crate::windows::right_edge(1920. - 72.) - (1. - shown) * 80.))
        .w(u(width))
        .h(u(952.))
        .px(u(56.))
        .py(u(48.))
        .flex()
        .flex_col()
        .justify_between()
        .rounded(u(28.))
        .bg(hsla(0., 0., 0., 1.))
        .border_2()
        .border_color(hsla(0., 0., 1., 0.16))
        .opacity(shown)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(u(36.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(u(8.))
                        .child(div().text_size(u(52.)).text_color(rgb(TEXT)).child(title.to_string()))
                        .children(sub.map(|sub| div().text_size(u(30.)).text_color(rgb(LAVENDER)).line_clamp(2).child(sub))),
                )
                .child(div().flex().flex_col().gap(u(10.)).children(rows)),
        )
        .child(icons::line(
            hints.iter().flat_map(|(button, words)| [icons::Part::Glyph(*button), icons::Part::Text(format!("{words}   ").into())]),
            u(26.),
            rgb(OVERLAY),
        ));
    div().absolute().top_0().left_0().size_full().occlude().bg(hsla(0., 0., 0., 0.45 * shown)).child(panel).into_any_element()
}

/// A row as quick settings draws one: the words, a short mark beside them
/// when focused, and anything on the right. `height` with a line under the
/// words (`ROW`); one without is lower.
pub(crate) fn panel_row(label: String, sub: Option<String>, focused: bool, tone: u32, right: Option<gpui::Div>, height: f32, k: f32) -> gpui::Div {
    let u = |x: f32| px(x * k);
    let height = if sub.is_some() { height } else { height * 0.75 };
    div()
        .relative()
        .min_h(u(height))
        .flex()
        .items_center()
        .justify_between()
        .gap(u(24.))
        .child(div().absolute().left(u(-36.)).top(u(height / 2. - 5.)).w(u(if focused { 22. } else { 0. })).h(u(10.)).rounded(u(5.)).bg(rgb(tone)))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(div().text_size(u(40.)).text_color(if focused { rgb(TEXT).into() } else { gpui::Hsla::from(rgb(TEXT)).opacity(0.66) }).child(label))
                .children(sub.map(|sub| div().text_size(u(26.)).text_color(gpui::Hsla::from(rgb(TEXT)).opacity(0.5)).child(sub))),
        )
        .children(right)
}

fn version_row(version: &Version, index: usize, focused: bool, choosing: Option<usize>, k: f32) -> gpui::Div {
    let u = |x: f32| px(x * k);
    let tone = if version.sound.has_english() { GREEN } else { TEXT };
    let facts = format!("{}  ·  {}  ·  {} days old", version.quality, size_words(version.size), version.age_days);
    let words: gpui::Hsla = if focused { rgb(tone).into() } else { gpui::Hsla::from(rgb(tone)).opacity(0.7) };
    let right = choosing.map(|choice| {
        let sub = match choice {
            0 => "in a minute, nothing kept",
            1 => "kept on the drive",
            _ => "",
        };
        div()
            .flex()
            .flex_col()
            .items_end()
            .flex_none()
            .child(spot::arrows(div().child(TAKE[choice]).child(spot::over(Spot::Press(Nav::Select), u(10.))), u(34.), rgb(LAVENDER)))
            .children((!sub.is_empty()).then(|| div().text_size(u(22.)).text_color(rgb(SUBTEXT)).child(sub)))
    });
    let height = 104.;
    div()
        .relative()
        .child(spot::past(Spot::Row(index), u(18.), u(20.)))
        .h(u(height))
        .flex()
        .items_center()
        .justify_between()
        .gap(u(24.))
        .child(div().absolute().left(u(-36.)).top(u(height / 2. - 5.)).w(u(if focused { 22. } else { 0. })).h(u(10.)).rounded(u(5.)).bg(rgb(LAVENDER)))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .flex()
                        .gap(u(18.))
                        .items_baseline()
                        .child(div().flex_none().text_size(u(36.)).text_color(words).child(version.sound.words()))
                        .child(div().text_size(u(26.)).text_color(rgb(SUBTEXT)).whitespace_nowrap().child(facts)),
                )
                .child(div().text_size(u(22.)).text_color(rgb(OVERLAY)).truncate().child(version.title.clone())),
        )
        .children(right)
}
