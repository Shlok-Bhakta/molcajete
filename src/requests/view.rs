//! Drawing the Requests page, laid out for 1920x1080 like Settings: tabs on
//! the left, the tab's contents on the right. True black, thin lines, and
//! focus as a ring or a short mark, never a filled block. Posters are
//! pictures, the one bright exception the rules allow. The Discover tab is
//! drawn by browse_view.rs and a title's page by title_view.rs.

use gpui::{AnyElement, Div, Hsla, ObjectFit, Window, div, img, prelude::*, px, relative, rgb};

use super::{
    CLOSE_TIME, COLUMNS, Looking, MOVE_TIME, OPEN_TIME, POPUP_TIME, Popup, ROWS_SHOWN, Requests, SearchFocus, ServerRow, TABS, Tab, TextFor,
    api::{self, Size, State, Tracked},
    downloads, server_rows,
    servers::Service,
    title,
    title_view::bar,
};
use crate::motion::{Curve, ease};

pub(super) const TEXT: u32 = 0xcdd6f4;
pub(super) const SUBTEXT: u32 = 0xa6adc8;
pub(super) const OVERLAY: u32 = 0x6c7086;
pub(super) const RED: u32 = 0xf38ba8;

const LIST_LEFT: f32 = 110.;
const LIST_TOP: f32 = 264.;
const TAB_ROW: f32 = 72.;
pub(super) const PANEL_LEFT: f32 = 600.;
const PANEL_RIGHT: f32 = 1824.;
pub(super) const TITLE_TOP: f32 = 80.;
const BODY_TOP: f32 = 196.;
/// A poster in the results grid, and the words under it.
const POSTER_W: f32 = 130.;
const POSTER_H: f32 = 195.;
const POSTER_GAP: f32 = 22.;
const CARD_H: f32 = POSTER_H + 64.;
/// Requests on screen at once.
const REQUESTS_SHOWN: usize = 5;

pub(super) fn color(hex: u32, alpha: f32) -> Hsla {
    let color: Hsla = rgb(hex).into();
    color.opacity(alpha)
}

/// Where something that is not simply there to be asked for stands, as a
/// poster's corner and a title's page say it.
pub(super) fn standing(state: State) -> Option<&'static str> {
    match state {
        State::New | State::Failed | State::Blocked => None,
        State::Pending => Some("Requested"),
        // Approved: being looked for, or downloading (a title's page and a
        // request's row say which, from the queues).
        State::Processing => Some("On its way"),
        State::Partial => Some("Partly in Jellyfin"),
        State::Available => Some("In Jellyfin"),
        State::Declined => Some("Declined"),
    }
}

/// How each state reads, and its colour.
pub(super) fn state_tone(state: State) -> u32 {
    match state {
        State::New => 0xb4befe,
        State::Pending => 0xf9e2af,
        State::Processing => 0x89b4fa,
        State::Partial => 0x94e2d5,
        State::Available => 0xa6e3a1,
        State::Declined | State::Failed => RED,
        State::Blocked => OVERLAY,
    }
}

/// The word on a result's poster: what A would do.
fn result_word(state: State) -> &'static str {
    match state {
        State::New | State::Declined | State::Failed => "Request",
        State::Pending => "Requested",
        State::Processing => "On its way",
        State::Partial | State::Available => "In Jellyfin",
        State::Blocked => "Blocked",
    }
}

