//! A game in the TV's own size. The screen is laid out like a 1080p one, at
//! scale 2 on a 4K TV, so everything on it is large enough. X11 programs,
//! which nearly every game is, are given a screen of the layout's size and
//! stretched: a game on a 4K TV draws 1080p. That suits heavy games. One set
//! to 4K (quick settings over it, remembered) has the screen at scale 1
//! while it is in front, so its screen is the TV's own size, and from before
//! its window opens when it is started here.
//!
//! The home screen and its panels are drawn to the width of the screen, so
//! they look the same at either scale. Everything else is laid out for the
//! usual one, which comes back as soon as something else is in front.
//!
//! The compositor tells a covered window its new size at once, but its scale
//! only when it is seen again. Left alone, the home screen behind the game
//! would hold a picture four times too large (8K), of memory the game wants,
//! and come back a quarter of its size for a moment: `on_bounds`.

use std::{collections::BTreeSet, path::PathBuf};

use super::*;
use crate::settings::display;

/// How many times over a change that failed is tried again.
const TRIES: u32 = 3;

pub(super) struct Sharp {
    /// The games drawn in the TV's own size, by `keys`.
    games: BTreeSet<String>,
    /// The screen's usual scale, while it is at 1 for a game.
    before: Option<f64>,
    changing: bool,
    failed: u32,
    /// The TV's size in its own pixels, and its usual scale, as the home
    /// screen last saw them.
    tv: Option<(Size<Pixels>, f32)>,
    /// The home screen's window, kept from growing at this scale: it is
    /// covered, and has not heard of the new one.
    held: Option<(gpui::AnyWindowHandle, f32)>,
}

impl Sharp {
    pub(super) fn load() -> Sharp {
        let games = file().and_then(|path| std::fs::read_to_string(path).ok()).and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        // A copy before this one may have ended with a game in front.
        let before = marker().and_then(|path| std::fs::read_to_string(path).ok()).and_then(|text| scale_from(&text));
        Sharp { games, before, changing: false, failed: 0, tv: None, held: None }
    }
}

/// The games' list, kept over restarts.
fn file() -> Option<PathBuf> {
    (!crate::test_copy()).then_some(())?;
    Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state/molcajete/4k-games.json"))
}

/// The usual scale while it is another, for the next copy of the home screen
/// in this session to put back.
fn marker() -> Option<PathBuf> {
    (!crate::test_copy()).then_some(())?;
    Some(PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join("molcajete-usual-scale"))
}

fn scale_from(text: &str) -> Option<f64> {
    text.trim().parse().ok().filter(|scale| (1. ..=4.).contains(scale))
}

/// What a game is remembered by: Steam's id for it, or Minecraft, whichever
/// launcher started it.
fn key(window: &windows::Window) -> Option<&str> {
    if windows::is_minecraft(window) { Some("Minecraft") } else { window.steam_game() }
}

/// Whether the screen is to be at scale 1. `now` is whether it is, `front`
/// what is in front (`None` for the home screen and its video), `starting`
/// whether one of `games` is on its way.
fn wanted(now: bool, front: Option<&windows::Window>, open: &[windows::Window], starting: bool, games: &BTreeSet<String>) -> bool {
    let sharp = |window: &windows::Window| key(window).is_some_and(|key| games.contains(key));
    if starting {
        return true;
    }
    match front {
        Some(window) => sharp(window),
        // Not back and forth for a look at the home screen.
        None => now && open.iter().any(sharp),
    }
}

/// "4K", "1080p", or "3440 × 1440".
fn short_size(size: (u32, u32)) -> String {
    match size {
        (3840, 2160) => "4K".into(),
        (2560, 1440) => "1440p".into(),
        (1920, 1080) => "1080p".into(),
        (width, height) => format!("{width} × {height}"),
    }
}

/// The sizes a game can have: the layout's, and the TV's own. `None` where
/// they are the same.
fn sizes(tv: Size<Pixels>, usual: f32) -> Option<[(u32, u32); 2]> {
    let round = |size: Size<Pixels>| (f32::from(size.width).round() as u32, f32::from(size.height).round() as u32);
    (usual > 1.01).then(|| [round(tv / usual), round(tv)])
}

/// Whether a window this size at this scale is drawn larger than the TV: it
/// has the new size, and the scale from before.
fn oversized(view: Size<Pixels>, scale: f32, tv: Size<Pixels>) -> bool {
    f32::from(view.width) * scale > f32::from(tv.width) * 1.01
}

impl Home {
    /// The game in front, where quick settings can change its size: whether
    /// it has the TV's own, and what both are called.
    pub(super) fn sharp_choice(&self) -> Option<(bool, [String; 2])> {
        let key = key(self.screen.active.as_ref()?)?;
        let (tv, usual) = self.sharp.tv?;
        Some((self.sharp.games.contains(key), sizes(tv, usual)?.map(short_size)))
    }

