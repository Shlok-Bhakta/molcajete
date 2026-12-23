//! Drawing the search page.

use super::*;
use crate::{
    home::GREEN,
    spot::{self, Spot},
    text::Tails,
};

impl Home {
    /// The search page, open or fading away, and how far it is shown (it is
    /// drawn over the home screen until it is fully up).
    pub(in crate::home) fn search_view(&mut self, window: &mut Window, k: f32, dx: f32, dy: f32) -> Option<(AnyElement, f32)> {
        let now = Instant::now();
        if let Some(search) = self.search.as_mut() {
            // On the Add page's filters, neither the field nor a result is focused.
            let key = if search.chip.is_some() { None } else { Some(search.focus) };
            search.ring.focus_at(key, now);
        }
        if self.search_leaving.as_ref().is_some_and(|search| search.shown.gone_at(now)) {
            self.search_leaving = None;
        }
        let search = self.search.as_ref().or(self.search_leaving.as_ref())?;
        let u = |x: f32| px(x * k);
        let arrived = search.shown.value_at(now);
        let fresh = ease(search.changed, motion::ENTER);
        if search.shown.moving_at(now) || search.ring.moving_at(now) || search.chip_ring.moving_at(now) || search.scroll.moving_at(now) || fresh < 1. {
            window.request_animation_frame();
        }
        let ring = |focus: f32| -> gpui::Hsla {
            let lavender: gpui::Hsla = rgb(LAVENDER).into();
            lavender.opacity(focus)
        };
        // How focused something is, 0 to 1: the new focus fades in while
        // the old one fades out.
        let focus_of = |at: Option<usize>| -> f32 { search.ring.value_at(at, now) };

        // The field: a thin ring around true black, never a filled box.
        let field_focus = focus_of(None);
        let caret_on = search.focus.is_none() && search.chip.is_none() && (self.started.elapsed().as_millis() / 530).is_multiple_of(2);
        let status = match &search.looking {
            Looking::Idle => String::new(),
            Looking::Waiting => "Looking…".into(),
            // The page itself says "No matches".
            Looking::Found if search.results.is_empty() => String::new(),
            Looking::Found if search.scope == Scope::Apps && search.results.len() == 1 => "1 app".into(),
            Looking::Found if search.scope == Scope::Apps => format!("{} apps", search.results.len()),
            // More pages to come as focus nears the end.
            Looking::Found if search.scope == Scope::Add && search.page < search.pages => format!("{} so far", search.results.len()),
            // Everything, before anything is typed.
            Looking::Found if search.query.trim().is_empty() => format!("{} in all", search.results.len()),
            Looking::Found if search.results.len() == 1 => "1 found".into(),
            Looking::Found => format!("{} found", search.results.len()),
            Looking::Failed(_) if search.query.trim().is_empty() => String::new(),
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
                        div().text_color(rgb(OVERLAY)).truncate().child(search.scope.placeholder())
                    })),
            )
            .child(match search.focus {
                // On an app: its menu, which nothing else tells of.
                Some(_) if search.scope == Scope::Apps && !search.results.is_empty() => {
                    icons::line(vec![Button::X.into(), "for the Home row".into()], u(28.), rgb(SUBTEXT)).flex_none()
                }
                _ => div().flex_none().text_size(u(28.)).text_color(rgb(SUBTEXT)).child(status),
            })
            .child(spot::over(Spot::Field, u(22.)));

        // The Add page's filters: the kinds, a thin line, then the orders.
        // The ones in use are filled; the focused one has the ring.
        let chips = (search.scope == Scope::Add).then(|| {
            let lavender: gpui::Hsla = rgb(LAVENDER).into();
            div().flex_none().h(u(CHIPS_H - 32.)).flex().items_center().gap(u(14.)).children(chip_words().into_iter().enumerate().map(|(index, word)| {
                let focus = search.chip_ring.value_at(Some(index), now);
                let chosen = index == search.filters.0 || index == KINDS + search.filters.1;
                let chip = div()
                    .flex_none()
                    .h(u(60.))
                    .px(u(28.))
                    .flex()
                    .items_center()
                    .rounded(u(30.))
                    .border_4()
                    .border_color(if focus > 0.01 { ring(focus) } else { gpui::hsla(0., 0., 0., 0.) })
                    .bg(if chosen { lavender.opacity(0.18) } else { gpui::hsla(0., 0., 1., 0.04) })
                    .text_size(u(28.))
                    .text_color(if chosen { rgb(TEXT).into() } else { mix(SUBTEXT, TEXT, focus) })
                    .child(word)
                    .child(spot::over(Spot::Filter(index), u(26.)));
                if index == KINDS {
                    div().flex().items_center().gap(u(14.)).child(div().w(u(2.)).h(u(40.)).mx(u(12.)).bg(rgb(0x313244))).child(chip)
                } else {
                    chip
                }
            }))
        });

        // What it searches, before the field, which ends short of a small
        // video in the corner.
        let head = div().flex().items_center().gap(u(40.)).child(div().flex_none().text_size(u(56.)).text_color(rgb(TEXT)).child(search.scope.title())).child(field);
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(u(40.))
            .child(if search.narrow { head.flex_none().w(u(BESIDE_VIDEO)) } else { head.flex_1().min_w_0() })
            // Not in line with the field, but where every page has it.
            .child(div().flex_none().self_start().text_size(u(40.)).text_color(rgb(SUBTEXT)).child(crate::clock::now()));

        // Each tile is 16:9 inside its 6 padding and 4 ring, like on the home screen.
        let gap = 28.;
        let columns = search.across() as f32;
        let w = (1728. - gap * (columns - 1.)) / columns;
        let h = (w - 20.) * 9. / 16. + 20.;
        let tile = |index: usize, item: &Item| {
            let focus = focus_of(Some(index));
            // One that is open is marked as on the Home row.
            let open = self.running(item);
            // The name in place of a picture, kept inside the tile however
            // long.
            let name = || div().min_w_0().text_center().line_clamp(2).text_ellipsis().line_height(gpui::relative(1.15)).text_size(u(30.)).tails(u(30.)).text_color(rgb(SUBTEXT)).child(item.title.clone());
            let face = match (&item.tile, &item.brand) {
                (Some(tile), _) => div()
                    .size_full()
                    .overflow_hidden()
                    .rounded(u(14.))
                    .child(img(tile.clone()).size_full().rounded(u(14.)).object_fit(ObjectFit::Fill)),
                // An app: its icon on its banner colours, as on the Home row.
                (None, Some(brand)) => div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(u(16.))
                    .overflow_hidden()
                    .rounded(u(14.))
                    .bg(linear_gradient(120., linear_color_stop(rgb(brand.from), 0.), linear_color_stop(rgb(brand.to), 1.)))
                    .children(brand.icon.clone().map(|icon| img(icon).size(u(92.)).object_fit(ObjectFit::Contain)))
                    // No icon: the name, kept inside the tile however long.
                    .when(brand.icon.is_none(), |face| face.child(name())),
                // No picture yet: the name on black, inside a dim outline.
                (None, None) => div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(u(16.))
                    .rounded(u(14.))
                    .border_2()
                    .border_color(rgb(OVERLAY))
                    .overflow_hidden()
                    .child(name()),
            };
            div()
                .relative()
                .flex_none()
                .w(u(w))
                .flex()
                .flex_col()
                .gap(u(6.))
                .child(
                    div()
                        .relative()
                        .opacity(if open { 1. } else { 0.55 + 0.45 * focus })
                        .w(u(w))
                        .h(u(h))
                        .p(u(6.))
                        .rounded(u(20.))
                        .border_4()
                        .border_color(if open && focus <= 0.01 { rgb(GREEN).into() } else { ring(focus) })
                        .child(face)
                        .children(open.then(|| super::super::ribbon::open_dot(k))),
                )
                .child(
                    div()
                        .px(u(8.))
                        .flex()
                        .flex_col()
                        .line_height(gpui::relative(1.25))
                        // Read from the sofa: the words dim less than the
                        // picture does.
                        .opacity(0.8 + 0.2 * focus)
                        .child(
                            div()
                                .text_size(u(26.))
                                .text_color(mix(SUBTEXT, TEXT, focus))
                                .truncate()
                                .tails(u(26.))
                                .child(item.title.clone()),
                        )
                        .child(div().text_size(u(22.)).text_color(mix(OVERLAY, SUBTEXT, focus)).truncate().tails(u(22.)).child(item.line.clone())),
                )
                .child(spot::over(Spot::Tile(index), u(20.)))
        };

        // Where the row after the last whole one starts, and where it is black.
        let mut peek = None;
        let body = if search.results.is_empty() {
            search.drawn.set(0);
            let what = match &search.scope {
                Scope::Apps => "An app.".to_string(),
                Scope::Games => "A game on this machine.".to_string(),
                Scope::Jellyfin => "A show, a movie or an episode.".to_string(),
                Scope::Library { name, .. } => format!("A show, a movie or an episode in {name}."),
                Scope::Add => "A show or a movie to stream or download.".to_string(),
            };
            let (title, hint): (&str, Vec<Part>) = match &search.looking {
                Looking::Idle => (
                    "Type a name",
                    vec![
                        what.into(),
                        Button::Start.into(),
                        "or Enter goes to the results,".into(),
                        Button::B.into(),
                        "goes back.".into(),
                    ],
                ),
                Looking::Waiting => ("Looking…", Vec::new()),
                Looking::Found if search.scope == Scope::Apps && search.query.trim().is_empty() => {
                    ("No apps", vec!["Nothing that opens in a window is installed.".into()])
                }
                Looking::Found if search.scope == Scope::Add => ("Nothing here", vec!["Try another filter, fewer letters or another spelling.".into()]),
                Looking::Found => (
                    "No matches",
                    vec![format!("Nothing is called “{}”. Try fewer letters or another spelling.", search.query.trim()).into()],
                ),
                // The Add page looks before anything is typed.
                Looking::Failed(error) if search.query.trim().is_empty() => ("Nothing to show yet", vec![error.clone().into()]),
                Looking::Failed(error) => ("Search did not work", vec![error.clone().into()]),
            };
            div()
                .flex()
                .flex_col()
                .gap(u(12.))
                .pt(u(24.))
                .pl(u(10.))
                .opacity(fresh)
                .child(div().text_size(u(56.)).text_color(rgb(TEXT)).child(title))
                .child(icons::line(hint, u(30.), rgb(if matches!(search.looking, Looking::Failed(_)) { RED } else { SUBTEXT })).max_w(u(1400.)))
                .into_any_element()
        } else {
            // The rows that fit in full: above the keyboard while it is up.
            let room = if self.keyboard.is_some() { ABOVE_KEYBOARD } else { RESULTS_BOTTOM } - search.results_top();
            let lines = search.lines();
            let start = search.top_row.min(lines.len().saturating_sub(1));
            let shown = (start + 1..=lines.len()).take_while(|&end| height(&lines[start..end]) <= room).last().unwrap_or(start + 1);
            // The next one peeks out from under them, fading into black: it
            // says there is more.
            peek = (shown < lines.len()).then(|| (height(&lines[start..shown]) + ROW_GAP, room));
            // The rows above scroll away out of sight, and so do the ones
            // below.
            let scroll = search.scroll.value_at(now);
            let mut top = 0.;
            let still_in_view = lines
                .iter()
                .take_while(|line| {
                    let inside = top < scroll + room;
                    top += line.height() + ROW_GAP;
                    inside
                })
                .count();
            let count = shown.max(still_in_view);
            if count > search.drawn.get() {
                search.grew.set((search.drawn.get(), now));
            }
            search.drawn.set(count);
            let (grew_from, grew_at) = search.grew.get();
            let grown = ease(grew_at, MOVE_TIME);
            if grown < 1. {
                window.request_animation_frame();
            }
            // Rows well above the screen are not drawn: a whole library is
            // hundreds of rows. Those just above stay while they scroll away.
            // As far back as a glide can trail (`move_to` jumps beyond it).
            let first = start.saturating_sub(4).min(count);
            let skipped = if first == 0 { 0. } else { height(&lines[..first]) + ROW_GAP };
            let rows = lines[first..count].iter().enumerate().map(|(index, line)| {
                let index = index + first;
                div()
                    .flex_none()
                    .opacity(if index >= grew_from { grown } else { 1. })
                    .h(u(line.height()))
                    .flex()
                    .flex_col()
                    .children(line.heading.map(|heading| {
                        div().h(u(HEADING_H)).pl(u(8.)).text_size(u(32.)).text_color(rgb(SUBTEXT)).child(heading)
                    }))
                    .child(div().flex().gap(u(gap)).children(line.items.clone().map(|index| tile(index, &search.results[index]))))
            });
            div()
                .relative()
                .top(u(skipped - scroll))
                .opacity(fresh)
                .flex()
                .flex_col()
                .gap(u(ROW_GAP))
                .children(rows)
                .into_any_element()
        };

        Some((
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
                .children(chips)
                .child(div().relative().flex_1().min_h_0().overflow_hidden().child(body).children(peek.map(|(from, room)| {
                    let black = |opacity: f32| gpui::black().opacity(opacity);
                    let shade = div().h(u((room - from).max(0.))).bg(linear_gradient(180., linear_color_stop(black(0.35), 0.), linear_color_stop(black(1.), 1.)));
                    div().absolute().top(u(from.min(room))).left_0().w_full().bottom_0().flex().flex_col().child(shade).child(div().flex_1().bg(black(1.)))
                })))
                .into_any_element(),
            arrived,
        ))
    }
}