impl Requests {
    pub fn view(&mut self, window: &mut Window, k: f32, dx: f32, dy: f32, clock: String) -> Option<AnyElement> {
        if self.is_gone() {
            return None;
        }
        if self.animating() {
            window.request_animation_frame();
        }
        let u = |x: f32| px(x * k);
        let shown = match self.closing {
            Some(at) => 1. - Curve::EASE_IN.at(at.elapsed().as_secs_f32() / CLOSE_TIME.as_secs_f32()),
            None => ease(self.opened, OPEN_TIME),
        };
        let tab = self.tab();
        // Focus marks, rings and bars are lavender, as on every page; each
        // tab's colour stays on its badge.
        let hue = 0xb4befe;
        let changed = ease(self.tab_at, MOVE_TIME);
        let mut page = div().absolute().top_0().left_0().size_full().overflow_hidden().bg(gpui::black()).opacity(shown);
        // Under a title's page that has finished arriving, the tabs are
        // not drawn at all.
        // Opened for one title, there are no tabs to show under it.
        let covered = self.alone || self.pages.last().is_some_and(|page| page.closing.is_none() && page.opened.elapsed() >= title::OPEN);
        if !covered {
            let body = match tab {
                Tab::Discover => None,
                Tab::Search => Some(self.search_view(k, hue)),
                Tab::Requests => Some(self.requests_view(k, hue)),
                Tab::Downloads => Some(self.downloads_view(k, hue)),
                Tab::Trash => Some(self.trash_view(k, hue)),
                Tab::Servers => Some(self.servers_view(k, hue)),
            };
            page = match body {
                // Discover draws its own heading: the focused poster's name.
                None => page.children(self.discover_view(window, k, dx, dy, shown, changed)),
                Some(body) => page
                    .child(
                        div()
                            .absolute()
                            .left(u(PANEL_LEFT + dx + (1. - shown) * 40.))
                            .top(u(TITLE_TOP + dy))
                            .text_size(u(80.))
                            .line_height(relative(1.))
                            .text_color(rgb(TEXT))
                            .opacity(0.4 + 0.6 * changed)
                            .child(tab.name()),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(u(PANEL_LEFT + dx + (1. - shown) * 40.))
                            .top(u(BODY_TOP + dy + (1. - changed) * 24.))
                            .w(u(PANEL_RIGHT - PANEL_LEFT))
                            .opacity(0.3 + 0.7 * changed)
                            .child(body),
                    ),
            };
            page = page
                .child(self.tabs_view(k, dx, dy))
                .child(div().absolute().top(u(TITLE_TOP + 20. + dy)).right(u(96. - dx)).text_size(u(40.)).text_color(rgb(SUBTEXT)).child(clock))
                .child(self.foot_view(k, dx, dy));
        }
        // Title pages over it, the newest last; only the one in front and
        // one leaving over it are ever seen.
        let front = self.title().map(|page| page.id);
        let first = self.pages.iter().rposition(|page| page.closing.is_none() && page.opened.elapsed() >= title::OPEN).unwrap_or(0);
        for title in self.pages.iter().skip(first) {
            page = page.child(self.title_view(title, front == Some(title.id), k, dx, dy));
        }
        let page = page.children(self.popup_view(k, dx, dy, hue));
        Some(page.into_any_element())
    }

    fn tabs_view(&self, k: f32, dx: f32, dy: f32) -> Div {
        let u = |x: f32| px(x * k);
        let mut list = div().absolute().left(u(LIST_LEFT + dx)).top(u(dy)).w(u(440.)).h_full();
        for (index, tab) in TABS.iter().enumerate() {
            let focused = index == self.tab;
            let words = if focused { color(TEXT, if self.in_tab { 0.6 } else { 1. }) } else { color(TEXT, 0.55) };
            let badge = match tab {
                Tab::Requests => self.counts.filter(|counts| counts.pending > 0).map(|counts| counts.pending.to_string()),
                Tab::Downloads => self.downloads.as_ref().filter(|items| !items.is_empty()).map(|items| items.len().to_string()),
                Tab::Trash => self.trash.as_ref().filter(|items| !items.is_empty()).map(|items| items.len().to_string()),
                _ => None,
            };
            list = list.child(
                div()
                    .absolute()
                    .left_0()
                    .top(u(LIST_TOP + index as f32 * TAB_ROW))
                    .h(u(TAB_ROW))
                    .flex()
                    .items_center()
                    .gap(u(16.))
                    .child(div().w(u(if focused { 24. } else { 0. })).h(u(10.)).rounded(u(5.)).bg(color(0xb4befe, if self.in_tab { 0.3 } else { 0.9 })))
                    .child(div().text_size(u(if focused { 44. } else { 36. })).text_color(words).child(tab.name()))
                    .children(badge.map(|badge| div().text_size(u(28.)).text_color(color(tab.color(), 0.8)).child(badge))),
            );
        }
        list
    }