    /// Gives the game in front the TV's own size, or the layout's, now and
    /// from now on.
    pub(super) fn set_sharp(&mut self, on: bool) {
        let Some(front) = &self.screen.active else { return };
        // Minecraft started by Steam goes by its own name once it is up, and
        // by Steam's until then.
        let keys: Vec<String> = key(front).into_iter().chain(front.steam_game()).map(str::to_string).collect();
        for key in keys {
            if on {
                self.sharp.games.insert(key);
            } else {
                self.sharp.games.remove(&key);
            }
        }
        self.sharp.failed = 0;
        if let Some(path) = file()
            && let Ok(text) = serde_json::to_string_pretty(&self.sharp.games)
        {
            let _ = crate::library::write_atomic(&path, |temp| std::fs::write(temp, text));
        }
        self.sync_sharp();
    }

    /// Changes the screen's scale when what is in front calls for it. With
    /// every tick, and whenever the windows change.
    pub(super) fn sync_sharp(&mut self) {
        if self.sharp.changing || self.sharp.failed >= TRIES || (self.sharp.games.is_empty() && self.sharp.before.is_none()) {
            return;
        }
        let ours = self.screen.home_in_front() || self.screen.player_in_front();
        let front = self.screen.active.as_ref().filter(|_| !ours);
        // One of Prism Launcher's is remembered as the Minecraft it will be.
        let key = |find: &windows::Match| if crate::prism::is(&find.app_id) { "Minecraft".to_string() } else { find.app_id.clone() };
        let starting = self.opening.iter().any(|(find, _, at)| at.elapsed() < OPENING_WAIT && self.sharp.games.contains(&key(find)));
        let now = self.sharp.before.is_some();
        let on = wanted(now, front, &self.screen.windows, starting, &self.sharp.games);
        if on == now {
            return;
        }
        self.sharp.changing = true;
        let (events, before) = (self.events.clone(), self.sharp.before);
        std::thread::spawn(move || {
            let _ = events.unbounded_send(Event::Scaled(change(before)));
        });
    }

    /// The home screen is drawn, so it is seen, at its right size and scale.
    pub(super) fn measured(&mut self, window: &Window) {
        let (view, scale) = (window.viewport_size(), window.scale_factor());
        if self.sharp.changing || self.sharp.held.is_some_and(|(_, old)| old == scale) {
            return;
        }
        self.full_screen = window.is_fullscreen().then_some(view);
        self.sharp.tv = self.full_screen.map(|_| (view.map(|side| side * scale), self.sharp.before.map_or(scale, |usual| usual as f32)));
    }

    /// The home screen's window has another size or scale, seen or covered.
    pub(super) fn on_bounds(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (view, scale) = (window.viewport_size(), window.scale_factor());
        let now = window.is_fullscreen().then_some(view);
        // Logged, so a mode or scale change (a TV that renegotiated its
        // link, say) can be checked against what the home screen laid
        // out for.
        if now != self.full_screen && std::env::var_os("MOLCAJETE_DEBUG").is_some() {
            eprintln!("molcajete: screen now {now:?} at scale {scale}");
        }
        let changed = self.sharp.changing || self.sharp.before.is_some();
        let tv = self.sharp.tv.map(|(tv, _)| tv).filter(|_| now.is_some());
        let (mut now, mut to) = (now, None);
        let hold = changed && tv.is_some_and(|tv| oversized(view, scale, tv));
        if hold {
            self.sharp.held = Some((window.window_handle(), scale));
            to = tv.map(|tv| tv / scale);
        } else if let (Some((_, old)), Some(tv)) = (self.sharp.held, tv)
            && changed
            && view == tv / old
        {
            if scale == old {
                return; // As it is held.
            }
            // Seen again. The compositor gives it its size too as it comes
            // to the front; if it did not, it would stay small in a corner.
            self.sharp.held = None;
            to = Some(tv / scale);
            now = to;
        }
        // Once this change is through.
        cx.spawn_in(window, async move |_, cx| {
            let _ = cx.update(|window, _| {
                if hold || to.is_none() {
                    commit(window);
                }
                if let Some(size) = to {
                    window.resize(size);
                }
            });
        })
        .detach();
        self.full_screen = now;
        self.fit_layers(cx);
    }

