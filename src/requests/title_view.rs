//! Drawing a title's page: its wide picture graded into black on the right,
//! its words, where it stands and its download on the left, the buttons,
//! a show's seasons with their ticks, and the row of what is like it.

use gpui::{AnyElement, Div, Hsla, ObjectFit, div, hsla, img, linear_color_stop, linear_gradient, prelude::*, px, relative, rgb};

use super::{
    Requests,
    api::{Found, MediaType, Size, State},
    discover::{self, Season},
    downloads,
    title::{Button, CLOSE, LIKE_ACROSS, OPEN, Row, SEASONS_ACROSS, TitlePage},
    view::{OVERLAY, RED, SUBTEXT, TEXT, color, standing, state_tone},
};
use crate::motion::{self, Curve, ease};

const LAVENDER: u32 = 0xb4befe;
const SURFACE: u32 = 0x313244;
const LEFT: f32 = 96.;
const LIKE_W: f32 = 140.;
const LIKE_H: f32 = 210.;
const LIKE_STEP: f32 = LIKE_W + 20.;
const LIKE_TOP: f32 = 742.;
const SEASON_W: f32 = 176.;
const SEASON_STEP: f32 = SEASON_W + 12.;

impl Requests {
    pub(super) fn title_view(&self, page: &TitlePage, front: bool, k: f32, dx: f32, dy: f32) -> AnyElement {
        let u = |x: f32| px(x * k);
        let shown = match page.closing {
            Some(at) => 1. - Curve::EASE_IN.at(at.elapsed().as_secs_f32() / CLOSE.as_secs_f32()),
            None => ease(page.opened, OPEN),
        };
        let black = hsla(0., 0., 0., 1.);
        let clear = hsla(0., 0., 0., 0.);
        let backdrop = page.backdrop();
        let art_shown = page.art_at.map_or(0., |at| ease(at, motion::CROSSFADE));
        let art = div()
            .absolute()
            .right(u(-24. - dx * 0.5))
            .top(u(-16. + dy * 0.5))
            .w(u(1560.))
            .h(u(878.))
            .children(self.picture(Size::Backdrop, backdrop).map(|path| img(path).absolute().size_full().object_fit(ObjectFit::Cover).opacity(art_shown)))
            .child(div().absolute().size_full().bg(black.opacity(0.3)))
            .child(div().absolute().top_0().left_0().w(u(1100.)).h_full().bg(linear_gradient(90., linear_color_stop(black, 0.), linear_color_stop(clear, 1.))))
            .child(div().absolute().top_0().left_0().w(u(620.)).h_full().bg(linear_gradient(90., linear_color_stop(black, 0.), linear_color_stop(clear, 1.))))
            .child(div().absolute().bottom_0().left_0().w_full().h(u(600.)).bg(linear_gradient(0., linear_color_stop(black, 0.16), linear_color_stop(clear, 1.))));

        let mut column = div()
            .absolute()
            .left(u(LEFT + dx + (1. - shown) * 30.))
            .top(u(64. + dy))
            .w(u(1500.))
            .flex()
            .flex_col()
            .gap(u(16.))
            .child(div().max_w(u(1300.)).truncate().line_height(relative(1.2)).text_size(u(76.)).text_color(rgb(TEXT)).child(page.title().to_string()))
            .child(self.title_facts(page, k));
        let overview = page.info.as_ref().map_or(&page.brief.overview, |info| &info.overview);
        if !overview.is_empty() {
            column = column.child(
                div()
                    .max_w(u(900.))
                    .line_clamp(if page.seasons().is_empty() { 4 } else { 3 })
                    .text_ellipsis()
                    .line_height(relative(1.25))
                    .text_size(u(28.))
                    .text_color(color(TEXT, 0.9))
                    .child(overview.clone()),
            );
        }
        if let Some(info) = &page.info
            && !info.people.is_empty()
        {
            column = column.child(div().max_w(u(1000.)).truncate().text_size(u(24.)).text_color(rgb(SUBTEXT)).child(info.people.join("  ·  ")));
        }
        column = column.children(self.title_standing(page, k));
        let buttons = page.buttons();
        if !buttons.is_empty() {
            column = column.child(div().flex().gap(u(18.)).children(buttons.iter().enumerate().map(|(index, button)| {
                self.title_button(page, *button, front && page.row == Row::Buttons && index == page.button, k)
            })));
        }
        if !page.seasons().is_empty() {
            column = column.child(self.title_seasons(page, front, k));
        }

        let like = (!page.similar.is_empty()).then(|| self.title_like(page, front, k, dx, dy));
        use crate::icons::Button as Pad;
        const BACK: (&[Pad], &str) = (&[Pad::B], "back");
        let hint: Vec<(&[Pad], &str)> = match (front, page.row) {
            (false, _) => Vec::new(),
            (true, Row::Seasons) => vec![(&[Pad::A], "tick or untick"), BACK],
            (true, Row::Like) => vec![(&[Pad::A], "open"), BACK],
            (true, Row::Buttons) if buttons.is_empty() => vec![BACK],
            (true, Row::Buttons) => vec![(&[Pad::A], "choose"), BACK],
        };
        let note = self.note.as_ref().map(|(text, error, _)| div().text_size(u(30.)).text_color(if *error { rgb(RED) } else { rgb(TEXT) }).child(text.clone()));
        let foot = div()
            .absolute()
            .left(u(LEFT + dx))
            .top(u(1012. + dy))
            .w(u(1920. - 2. * LEFT))
            .flex()
            .justify_between()
            .items_center()
            .child(note.unwrap_or_else(div))
            .child(crate::icons::hints(hint, u(26.), rgb(SUBTEXT)));

        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .overflow_hidden()
            .bg(black)
            .opacity(shown)
            .child(art)
            .child(column)
            .children(like)
            .child(foot)
            .into_any_element()
    }