    fn search_view(&self, k: f32, hue: u32) -> AnyElement {
        let u = |x: f32| px(x * k);
        let focus = self.in_tab.then_some(self.search_focus);
        let ring = |on: bool| if on { color(0xb4befe, 0.9) } else { color(TEXT, 0.14) };
        let field = div()
            .h(u(80.))
            .px(u(26.))
            .rounded(u(22.))
            .border_2()
            .border_color(ring(focus == Some(SearchFocus::Field)))
            .flex()
            .items_center()
            .text_size(u(40.))
            .child(if self.query.is_empty() {
                div().text_color(color(TEXT, 0.4)).child("A to search for a show or a movie")
            } else {
                div().text_color(rgb(TEXT)).child(self.query.clone())
            });
        let chooser = |label: &str, value: &str, on: bool| {
            div()
                .h(u(56.))
                .flex()
                .items_center()
                .gap(u(24.))
                .child(div().w(u(24. * if on { 1. } else { 0. })).h(u(10.)).rounded(u(5.)).bg(rgb(hue)))
                .child(div().w(u(120.)).text_size(u(32.)).text_color(color(TEXT, if on { 1. } else { 0.6 })).child(label.to_string()))
                .child(div().text_size(u(32.)).text_color(if on { rgb(hue).into() } else { color(TEXT, 0.6) }).child(if on {
                    format!("‹  {value}  ›")
                } else {
                    value.to_string()
                }))
        };
        let filters = div()
            .ml(u(-40.))
            .flex()
            .flex_col()
            .child(chooser("Type", api::KINDS[self.kind].0, focus == Some(SearchFocus::Kind)))
            .child(chooser("Genre", api::GENRES[self.genre].0, focus == Some(SearchFocus::Genre)));

        let visible = self.visible();
        let grid: AnyElement = match &self.looking {
            Looking::Idle => message("Shows and movies that are not in the library yet can be asked for here.", k),
            Looking::Waiting => message("Looking…", k),
            Looking::Failed(error) => div().text_size(u(32.)).text_color(rgb(RED)).child(error.clone()).into_any_element(),
            Looking::Found if self.results.is_empty() => message("Nothing found", k),
            Looking::Found if visible.is_empty() => message("Nothing of that type and genre", k),
            Looking::Found => {
                let mut rows = div().flex().flex_col().gap(u(16.));
                for row in self.top_row..(self.top_row + ROWS_SHOWN).min(visible.len().div_ceil(COLUMNS)) {
                    let cards = visible.iter().enumerate().skip(row * COLUMNS).take(COLUMNS).map(|(at, index)| {
                        let found = &self.results[*index];
                        poster_card(found, self.picture(Size::Poster, found.poster.as_ref()), focus == Some(SearchFocus::Result(at)), k)
                    });
                    rows = rows.child(div().flex().gap(u(POSTER_GAP)).children(cards));
                }
                rows.into_any_element()
            }
        };
        let summary = matches!(self.looking, Looking::Found).then(|| {
            let words = if visible.len() == self.results.len() {
                format!("{} found", self.results.len())
            } else {
                format!("{} of {} found", visible.len(), self.results.len())
            };
            div().text_size(u(26.)).text_color(rgb(OVERLAY)).child(words)
        });
        div()
            .flex()
            .flex_col()
            .gap(u(14.))
            .child(field)
            .child(div().flex().items_end().justify_between().child(filters).children(summary))
            .child(div().mt(u(8.)).child(grid))
            .into_any_element()
    }

