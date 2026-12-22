//! A on a download, on the Downloads tab: stop it and forget it, get a
//! different version, or leave it (stopping.rs does it).

use gpui::{Div, div, prelude::*, px, relative, rgb};

use super::{
    stopping::{self, Stop},
    view::{RED, SUBTEXT, TEXT, color},
    *,
};
use crate::text::Tails;

impl Requests {
    /// The choices for the download with this id.
    pub(super) fn download_choices(&self, id: &str) -> Vec<(&'static str, Option<Stop>)> {
        let knows = self.downloads.iter().flatten().find(|item| item.id == id).is_some_and(|item| !item.queued.is_empty());
        let mut choices = vec![("Stop and forget it", Some(Stop::Forget))];
        if knows {
            choices.push(("Get a different version", Some(Stop::Another)));
        }
        choices.push(("Cancel", None));
        choices
    }

    pub(super) fn open_download_choice(&mut self) {
        if let Some(item) = self.downloads.as_ref().and_then(|items| items.get(self.download_row)) {
            let id = item.id.clone();
            self.open_popup(Popup::Download { id, choice: 0 });
        }
    }

    pub(super) fn download_popup_nav(&mut self, nav: Nav) -> Outcome {
        let Some(Popup::Download { id, choice }) = self.popup.clone() else { return Outcome::Stay };
        // Gone from the queue meanwhile: nothing to do.
        if !self.downloads.iter().flatten().any(|item| item.id == id) {
            self.popup = None;
            sound::play(Sound::Back);
            return Outcome::Stay;
        }
        let choices = self.download_choices(&id);
        let choice = choice.min(choices.len() - 1);
        match nav {
            Nav::Up | Nav::Left if choice > 0 => {
                self.popup = Some(Popup::Download { id, choice: choice - 1 });
                sound::play(Sound::Move);
            }
            Nav::Down | Nav::Right if choice + 1 < choices.len() => {
                self.popup = Some(Popup::Download { id, choice: choice + 1 });
                sound::play(Sound::Move);
            }
            Nav::Select => {
                self.popup = None;
                match choices.get(choice).and_then(|(_, how)| *how) {
                    Some(how) => self.stop_download(&id, how),
                    None => sound::play(Sound::Back),
                }
            }
            Nav::Back => {
                self.popup = None;
                sound::play(Sound::Back);
            }
            _ => {}
        }
        Outcome::Stay
    }

    fn stop_download(&mut self, id: &str, how: Stop) {
        let Some(item) = self.downloads.iter().flatten().find(|item| item.id == id).cloned() else { return };
        sound::play(Sound::Select);
        self.say(if how == Stop::Another { "Asking for another version…" } else { "Stopping it…" }, false);
        let (send, servers, poll_now) = (self.send.clone(), self.servers.lock().map(|servers| servers.clone()).unwrap_or_default(), self.poll_now.clone());
        std::thread::spawn(move || {
            let said = match stopping::stop(&item, &servers, how) {
                Ok(words) => (words, false),
                Err(error) => (error, true),
            };
            send(Update::TrashDone(said.0, said.1));
            poll_now.store(true, Ordering::Relaxed);
        });
    }

    /// The question, in the page's card.
    pub(super) fn download_card(&self, card: Div, id: &str, choice: usize, k: f32) -> Div {
        let u = |x: f32| px(x * k);
        let item = self.downloads.iter().flatten().find(|item| item.id == id);
        let title = item.map_or("Gone from the queue".to_string(), |item| item.title.clone());
        let detail = item.map(|item| format!("{}  ·  {} of {}", item.status, downloads::size_words(item.size - item.left), downloads::size_words(item.size))).unwrap_or_default();
        card.child(div().text_size(u(52.)).line_height(relative(1.1)).text_color(rgb(TEXT)).line_clamp(2).tails(u(52.)).child(title))
            .child(div().text_size(u(30.)).text_color(rgb(SUBTEXT)).child(detail))
            .child(div().pt(u(16.)).flex().flex_col().gap(u(12.)).children(self.download_choices(id).into_iter().enumerate().map(|(index, (label, how))| {
                let focused = index == choice.min(self.download_choices(id).len() - 1);
                let tone = if how == Some(Stop::Forget) { RED } else { 0xb4befe };
                div()
                    .h(u(76.))
                    .px(u(30.))
                    .rounded(u(38.))
                    .border_4()
                    .border_color(if focused { rgb(tone).into() } else { color(TEXT, 0.12) })
                    .flex()
                    .items_center()
                    .text_size(u(34.))
                    .text_color(if focused { rgb(TEXT).into() } else { color(TEXT, 0.6) })
                    .child(label)
                    .child(spot::over(Spot::Choice(index), u(34.)))
            })))
    }
}
