//! The search page: a text field at the top and the matching series, movies
//! and episodes underneath as a grid of 16:9 tiles.
//!
//! Text arrives as ordinary key presses. The on-screen keyboard types through
//! uinput into the window that has focus, which is the home screen itself, so
//! the same handler serves it and a real keyboard. Jellyfin is asked once the
//! text has been still for a moment, off the interface thread.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use gpui::{AnyElement, Context, KeyDownEvent, ObjectFit, Window, div, img, prelude::*, px, rgb};

use super::{Event, FADE_TIME, Home, LAVENDER, MOVE_TIME, OVERLAY, RED, SUBTEXT, TEXT, browse, clock, ease};
use crate::{
    input::Nav,
    jellyfin::{self, Media},
    sound::{self, Sound},
};

/// Tiles in a row of results.
const COLUMNS: usize = 5;
/// Rows that fit under the field: each is a 190 tall tile and two lines of
/// text (about 254 in all), three of them with gaps in the 816 left.
const ROWS: usize = 3;
/// How long the text has to be still before Jellyfin is asked.
const DEBOUNCE: Duration = Duration::from_millis(300);
/// Longer than any title; keeps the field from overflowing.
const MAX_QUERY: usize = 48;

pub struct Search {
    query: String,
    results: Vec<Media>,
    looking: Looking,
    /// `None` while the text field has focus, else the focused result.
    focus: Option<usize>,
    /// Where focus was before the last move, for the ring's fade.
    previous: Option<Option<usize>>,
    moved_at: Instant,
    /// The first row of results on screen, and whether the last move
    /// scrolled the rows, for the slide.
    top_row: usize,
    scrolled: bool,
    /// Bumped on every change to the text. Answers to older questions, and
    /// picture downloads for them, are dropped.
    asked: Arc<AtomicU64>,
    opened: Instant,
}

enum Looking {
    /// Nothing typed yet.
    Idle,
    /// Asked; no results until the answer comes.
    Waiting,
    Found,
    Failed(String),
}

impl Search {
    fn new() -> Self {
        Search {
            query: String::new(),
            results: Vec::new(),
            looking: Looking::Idle,
            focus: None,
            previous: None,
            moved_at: Instant::now(),
            top_row: 0,
            scrolled: false,
            asked: Arc::new(AtomicU64::new(0)),
            opened: Instant::now(),
        }
    }

    /// Moves focus, remembering where it was for the animations.
    fn move_to(&mut self, focus: Option<usize>) {
        if focus == self.focus {
            return;
        }
        sound::play(if focus.is_none() || self.focus.is_none() { Sound::Shelf } else { Sound::Move });
        self.previous = Some(self.focus);
        self.focus = focus;
        self.moved_at = Instant::now();
        // Keep the focused row on screen, with the row after it when there is one.
        let row = focus.map_or(0, |index| index / COLUMNS);
        let top = if row < self.top_row { row } else if row > self.top_row + 1 { row - 1 } else { self.top_row };
        let top = top.min(self.rows().saturating_sub(ROWS));
        self.scrolled = top != self.top_row;
        self.top_row = top;
    }

    fn rows(&self) -> usize {
        self.results.len().div_ceil(COLUMNS)
    }

    pub(super) fn apply_pictures(&mut self, pictures: &[browse::Picture]) {
        for media in &mut self.results {
            for picture in pictures.iter().filter(|picture| picture.id == media.id) {
                if picture.tile.is_some() {
                    media.tile = picture.tile.clone();
                }
            }
        }
    }
}

impl Home {
    /// Opens the search page with the keyboard up, ready to type.
    pub(super) fn open_search(&mut self, cx: &mut Context<Self>) {
        self.search = Some(Search::new());
        self.open_keyboard(cx);
    }

    fn close_search(&mut self, cx: &mut Context<Self>) {
        if let Some(search) = self.search.take() {
            // Downloads for its results stop.
            search.asked.fetch_add(1, Ordering::Relaxed);
            sound::play(Sound::Back);
        }
        self.close_keyboard(cx);
    }