    fn requests_view(&self, k: f32, hue: u32) -> AnyElement {
        let u = |x: f32| px(x * k);
        let focus = self.in_tab.then_some(self.request_row);
        let filter = self.filter.load(std::sync::atomic::Ordering::Relaxed);
        let mut rows = div().flex().flex_col().gap(u(6.));
        let counts = self.counts.map(|counts| {
            format!("{} pending  ·  {} processing  ·  {} available  ·  {} in all", counts.pending, counts.processing, counts.available, counts.total)
        });
        rows = rows.child(row(
            "Show".into(),
            counts,
            Right::Choose(api::FILTERS[filter].0.to_string()),
            focus == Some(0),
            hue,
            k,
        ));
        match &self.tracked {
            None => rows = rows.child(message("Reading the requests…", k)),
            Some(Err(error)) => rows = rows.child(div().text_size(u(32.)).text_color(rgb(RED)).child(error.clone())),
            Some(Ok(list)) if list.is_empty() => rows = rows.child(message("No requests here yet", k)),
            Some(Ok(list)) => {
                // A few rows at a time, the focused one kept in view.
                let at = self.request_row.saturating_sub(1);
                let first = at.saturating_sub(REQUESTS_SHOWN - 1).min(list.len().saturating_sub(REQUESTS_SHOWN));
                for (index, request) in list.iter().enumerate().skip(first).take(REQUESTS_SHOWN) {
                    rows = rows.child(self.request_row(request, focus == Some(index + 1), hue, k));
                }
                if list.len() > REQUESTS_SHOWN {
                    let words = format!("{} to {} of {}", first + 1, (first + REQUESTS_SHOWN).min(list.len()), list.len());
                    rows = rows.child(div().text_size(u(22.)).text_color(rgb(OVERLAY)).child(words));
                }
            }
        }
        rows.into_any_element()
    }

