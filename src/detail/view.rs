//! Drawing the details page: the backdrop and its grading, the logo or
//! title, the facts and overview, the buttons, and the seasons and episodes.

use super::*;
use crate::text::Tails;

/// The page as it is drawn over the home screen.
pub struct View {
    /// The picture, when the one behind the shelves is the page's own and
    /// stays up: under what is left of the home screen's words.
    pub art: Option<AnyElement>,
    /// How much is left to see of what was behind: none once the page has
    /// covered it.
    pub behind: f32,
    pub page: AnyElement,
}

impl Detail {
    /// The page, or `None` once it has faded away after B. `behind` is the
    /// picture behind the shelves, if they are what the page is over.
    pub fn view(&mut self, window: &mut Window, k: f32, dx: f32, dy: f32, behind: Option<PathBuf>) -> Option<View> {
        if self.is_gone() {
            return None;
        }
        let now = Instant::now();
        // Focus that moved without a press (the episode placed once the
        // episodes arrive) fades there too.
        if !self.closing {
            self.ring.focus_at((self.row, self.index()), now);
        }
        if std::mem::take(&mut self.deciding) {
            self.stays = behind.is_some() && behind.as_ref() == self.picture();
        }
        let (under, over) = self.blacks(now);
        let black = hsla(0., 0., 0., 1.);
        let transition = self.under.moving_at(now) || self.shown.moving_at(now) || self.place.moving_at(now);
        let info_key = self.current_episodes().get(self.episode).map(|episode| episode.media.id.clone());
        if info_key != self.info_key {
            self.info_key = info_key;
            self.info_at = now;
        }
        // Until the black under it is solid, only the black is drawn.
        if under < 1. && !self.stays {
            window.request_animation_frame();
            let page = div().absolute().top_0().left_0().size_full().bg(black.opacity(under)).into_any_element();
            return Some(View { art: None, behind: 1., page });
        }
        let arrived = self.arrived_at.map_or(1., |at| ease(at, motion::ENTER));
        let animating = transition
            || arrived < 1.
            || self.art_shown() < 1.
            || self.row_shown.moving()
            || self.info_at.elapsed() < MOVE_INFO
            || self.leaving_row.as_ref().is_some_and(|(_, _, _, shown)| shown.moving())
            || self.ring.moving_at(now)
            || self.lift.moving()
            || self.tiles_scroll.moving()
            || self.tabs_scroll.moving()
            || self.asking_moving()
            || self.overlays_moving();
        if animating {
            window.request_animation_frame();
        }
        let u = |x: f32| px(x * k);
        let lift = self.lift.now();
        let series = self.is_series();

        // Soft shade behind a show's words, which reach over the middle of its
        // picture; a movie's are at the bottom, where it is black.
        let shade = gpui::BoxShadow::new(px(0.), px(0.), black.opacity(0.7 * (1. - 0.5 * lift))).blur_radius(u(120.));
        let shade = series.then(|| div().absolute().top(u(270. + dy)).left(u(60. + dx)).w(u(960.)).h(u(230.)).shadow(vec![shade]));

        let layer = || div().absolute().top_0().left_0().size_full();
        // The clock in the corner, as on every full page.
        let clock = layer().children(crate::home::clock_over_art(k, dx, dy));
        let words = layer().children(shade).child(self.header(k, dx, dy, lift, arrived));
        let words = if series { words.child(self.lower(k, dx, dy, lift)) } else { words };
        let words = words.children(self.hints(k, dx, dy));
        let panels = [self.asking_view(k), self.menu_view(k), self.versions_view(k)].into_iter().flatten();

        if self.stays {
            let art = layer().overflow_hidden().bg(black).child(self.art(k, dx, dy, lift, self.place.value_at(now)));
            // The home screen's clock goes as the page's comes: in all but
            // name it stays.
            let page = layer()
                .overflow_hidden()
                .child(clock.opacity(under))
                .child(words.opacity(1. - over))
                .child(layer().opacity(1. - over).children(panels));
            return Some(View { art: Some(art.into_any_element()), behind: 1. - under, page: page.into_any_element() });
        }
        let page = layer().overflow_hidden().bg(black).child(self.art(k, dx, dy, lift, 1.)).child(words).child(clock).children(panels);
        // The page fades up out of black (and back into it) under one even
        // layer of black, so nothing on it shows through anything else.
        let page = page.when(over > 0., |page| page.child(layer().bg(black.opacity(over))));
        Some(View { art: None, behind: 0., page: page.into_any_element() })
    }

