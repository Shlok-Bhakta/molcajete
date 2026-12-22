//! Drawing a title's page: its wide picture graded into black on the right,
//! its words, where it stands and its download on the left, the buttons,
//! a show's seasons with their ticks and the chosen season's episodes,
//! and the row of what is like it.

use gpui::{AnyElement, Div, Hsla, ObjectFit, div, hsla, img, linear_color_stop, linear_gradient, prelude::*, px, relative, rgb};

use super::{
    Requests,
    api::{Found, MediaType, Size, State},
    discover::{self, Season},
    downloads,
    title::{Button, CLOSE, EPISODES_ACROSS, LIKE_ACROSS, OPEN, Row, SEASONS_ACROSS, TitlePage},
    view::{OVERLAY, RED, SUBTEXT, TEXT, color, standing, state_tone},
};
use crate::motion::{self, Curve, ease};
use crate::spot::{self, Spot};
use crate::text::Tails;

const LAVENDER: u32 = 0xb4befe;
const SURFACE: u32 = 0x313244;
const LEFT: f32 = 96.;
const LIKE_W: f32 = 140.;
const LIKE_H: f32 = 210.;
const LIKE_STEP: f32 = LIKE_W + 20.;
const LIKE_TOP: f32 = 742.;
const SEASON_W: f32 = 176.;
const SEASON_STEP: f32 = SEASON_W + 12.;
const EPISODE_W: f32 = 300.;
const EPISODE_H: f32 = 169.;
const EPISODE_STEP: f32 = EPISODE_W + 22.;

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
            .child(div().max_w(u(1300.)).truncate().tails(u(76.)).line_height(relative(1.2)).text_size(u(76.)).text_color(rgb(TEXT)).child(page.title().to_string()))
            .child(self.title_facts(page, k));
        let overview = page.info.as_ref().map_or(&page.brief.overview, |info| &info.overview);
        if !overview.is_empty() {
            column = column.child(
                div()
                    .max_w(u(900.))
                    .line_clamp(6)
                    .text_ellipsis()
                    .line_height(relative(1.25))
                    .text_size(u(28.))
                    .tails(u(28.))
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
                self.title_button(page, *button, front && page.row == Row::Buttons && index == page.button, k).child(spot::over(Spot::Button(index), u(32.)))
            })));
        }
        if !page.seasons().is_empty() {
            column = column.child(self.title_seasons(page, front, k));
        }

        // The bottom of the page: a show's episodes, or what is like it
        // once focus goes down to that row.
        let episodes_here = page.is_show() && page.season_episodes().is_some() && page.row != Row::Like;
        let bottom = if episodes_here {
            Some(self.title_episodes(page, front, k, dx, dy))
        } else {
            (!page.similar.is_empty()).then(|| self.title_like(page, front, k, dx, dy))
        };
        use crate::icons::Button as Pad;
        const BACK: (&[Pad], &str) = (&[Pad::B], "back");
        let hint: Vec<(&[Pad], &str)> = match (front, page.row) {
            (false, _) => Vec::new(),
            (true, Row::Seasons) if page.stream.is_some() => vec![(&[Pad::A], "tick to download"), (&[Pad::UpDown], "episodes"), BACK],
            (true, Row::Seasons) => vec![(&[Pad::A], "tick or untick"), BACK],
            (true, Row::Episodes) => {
                // One that is not out yet cannot be watched.
                let out = page.episode_list().get(page.episode).is_some_and(|episode| episode.out(&discover::today()));
                let watch = (out && page.stream.is_some()).then_some((&[Pad::A][..], "watch"));
                let more = (!page.similar.is_empty()).then_some((&[Pad::UpDown][..], "more like this"));
                watch.into_iter().chain(more).chain([BACK]).collect()
            }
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
        let clock = crate::home::clock_over_art(k, dx, dy);

        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            // Over the tabs, or the page before it.
            .occlude()
            .overflow_hidden()
            .bg(black)
            .opacity(shown)
            .child(art)
            .children(clock)
            .child(column)
            .children(bottom)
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
                    MediaType::Movie => facts.extend(info.runtime.map(|minutes| crate::jellyfin::duration(minutes * 60))),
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
                Some(error) => div().text_color(rgb(RED)).child(format!("Could not read it: {error}  ·  trying again")),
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
            (State::New | State::Gone, _, Some(date)) => format!("Comes out {date}. Asked for now, it downloads once it is out."),
            (State::New | State::Gone, _, None) => String::new(),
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
            Button::Request if page.busy && focused => "Asking…".to_string(),
            Button::Request => page.request_words(),
            Button::Watch => page.watch_words(),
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
            let pill = season_pill(season, page.chosen.contains(&season.number), in_row && index == page.season, k).opacity(edge);
            pill.when(edge > 0.5, |pill| pill.child(spot::over(Spot::Season(index), u(18.))))
        });
        div()
            .relative()
            // To the edge of the screen, as the rows under it.
            .w(u(1920. - LEFT + 40.))
            .h(u(68.))
            .overflow_hidden()
            .child(div().absolute().top_0().left(u((start as f32 - scroll) * SEASON_STEP)).flex().gap(u(SEASON_STEP - SEASON_W)).children(pills))
    }

    /// The focused season's episodes, each with its picture, number and
    /// name; one not out yet dimmed, with when it is.
    fn title_episodes(&self, page: &TitlePage, front: bool, k: f32, dx: f32, dy: f32) -> Div {
        let u = |x: f32| px(x * k);
        let in_row = front && page.row == Row::Episodes;
        let season = page.season_number().unwrap_or(1);
        let today = discover::today();
        let list = match page.season_episodes() {
            Some(Ok(list)) => list.as_slice(),
            _ => &[],
        };
        let scroll = page.episodes_scroll.now();
        let start = (scroll.floor().max(0.) as usize).saturating_sub(1);
        let cards = list.iter().enumerate().skip(start).take(EPISODES_ACROSS + 3).map(|(index, episode)| {
            let edge = ((index as f32 - scroll) * 2. + 1.).clamp(0., 1.);
            let focused = in_row && index == page.episode;
            let out = episode.out(&today);
            let face: AnyElement = match self.picture(Size::Still, episode.still.as_ref()) {
                Some(path) => img(path).size_full().object_fit(ObjectFit::Cover).into_any_element(),
                None => div().size_full().flex().items_center().justify_center().text_size(u(54.)).text_color(color(TEXT, 0.25)).child(episode.number.to_string()).into_any_element(),
            };
            let under = if out {
                format!("{}  {}", episode.number, episode.name)
            } else {
                match &episode.aired {
                    Some(date) => format!("{}  ·  {}", episode.number, discover::date_words(date)),
                    None => format!("{}  ·  No date yet", episode.number),
                }
            };
            div()
                .flex_none()
                .w(u(EPISODE_W))
                .flex()
                .flex_col()
                .gap(u(8.))
                .opacity(edge * if out { 1. } else { 0.45 } * if in_row || !front { 1. } else { 0.75 })
                .child(
                    div()
                        .w(u(EPISODE_W))
                        .h(u(EPISODE_H))
                        .rounded(u(14.))
                        .overflow_hidden()
                        .border_2()
                        .border_color(if focused { rgb(LAVENDER).into() } else { color(TEXT, 0.1) })
                        .bg(hsla(0., 0., 1., 0.04))
                        .child(face)
                        .when(edge > 0.5, |card| card.child(spot::over(Spot::Episode(index), u(12.)))),
                )
                .child(div().truncate().text_size(u(22.)).text_color(if focused { rgb(TEXT).into() } else { color(TEXT, 0.7) }).child(under))
        });
        let heading = match page.season_episodes() {
            Some(Err(error)) if !error.is_empty() => format!("Season {season}  ·  {error}"),
            Some(Ok(list)) if list.is_empty() => format!("Season {season}  ·  No episodes listed"),
            Some(Ok(_)) => format!("Season {season}"),
            _ => format!("Season {season}  ·  Reading…"),
        };
        let focused_name = list.get(page.episode).filter(|_| in_row).map(|episode| {
            let aired = episode.aired.as_deref().map(|date| format!("  ·  {}", discover::date_words(date))).unwrap_or_default();
            format!("E{}  {}{aired}", episode.number, episode.name)
        });
        div()
            .absolute()
            .left(u(LEFT - 12. + dx))
            .top(u(LIKE_TOP + dy))
            .w(u(1920. - LEFT + 12. + 40.))
            .h(u(44. + EPISODE_H + 44.))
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
                    .child(div().text_size(u(26.)).text_color(if in_row { rgb(TEXT).into() } else { color(TEXT, 0.5) }).child(heading))
                    .children(focused_name.map(|name| div().text_size(u(24.)).text_color(rgb(SUBTEXT)).child(name))),
            )
            .child(div().absolute().top(u(44.)).left(u(12. + (start as f32 - scroll) * EPISODE_STEP)).flex().gap(u(EPISODE_STEP - EPISODE_W)).children(cards))
    }

    fn title_like(&self, page: &TitlePage, front: bool, k: f32, dx: f32, dy: f32) -> Div {
        let u = |x: f32| px(x * k);
        let scroll = page.like_scroll.now();
        let start = (scroll.floor().max(0.) as usize).saturating_sub(1);
        let in_row = front && page.row == Row::Like;
        let posters = page.similar.iter().enumerate().skip(start).take(LIKE_ACROSS + 3).map(|(index, found)| {
            let edge = ((index as f32 - scroll) * 2. + 1.).clamp(0., 1.);
            let picture = self.picture(Size::Poster, found.poster.as_ref());
            let poster = poster(found, picture, LIKE_W, LIKE_H, in_row && index == page.like, k).opacity(edge * if in_row { 1. } else { 0.6 });
            poster.when(edge > 0.5, |poster| poster.child(spot::over(Spot::Like(index), u(12.))))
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
            // Square: any number can be ticked.
            .rounded(u(7.))
            .border_2()
            .border_color(if chosen { rgb(LAVENDER).into() } else { color(TEXT, 0.35) })
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(u(10.)).rounded(u(3.)).bg(if chosen { rgb(LAVENDER).into() } else { hsla(0., 0., 0., 0.) }))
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
                .child(div().truncate().tails(u(25.)).text_size(u(25.)).line_height(relative(1.15)).text_color(if focused || chosen { rgb(TEXT).into() } else { color(TEXT, 0.7) }).child(format!("Season {}", season.number)))
                .child(div().truncate().tails(u(20.)).text_size(u(20.)).line_height(relative(1.15)).text_color(color(tone, if open { 0.5 } else { 0.9 })).child(under)),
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
            // As wide as the poster, so a long name goes on below.
            .child(div().w_full().line_clamp(5).text_ellipsis().tails(u(22.)).child(found.title.clone()))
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