    /// A controller move or arrow key while the search page is open.
    pub(super) fn search_nav(&mut self, nav: Nav, cx: &mut Context<Self>) {
        self.last_input = Instant::now();
        let keyboard = self.keyboard.is_some();
        let Some(search) = self.search.as_mut() else { return };
        let count = search.results.len();
        match (search.focus, nav) {
            // B puts the keyboard away first, then leaves the page.
            (_, Nav::Back) if keyboard => self.close_keyboard(cx),
            (_, Nav::Back) => self.close_search(cx),
            // A on the field brings the keyboard back. Enter (Start on the
            // keyboard) or down puts it away and goes to the results.
            (None, Nav::Select) if !keyboard => self.open_keyboard(cx),
            (None, Nav::Select | Nav::Down) => {
                if count > 0 {
                    search.move_to(Some(0));
                    self.close_keyboard(cx);
                } else if nav == Nav::Select {
                    self.close_keyboard(cx);
                }
            }
            (Some(index), Nav::Left) if index % COLUMNS > 0 => search.move_to(Some(index - 1)),
            (Some(index), Nav::Right) if index % COLUMNS < COLUMNS - 1 && index + 1 < count => {
                search.move_to(Some(index + 1))
            }
            (Some(index), Nav::Up) => search.move_to(index.checked_sub(COLUMNS)),
            // Down from a short last row's neighbour lands on its last tile.
            (Some(index), Nav::Down) if index / COLUMNS + 1 < search.rows() => {
                search.move_to(Some((index + COLUMNS).min(count - 1)))
            }
            (Some(index), Nav::Select) => {
                if let Some(media) = search.results.get(index).cloned() {
                    sound::play(Sound::Select);
                    self.open_details(media, cx);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// Whether a key press on the on-screen keyboard is the search page's:
    /// B there closes the keyboard (its ⌫ key still deletes).
    pub(super) fn search_keyboard_key(&mut self, key: crate::grab::Key, cx: &mut Context<Self>) -> bool {
        if self.search.is_some() && key == crate::grab::Key::Erase {
            self.close_keyboard(cx);
            cx.notify();
            return true;
        }
        false
    }

    /// Typed text: letters, space and Backspace. Arrows, Enter and Escape
    /// arrive as the usual actions and go through `search_nav`.
    pub(super) fn search_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        // A details page opened from the results is on top and takes the
        // keys, also while it fades away.
        if self.detail.is_some() {
            return;
        }
        let Some(search) = self.search.as_mut() else { return };
        let stroke = &event.keystroke;
        if stroke.modifiers.control || stroke.modifiers.alt || stroke.modifiers.platform {
            return;
        }
        let changed = match (stroke.key.as_str(), &stroke.key_char) {
            ("backspace", _) => search.query.pop().is_some(),
            (_, Some(text)) if !text.is_empty() && !text.chars().any(char::is_control) => {
                if search.query.chars().count() + text.chars().count() > MAX_QUERY {
                    false
                } else {
                    search.query.push_str(text);
                    true
                }
            }
            _ => false,
        };
        if !changed {
            return;
        }
        self.last_input = Instant::now();
        // Typing always belongs to the field.
        search.move_to(None);
        self.ask();
        cx.notify();
    }

    /// Asks Jellyfin about the text once it has been still for `DEBOUNCE`.
    fn ask(&mut self) {
        let Some(search) = self.search.as_mut() else { return };
        let asked = search.asked.fetch_add(1, Ordering::Relaxed) + 1;
        let query = search.query.trim().to_string();
        if query.is_empty() {
            search.results.clear();
            search.looking = Looking::Idle;
            return;
        }
        search.looking = Looking::Waiting;
        // Old results would stay selectable and open something from the
        // previous text.
        search.results.clear();
        search.focus = None;
        search.top_row = 0;
        let Some(session) = self.jellyfin.clone() else {
            search.looking = Looking::Failed("Not signed in to Jellyfin".into());
            return;
        };
        let events = self.events.clone();
        let latest = search.asked.clone();
        std::thread::spawn(move || {
            std::thread::sleep(DEBOUNCE);
            let current = || latest.load(Ordering::Relaxed) == asked;
            if !current() {
                return;
            }
            let result = jellyfin::search(&session, &query);
            if !current() {
                return;
            }
            let missing: Vec<Media> = match &result {
                Ok(found) => found.iter().filter(|media| media.tile.is_none()).cloned().collect(),
                Err(_) => Vec::new(),
            };
            if events.unbounded_send(Event::Found(asked, result)).is_ok() {
                browse::fetch_tiles(&session, missing, &events, current);
            }
        });
    }

    /// Results for question number `asked`; dropped when the text has changed since.
    pub(super) fn on_found(&mut self, asked: u64, result: Result<Vec<Media>, String>) {
        let Some(search) = self.search.as_mut() else { return };
        if search.asked.load(Ordering::Relaxed) != asked {
            return;
        }
        match result {
            Ok(found) => {
                search.results = found;
                search.looking = Looking::Found;
            }
            Err(error) => {
                search.results.clear();
                search.looking = Looking::Failed(error);
            }
        }
        search.focus = None;
        search.previous = None;
        search.top_row = 0;
    }

    pub(super) fn search_view(&self, window: &mut Window, k: f32, dx: f32, dy: f32) -> Option<AnyElement> {
        let search = self.search.as_ref()?;
        let u = |x: f32| px(x * k);
        let moved = ease(search.moved_at, MOVE_TIME);
        let arrived = ease(search.opened, FADE_TIME);
        if moved < 1. || arrived < 1. {
            window.request_animation_frame();
        }
        let ring = |focus: f32| -> gpui::Hsla {
            let lavender: gpui::Hsla = rgb(LAVENDER).into();
            lavender.opacity(focus)
        };
        // How focused something is, 0 to 1: the new focus fades in while
        // the old one fades out.
        let focus_of = |at: Option<usize>| -> f32 {
            if search.focus == at {
                if search.previous.is_some() { moved } else { 1. }
            } else if search.previous == Some(at) {
                1. - moved
            } else {
                0.
            }
        };

        // The field: a thin ring around true black, never a filled box.
        let field_focus = focus_of(None);
        let caret_on = search.focus.is_none() && self.started.elapsed().as_millis() / 530 % 2 == 0;
        let status = match &search.looking {
            Looking::Idle => String::new(),
            Looking::Waiting => "Looking…".into(),
            // The page itself says "No matches".
            Looking::Found if search.results.is_empty() => String::new(),
            Looking::Found if search.results.len() == 1 => "1 found".into(),
            Looking::Found => format!("{} found", search.results.len()),
            Looking::Failed(_) => "Search failed".into(),
        };
        let field = div()
            .flex_1()
            .min_w_0()
            .h(u(104.))
            .flex()
            .items_center()
            .gap(u(22.))
            .px(u(30.))
            .rounded(u(26.))
            .border_4()
            .border_color(if field_focus > 0.01 { ring(field_focus) } else { rgb(0x313244).into() })
            .children(crate::library::magnifier().map(|icon| {
                img(icon).size(u(46.)).flex_none().object_fit(ObjectFit::Contain)
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .text_size(u(52.))
                    .children((!search.query.is_empty()).then(|| {
                        div().text_color(rgb(TEXT)).whitespace_nowrap().child(search.query.clone())
                    }))
                    // The caret blinks with the twice-a-second repaint. Its
                    // place is kept while it is off, so nothing shifts.
                    .child(div().flex_none().mx(u(3.)).w(u(3.)).h(u(56.)).when(caret_on, |caret| caret.bg(rgb(LAVENDER))))
                    .children(search.query.is_empty().then(|| {
                        div().text_color(rgb(OVERLAY)).truncate().child("Shows, movies and episodes")
                    })),
            )
            .child(div().flex_none().text_size(u(28.)).text_color(rgb(SUBTEXT)).child(status));

        let header = div()
            .flex()
            .items_center()
            .gap(u(40.))
            .child(field)
            .child(div().flex_none().text_size(u(40.)).text_color(rgb(SUBTEXT)).child(clock()));

        // Each tile is 16:9 inside its 6 padding and 4 ring, like on the home screen.
        let gap = 28.;
        let w = (1728. - gap * (COLUMNS as f32 - 1.)) / COLUMNS as f32;
        let h = (w - 20.) * 9. / 16. + 20.;
        let tile = |index: usize, media: &Media| {
            let focus = focus_of(Some(index));
            let face = match &media.tile {
                Some(tile) => div()
                    .size_full()
                    .overflow_hidden()
                    .rounded(u(14.))
                    .child(img(tile.clone()).size_full().rounded(u(14.)).object_fit(ObjectFit::Fill)),
                // No picture yet: the name on black, inside a dim outline.
                None => div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(u(16.))
                    .rounded(u(14.))
                    .border_2()
                    .border_color(rgb(OVERLAY))
                    .overflow_hidden()
                    .text_size(u(30.))
                    .text_color(rgb(SUBTEXT))
                    .child(media.title.clone()),
            };
            div()
                .flex_none()
                .w(u(w))
                .flex()
                .flex_col()
                .gap(u(6.))
                .opacity(0.55 + 0.45 * focus)
                .child(
                    div()
                        .w(u(w))
                        .h(u(h))
                        .p(u(6.))
                        .rounded(u(20.))
                        .border_4()
                        .border_color(ring(focus))
                        .child(face),
                )
                .child(
                    div()
                        .px(u(8.))
                        .flex()
                        .flex_col()
                        .line_height(gpui::relative(1.25))
                        .child(
                            div()
                                .text_size(u(26.))
                                .text_color(rgb(if focus > 0.5 { TEXT } else { SUBTEXT }))
                                .truncate()
                                .child(media.title.clone()),
                        )
                        .child(div().text_size(u(20.)).text_color(rgb(OVERLAY)).truncate().child(media.line.clone())),
                )
        };

        let body = if search.results.is_empty() {
            let (title, hint) = match &search.looking {
                Looking::Idle => (
                    "Type a name",
                    "A show, a movie or an episode.  Start or Enter goes to the results, B goes back.".to_string(),
                ),
                Looking::Waiting => ("Looking…", String::new()),
                Looking::Found => (
                    "No matches",
                    format!("Nothing is called “{}”. Try fewer letters or another spelling.", search.query.trim()),
                ),
                Looking::Failed(error) => ("Search did not work", error.clone()),
            };
            div()
                .flex()
                .flex_col()
                .gap(u(12.))
                .pt(u(24.))
                .pl(u(10.))
                .child(div().text_size(u(56.)).text_color(rgb(TEXT)).child(title))
                .child(
                    div()
                        .max_w(u(1400.))
                        .text_size(u(30.))
                        .text_color(rgb(if matches!(search.looking, Looking::Failed(_)) { RED } else { SUBTEXT }))
                        .child(hint),
                )
                .into_any_element()
        } else {
            let slide = if search.scrolled { 1. - moved } else { 0. };
            let rows = search.results.chunks(COLUMNS).enumerate().skip(search.top_row).take(ROWS).map(|(row, items)| {
                div()
                    .flex()
                    .gap(u(gap))
                    .children(items.iter().enumerate().map(|(column, media)| tile(row * COLUMNS + column, media)))
            });
            div()
                .relative()
                .top(u(slide * 40.))
                .opacity(1. - slide * 0.6)
                .flex()
                .flex_col()
                .gap(u(16.))
                .children(rows)
                .into_any_element()
        };

        Some(
            div()
                .absolute()
                .left(u(96. + dx))
                .top(u(64. + dy + (1. - arrived) * 30.))
                .w(u(1728.))
                .h(u(952.))
                .opacity(arrived)
                .flex()
                .flex_col()
                .gap(u(32.))
                .child(header)
                .child(div().flex_1().min_h_0().overflow_hidden().child(body))
                .into_any_element(),
        )
    }
}