    /// The picture on the page: its own, or the tile's until that is read.
    fn picture(&self) -> Option<&PathBuf> {
        self.details.as_ref().and_then(|details| details.backdrop.as_ref()).or(self.opened.hero.as_ref())
    }

    /// The picture fills the right of the screen, and is graded into black
    /// towards the words on the left and the episodes along the bottom. It
    /// dims further while the episodes are up. `place` is where it is and how
    /// it is graded: 0 just as behind the shelves (home/view.rs), 1 as here.
    fn art(&self, k: f32, dx: f32, dy: f32, lift: f32, place: f32) -> AnyElement {
        let u = |x: f32| px(x * k);
        let at = |shelves: f32, page: f32| shelves + (page - shelves) * place;
        use crate::home::backdrop::{SIZE, SPILL};
        let black = hsla(0., 0., 0., 1.);
        let clear = hsla(0., 0., 0., 0.);
        let picture = self.picture();
        let art_shown = self.art_shown();
        // As dim as behind the shelves, where a mostly white picture is
        // shown darker, or nearly.
        let dark = picture.map_or(0., |picture| 1. - crate::home::backdrop::brightness(picture));
        let dark = at(dark, (dark - 0.05).max(0.1) + 0.4 * lift).min(1.);
        let left = |w: f32, black: gpui::Hsla| {
            div().absolute().top_0().left_0().w(u(w)).h_full().bg(linear_gradient(90., linear_color_stop(black, 0.), linear_color_stop(clear, 1.)))
        };
        div()
            .absolute()
            .right(u(at(-SPILL.0, -24.) - dx * 0.5))
            .top(u(at(-SPILL.1, -16.) + dy * 0.5))
            .w(u(at(SIZE.0, 1560.)))
            .h(u(at(SIZE.1, 1112.)))
            // The page's own picture fades in over the tile's, and one layer
            // of black over both dims them.
            .children(self.opened.hero.clone().filter(|hero| art_shown < 1. && picture != Some(hero)).map(|path| {
                img(path).absolute().size_full().object_fit(ObjectFit::Cover)
            }))
            .children(picture.cloned().map(|path| {
                let fade = if self.opened.hero.as_ref() == Some(&path) { 1. } else { art_shown };
                img(path).absolute().size_full().object_fit(ObjectFit::Cover).opacity(fade)
            }))
            .child(div().absolute().size_full().bg(black.opacity(dark)))
            .child(left(at(760., 1100.), black))
            .child(left(620., black.opacity(place)))
            .child(div().absolute().bottom_0().left_0().w_full().h(u(at(560., if self.is_series() { 760. } else { 560. }))).bg(linear_gradient(
                0.,
                linear_color_stop(black, at(0.12, 0.18)),
                linear_color_stop(clear, 1.),
            )))
            .into_any_element()
    }

    /// How far the logo and backdrop have faded in since they arrived, which
    /// is after the words.
    fn art_shown(&self) -> f32 {
        self.art_at.map_or(1., |at| ease(at, motion::ENTER))
    }