    /// A request: its poster, what and whose it is, where it stands, and
    /// its download's bar while there is one.
    fn request_row(&self, request: &Tracked, focused: bool, hue: u32, k: f32) -> Div {
        let u = |x: f32| px(x * k);
        let known = self.known_of((request.kind, request.tmdb_id));
        let title = known.as_ref().map(|found| found.title.clone()).filter(|title| !title.is_empty()).unwrap_or_else(|| format!("{} {}", request.kind.word(), request.tmdb_id));
        let mut sub = vec![request.kind.word().to_string()];
        sub.extend(known.as_ref().and_then(|found| found.year.clone()));
        if !request.seasons.is_empty() {
            sub.push(seasons_words(&request.seasons));
        }
        if let Some(by) = &request.by {
            sub.push(format!("asked for by {by}"));
        }
        if let Some(date) = request.created.get(..10) {
            sub.push(date.to_string());
        }
        let picture = self.picture(Size::Poster, known.as_ref().and_then(|found| found.poster.as_ref()));
        let face: AnyElement = match picture {
            Some(path) => img(path).size_full().object_fit(ObjectFit::Cover).into_any_element(),
            None => div().size_full().into_any_element(),
        };
        // A show partly there may still be fetching the rest.
        let progress = self.progress_of((request.kind, request.tmdb_id)).filter(|_| matches!(request.state, State::Processing | State::Partial));
        let tone = state_tone(request.state);
        let words = match &progress {
            Some(progress) if request.state == State::Partial => format!("Partly available  ·  {}", progress.words()),
            Some(progress) => progress.words(),
            None => request.state.word().to_string(),
        };
        div()
            .relative()
            .h(u(128.))
            .flex()
            .items_center()
            .gap(u(26.))
            .child(div().absolute().left(u(-46.)).top(u(59.)).w(u(if focused { 24. } else { 0. })).h(u(10.)).rounded(u(5.)).bg(rgb(hue)))
            .child(
                div()
                    .flex_none()
                    .w(u(74.))
                    .h(u(111.))
                    .rounded(u(10.))
                    .overflow_hidden()
                    .border_2()
                    .border_color(if focused { rgb(0xb4befe).into() } else { color(TEXT, 0.12) })
                    .opacity(if focused { 1. } else { 0.7 })
                    .child(face),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(u(4.))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_baseline()
                            .gap(u(30.))
                            .child(div().min_w_0().flex_1().truncate().text_size(u(38.)).text_color(if focused { rgb(TEXT).into() } else { color(TEXT, 0.7) }).child(title))
                            .child(div().flex_none().text_size(u(30.)).text_color(color(tone, 0.9)).child(words)),
                    )
                    .child(div().text_size(u(26.)).text_color(color(TEXT, 0.45)).truncate().child(sub.join("  ·  ")))
                    .children(progress.filter(|progress| progress.size > 0).map(|progress| div().mt(u(8.)).child(bar(progress.done(), PANEL_RIGHT - PANEL_LEFT - 100., tone, k)))),
            )
    }

    fn downloads_view(&self, k: f32, hue: u32) -> AnyElement {
        let u = |x: f32| px(x * k);
        let mut rows = div().flex().flex_col().gap(u(6.));
        match &self.downloads {
            None => rows = rows.child(message("Reading the queues…", k)),
            Some(items) if items.is_empty() => rows = rows.child(message("Nothing is downloading", k)),
            Some(items) => {
                let first = self.download_row.saturating_sub(4).min(items.len().saturating_sub(5));
                for (index, item) in items.iter().enumerate().skip(first).take(5) {
                    rows = rows.child(download_row(item, self.in_tab && index == self.download_row, hue, k));
                }
            }
        }
        if super::giving_way::slowed() && self.downloads.as_ref().is_some_and(|items| !items.is_empty()) {
            rows = rows.child(div().text_size(u(26.)).text_color(rgb(OVERLAY)).child("Slowed down while a game runs or a video streams; back to full speed after."));
        }
        for error in &self.download_errors {
            rows = rows.child(div().text_size(u(26.)).text_color(color(RED, 0.8)).child(error.clone()));
        }
        rows.into_any_element()
    }

    fn servers_view(&self, k: f32, hue: u32) -> AnyElement {
        let u = |x: f32| px(x * k);
        let servers = self.servers.lock().map(|servers| servers.clone()).unwrap_or_default();
        let rows = server_rows();
        let at = self.server_row;
        // Seven rows at a time.
        let first = at.saturating_sub(3).min(rows.len().saturating_sub(7));
        let mut list = div().flex().flex_col().gap(u(6.));
        for (index, kind) in rows.iter().enumerate().skip(first).take(7) {
            let focused = self.in_tab && index == at;
            let element = match kind {
                ServerRow::Url(service) => {
                    let check = self.checks.get(service).map(|result| match result {
                        Ok(words) => words.clone(),
                        Err(error) => error.clone(),
                    });
                    let role = match service {
                        Service::Jellyseerr => "search and requests",
                        _ => "downloads, read directly",
                    };
                    let sub = check.unwrap_or_else(|| role.to_string());
                    row(format!("{} address", service.name()), Some(sub), Right::Value(servers.resolve(*service).url), focused, hue, k)
                }
                ServerRow::Key(service) => {
                    let set = !servers.resolve(*service).key.is_empty();
                    row(
                        format!("{} API key", service.name()),
                        None,
                        Right::Value(if set { "Set".into() } else { "Not set".into() }),
                        focused,
                        hue,
                        k,
                    )
                }
                ServerRow::Check => row("Check the connections".into(), None, Right::Arrow, focused, hue, k),
            };
            list = list.child(element);
        }
        // What is out of sight, as the trash and other versions say it.
        let below = rows.len().saturating_sub(first + 7);
        let more = match (first, below) {
            (0, 0) => String::new(),
            (0, below) => format!("{below} more below"),
            (above, 0) => format!("{above} more above"),
            (above, below) => format!("{above} more above, {below} below"),
        };
        list = list.child(
            div()
                .mt(u(10.))
                .text_size(u(24.))
                .text_color(rgb(OVERLAY))
                .child(if more.is_empty() {
                    "Kept on this machine only, readable by you alone. Keys are never shown again.".to_string()
                } else {
                    format!("{more}  ·  Kept on this machine only, readable by you alone")
                }),
        );
        list.into_any_element()
    }

    fn foot_view(&self, k: f32, dx: f32, dy: f32) -> Div {
        let u = |x: f32| px(x * k);
        use crate::icons::Button;
        const BACK: (&[Button], &str) = (&[Button::B], "back");
        const OPEN: (&[Button], &str) = (&[Button::A], "open");
        const CHANGE: (&[Button], &str) = (&[Button::LeftRight], "change");
        let hint: Vec<(&[Button], &str)> = match (&self.popup, self.in_tab, self.tab()) {
            (Some(Popup::Text { .. }), _, _) => vec![(&[Button::A], "save"), (&[Button::B], "cancel")],
            (Some(Popup::Trash { .. } | Popup::Download { .. } | Popup::Quality { .. }), _, _) => vec![(&[Button::A], "choose"), (&[Button::B], "cancel")],
            (None, false, _) => vec![OPEN, (&[Button::B], "close")],
            (None, true, Tab::Discover) => vec![OPEN, BACK],
            (None, true, Tab::Search) => match self.search_focus {
                SearchFocus::Field => vec![(&[Button::A], "type"), BACK],
                SearchFocus::Kind | SearchFocus::Genre => vec![CHANGE, BACK],
                SearchFocus::Result(_) => vec![OPEN, BACK],
            },
            (None, true, Tab::Requests) if self.request_row == 0 => vec![CHANGE, BACK],
            (None, true, Tab::Requests) => vec![OPEN, BACK],
            (None, true, Tab::Downloads) if self.downloads.as_ref().is_some_and(|items| !items.is_empty()) => vec![(&[Button::A], "stop or swap"), BACK],
            (None, true, Tab::Downloads) => vec![BACK],
            (None, true, Tab::Trash) if self.trash_rows() == 0 => vec![BACK],
            (None, true, Tab::Trash) => vec![(&[Button::A], "choose"), BACK],
            (None, true, Tab::Servers) => vec![(&[Button::A], "change"), BACK],
        };
        let note = self.note.as_ref().map(|(text, error, _)| div().text_size(u(32.)).text_color(if *error { rgb(RED) } else { rgb(TEXT) }).child(text.clone()));
        div()
            .absolute()
            .left(u(PANEL_LEFT + dx))
            .top(u(968. + dy))
            .w(u(PANEL_RIGHT - PANEL_LEFT))
            .flex()
            .justify_between()
            .items_center()
            .child(note.unwrap_or_else(div))
            .child(crate::icons::hints(hint, u(26.), rgb(SUBTEXT)))
    }

    fn popup_view(&self, k: f32, dx: f32, dy: f32, hue: u32) -> Option<AnyElement> {
        let popup = self.popup.as_ref()?;
        let u = |x: f32| px(x * k);
        let shown = ease(self.popup_at, POPUP_TIME);
        let backdrop = div().absolute().top_0().left_0().size_full().bg(gpui::black().opacity(0.94 * shown));
        let (top, width) = (110., 1100.);
        let card = div()
            .absolute()
            .top(u(top + dy + (1. - shown) * 28.))
            .left(u((1920. - width) / 2. + dx))
            .w(u(width))
            .px(u(52.))
            .py(u(44.))
            .rounded(u(32.))
            .bg(gpui::black())
            .border_2()
            .border_color(gpui::hsla(0., 0., 1., 0.16))
            .opacity(shown)
            .flex()
            .flex_col()
            .gap(u(14.));
        let title = |text: String| div().text_size(u(52.)).line_height(relative(1.1)).text_color(rgb(TEXT)).child(text);
        let line = |text: String, tone: u32| div().text_size(u(30.)).text_color(rgb(tone)).child(text);
        let (purpose, text) = match popup {
            Popup::Text { purpose, text } => (purpose, text),
            Popup::Trash { what, choice } => {
                let card = self.trash_card(card, what, *choice, k);
                return Some(div().absolute().top_0().left_0().size_full().child(backdrop).child(card).into_any_element());
            }
            Popup::Quality { details, stream, choice } => {
                let card = self.quality_card(card, details, *stream, *choice, k);
                return Some(div().absolute().top_0().left_0().size_full().child(backdrop).child(card).into_any_element());
            }
            Popup::Download { id, choice } => {
                let card = self.download_card(card, id, *choice, k);
                return Some(div().absolute().top_0().left_0().size_full().child(backdrop).child(card).into_any_element());
            }
        };
        let (words, secret, help) = match purpose {
            TextFor::Query => ("Search".to_string(), false, "Type a name. Start on the keyboard searches.".to_string()),
            TextFor::Url(service) => (
                format!("{} address", service.name()),
                false,
                format!("Leave it empty for {} or MOLCAJETE_{}_URL.", service.default_url(), service.name().to_uppercase()),
            ),
            TextFor::Key(service) => (
                format!("{} API key", service.name()),
                true,
                format!("Find it in {}'s settings. Leave it empty to use MOLCAJETE_{}_KEY.", service.name(), service.name().to_uppercase()),
            ),
        };
        let caret_on = (self.popup_at.elapsed().as_millis() / 530).is_multiple_of(2);
        let shown_text = if secret { "•".repeat(text.chars().count()) } else { text.clone() };
        let card = card
            .child(title(words))
            .child(
                div()
                    .mt(u(10.))
                    .h(u(96.))
                    .px(u(28.))
                    .rounded(u(24.))
                    .border_4()
                    .border_color(color(hue, 0.9))
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .text_size(u(42.))
                    .text_color(rgb(TEXT))
                    .child(div().whitespace_nowrap().child(shown_text))
                    .child(div().flex_none().ml(u(4.)).w(u(3.)).h(u(50.)).when(caret_on, |caret| caret.bg(rgb(hue)))),
            )
            .child(line(help, OVERLAY));
        Some(div().absolute().top_0().left_0().size_full().child(backdrop).child(card).into_any_element())
    }
}