    /// The age rating, year, length, score and genres in one line.
    fn title_facts(&self, page: &TitlePage, k: f32) -> Div {
        let u = |x: f32| px(x * k);
        let mut line = div().flex().items_center().gap(u(16.)).text_size(u(28.)).text_color(rgb(SUBTEXT));
        let mut facts: Vec<String> = Vec::new();
        let brief = &page.brief;
        match &page.info {
            Some(info) => {
                if let Some(certificate) = &info.certificate {
                    line = line.child(div().px(u(10.)).rounded(u(8.)).border_2().border_color(rgb(OVERLAY)).text_size(u(22.)).child(certificate.clone()));
                }
                facts.extend(info.year.clone());
                match info.details.kind {
                    MediaType::Movie => facts.extend(info.runtime.map(discover::runtime_words)),
                    MediaType::Tv => {
                        match info.seasons.len() {
                            0 => facts.push("Show".into()),
                            1 => facts.push("1 season".into()),
                            count => facts.push(format!("{count} seasons")),
                        }
                        match info.status.as_str() {
                            "Ended" | "Canceled" => facts.push(info.status.clone()),
                            "Returning Series" => facts.push("Still running".into()),
                            _ => {}
                        }
                    }
                }
                if let Some(rating) = info.rating {
                    facts.push(format!("TMDB {rating:.1}"));
                }
                if !info.genres.is_empty() {
                    facts.push(info.genres.join(", "));
                }
            }
            None => {
                facts.extend(brief.year.clone());
                facts.push(brief.kind.word().to_string());
                if let Some(rating) = brief.rating {
                    facts.push(format!("TMDB {rating:.1}"));
                }
            }
        }
        for (index, fact) in facts.into_iter().enumerate() {
            if index > 0 {
                line = line.child(div().text_color(rgb(OVERLAY)).child("·"));
            }
            line = line.child(div().whitespace_nowrap().child(fact));
        }
        line
    }