    /// Logo or title, facts, overview and buttons.
    fn header(&self, k: f32, dx: f32, dy: f32, lift: f32, arrived: f32) -> AnyElement {
        let u = |x: f32| px(x * k);
        let details = self.details.as_ref();
        let series = self.is_series();
        // On a show's page the logo shrinks a little when the episodes come up.
        let scale = 1. - 0.38 * lift;
        let title: AnyElement = match details.and_then(|details| details.logo.clone()) {
            Some((logo, aspect)) => {
                let w = (190. * aspect).min(640.) * scale;
                img(logo).w(u(w)).h(u(w / aspect)).object_fit(ObjectFit::Contain).opacity(self.art_shown()).into_any_element()
            }
            None => div()
                .max_w(u(1200.))
                .line_clamp(2)
                .line_height(gpui::relative(1.3))
                .tails(u(88. * scale))
                .text_size(u(88. * scale))
                .text_color(rgb(TEXT))
                .child(details.map_or(self.opened.title.clone(), |details| details.title.clone()))
                .into_any_element(),
        };

        let dot = || div().text_color(rgb(OVERLAY)).child("·");
        let mut facts = div().flex().items_center().gap(u(16.)).text_size(u(28.)).text_color(rgb(SUBTEXT));
        if let Some(details) = details {
            if let Some(rating) = &details.rating {
                facts = facts.child(
                    div()
                        .px(u(10.))
                        .rounded(u(8.))
                        .border_2()
                        .border_color(rgb(OVERLAY))
                        .text_size(u(22.))
                        .child(rating.clone()),
                );
            }
            for (index, fact) in details.facts.iter().enumerate() {
                if index > 0 {
                    facts = facts.child(dot());
                }
                facts = facts.child(div().whitespace_nowrap().child(fact.clone()));
            }
        }
        let facts = facts.opacity(arrived);

        let overview = details.map(|details| details.overview.clone()).filter(|text| !text.is_empty());
        let message = match (&self.failed, details) {
            (_, Some(_)) => None,
            (Some(error), None) => Some(format!("Could not read the details: {error}  ·  trying again")),
            // Normally there at once. (A show says that its episodes are loading.)
            (None, None) => (!series && self.opened_at.elapsed() >= Duration::from_secs(1)).then(|| "Reading…".to_string()),
        };
        // A show's words share the page with its episodes; a movie has room
        // for all of nearly any description.
        let words = div()
            .max_w(u(900.))
            .line_clamp(if series { 4 } else { 9 })
            .text_ellipsis()
            .line_height(gpui::relative(1.25))
            .text_size(u(29.))
            .tails(u(29.))
            .text_color(rgb(TEXT))
            .opacity(arrived * 0.92)
            .children(overview.or(message));

        let buttons = div().flex().gap(u(20.)).children(self.buttons().into_iter().enumerate().map(|(index, button)| {
            self.button_view(button, self.focus(Row::Buttons, index), k).child(spot::over(Spot::Button(index), u(38.)))
        }));

        // The overview and buttons step aside when the episodes come up.
        let rest = div()
            .flex()
            .flex_col()
            .gap(u(22.))
            .relative()
            .top(u(-40. * lift))
            .opacity(1. - lift)
            .child(words)
            // Not there to click while the episodes are up.
            .when(lift < 1., |rest| rest.child(div().pt(u(12.)).child(buttons)));

        let column = div()
            .absolute()
            .left(u(96. + dx))
            .w(u(1500.))
            .flex()
            .flex_col()
            .gap(u(22.))
            .child(title)
            .child(facts)
            .child(rest);
        // A show's page starts at the top, leaving room for its episodes; a
        // movie's sits low on the screen, over the darker part of the picture.
        let column = if series { column.top(u(64. + dy)) } else { column.bottom(u(150. - dy)) };
        column.into_any_element()
    }

