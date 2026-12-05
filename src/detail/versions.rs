//! Other versions, from a details page: X on an episode, a season's tab or
//! a movie's buttons brings up a menu (Other versions, Move to the trash);
//! Other versions lists what Sonarr or Radarr can find (versions.rs), and A
//! on one asks whether to stream it or download it. The home screen does
//! the swap (`Action::Swap`).

use super::*;
use crate::{
    icons::{self, Button},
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
    pub(super) at: Instant,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Choice {
    Versions,
    Trash,
    Cancel,
}

impl Menu {
    fn choices(&self) -> Vec<Choice> {
        match self.ask.kind {
            // A whole show has no versions of its own: its seasons do.
            Kind::Show => vec![Choice::Trash, Choice::Cancel],
            _ => vec![Choice::Versions, Choice::Trash, Choice::Cancel],
        }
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
                self.menu = Some(Menu { ask, choice: 0, at: Instant::now() });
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
                self.menu = None;
                return match choice {
                    Choice::Versions => self.open_versions(ask),
                    Choice::Trash => self.ask_to_trash(Some(ask)),
                    Choice::Cancel => {
                        sound::play(Sound::Back);
                        Action::None
                    }
                };
            }
            Nav::Back | Nav::Secondary => {
                self.menu = None;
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
        std::thread::spawn(move || {
            let found = versions::find(&session, &asked).map(Box::new);
            send(Update::Versions(page, asked.id.clone(), found));
        });
        self.versions = Some(Panel { ask, shown: Shown::Looking, focus: 0, choosing: None, at: Instant::now() });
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
                self.versions = None;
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
                self.versions = None;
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
        self.menu.as_ref().is_some_and(|menu| menu.at.elapsed() < motion::QUICK)
            || self.versions.as_ref().is_some_and(|panel| panel.at.elapsed() < motion::QUICK || matches!(panel.shown, Shown::Looking))
    }

    /// The menu, as a panel like quick settings'.
    pub(super) fn menu_view(&self, k: f32) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let rows = menu
            .choices()
            .into_iter()
            .enumerate()
            .map(|(index, choice)| {
                let (label, sub, tone) = match choice {
                    Choice::Versions => ("Other versions", "Another language, quality or size", LAVENDER),
                    Choice::Trash => ("Move to the trash", "Put back from Downloads > Trash for 30 days", RED),
                    Choice::Cancel => ("Cancel", "", LAVENDER),
                };
                panel_row(label.into(), (!sub.is_empty()).then(|| sub.to_string()), index == menu.choice, tone, None, k)
            })
            .collect();
        Some(side_panel(PANEL_W, "What to do", Some(name_of(&menu.ask)), rows, &[(Button::A, "choose"), (Button::B, "back")], ease(menu.at, motion::QUICK), k))
    }

    /// The list of versions, as a wide panel like quick settings'.
    pub(super) fn versions_view(&self, k: f32) -> Option<AnyElement> {
        let panel = self.versions.as_ref()?;
        let u = |x: f32| px(x * k);
        let line = |text: String| div().text_size(u(30.)).text_color(rgb(SUBTEXT)).child(text);
        let mut rows: Vec<gpui::Div> = Vec::new();
        let mut hints: &[(Button, &str)] = &[(Button::B, "back")];
        match &panel.shown {
            Shown::Looking => {
                let dots = ".".repeat(1 + (panel.at.elapsed().as_millis() / 400 % 3) as usize);
                rows.push(line(format!("Asking the indexers{dots}")));
            }
            Shown::Failed(error) => rows.push(line(format!("Could not look: {error}"))),
            Shown::Found(found) if found.versions.is_empty() => {
                rows.extend(found.now.clone().map(line));
                rows.push(line("The indexers have no other versions of it.".into()));
            }
            Shown::Found(found) => {
                rows.extend(found.now.clone().map(|now| div().pb(u(10.)).text_size(u(28.)).text_color(rgb(SUBTEXT)).child(now)));
                let first = panel.focus.saturating_sub(SHOWN - 1).min(found.versions.len().saturating_sub(SHOWN));
                for (index, version) in found.versions.iter().enumerate().skip(first).take(SHOWN) {
                    rows.push(version_row(version, index == panel.focus, panel.choosing.filter(|_| index == panel.focus), k));
                }
                if found.versions.len() > first + SHOWN {
                    rows.push(div().text_size(u(24.)).text_color(rgb(OVERLAY)).child(format!("{} more below", found.versions.len() - first - SHOWN)));
                }
                hints = if panel.choosing.is_some() {
                    &[(Button::LeftRight, "stream or download"), (Button::A, "go"), (Button::B, "back")]
                } else {
                    &[(Button::A, "choose"), (Button::B, "back")]
                };
            }
        }
        Some(side_panel(VERSIONS_W, "Other versions", Some(name_of(&panel.ask)), rows, hints, ease(panel.at, motion::QUICK), k))
    }
}

/// Width of the menu's panel (quick settings') and the versions'.
pub(super) const PANEL_W: f32 = 680.;
const VERSIONS_W: f32 = 1180.;

fn name_of(ask: &Ask) -> String {
    if ask.part.is_empty() { ask.title.clone() } else { format!("{}  ·  {}", ask.title, ask.part) }
}

/// A panel on the right, drawn as quick settings' is: true black, a thin
/// line round it, the title at the top and what the buttons do at the
/// bottom; the page steps back behind it.
pub(super) fn side_panel(width: f32, title: &str, sub: Option<String>, rows: Vec<gpui::Div>, hints: &[(Button, &str)], shown: f32, k: f32) -> AnyElement {
    let u = |x: f32| px(x * k);
    let panel = div()
        .absolute()
        .top(u(64.))
        .right(u(72. - (1. - shown) * 80.))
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
    div().absolute().top_0().left_0().size_full().bg(hsla(0., 0., 0., 0.45 * shown)).child(panel).into_any_element()
}

/// A row as quick settings draws one: the words, a short mark beside them
/// when focused, and anything on the right.
pub(super) fn panel_row(label: String, sub: Option<String>, focused: bool, tone: u32, right: Option<gpui::Div>, k: f32) -> gpui::Div {
    let u = |x: f32| px(x * k);
    let height = if sub.is_some() { 112. } else { 84. };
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

fn version_row(version: &Version, focused: bool, choosing: Option<usize>, k: f32) -> gpui::Div {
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
            .child(div().text_size(u(34.)).text_color(rgb(LAVENDER)).child(format!("‹  {}  ›", TAKE[choice])))
            .children((!sub.is_empty()).then(|| div().text_size(u(22.)).text_color(rgb(SUBTEXT)).child(sub)))
    });
    let height = 104.;
    div()
        .relative()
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