    /// Where it stands, in a coloured word and a plain sentence, and its
    /// download's bar while there is one. Nothing for a title that is
    /// simply there to be asked for.
    fn title_standing(&self, page: &TitlePage, k: f32) -> Option<Div> {
        let u = |x: f32| px(x * k);
        let state = page.state();
        let tone = state_tone(state);
        let mut block = div().flex().flex_col().gap(u(10.));
        let Some(info) = &page.info else {
            let words = match &page.failed {
                Some(error) => div().text_color(rgb(RED)).child(format!("Could not read it: {error}")),
                None => div().text_color(rgb(OVERLAY)).child("Reading…"),
            };
            return Some(block.child(words.text_size(u(28.))));
        };
        // What the queues say now, else what Jellyseerr last heard.
        let progress = self.progress_of(page.key()).or_else(|| {
            let seen = downloads::from_jellyseerr("", page.key(), &info.downloads);
            downloads::progress(&seen.iter().collect::<Vec<_>>())
        });
        let out = info.release.as_ref().map(|date| discover::date_words(date));
        let sentence = match (state, &progress, &out) {
            (State::New, _, Some(date)) => format!("Comes out {date}. Asked for now, it downloads once it is out."),
            (State::New, _, None) => String::new(),
            (State::Pending, _, _) => "Waiting to be approved".into(),
            (State::Processing, Some(progress), _) => progress.words(),
            (State::Processing, None, Some(date)) => format!("It downloads once it is out, {date}"),
            (State::Processing, None, None) => "Looking for a release…".into(),
            (State::Partial, Some(progress), _) => format!("More on its way  ·  {}", progress.words()),
            (State::Partial, None, _) => String::new(),
            (State::Available, _, _) => String::new(),
            (State::Declined, _, _) => "It was turned down before; it can be asked for again".into(),
            (State::Failed, _, _) => "The request did not get through; it can be asked for again".into(),
            (State::Blocked, _, _) => "It cannot be asked for".into(),
        };
        let word = match state {
            State::New => None,
            State::Blocked => Some("Blocked on the server"),
            State::Failed => Some("Failed"),
            State::Processing if progress.is_some() => Some("Downloading"),
            other => standing(other),
        };
        if word.is_none() && sentence.is_empty() {
            return None;
        }
        block = block.child(
            div()
                .flex()
                .items_baseline()
                .gap(u(18.))
                .children(word.map(|word| div().flex_none().text_size(u(32.)).text_color(color(tone, 0.95)).child(word)))
                .child(div().text_size(u(26.)).text_color(rgb(SUBTEXT)).child(sentence)),
        );
        if let Some(progress) = progress.filter(|progress| progress.size > 0 && matches!(state, State::Processing | State::Partial)) {
            block = block.child(bar(progress.done(), 620., tone, k));
        }
        Some(block)
    }

    fn title_button(&self, page: &TitlePage, button: Button, focused: bool, k: f32) -> Div {
        let u = |x: f32| px(x * k);
        let label = match button {
            Button::Stream | Button::Request if page.busy && focused => "Asking…".to_string(),
            Button::Stream | Button::Request => page.request_words(button),
            Button::Open => "Open in Jellyfin".into(),
            Button::Approve => "Approve".into(),
            Button::Decline => "Decline".into(),
            Button::Downloads => "See downloads".into(),
        };
        let ring: Hsla = if focused { rgb(LAVENDER).into() } else { rgb(SURFACE).into() };
        div()
            .h(u(72.))
            .px(u(32.))
            .flex()
            .items_center()
            .rounded(u(36.))
            .border_4()
            .border_color(ring)
            .bg(hsla(0., 0., 0., 0.55))
            .opacity(if focused { 1. } else { 0.7 })
            .text_size(u(31.))
            .text_color(rgb(TEXT))
            .whitespace_nowrap()
            .child(label)
    }

    fn title_seasons(&self, page: &TitlePage, front: bool, k: f32) -> Div {
        let u = |x: f32| px(x * k);
        let scroll = page.seasons_scroll.now();
        let start = (scroll.floor().max(0.) as usize).saturating_sub(1);
        let in_row = front && page.row == Row::Seasons;
        let pills = page.seasons().iter().enumerate().skip(start).take(SEASONS_ACROSS + 3).map(|(index, season)| {
            let edge = ((index as f32 - scroll) * 2. + 1.).clamp(0., 1.);
            season_pill(season, page.chosen.contains(&season.number), in_row && index == page.season, k).opacity(edge)
        });
        div()
            .relative()
            .w(u(SEASON_STEP * SEASONS_ACROSS as f32 + 60.))
            .h(u(68.))
            .overflow_hidden()
            .child(div().absolute().top_0().left(u((start as f32 - scroll) * SEASON_STEP)).flex().gap(u(SEASON_STEP - SEASON_W)).children(pills))
    }

    fn title_like(&self, page: &TitlePage, front: bool, k: f32, dx: f32, dy: f32) -> Div {
        let u = |x: f32| px(x * k);
        let scroll = page.like_scroll.now();
        let start = (scroll.floor().max(0.) as usize).saturating_sub(1);
        let in_row = front && page.row == Row::Like;
        let posters = page.similar.iter().enumerate().skip(start).take(LIKE_ACROSS + 3).map(|(index, found)| {
            let edge = ((index as f32 - scroll) * 2. + 1.).clamp(0., 1.);
            let picture = self.picture(Size::Poster, found.poster.as_ref());
            poster(found, picture, LIKE_W, LIKE_H, in_row && index == page.like, k).opacity(edge * if in_row { 1. } else { 0.6 })
        });
        let name = page.similar.get(page.like).filter(|_| in_row).map(|found| match &found.year {
            Some(year) => format!("{}  ·  {year}", found.title),
            None => found.title.clone(),
        });
        div()
            .absolute()
            .left(u(LEFT - 12. + dx))
            .top(u(LIKE_TOP + dy))
            .w(u(1920. - LEFT + 12. + 40.))
            .h(u(44. + LIKE_H + 8.))
            .overflow_hidden()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(u(12.))
                    .h(u(36.))
                    .flex()
                    .items_center()
                    .gap(u(18.))
                    .child(div().text_size(u(26.)).text_color(if in_row { rgb(TEXT).into() } else { color(TEXT, 0.5) }).child("More like this"))
                    .children(name.map(|name| div().text_size(u(24.)).text_color(rgb(SUBTEXT)).child(name))),
            )
            .child(div().absolute().top(u(44.)).left(u(12. + (start as f32 - scroll) * LIKE_STEP)).flex().gap(u(LIKE_STEP - LIKE_W)).children(posters))
    }
}