    fn button_view(&self, button: Button, focus: f32, k: f32) -> gpui::Div {
        let u = |x: f32| px(x * k);
        let next = self.up_next();
        let episode = next.as_ref().and_then(|(_, episode)| *episode);
        let code = episode.map(Episode::code).filter(|code| !code.is_empty());
        let (label, note): (&str, Option<String>) = match button {
            Button::Resume => (
                "Resume",
                match (code, episode.and_then(Episode::left)) {
                    (Some(code), Some(left)) => Some(format!("{code}  ·  {} left", jellyfin::duration(left))),
                    (None, Some(left)) => Some(format!("{} left", jellyfin::duration(left))),
                    (code, None) => code,
                },
            ),
            Button::Play => ("Play", code),
            Button::FromStart => ("Play from the start", None),
            Button::Episodes => ("Episodes", None),
            Button::Trash => ("Trash", None),
            Button::Versions => ("Other versions", None),
        };
        let lavender: gpui::Hsla = rgb(LAVENDER).into();
        let rest: gpui::Hsla = rgb(SURFACE).into();
        let ring = if focus > 0.01 { lavender.opacity(focus) } else { rest };
        div()
            .flex()
            .items_center()
            .gap(u(14.))
            .h(u(76.))
            .px(u(34.))
            .rounded(u(38.))
            .border_4()
            .border_color(ring)
            .bg(hsla(0., 0., 0., 0.55))
            .opacity(0.7 + 0.3 * focus)
            .children(matches!(button, Button::Resume | Button::Play | Button::FromStart).then(|| {
                img(icon("play")).size(u(26.)).flex_none()
            }))
            .children((button == Button::Trash).then(|| crate::icons::icon(crate::icons::Icon::Trash, u(28.), rgb(TEXT))))
            .child(div().text_size(u(32.)).text_color(rgb(TEXT)).whitespace_nowrap().child(label))
            .children(note.map(|note| div().text_size(u(25.)).text_color(rgb(SUBTEXT)).whitespace_nowrap().child(note)))
    }

