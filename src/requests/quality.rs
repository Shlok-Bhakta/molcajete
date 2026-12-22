//! Which size to ask for something in, chosen when Stream or Request is
//! pressed on a title's page: 1080p (the usual), 4K or 720p, each Sonarr's
//! and Radarr's quality profile of that name.

use gpui::{Div, div, prelude::*, px, relative, rgb};

use super::{
    api::QUALITIES,
    view::{SUBTEXT, TEXT, color},
    *,
};
use crate::text::Tails;

impl Requests {
    pub(super) fn quality_popup_nav(&mut self, nav: Nav) -> Outcome {
        let Some(Popup::Quality { details, stream, choice }) = self.popup.clone() else { return Outcome::Stay };
        let count = QUALITIES.len() + 1;
        match nav {
            Nav::Up | Nav::Left if choice > 0 => {
                self.popup = Some(Popup::Quality { details, stream, choice: choice - 1 });
                sound::play(Sound::Move);
            }
            Nav::Down | Nav::Right if choice + 1 < count => {
                self.popup = Some(Popup::Quality { details, stream, choice: choice + 1 });
                sound::play(Sound::Move);
            }
            Nav::Select if choice < QUALITIES.len() => {
                self.popup = None;
                sound::play(Sound::Select);
                if let Some(page) = self.title_mut() {
                    page.busy = true;
                }
                self.request(*details, stream, Some(QUALITIES[choice].2));
            }
            Nav::Select | Nav::Back => {
                self.popup = None;
                sound::play(Sound::Back);
            }
            _ => {}
        }
        Outcome::Stay
    }

    pub(super) fn quality_card(&self, card: Div, details: &api::Details, stream: bool, choice: usize, k: f32) -> Div {
        let u = |x: f32| px(x * k);
        // The word on the button that led here (`TitlePage::request_words`).
        let how = if stream { "Stream" } else if self.stream.of(details.kind).is_some() { "Download" } else { "Request" };
        let rows = QUALITIES.iter().enumerate().map(|(index, (name, ..))| (name.to_string(), super::api::size_words(index, details.kind))).chain([("Cancel".to_string(), String::new())]);
        card.child(div().text_size(u(52.)).line_height(relative(1.1)).text_color(rgb(TEXT)).line_clamp(2).tails(u(52.)).child(format!("{how} {}", details.title)))
            .child(div().text_size(u(30.)).text_color(rgb(SUBTEXT)).child("In which size?"))
            .child(div().pt(u(16.)).flex().flex_col().gap(u(12.)).children(rows.enumerate().map(|(index, (name, about))| {
                let focused = index == choice;
                div()
                    .px(u(30.))
                    .py(u(12.))
                    .rounded(u(32.))
                    .border_4()
                    .border_color(if focused { rgb(0xb4befe).into() } else { color(TEXT, 0.12) })
                    .flex()
                    .flex_col()
                    .child(div().text_size(u(34.)).text_color(if focused { rgb(TEXT).into() } else { color(TEXT, 0.6) }).child(name))
                    .children((!about.is_empty()).then(|| div().text_size(u(24.)).text_color(color(TEXT, 0.45)).child(about)))
                    .child(spot::over(Spot::Choice(index), u(28.)))
            })))
    }
}