    /// The layers over everything, as large as the screen is now.
    fn fit_layers(&mut self, cx: &mut Context<Self>) {
        let screen = self.screen(cx);
        let fit = |window: &mut Window| {
            if window.viewport_size() != screen {
                window.resize(screen);
            }
        };
        if let Some(handle) = self.over {
            let _ = handle.update(cx, |_, window, _| fit(window));
        }
        if let Some(handle) = self.cursor {
            let _ = handle.update(cx, |_, window, _| fit(window));
        }
        // Not a layer that can change its place: opened again.
        if let Some(handle) = self.talking.window.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    /// The scale is changed: what it usually is, if it is another now.
    pub(super) fn on_scaled(&mut self, result: Result<Option<f64>, String>, cx: &mut Context<Self>) {
        self.sharp.changing = false;
        match result {
            Ok(before) => {
                self.sharp.before = before;
                self.sharp.failed = 0;
                // Back before the home screen was seen again: the size it was
                // held at is right, so nothing more is heard of it.
                if before.is_none()
                    && let Some((home, scale)) = self.sharp.held.take()
                {
                    self.full_screen = self.sharp.tv.map(|(tv, _)| tv / scale);
                    self.fit_layers(cx);
                    cx.defer(move |cx| {
                        let _ = home.update(cx, |_, window, _| commit(window));
                    });
                }
                // Changed again meanwhile.
                self.sync_sharp();
            }
            Err(why) => {
                self.sharp.failed += 1;
                eprintln!("molcajete: could not change the screen's scale: {why}");
            }
        }
    }
}

/// Hands the compositor the window's size now. With its next picture, a
/// covered one would be seen without it first, and labwc takes a window that
/// says nothing for a moment to have kept its old size: it then came back as
/// a small box in the middle. All a window can be made to hand over without a
/// picture is where it takes the pointer: everywhere, as before.
fn commit(window: &mut Window) {
    window.set_input_region(None);
}

/// Puts the scale `back`, or at 1. The scale it had is written down first.
fn change(back: Option<f64>) -> Result<Option<f64>, String> {
    let output = display::read()?.ok_or("no screen is on")?;
    let (scale, before) = match back {
        // Another was chosen meanwhile, in Settings: that one stays.
        Some(_) if output.scale > 1.01 => (output.scale, None),
        Some(back) => (back, None),
        // It is at 1 already: nothing to put back later either.
        None if output.scale <= 1.01 => return Ok(Some(output.scale)),
        None => (1., Some(output.scale)),
    };
    if let (Some(before), Some(path)) = (before, marker()) {
        let _ = std::fs::write(path, before.to_string());
    }
    display::set_scale(&output.name, scale)?;
    if before.is_none()
        && let Some(path) = marker()
    {
        let _ = std::fs::remove_file(path);
    }
    Ok(before)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(app_id: &str) -> windows::Window {
        windows::Window { app_id: app_id.into(), title: String::new(), game: None }
    }

    #[test]
    fn only_a_game_set_to_it_has_the_whole_screen() {
        let games: BTreeSet<String> = ["steam_app_504230".to_string(), "Minecraft".to_string()].into();
        let (celeste, other, minecraft, steam) = (window("steam_app_504230"), window("steam_app_1"), window("Minecraft* 1.21.1"), window("steam"));
        let open = [celeste.clone(), steam.clone()];
        assert!(wanted(false, Some(&celeste), &open, false, &games));
        assert!(wanted(false, Some(&minecraft), &[], false, &games));
        assert!(!wanted(true, Some(&other), &open, false, &games));
        // Big Picture is laid out for the usual scale.
        assert!(!wanted(true, Some(&steam), &open, false, &games));
        // On the home screen it stays as it is while the game is open.
        assert!(wanted(true, None, &open, false, &games));
        assert!(!wanted(false, None, &open, false, &games));
        assert!(!wanted(true, None, &[steam], false, &games));
        // Before it has a window, whatever Steam shows meanwhile.
        assert!(wanted(false, None, &[], true, &games));
    }

    #[test]
    fn the_sizes_are_the_layouts_and_the_tvs_own() {
        let words = |width, height, usual| sizes(size(px(width), px(height)), usual).map(|sizes| sizes.map(short_size));
        assert_eq!(words(3840., 2160., 2.), Some(["1080p".to_string(), "4K".to_string()]));
        assert_eq!(words(2560., 1440., 1.25), Some(["2048 × 1152".to_string(), "1440p".to_string()]));
        // A 1080p TV has the one.
        assert_eq!(words(1920., 1080., 1.), None);
    }

    #[test]
    fn a_covered_window_that_missed_the_scale_is_too_large() {
        let (tv, usual) = (size(px(3840.), px(2160.)), size(px(1920.), px(1080.)));
        assert!(oversized(tv, 2., tv));
        assert!(!oversized(usual, 2., tv));
        assert!(!oversized(tv, 1., tv));
        assert!(!oversized(size(px(3072.), px(1728.)), 1.25, tv));
    }

    #[test]
    fn a_damaged_scale_is_not_put_back() {
        assert_eq!(scale_from("2\n"), Some(2.));
        for text in ["", "NaN", "0", "-1", "900", "two"] {
            assert_eq!(scale_from(text), None, "{text}");
        }
    }
}