pub(super) fn message(text: &str, k: f32) -> AnyElement {
    div().text_size(px(32. * k)).text_color(rgb(OVERLAY)).child(text.to_string()).into_any_element()
}

/// "Seasons 1 and 2", "Season 3", "Seasons 1 to 4".
fn seasons_words(seasons: &[u64]) -> String {
    match seasons {
        [one] => format!("Season {one}"),
        [a, b] => format!("Seasons {a} and {b}"),
        // In order, one after another (a list that came backwards is not).
        [first, .., last] if last.checked_sub(*first).is_some_and(|span| span as usize + 1 == seasons.len()) => {
            format!("Seasons {first} to {last}")
        }
        _ => format!("{} seasons", seasons.len()),
    }
}

pub(super) enum Right {
    Choose(String),
    Value(String),
    Arrow,
}

/// A row like Settings': a mark and words on the left, a value on the right.
pub(super) fn row(label: String, sub: Option<String>, right: Right, focused: bool, hue: u32, k: f32) -> Div {
    let u = |x: f32| px(x * k);
    let tall = if sub.is_some() { 104. } else { 80. };
    let right: AnyElement = match right {
        Right::Choose(value) => div()
            .text_size(u(34.))
            .text_color(if focused { rgb(hue).into() } else { color(TEXT, 0.6) })
            .child(if focused { format!("‹  {value}  ›") } else { value })
            .into_any_element(),
        Right::Value(value) => div().max_w(u(620.)).truncate().text_size(u(32.)).text_color(color(TEXT, 0.55)).child(value).into_any_element(),
        Right::Arrow => div().text_size(u(34.)).text_color(rgb(hue)).child(if focused { "›" } else { "" }).into_any_element(),
    };
    div()
        .relative()
        .h(u(tall))
        .flex()
        .items_center()
        .justify_between()
        .gap(u(30.))
        .child(div().absolute().left(u(-46.)).top(u(tall / 2. - 5.)).w(u(if focused { 24. } else { 0. })).h(u(10.)).rounded(u(5.)).bg(rgb(hue)))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .flex_1()
                .child(div().text_size(u(38.)).text_color(if focused { rgb(TEXT).into() } else { color(TEXT, 0.7) }).truncate().child(label))
                .children(sub.map(|sub| div().text_size(u(26.)).text_color(color(TEXT, 0.45)).truncate().child(sub))),
        )
        .child(div().flex_none().child(right))
}