/// A thin bar, `done` of the way along.
pub fn bar(done: f32, width: f32, tone: u32, k: f32) -> Div {
    let u = |x: f32| px(x * k);
    div()
        .w(u(width))
        .h(u(8.))
        .rounded(u(4.))
        .bg(color(TEXT, 0.12))
        .overflow_hidden()
        .child(div().h_full().w(relative(done.clamp(0.01, 1.))).rounded(u(4.)).bg(color(tone, 0.9)))
}

/// A season: its number, and under it how many episodes or where it
/// stands; a small ring that fills when it is ticked to be asked for.
fn season_pill(season: &Season, chosen: bool, focused: bool, k: f32) -> Div {
    let u = |x: f32| px(x * k);
    let open = season.state.requestable();
    let under = match (open, season.state) {
        (true, State::Declined) => "Declined before".to_string(),
        (true, _) => match season.episodes {
            0 => season.year.clone().unwrap_or_default(),
            1 => "1 episode".into(),
            count => format!("{count} episodes"),
        },
        (false, state) => standing(state).unwrap_or("").to_string(),
    };
    let tone = if open { TEXT } else { state_tone(season.state) };
    let mark = open.then(|| {
        div()
            .flex_none()
            .size(u(22.))
            .rounded_full()
            .border_2()
            .border_color(if chosen { rgb(LAVENDER).into() } else { color(TEXT, 0.35) })
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(u(10.)).rounded_full().bg(if chosen { rgb(LAVENDER).into() } else { hsla(0., 0., 0., 0.) }))
    });
    div()
        .flex_none()
        .w(u(SEASON_W))
        .h(u(64.))
        .px(u(14.))
        .flex()
        .items_center()
        .gap(u(12.))
        .rounded(u(20.))
        .border_2()
        .border_color(if focused { rgb(LAVENDER).into() } else { color(TEXT, 0.) })
        .bg(hsla(0., 0., 0., 0.45))
        .children(mark)
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().truncate().text_size(u(25.)).line_height(relative(1.15)).text_color(if focused || chosen { rgb(TEXT).into() } else { color(TEXT, 0.7) }).child(format!("Season {}", season.number)))
                .child(div().truncate().text_size(u(18.)).line_height(relative(1.15)).text_color(color(tone, if open { 0.5 } else { 0.9 })).child(under)),
        )
}

/// A poster with where it stands in a corner ("Requested", "Here"),
/// focused with a lavender ring.
fn poster(found: &Found, picture: Option<std::path::PathBuf>, w: f32, h: f32, focused: bool, k: f32) -> Div {
    let u = |x: f32| px(x * k);
    let face: AnyElement = match picture {
        Some(path) => img(path).size_full().object_fit(ObjectFit::Cover).into_any_element(),
        None => div()
            .size_full()
            .p(u(12.))
            .flex()
            .items_end()
            .text_size(u(22.))
            .line_height(relative(1.1))
            .text_color(color(TEXT, 0.5))
            .child(found.title.clone())
            .into_any_element(),
    };
    let badge = standing(found.state).map(|words| {
        div()
            .absolute()
            .top(u(8.))
            .left(u(8.))
            .px(u(9.))
            .h(u(26.))
            .flex()
            .items_center()
            .rounded(u(13.))
            .bg(hsla(0., 0., 0., 0.78))
            .border_1()
            .border_color(color(state_tone(found.state), 0.75))
            .text_size(u(16.))
            .text_color(color(state_tone(found.state), 0.95))
            .child(words)
    });
    div()
        .relative()
        .flex_none()
        .w(u(w))
        .h(u(h))
        .rounded(u(14.))
        .overflow_hidden()
        .border_2()
        .border_color(if focused { rgb(0xb4befe).into() } else { color(TEXT, 0.1) })
        .child(face)
        .children(badge)
}
