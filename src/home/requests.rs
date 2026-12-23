//! The home screen's side of the Requests page (src/requests): opening and
//! closing it, passing it presses and typed text, its news, and opening
//! something it found in Jellyfin.

use std::time::{Duration, Instant};

use gpui::{AnyElement, Context, KeyDownEvent, Window};

use super::{Event, GREEN, Home, RED};
use crate::{
    input::Nav,
    jellyfin,
    requests::{Outcome, Requests, Update},
};

impl Home {
    pub(super) fn open_requests(&mut self, cx: &mut Context<Self>) {
        self.open_requests_at(None, cx);
    }

    /// The page for one show or movie that is not in the library (found by
    /// the search): its page alone, to stream or ask for it. B goes back to
    /// the search.
    pub(super) fn open_request_title(&mut self, found: crate::requests::api::Found, cx: &mut Context<Self>) {
        self.open_requests_at(Some(found), cx);
    }

    fn open_requests_at(&mut self, found: Option<crate::requests::api::Found>, cx: &mut Context<Self>) {
        if self.requests.is_some() {
            return;
        }
        let events = self.events.clone();
        let page = Requests::next_id();
        let send = move |update| {
            let _ = events.unbounded_send(Event::Requests(page, Box::new(update)));
        };
        self.requests = Some(match found {
            Some(found) => Requests::open_alone(page, send, found),
            None => Requests::open(page, send),
        });
        // While it is open: notes running out and the animations.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let open = this.update(cx, |this, cx| {
                    let Some(page) = this.requests.as_mut() else { return false };
                    if page.tick() {
                        cx.notify();
                    }
                    true
                });
                if !matches!(open, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// For screenshots: the page open at a tab (see `Requests::preview`).
    pub(super) fn preview_requests(&mut self, what: &str, cx: &mut Context<Self>) {
        self.open_requests(cx);
        if let Some(page) = self.requests.as_mut() {
            page.preview(what);
        }
    }

    pub(super) fn requests_in_front(&self) -> bool {
        self.requests.is_some()
    }

    pub(super) fn requests_typing(&self) -> bool {
        self.requests.as_ref().is_some_and(Requests::typing)
    }

    pub(super) fn requests_nav(&mut self, nav: Nav, cx: &mut Context<Self>) {
        self.last_input = Instant::now();
        let keyboard = self.keyboard.is_some();
        let Some(page) = self.requests.as_mut() else { return };
        if page.is_gone() {
            self.requests = None;
            return;
        }
        page.repeating = self.repeating;
        let outcome = page.nav(nav, keyboard);
        self.requests_outcome(outcome, cx);
        if self.keyboard.is_some() && !self.requests_typing() {
            self.close_keyboard(cx);
        }
        cx.notify();
    }

    fn requests_outcome(&mut self, outcome: Outcome, cx: &mut Context<Self>) {
        match outcome {
            Outcome::Stay => {}
            Outcome::Close | Outcome::CloseKeyboard => self.close_keyboard(cx),
            Outcome::OpenKeyboard => self.open_keyboard(cx),
            Outcome::Watch(what) => {
                self.close_keyboard(cx);
                self.watch(what, cx);
            }
            Outcome::Play(id) => {
                self.close_keyboard(cx);
                let Some(session) = self.jellyfin.clone() else {
                    return self.notify("Connect Jellyfin first", "Then it can be played from here", RED);
                };
                let events = self.events.clone();
                std::thread::spawn(move || {
                    let _ = events.unbounded_send(match jellyfin::item(&session, &id) {
                        Ok(media) => Event::OpenMedia(Box::new(media)),
                        Err(error) => Event::Failed(error),
                    });
                });
            }
        }
    }

    /// Typed text for the page's text box. True when the page took it.
    pub(super) fn requests_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let Some(page) = self.requests.as_mut().filter(|page| page.typing()) else { return false };
        let stroke = &event.keystroke;
        if stroke.modifiers.control && stroke.key == "a" {
            page.clear_text();
            cx.notify();
            return true;
        }
        if stroke.modifiers.control || stroke.modifiers.alt || stroke.modifiers.platform {
            return true;
        }
        match (stroke.key.as_str(), &stroke.key_char) {
            ("backspace", _) => page.type_text(None),
            (_, Some(text)) if !text.is_empty() && !text.chars().any(char::is_control) => page.type_text(Some(text)),
            _ => return true,
        }
        self.last_input = Instant::now();
        cx.notify();
        true
    }

    /// News for page number `id`. One closed since does not get it: how
    /// something asked for there turned out is said in a notice instead.
    pub(super) fn on_requests_update(&mut self, id: u64, update: Update, cx: &mut Context<Self>) {
        if self.requests.as_ref().is_none_or(|page| page.id != id || page.leaving())
            && let Some((title, detail, wrong)) = update.told()
        {
            self.notify(title, detail, if wrong { RED } else { GREEN });
            return cx.notify();
        }
        let Some(page) = self.requests.as_mut().filter(|page| page.id == id) else { return };
        let outcome = page.update(update);
        let notices = page.notices();
        for (title, detail, wrong) in notices {
            self.notify(title, detail, if wrong { RED } else { GREEN });
        }
        self.requests_outcome(outcome, cx);
    }

    pub(super) fn requests_view(&mut self, window: &mut Window, k: f32, dx: f32, dy: f32) -> Option<(AnyElement, f32)> {
        let page = self.requests.as_mut()?;
        let view = page.view(window, k, dx, dy, crate::clock::now());
        if view.is_none() {
            self.requests = None;
        }
        view
    }
}