/// A result: its poster with a thin ring when focused, the title, and what
/// A does with it.
fn poster_card(found: &api::Found, picture: Option<std::path::PathBuf>, focused: bool, k: f32) -> Div {
    let u = |x: f32| px(x * k);
    let tone = state_tone(found.state);
    let picture: AnyElement = match picture {
        Some(path) => img(path).size_full().object_fit(ObjectFit::Cover).into_any_element(),
        // No poster: the title in thin type on black.
        None => div()
            .size_full()
            .p(u(12.))
            .flex()
            .items_end()
            .text_size(u(24.))
            .line_height(relative(1.1))
            .text_color(color(TEXT, 0.5))
            .child(found.title.clone())
            .into_any_element(),
    };
    // The year, or the kind when there is none: there is room for one beside the state.
    let year = found.year.clone().unwrap_or_else(|| found.kind.word().to_string());
    div()
        .w(u(POSTER_W))
        .h(u(CARD_H))
        .flex()
        .flex_col()
        .gap(u(6.))
        .child(
            div()
                .w(u(POSTER_W))
                .h(u(POSTER_H))
                .rounded(u(14.))
                .overflow_hidden()
                .border_2()
                .border_color(if focused { rgb(0xb4befe).into() } else { color(TEXT, 0.12) })
                .child(picture),
        )
        .child(div().text_size(u(22.)).text_color(if focused { rgb(TEXT).into() } else { color(TEXT, 0.7) }).truncate().child(found.title.clone()))
        .child(
            div()
                .flex()
                .justify_between()
                .text_size(u(18.))
                .child(div().text_color(color(TEXT, 0.45)).truncate().child(year))
                .child(div().flex_none().text_color(color(tone, 0.9)).child(result_word(found.state))),
        )
}

