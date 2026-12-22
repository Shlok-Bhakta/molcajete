//! What the home screen shows over a game or an app: quick settings
//! (Select + Home), the volume as it changes (Select with up or down), and
//! notices (a controller running low, a game downloaded, sleep in a
//! minute), and the shade over a screen nobody is at (rest.rs). All are
//! drawn in one see-through layer above every window, open only while there
//! is something on it, that never takes the keyboard and lets every click
//! through, but for quick settings' own over an app. The controllers are the
//! panel's while it is up (`sync_pads`), so nothing pressed there reaches
//! the game.

use super::{quick::Quick, *};
use crate::settings::audio;
use std::sync::Mutex;

/// How long the volume stays up after the last press.
const LEVEL_FOR: Duration = Duration::from_millis(1600);
/// A level read longer ago than this is read again before it is changed:
/// it may have been changed elsewhere since.
const LEVEL_FRESH: Duration = Duration::from_secs(4);

/// The volume as Select with up or down changes it, shown for a moment.
pub(super) struct Level {
    /// The output, its volume and whether it is muted, once read.
    now: Option<(Option<u32>, f32, bool)>,
    /// PipeWire could not be asked.
    failed: bool,
    /// Presses made before it was read, up less down.
    waiting: i32,
    /// Mute was pressed too.
    flip: bool,
    changed: Instant,
    shown: Presence,
    /// The volume to set next (`quick::volume_loop`).
    wanted: Arc<Mutex<Option<audio::OutputLevel>>>,
    pub(super) alive: Arc<AtomicBool>,
}

impl Drop for Level {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
    }
}

/// The volume and mute `steps` presses from these: up means wanting to hear
/// it, so it unmutes. None when nothing changes.
fn stepped(volume: f32, muted: bool, steps: i32) -> Option<(f32, bool)> {
    let (mut at, mut quiet) = (volume, muted);
    for _ in 0..steps.unsigned_abs() {
        if let Some(to) = quick::next_volume(at, quiet, steps.signum()) {
            at = to;
            quiet = quiet && steps < 0;
        }
    }
    ((at, quiet) != (volume, muted)).then_some((at, quiet))
}

/// The layer's window: draws the home screen's panel and level in it.
pub(super) struct OverView {
    home: Entity<Home>,
    /// It takes the pointer: with quick settings up, and over a screen nobody
    /// is at, so that it can be hidden, and the click that wakes the screen
    /// goes no further.
    shut: bool,
}

impl Render for OverView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let k = f32::from(window.viewport_size().width) / 1920.;
        let (resting, falling) = self.home.read(cx).rest.falls();
        let shut = resting || self.home.read(cx).quick_takes_mouse();
        if shut != self.shut {
            self.shut = shut;
            if shut { window.set_input_region(None) } else { cursor::click_through(window) }
        }
        // The compositor says the pointer is over it a moment later: asked
        // with every frame until the screen is as dark as it gets.
        if falling {
            cursor::hide_pointer(window, cx);
        }
        let (quick, level, notice, rest) = self.home.update(cx, |home, cx| {
            if shut && !resting {
                home.hide_pointer(window, cx);
            }
            let quick = if home.quick_layered() { home.quick_view(window, k, 0., 0.) } else { None };
            let notice = if home.notice_over() { home.notice_view(window, k, 0., 0.) } else { None };
            (quick, home.level_view(window, k), notice, home.rest_view(window, k))
        });
        if quick.is_none() && level.is_none() && notice.is_none() && rest.is_none() {
            // Faded away: the layer goes, unless something came meanwhile.
            let home = self.home.clone();
            window.defer(cx, move |window, cx| {
                let done = home.update(cx, |home, _| !home.over_wanted() && home.over.take().is_some());
                if done {
                    window.remove_window();
                }
            });
        }
        let mouse = (shut && !resting).then(|| Home::mouse(self.home.clone()));
        div().size_full().font_family("Patrick Hand").children(mouse).children(quick).children(notice).children(level).children(rest)
    }
}

impl Home {
    /// Whether quick settings is up over something else, not on the home
    /// screen itself.
    pub(super) fn quick_over(&self) -> bool {
        self.quick.as_ref().is_some_and(Quick::is_over)
    }