    /// Seasons, the focused episode's words, and the episode row.
    fn lower(&self, k: f32, dx: f32, dy: f32, lift: f32) -> AnyElement {
        let u = |x: f32| px(x * k);
        let top = SEASONS_TOP.0 + (SEASONS_TOP.1 - SEASONS_TOP.0) * lift;
        let tiles_top = TILES_BELOW.0 + (TILES_BELOW.1 - TILES_BELOW.0) * lift;
        let seasons = self.details.as_ref().map(|details| details.seasons.as_slice()).unwrap_or(&[]);
        let lavender: gpui::Hsla = rgb(LAVENDER).into();
        let clear = hsla(0., 0., 0., 0.);

        let tabs_scroll = self.tabs_scroll.now();
        let tabs = div()
            .absolute()
            .top_0()
            .left(u(-tabs_scroll))
            .flex()
            .gap(u(TAB_STEP - TAB_W))
            .children(seasons.iter().enumerate().map(|(index, season)| {
                let chosen = index == self.season;
                let focus = self.focus(Row::Seasons, index);
                // Tabs past either end of the shown ones fade out.
                let place = (index as f32 * TAB_STEP - tabs_scroll) / TAB_STEP;
                let shown = if place < 0. {
                    (1. + place).max(0.)
                } else {
                    (1. - (place - (TABS_SHOWN as f32 - 1.)) * 0.75).clamp(0., 1.)
                };
                div()
                    .flex_none()
                    .opacity(shown)
                    .w(u(TAB_W))
                    .h(u(54.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(u(27.))
                    .border_4()
                    .border_color(if focus > 0.01 { lavender.opacity(focus) } else { clear })
                    .text_size(u(29.))
                    .text_color(rgb(if chosen { TEXT } else { SUBTEXT }))
                    .child(div().max_w(u(TAB_W - 24.)).truncate().tails(u(29.)).child(season.name.clone()))
                    .when(shown > 0.5, |tab| tab.child(spot::over(Spot::Season(index), u(27.))))
                    // The chosen season is underlined when focus is elsewhere.
                    .child(
                        div()
                            .absolute()
                            .bottom(u(4.))
                            .w(u(56.))
                            .h(u(3.))
                            .rounded_full()
                            .bg(if chosen { lavender.opacity(1. - focus) } else { clear }),
                    )
            }));
        // A show with one season just names it.
        let tabs = div()
            .absolute()
            .top_0()
            .left_0()
            .w(u(1760.))
            .h(u(60.))
            .overflow_hidden()
            .opacity(if seasons.len() > 1 { 1. } else { 0.8 } * self.arrived_at.map_or(0., |at| ease(at, motion::ENTER)))
            .child(tabs);

        let list = self.current_episodes();
        let focused = list.get(self.episode);
        let info = focused.map(|episode| {
            let mut line = vec![];
            if let Some(missing) = &episode.missing {
                line.push(self.missing_line(missing));
            }
            // Switching to English when it's out, and this one is not yet.
            if crate::english::lacks_english(&episode.audio) && self.series_id().is_some_and(|series| crate::english::is_on(&series)) {
                line.push("English once a dub is out".into());
            }
            if episode.runtime_ticks > 0 {
                line.push(jellyfin::duration(episode.runtime_ticks / 10_000_000));
            }
            if let Some(left) = episode.left() {
                line.push(format!("{} left", jellyfin::duration(left)));
            } else if episode.played {
                line.push("Watched".into());
            }
            match episode.audio.as_slice() {
                [] => {}
                [one] => line.push(format!("{one} sound")),
                [first, second] => line.push(format!("{first} and {second} sound")),
                [first, second, rest @ ..] => line.push(format!("{first}, {second} and {} more", rest.len())),
            }
            div()
                .absolute()
                .top(u(76.))
                .left_0()
                .w(u(1300.))
                .flex()
                .flex_col()
                .gap(u(6.))
                .opacity(lift * ease(self.info_at, MOVE_INFO))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(u(18.))
                        .child(div().flex_none().text_size(u(30.)).text_color(rgb(LAVENDER)).child(episode.code()))
                        .child(div().min_w_0().truncate().text_size(u(40.)).text_color(rgb(TEXT)).child(episode.name.clone()))
                        .child(div().flex_none().text_size(u(26.)).text_color(rgb(SUBTEXT)).child(line.join("  ·  "))),
                )
                .child(
                    div()
                        .max_w(u(1000.))
                        .line_clamp(3)
                        .text_ellipsis()
                        .line_height(gpui::relative(1.22))
                        .text_size(u(27.))
                        .tails(u(27.))
                        .text_color(rgb(SUBTEXT))
                        .child(episode.overview.clone()),
                )
        });

        let in_row = self.row == Row::Episodes;
        // A row of tiles scrolled to `scroll`; `current` is the season
        // chosen, the other one fading out after a season change.
        let strip = |list: &[Episode], scroll: f32, current: bool| {
            // Only the tiles that can be on screen are drawn.
            let start = ((scroll / TILE_STEP).floor().max(0.) as usize).saturating_sub(1);
            div().absolute().top_0().left(u(start as f32 * TILE_STEP - scroll)).flex().gap(u(TILE_GAP)).children(
                list.iter().enumerate().skip(start).take(7).map(|(index, episode)| {
                    let focus = if current { self.focus(Row::Episodes, index) } else { 0. };
                    // A tile scrolling off the left fades instead of hanging
                    // in the margin.
                    let edge = ((index as f32 * TILE_STEP - scroll) / (TILE_STEP * 0.5) + 1.).clamp(0., 1.);
                    let tile = self.tile(episode, focus, in_row && current, edge, k);
                    tile.when(current && edge > 0.5, |tile| tile.child(spot::over(Spot::Episode(index), u(20.))))
                }),
            )
        };
        let tiles = strip(list, self.tiles_scroll.now(), true);
        let old_row = self.leaving_row.as_ref().and_then(|(id, scroll, _, shown)| {
            let shown = shown.now();
            let list = self.episodes.get(id).filter(|_| shown > 0.)?;
            Some(div().absolute().top_0().left_0().size_full().opacity(shown).child(strip(list, *scroll, false)))
        });
        let row: AnyElement = if list.is_empty() {
            let note = self.empty_row_note();
            div().absolute().top(u(20.)).left(u(8.)).text_size(u(28.)).text_color(rgb(OVERLAY)).child(note).into_any_element()
        } else {
            tiles.into_any_element()
        };
        let row = div()
            .absolute()
            .top(u(tiles_top))
            .left_0()
            .w(u(1880.))
            .h(u(STILL_H + 20. + 80.))
            .children(old_row)
            .child(div().absolute().top_0().left_0().size_full().opacity(self.row_shown.now()).child(row));

        div()
            .absolute()
            .left(u(96. + dx))
            .top(u(top + dy))
            .w(u(1824.))
            .h(u(1080. - top))
            .child(tabs)
            .children(info)
            .child(row)
            .into_any_element()
    }

    fn tile(&self, episode: &Episode, focus: f32, in_row: bool, edge: f32, k: f32) -> gpui::Div {
        let u = |x: f32| px(x * k);
        let lavender: gpui::Hsla = rgb(LAVENDER).into();
        let face = match &episode.still {
            // Not in the library: a frame saying when, or that it is out.
            _ if episode.missing.is_some() => episode.missing.as_ref().map(|missing| self.missing_face(missing, k)).unwrap_or_else(div),
            Some(still) => div()
                .size_full()
                .overflow_hidden()
                .rounded(u(14.))
                .child(img(still.clone()).size_full().rounded(u(14.)).object_fit(ObjectFit::Fill)),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded(u(14.))
                .border_2()
                .border_color(rgb(SURFACE))
                .text_size(u(56.))
                .text_color(rgb(OVERLAY))
                .child(episode.number.map(|n| n.to_string()).unwrap_or_default()),
        };
        let face = div()
            .relative()
            .size_full()
            .child(face)
            .children(episode.progress().map(|done| {
                div()
                    .absolute()
                    .bottom(u(10.))
                    .left(u(12.))
                    .right(u(12.))
                    .h(u(6.))
                    .rounded_full()
                    .bg(hsla(0., 0., 0., 0.7))
                    .child(div().h_full().w(gpui::relative(done.max(0.03))).rounded_full().bg(rgb(LAVENDER)))
            }))
            .children(self.coming_overlay(episode, k))
            .children(episode.played.then(|| {
                div()
                    .absolute()
                    .top(u(10.))
                    .right(u(10.))
                    .size(u(36.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(hsla(0., 0., 0., 0.75))
                    .border_2()
                    .border_color(rgb(GREEN))
                    .child(img(icon("tick")).size(u(20.)))
            }));
        let name = match episode.number {
            Some(number) => format!("{number}. {}", episode.name),
            None => episode.name.clone(),
        };
        let brightness = if in_row { 0.55 + 0.45 * focus } else { 0.6 };
        // Not in the library: dimmer, even focused.
        let brightness = if episode.missing.is_some() { brightness * 0.75 } else { brightness };
        div()
            .flex_none()
            .w(u(STILL_W + 20.))
            .flex()
            .flex_col()
            .gap(u(8.))
            .opacity(brightness * edge)
            .child(
                div()
                    .w(u(STILL_W + 20.))
                    .h(u(STILL_H + 20.))
                    .p(u(6.))
                    .rounded(u(20.))
                    .border_4()
                    .border_color(if focus > 0.01 { lavender.opacity(focus) } else { hsla(0., 0., 0., 0.) })
                    .child(face),
            )
            .child(
                div()
                    .px(u(8.))
                    .truncate()
                    .text_size(u(27.))
                    .text_color(rgb(if focus > 0.5 { TEXT } else { SUBTEXT }))
                    .child(name),
            )
    }
}

/// Small line drawings, written once into the cache as SVG (the font has
/// no tick or play sign, and GPUI draws SVG files like pictures).
fn icon(name: &str) -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    let dir = DIR.get_or_init(|| {
        let dir = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join(".cache/molcajete/icons");
        let _ = std::fs::create_dir_all(&dir);
        let icons = [
            (
                "play",
                format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96" viewBox="0 0 24 24"><path d="M7 4.5v15l12-7.5z" fill="#{TEXT:06x}" stroke="#{TEXT:06x}" stroke-width="1.5" stroke-linejoin="round"/></svg>"##),
            ),
            (
                "tick",
                format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96" viewBox="0 0 24 24"><path d="M4.5 12.5l5 5 10-11" fill="none" stroke="#{GREEN:06x}" stroke-width="3" stroke-linecap="round" stroke-linejoin="round"/></svg>"##),
            ),
        ];
        for (name, svg) in icons {
            let path = dir.join(format!("{name}.svg"));
            if std::fs::read_to_string(&path).ok().as_deref() != Some(svg.as_str()) {
                let _ = std::fs::write(&path, svg);
            }
        }
        dir
    });
    dir.join(format!("{name}.svg"))
}