/// A download: what it is, where, how far, how fast and how long to go.
fn download_row(item: &downloads::Download, focused: bool, hue: u32, k: f32) -> Div {
    let u = |x: f32| px(x * k);
    let progress = item.progress();
    let mut facts = vec![format!("{:.0}%", progress * 100.)];
    if let Some(speed) = item.speed.filter(|speed| *speed > 0.) {
        facts.push(downloads::speed_words(speed));
    }
    match item.eta() {
        Some(0) => facts.push("done".into()),
        Some(seconds) => facts.push(format!("{} left", downloads::eta_words(seconds))),
        None => {}
    }
    let mut sub = Vec::new();
    if !item.detail.is_empty() {
        sub.push(item.detail.clone());
    }
    sub.push(format!("{} of {}", downloads::size_words(item.size.saturating_sub(item.left)), downloads::size_words(item.size)));
    sub.push(item.sources.join(" → "));
    if !item.status.is_empty() {
        sub.push(item.status.clone());
    }
    div()
        .relative()
        .h(u(124.))
        .flex()
        .flex_col()
        .justify_center()
        .gap(u(8.))
        .child(div().absolute().left(u(-46.)).top(u(57.)).w(u(if focused { 24. } else { 0. })).h(u(10.)).rounded(u(5.)).bg(rgb(hue)))
        .child(
            div()
                .flex()
                .justify_between()
                .gap(u(30.))
                .child(div().min_w_0().flex_1().truncate().text_size(u(36.)).text_color(if focused { rgb(TEXT).into() } else { color(TEXT, 0.75) }).child(item.title.clone()))
                .child(div().flex_none().text_size(u(30.)).text_color(rgb(hue)).child(facts.join("  ·  "))),
        )
        .child(
            div()
                .w_full()
                .h(u(10.))
                .rounded(u(5.))
                .bg(color(TEXT, 0.12))
                .overflow_hidden()
                .child(div().h_full().w(relative(progress)).rounded(u(5.)).bg(color(hue, if focused { 0.95 } else { 0.65 }))),
        )
        .child(div().text_size(u(24.)).text_color(color(TEXT, 0.45)).truncate().child(sub.join("  ·  ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn season_words() {
        assert_eq!(seasons_words(&[3]), "Season 3");
        assert_eq!(seasons_words(&[1, 2]), "Seasons 1 and 2");
        assert_eq!(seasons_words(&[1, 2, 3, 4]), "Seasons 1 to 4");
        assert_eq!(seasons_words(&[1, 3, 5]), "3 seasons");
        // Backwards, as a server may send them: counted, not subtracted.
        assert_eq!(seasons_words(&[3, 2, 1]), "3 seasons");
    }

    #[test]
    fn every_state_has_a_word_for_its_poster() {
        assert_eq!(result_word(State::New), "Request");
        assert_eq!(result_word(State::Available), "In Jellyfin");
        // A corner word only for what is not simply there to be asked for.
        assert_eq!((standing(State::New), standing(State::Processing)), (None, Some("On its way")));
        assert_eq!(result_word(State::Processing), "On its way");
    }
}