    /// Whether it is drawn on the layer over every window: then, and on the
    /// home screen while a small video is over that.
    pub(super) fn quick_layered(&self) -> bool {
        self.quick.as_ref().is_some_and(|quick| quick.is_over() || quick.raised)
    }

    /// Whether a mouse is the panel's while it is up there. Not over a game,
    /// which may have taken hold of it.
    fn quick_takes_mouse(&self) -> bool {
        self.quick_layered() && self.quick_in_front() && !self.screen.active.as_ref().is_some_and(windows::is_game)
    }

    /// Whether a notice is up over a game or an app. Not over a video of
    /// ours, whose controls say what matters, nor one said on the home
    /// screen just before something opened.
    pub(super) fn notice_over(&self) -> bool {
        self.notice.as_ref().is_some_and(|notice| notice.over) && !self.screen.home_in_front() && !self.screen.player_in_front()
    }

    fn over_wanted(&self) -> bool {
        self.quick_layered() || self.level.is_some() || self.notice_over() || self.rest.shows()
    }

    /// Opens the layer if there is something to show on it. It closes
    /// itself once that has faded away.
    pub(super) fn sync_over(&mut self, cx: &mut Context<Self>) {
        // Closed by the compositor (its screen went away): made again.
        if self.over.is_some_and(|handle| handle.update(cx, |_, _, _| ()).is_err()) {
            self.over = None;
        }
        if self.over.is_some() || self.over_opening || !self.over_wanted() {
            return;
        }
        // A window is drawn as it opens, and drawing this one reads the home
        // screen, busy here: once it is free.
        self.over_opening = true;
        let (home, screen) = (cx.entity(), self.screen(cx));
        cx.defer(move |cx| {
            let view = home.clone();
            let opened = cx.open_window(cursor::whole_options("molcajete-over", screen), |window, cx| {
                cursor::click_through(window);
                cx.new(|cx| {
                    cx.observe(&view, |_, _, cx| cx.notify()).detach();
                    OverView { home: view, shut: false }
                })
            });
            home.update(cx, |home, _| {
                home.over_opening = false;
                match opened {
                    Ok(handle) => home.over = Some(handle),
                    Err(error) => {
                        // Not left holding the pads with nothing to show for it.
                        eprintln!("molcajete: nothing can be shown over apps: {error}");
                        home.quick = None;
                        home.level = None;
                        home.cannot_rest();
                    }
                }
                home.sync_pads();
            });
        });
    }

    /// Select with up or down: the volume a step up or down, wherever.
    pub(super) fn step_volume(&mut self, up: bool, cx: &mut Context<Self>) {
        self.change_level(if up { 1 } else { -1 }, cx);
    }

    /// A keyboard's mute key: muted, or not any more, wherever.
    pub(super) fn mute(&mut self, cx: &mut Context<Self>) {
        if self.quick_in_front() { self.quick_mute(cx) } else { self.change_level(0, cx) }
    }

    /// `step` up or down, or 0 for mute.
    fn change_level(&mut self, step: i32, cx: &mut Context<Self>) {
        let now = Instant::now();
        let fresh = self.level.as_ref().is_some_and(|level| level.changed.elapsed() < LEVEL_FRESH && !level.failed);
        if !fresh {
            let alive = Arc::new(AtomicBool::new(true));
            let wanted = Arc::new(Mutex::new(None));
            {
                let (wanted, alive) = (wanted.clone(), alive.clone());
                std::thread::spawn(move || {
                    quick::volume_loop(wanted, alive, |(of, volume): audio::OutputLevel| {
                        let _ = audio::set_volume(of, volume);
                    })
                });
            }
            let (events, asked) = (self.events.clone(), alive.clone());
            std::thread::spawn(move || {
                let _ = events.unbounded_send(Event::Level(asked, audio::read()));
            });
            self.level = Some(Level {
                now: None,
                failed: false,
                waiting: 0,
                flip: false,
                changed: now,
                shown: Presence::entering_at(motion::ENTER, motion::LEAVE, now),
                wanted,
                alive,
            });
        }
        if let Some(level) = &mut self.level {
            level.waiting += step;
            level.flip ^= step == 0;
            level.changed = now;
            level.shown.show_at(now);
        }
        self.apply_level();
        self.sync_over(cx);
        // Wakes it to fade once it has been up long enough.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LEVEL_FOR).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
        cx.notify();
    }

