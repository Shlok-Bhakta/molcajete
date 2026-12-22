//! Drawing the Trash tab and its question (trash_tab.rs).

use gpui::{AnyElement, Div, ObjectFit, div, img, prelude::*, px, relative, rgb};

use super::{
    Requests, TrashWhat, downloads,
    view::{OVERLAY, RED, Right, SUBTEXT, TEXT, color, message, row},
};
use crate::spot::{self, Spot};
use crate::trash::{self, Entry, Kind};
use crate::text::Tails;

/// Things in the trash on screen at once, under the "Empty" row.
const SHOWN: usize = 4;
/// Each thing's picture, 16:9.
const PICTURE_W: f32 = 192.;

fn kind_words(kind: Kind) -> &'static str {
    match kind {
        Kind::Movie => "Movie",
        Kind::Show => "Whole show",
        Kind::Season => "Season",
        Kind::Episode => "Episode",
    }
}

/// "1 thing", "3 things".
fn things(count: usize) -> String {
    format!("{count} {}", if count == 1 { "thing" } else { "things" })
}

/// "27 days left", "Less than a day left".
fn left_words(entry: &Entry, now: u64) -> String {
    match entry.days_left(now) {
        0 | 1 if entry.deleted_at() <= now + 86400 => "Less than a day left".into(),
        days => format!("{days} days left"),
    }
}

impl Requests {
    pub(super) fn trash_view(&self, k: f32, hue: u32) -> AnyElement {
        let u = |x: f32| px(x * k);
        let days = trash::KEEP.as_secs() / 86400;
        let entries = match &self.trash {
            None => return message("Looking in the trash…", k),
            Some(entries) if entries.is_empty() => {
                return div()
                    .flex()
                    .flex_col()
                    .gap(u(18.))
                    .child(message("The trash is empty", k))
                    .child(div().max_w(u(1100.)).text_size(u(28.)).line_height(relative(1.3)).text_color(rgb(OVERLAY)).child(format!(
                        "On a show's or movie's page, Trash puts it here, and X on a season or an episode puts just that. \
                         Its files leave the library at once; it can be put back from here for {days} days, then it is deleted."
                    )))
                    .into_any_element();
            }
            Some(entries) => entries,
        };
        let total: u64 = entries.iter().map(|entry| entry.bytes).sum();
        let mut rows = div().flex().flex_col().gap(u(6.)).child(row(
            0,
            "Empty the trash".into(),
            Some(format!("{}  ·  {}  ·  each is deleted {days} days after it went in", things(entries.len()), downloads::size_words(total))),
            Right::Arrow,
            self.in_tab && self.trash_row == 0,
            hue,
            k,
        ));
        let focused = self.trash_row.checked_sub(1);
        let first = focused.unwrap_or(0).saturating_sub(SHOWN - 1).min(entries.len().saturating_sub(SHOWN));
        let now = trash::now();
        for (index, entry) in entries.iter().enumerate().skip(first).take(SHOWN) {
            rows = rows.child(spot::row(entry_row(entry, self.in_tab && focused == Some(index), hue, now, k), index + 1, k));
        }
        if entries.len() > first + SHOWN {
            rows = rows.child(div().text_size(u(26.)).text_color(rgb(OVERLAY)).child(format!("{} more below", entries.len() - first - SHOWN)));
        }
        rows.into_any_element()
    }

    /// The question about one thing, or all of it, in the page's card.
    pub(super) fn trash_card(&self, card: Div, what: &TrashWhat, choice: usize, k: f32) -> Div {
        let u = |x: f32| px(x * k);
        let (heading, about) = match what {
            TrashWhat::All => {
                let total: u64 = self.trash_entries().iter().map(|entry| entry.bytes).sum();
                ("Empty the trash?".to_string(), format!("{}, {}, deleted for good. This cannot be undone.", things(self.trash_entries().len()), downloads::size_words(total)))
            }
            TrashWhat::One(folder) => match self.trash_entries().iter().find(|entry| &entry.folder == folder) {
                Some(entry) => (entry.name(), format!("{}  ·  {}  ·  {}", kind_words(entry.kind), downloads::size_words(entry.bytes), left_words(entry, trash::now()))),
                None => ("Gone from the trash".to_string(), String::new()),
            },
        };
        let choices = what.choices();
        card.child(div().text_size(u(52.)).line_height(relative(1.1)).text_color(rgb(TEXT)).line_clamp(2).tails(u(52.)).child(heading))
            .child(div().text_size(u(30.)).text_color(rgb(SUBTEXT)).child(about))
            .child(div().pt(u(16.)).flex().flex_col().gap(u(12.)).children(choices.iter().enumerate().map(|(index, label)| {
                let focused = index == choice;
                // Deleting is the one that cannot be undone: it is red.
                let tone = if label.starts_with("Delete") { RED } else { 0xb4befe };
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
                    .child(label.to_string())
                    .child(spot::over(Spot::Choice(index), u(34.)))
            })))
    }
}

/// One thing in the trash: its picture, its name, and what it is, its size
/// and how long it has left.
fn entry_row(entry: &Entry, focused: bool, hue: u32, now: u64, k: f32) -> Div {
    let u = |x: f32| px(x * k);
    let picture = div()
        .flex_none()
        .w(u(PICTURE_W))
        .h(u(PICTURE_W * 9. / 16.))
        .rounded(u(12.))
        .overflow_hidden()
        .bg(color(TEXT, 0.06))
        .child(match entry.picture_file() {
            Some(path) => img(path).size_full().object_fit(ObjectFit::Cover).into_any_element(),
            // None was kept: whose it is, so the box is not just blank.
            None => div()
                .size_full()
                .px(u(12.))
                .flex()
                .items_center()
                .justify_center()
                .child(div().min_w_0().text_center().line_clamp(2).text_ellipsis().text_size(u(22.)).line_height(relative(1.15)).tails(u(22.)).text_color(color(TEXT, 0.5)).child(entry.title.clone()))
                .into_any_element(),
        });
    div()
        .relative()
        .h(u(136.))
        .flex()
        .items_center()
        .gap(u(28.))
        .child(div().absolute().left(u(-46.)).top(u(63.)).w(u(if focused { 24. } else { 0. })).h(u(10.)).rounded(u(5.)).bg(rgb(hue)))
        .child(picture.opacity(if focused { 1. } else { 0.6 }))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .flex_1()
                .child(div().text_size(u(36.)).text_color(if focused { rgb(TEXT).into() } else { color(TEXT, 0.7) }).truncate().child(entry.name()))
                .child(div().text_size(u(26.)).text_color(color(TEXT, 0.45)).truncate().child(format!(
                    "{}  ·  {}  ·  {}",
                    kind_words(entry.kind),
                    downloads::size_words(entry.bytes),
                    left_words(entry, now)
                ))),
        )
        .child(div().flex_none().text_size(u(34.)).text_color(rgb(hue)).child(if focused { "›" } else { "" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_left_is_said_in_days() {
        let entry = Entry {
            kind: Kind::Season,
            title: "Show".into(),
            part: "Season 1".into(),
            trashed: 1_000_000,
            bytes: 0,
            files: vec![],
            held: trash::Held::Nothing,
            picture: None,
            refresh: None,
            folder: Default::default(),
        };
        assert_eq!(left_words(&entry, entry.trashed), "30 days left");
        assert_eq!(left_words(&entry, entry.deleted_at() - 3600), "Less than a day left");
        assert_eq!(left_words(&entry, entry.deleted_at() - 86400 - 1), "2 days left");
    }
}
