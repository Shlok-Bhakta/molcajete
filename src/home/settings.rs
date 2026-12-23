//! The home screen's side of the Settings page (src/settings): opening and
//! closing it, passing it presses and typed text, and its news.

use std::time::Duration;

use gpui::{AnyElement, Context, KeyDownEvent, Window};

use super::{Event, Home, Item};
use crate::{
    input::Nav,
    settings::{Outcome, Settings, Update},
    windows,
};

impl Home {
    /// Opens the page, reading the system until it closes.
    pub(super) fn open_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings.is_some() {
            return;
        }
        let events = self.events.clone();
        let page = Settings::next_id();
        self.settings = Some(Settings::open(page, move |update| {
            let _ = events.unbounded_send(Event::Settings(page, Box::new(update)));
        }));
        // While it is open: a pop-up's countdown, notes running out, and the
        // graphs' scroll, which wants about 15 frames a second.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(66)).await;
                let open = this.update(cx, |this, cx| {
                    let Some(page) = this.settings.as_mut() else { return false };
                    // Closed, with an app back in front of its last frames.
                    if page.is_gone() {
                        this.settings = None;
                        return false;
                    }
                    if page.tick() || page.moving() {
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

    /// What the page, just opened from quick settings, was opened over: a
    /// video, or an app's tile. B goes back to it.
    pub(super) fn settings_over(&mut self, under: Option<(bool, Option<Item>)>) {
        let under = match under {
            Some((true, _)) => Some(None),
            Some((false, app)) => app.map(Some),
            None => None,
        };
        self.settings_from = self.settings.as_ref().map(|page| page.id).zip(under);
    }

    /// The page closed: back to what it was opened over, if that is still
    /// open.
    fn back_from_settings(&mut self, cx: &mut Context<Self>) {
        let Some((page, under)) = self.settings_from.take() else { return };
        if self.settings.as_ref().is_none_or(|open| open.id != page) {
            return;
        }
        // One put in the corner since stays there.
        let small = |app: &Item| self.screen.small && app.window.as_ref().is_some_and(|find| find.app_id == crate::youtube::APP_ID);
        match under {
            Some(app) if self.running(&app) && !small(&app) => self.open_item(&app),
            None if self.corner.is_none() => self.go_back_to_video(cx),
            _ => {}
        }
    }

    /// What restarting the home screen would put an end to, in words.
    fn ends_with_home(&self) -> Vec<String> {
        let timer = self.sleep.left(std::time::Instant::now()).is_some() || self.sleep.after_video();
        let video = self.playback.is_some().then(|| "The video stops. It goes on from the same place next time.".to_string());
        video.into_iter().chain(timer.then(|| "The sleep timer is turned off.".to_string())).collect()
    }

    /// For screenshots: the page open at a section (see `Settings::preview`).
    pub(super) fn preview_settings(&mut self, what: &str, cx: &mut Context<Self>) {
        self.open_settings(cx);
        if let Some(page) = self.settings.as_mut() {
            page.preview(what);
            if page.typing() {
                self.open_keyboard(cx);
            }
        }
    }

    /// Whether the page is up (also while it fades away).
    pub(super) fn settings_in_front(&self) -> bool {
        self.settings.is_some()
    }

    /// Whether the page has a text box up, so typed letters are its own.
    pub(super) fn settings_typing(&self) -> bool {
        self.settings.as_ref().is_some_and(Settings::typing)
    }

    pub(super) fn settings_nav(&mut self, nav: Nav, cx: &mut Context<Self>) {
        self.last_input = std::time::Instant::now();
        let keyboard = self.keyboard.is_some();
        let ends = self.ends_with_home();
        let Some(page) = self.settings.as_mut() else { return };
        if page.is_gone() {
            self.settings = None;
            return;
        }
        page.repeating = self.repeating;
        page.ends_with_home = ends;
        match page.nav(nav, keyboard) {
            Outcome::Stay => {}
            Outcome::Close => {
                self.close_keyboard(cx);
                self.back_from_settings(cx);
            }
            Outcome::OpenKeyboard => self.open_keyboard(cx),
            Outcome::CloseKeyboard => self.close_keyboard(cx),
            Outcome::RestartHome => {
                // The session starts the home screen again straight away.
                windows::quitting();
                cx.quit();
            }
        }
        // A text box that went away takes the keyboard with it.
        if self.keyboard.is_some() && !self.settings_typing() {
            self.close_keyboard(cx);
        }
        cx.notify();
    }

    /// Typed text for the page's text box. True when the page took it.
    pub(super) fn settings_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let Some(page) = self.settings.as_mut().filter(|page| page.typing()) else { return false };
        let stroke = &event.keystroke;
        // The keyboard's Clear key is Ctrl+A then Backspace: select all, then
        // delete it. The box has no selection, so Ctrl+A empties it.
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
        self.last_input = std::time::Instant::now();
        cx.notify();
        true
    }

    /// News for page number `id`; a page closed since does not get it.
    pub(super) fn on_settings_update(&mut self, id: u64, update: Update) {
        if let Some(page) = self.settings.as_mut().filter(|page| page.id == id) {
            page.update(update);
        }
    }

    pub(super) fn settings_view(&mut self, window: &mut Window, k: f32, dx: f32, dy: f32) -> Option<(AnyElement, f32)> {
        let page = self.settings.as_mut()?;
        let view = page.view(window, k, dx, dy, crate::clock::now());
        if view.is_none() {
            self.settings = None;
        }
        view
    }
}