    /// Quick settings comes up over it, with a level of its own.
    pub(super) fn hide_level(&mut self) {
        if let Some(level) = &mut self.level {
            level.shown.hide_at(Instant::now());
        }
    }

    /// The level asked for by `step_volume` has been read.
    pub(super) fn on_level(&mut self, asked: &Arc<AtomicBool>, read: Result<audio::Audio, String>) {
        let Some(level) = self.level.as_mut().filter(|level| Arc::ptr_eq(&level.alive, asked)) else { return };
        match read {
            Ok(audio) => level.now = Some((audio.volume_of, audio.volume, audio.muted)),
            Err(error) => {
                eprintln!("molcajete: could not read the volume: {error}");
                level.failed = true;
            }
        }
        self.apply_level();
    }

    /// Sets the presses made so far, once the level they start from is known.
    fn apply_level(&mut self) {
        let Some(level) = &mut self.level else { return };
        let Some((of, volume, muted)) = level.now else { return };
        if std::mem::take(&mut level.flip) {
            level.now = Some((of, volume, !muted));
            std::thread::spawn(move || audio::set_mute(of, !muted));
            return self.apply_level();
        }
        let steps = std::mem::take(&mut level.waiting);
        if steps == 0 {
            return;
        }
        let Some((to, quiet)) = stepped(volume, muted, steps) else { return sound::play(Sound::Bump) };
        level.now = Some((of, to, quiet));
        if quiet != muted {
            std::thread::spawn(move || audio::set_mute(of, quiet));
        }
        if to != volume {
            *level.wanted.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((of, to));
        }
        // Heard at the level it now has, near enough.
        sound::play(Sound::Move);
    }

    /// The volume, small, where quick settings has its own.
    fn level_view(&mut self, window: &mut Window, k: f32) -> Option<gpui::AnyElement> {
        let now = Instant::now();
        let level = self.level.as_mut()?;
        if level.changed.elapsed() >= LEVEL_FOR && level.shown.up() {
            level.shown.hide_at(now);
        }
        if level.shown.gone_at(now) {
            self.level = None;
            return None;
        }
        if level.shown.moving_at(now) {
            window.request_animation_frame();
        }
        let shown = level.shown.value_at(now);
        let u = |x: f32| px(x * k);
        let (volume, muted) = level.now.map_or((0., false), |(_, volume, muted)| (volume, muted));
        let words = match (level.now, level.failed) {
            (Some(_), _) => format!("{:.0}", volume * 100.),
            (None, true) => "–".into(),
            (None, false) => String::new(),
        };
        let icon = if muted { icons::Icon::VolumeOff } else { icons::Icon::Volume };
        Some(
            div()
                .absolute()
                .top(u(64.))
                .right(u(72. - (1. - shown) * 60.))
                .flex()
                .items_center()
                .gap(u(22.))
                .px(u(30.))
                .py(u(13.))
                .rounded(u(24.))
                .bg(hsla(0., 0., 0., 0.92))
                .border_2()
                .border_color(hsla(0., 0., 1., 0.16))
                .opacity(shown)
                .child(icons::icon(icon, u(38.), rgb(TEXT)))
                .child(quick::meter(if muted { 0. } else { volume }, LAVENDER, true, k))
                .child(div().w(u(56.)).flex().justify_end().text_size(u(34.)).text_color(rgb(TEXT)).child(words))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presses_made_before_the_volume_is_known_all_count() {
        let near = |got: Option<(f32, bool)>, want: (f32, bool)| {
            let got = got.expect("a change");
            assert!((got.0 - want.0).abs() < 1e-6 && got.1 == want.1, "{got:?} {want:?}");
        };
        near(stepped(0.5, false, 3), (0.65, false));
        near(stepped(0.5, false, -2), (0.40, false));
        // Up unmutes; down leaves it muted.
        near(stepped(0.5, true, 1), (0.55, false));
        near(stepped(0.5, true, -1), (0.45, true));
        near(stepped(1., true, 1), (1., false));
        // At the ends, or as many up as down: nothing.
        assert_eq!(stepped(1., false, 2), None);
        assert_eq!(stepped(0., false, -1), None);
        assert_eq!(stepped(0.5, false, 0), None);
        near(stepped(0.95, false, 4), (1., false));
    }
}
