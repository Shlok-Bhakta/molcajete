//! Quick settings: a panel down the right side that the controller's home
//! button opens over whatever the home screen shows, like a TV's own quick
//! menu. The things worth changing from the couch without going into
//! Settings: the volume, mute, where the sound goes (a Bluetooth headset,
//! say), the sleep timer, turning the TV off (once it is paired, tv.rs) and
//! sleeping now. Settings itself is one row away.
//!
//! True black with a thin line around it; focus is a short coloured mark
//! and brighter words, as on the Settings page.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use gpui::{AnyElement, Context, Div, Window, div, hsla, prelude::*, px, rgb};

use super::{Event, Home, LAVENDER, MOVE_TIME, OVERLAY, RED, SUBTEXT, TEXT, clock, clock_at, corner, sleep};
use crate::{
    icons::{self, Button},
    input::Nav,
    motion::{self, Presence, ease},
    settings::{audio, power},
    sound::{self, Sound},
};

/// A second A on "Sleep now" within this long puts the machine to sleep.
const CONFIRM_TIME: Duration = Duration::from_secs(4);
/// A volume read sooner than this after a change here may be from before it.
const VOLUME_SETTLE: Duration = Duration::from_millis(1500);
/// What logind says about sleeping, as the panel learns it.
pub(super) const SLEEP_ASKING: u8 = 0;
const SLEEP_ON: u8 = 1;
pub(super) const SLEEP_OFF: u8 = 2;
const SLEEP_UNKNOWN: u8 = 3;
/// How often the sound is read again while the panel is up.
const AUDIO_EVERY: Duration = Duration::from_secs(3);
/// One press of left or right on the volume.
const VOLUME_STEP: f32 = 0.05;
pub(super) const WIDTH: f32 = 680.;
/// The longest a stopping video can hold off sleep.
const STOP_WAIT: Duration = Duration::from_secs(10);
/// The panel untouched for this long has been left open, not left in use.
const LEFT_OPEN: Duration = Duration::from_secs(10 * 60);

/// Whether the panel should hold back an update's restart: only while
/// someone may still be using it. It keeps nothing a restart would lose,
/// so one left open on an idle TV does not hold; left open for days, it
/// once kept every update from the TV for as long.
pub(super) fn holds_restart(open: bool, idle: Duration) -> bool {
    open && idle < LEFT_OPEN
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Row {
    Volume,
    Mute,
    Output,
    Timer,
    Settings,
    TurnOffTv,
    SleepNow,
}

impl Row {
    /// For `MOLCAJETE_PREVIEW_QUICK`.
    fn named(name: &str) -> Option<Row> {
        Some(match name {
            "volume" => Row::Volume,
            "mute" => Row::Mute,
            "output" => Row::Output,
            "sleep" | "timer" => Row::Timer,
            "settings" => Row::Settings,
            "tv" => Row::TurnOffTv,
            "sleepnow" => Row::SleepNow,
            _ => return None,
        })
    }
}

pub(super) struct Quick {
    row: Row,
    shown: Presence,
    moved_at: Instant,
    /// The sound, once read; None until then.
    audio: Option<audio::Audio>,
    /// Set when PipeWire could not be asked.
    no_audio: bool,
    volume_changed: Option<Instant>,
    /// When "Sleep now" was pressed once.
    confirm: Option<Instant>,
    /// The volume to set next, taken by a thread of its own, so holding a
    /// direction sends one change at a time instead of a pile of them.
    volume_wanted: Arc<Mutex<Option<f32>>>,
    alive: Arc<AtomicBool>,
    /// What logind says about sleeping (`SLEEP_ASKING`...): when it is off,
    /// Sleep now says so instead of offering it.
    sleep: Arc<AtomicU8>,
    /// A TV is paired and run from here: "Turn off TV" has a row.
    tv: bool,
    /// Opened over the Settings page.
    over_settings: bool,
}

impl Quick {
    fn rows(&self) -> Vec<Row> {
        let outputs = self.audio.as_ref().map_or(0, |audio| audio.outputs.len());
        let mut rows = vec![Row::Volume, Row::Mute];
        // Only worth a row when there is somewhere else for the sound to go.
        if outputs > 1 {
            rows.push(Row::Output);
        }
        rows.push(Row::Timer);
        // Opened over the Settings page, "All settings" would only close
        // it and open it again.
        if !self.over_settings {
            rows.push(Row::Settings);
        }
        if self.tv {
            rows.push(Row::TurnOffTv);
        }
        rows.push(Row::SleepNow);
        rows
    }

    pub(super) fn is_up(&self) -> bool {
        self.shown.up()
    }

    fn confirming(&self) -> bool {
        self.confirm.is_some_and(|at| at.elapsed() < CONFIRM_TIME)
    }
}

impl Drop for Quick {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
    }
}

impl Home {
    pub(super) fn quick_in_front(&self) -> bool {
        self.quick.as_ref().is_some_and(Quick::is_up)
    }

    /// The home button on the home screen: opens the panel, or closes it.
    pub(super) fn toggle_quick(&mut self, cx: &mut Context<Self>) {
        if self.quick_in_front() {
            self.close_quick();
        } else {
            self.open_quick(Row::Volume, cx);
        }
        cx.notify();
    }

    fn open_quick(&mut self, row: Row, cx: &mut Context<Self>) {
        self.last_input = Instant::now();
        sound::play(Sound::Select);
        let alive = Arc::new(AtomicBool::new(true));
        let volume_wanted = Arc::new(Mutex::new(None));
        {
            let (wanted, alive) = (volume_wanted.clone(), alive.clone());
            std::thread::spawn(move || volume_loop(wanted, alive));
        }
        self.read_quick_audio(alive.clone());
        // Kept on the home screen after the panel closes: a timer set before
        // the answer came must still know it at the end (`sleep_tick`).
        let sleep = self.sleep_answer.clone();
        {
            let sleep = sleep.clone();
            // Only the latest ask's answer counts.
            let asks = self.sleep_asks.clone();
            let ask = asks.fetch_add(1, Ordering::Relaxed) + 1;
            std::thread::spawn(move || {
                let answer = match power::sleep_allowed() {
                    Some(true) => SLEEP_ON,
                    Some(false) => SLEEP_OFF,
                    // Not known: offered as before, and a failure says so.
                    None => SLEEP_UNKNOWN,
                };
                if asks.load(Ordering::Relaxed) != ask {
                    return;
                }
                // A failed ask does not forget what logind said before.
                let _ = sleep.try_update(Ordering::Relaxed, Ordering::Relaxed, |was| {
                    (answer != SLEEP_UNKNOWN || was == SLEEP_ASKING).then_some(answer)
                });
            });
        }
        self.quick = Some(Quick {
            row,
            shown: Presence::entering_at(motion::ENTER, motion::LEAVE, Instant::now()),
            moved_at: Instant::now(),
            audio: None,
            no_audio: false,
            volume_changed: None,
            confirm: None,
            volume_wanted,
            alive,
            sleep,
            tv: crate::tv::paired(),
            over_settings: self.settings.is_some(),
        });
        // Frames while it slides in; the half-second repaint does the rest.
        cx.notify();
    }

    /// Closes the panel without a sound: nobody pressed anything.
    pub(super) fn put_quick_away(&mut self) {
        if let Some(quick) = self.quick.as_mut().filter(|quick| quick.is_up()) {
            quick.shown.hide_at(Instant::now());
            quick.alive.store(false, Ordering::Relaxed);
        }
    }

    fn close_quick(&mut self) {
        if self.quick.as_ref().is_some_and(|quick| quick.is_up()) {
            sound::play(Sound::Back);
        }
        self.put_quick_away();
    }

    /// For screenshots (`MOLCAJETE_PREVIEW_QUICK`): the panel open at a row
    /// ("sleep", "output"...), or at the volume.
    pub(super) fn preview_quick(&mut self, what: &str, cx: &mut Context<Self>) {
        self.open_quick(Row::named(what).unwrap_or(Row::Volume), cx);
    }

    /// Reads the sound now, then every few seconds until the panel closes:
    /// a headset that connects while it is up gets its row, and a volume
    /// changed elsewhere shows.
    fn read_quick_audio(&self, alive: Arc<AtomicBool>) {
        let events = self.events.clone();
        std::thread::spawn(move || {
            while alive.load(Ordering::Relaxed) {
                if events.unbounded_send(Event::QuickAudio(alive.clone(), audio::read())).is_err() {
                    return;
                }
                std::thread::sleep(AUDIO_EVERY);
            }
        });
    }

    pub(super) fn on_quick_audio(&mut self, panel: &Arc<AtomicBool>, audio: Result<audio::Audio, String>) {
        let Some(quick) = self.quick.as_mut().filter(|quick| Arc::ptr_eq(&quick.alive, panel) && quick.is_up()) else { return };
        let mut audio = match audio {
            Ok(audio) => audio,
            Err(error) => {
                eprintln!("molcajete: quick settings could not read the sound: {error}");
                quick.no_audio = quick.audio.is_none();
                return;
            }
        };
        // Just changed here: keep the volume as set, the read may be older.
        // Not when the sound went elsewhere: the new output has its own.
        let output = |audio: &audio::Audio| audio.outputs.iter().find(|output| output.default).map(|output| output.id);
        if let (Some(old), Some(at)) = (&quick.audio, quick.volume_changed)
            && at.elapsed() < VOLUME_SETTLE
            && output(old) == output(&audio)
        {
            audio.volume = old.volume;
            audio.muted = old.muted;
        }
        quick.audio = Some(audio);
        if !quick.rows().contains(&quick.row) {
            quick.row = Row::Timer;
        }
    }

    /// Every press while the panel is up.
    pub(super) fn quick_nav(&mut self, nav: Nav, cx: &mut Context<Self>) {
        self.last_input = Instant::now();
        let Some(quick) = self.quick.as_mut() else { return };
        let rows = quick.rows();
        // Focus on a row that is not shown (Sound to, before the outputs
        // are read) is on the first one: where its mark is drawn.
        if !rows.contains(&quick.row) {
            quick.row = rows[0];
        }
        let at = rows.iter().position(|row| *row == quick.row).unwrap_or(0);
        let now = Instant::now();
        match nav {
            Nav::Up | Nav::Down => {
                let to = if nav == Nav::Up { at.checked_sub(1) } else { (at + 1 < rows.len()).then_some(at + 1) };
                match to {
                    Some(to) => {
                        quick.row = rows[to];
                        quick.moved_at = now;
                        quick.confirm = None;
                        sound::play(Sound::Move);
                    }
                    None => sound::play(Sound::Bump),
                }
            }
            Nav::Back | Nav::HomeButton => self.close_quick(),
            Nav::Left | Nav::Right | Nav::Select => {
                let step: i32 = match nav {
                    Nav::Left => -1,
                    _ => 1,
                };
                let row = quick.row;
                match row {
                    Row::Volume if nav != Nav::Select => {
                        if let Some(audio) = quick.audio.as_mut() {
                            let Some(to) = next_volume(audio.volume, audio.muted, step) else {
                                sound::play(Sound::Bump);
                                cx.notify();
                                return;
                            };
                            // Turning it up means wanting to hear it.
                            if step > 0 && audio.muted {
                                audio.muted = false;
                                std::thread::spawn(|| audio::set_mute(false));
                            }
                            // Only a change is set: up while muted above 100
                            // unmutes and leaves the volume where it was.
                            if to != audio.volume {
                                audio.volume = to;
                                *quick.volume_wanted.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(to);
                            }
                            quick.volume_changed = Some(now);
                            sound::play(Sound::Move);
                        }
                    }
                    Row::Mute => {
                        if let Some(audio) = quick.audio.as_mut() {
                            audio.muted = !audio.muted;
                            let muted = audio.muted;
                            quick.volume_changed = Some(now);
                            std::thread::spawn(move || audio::set_mute(muted));
                            sound::play(Sound::Select);
                        }
                    }
                    Row::Output => {
                        if let Some(audio) = quick.audio.as_mut()
                            && let Some(id) = switch_output(&mut audio.outputs, step)
                        {
                            // The new output's own volume comes back with the read.
                            quick.volume_changed = None;
                            let (events, panel) = (self.events.clone(), quick.alive.clone());
                            std::thread::spawn(move || {
                                let _ = audio::set_default(id);
                                // The volume is the new output's own.
                                let _ = events.unbounded_send(Event::QuickAudio(panel, audio::read()));
                            });
                            sound::play(Sound::Select);
                        }
                    }
                    Row::Timer => {
                        let count = sleep::CHOICES.len() as i32;
                        let current = self.sleep.choice() as i32;
                        // A goes round; left and right stop at the ends.
                        // A and a fresh press go round; a held one stops at the end.
                        let next = crate::input::cycle(current as usize, count as usize, nav != Nav::Left, self.repeating && nav != Nav::Select) as i32;
                        // On a machine that may not sleep, a timer would only
                        // stop the video and then fail: any press turns a
                        // running one off, and none turns one on.
                        let sleep_off = quick.sleep.load(Ordering::Relaxed) == SLEEP_OFF;
                        let next = if sleep_off { 0 } else { next };
                        if next == current {
                            sound::play(Sound::Bump);
                        } else {
                            self.sleep.choose(next as usize, now);
                            sound::play(Sound::Move);
                        }
                    }
                    Row::Settings if nav == Nav::Select => {
                        self.close_quick();
                        self.open_settings(cx);
                    }
                    Row::TurnOffTv if nav == Nav::Select => {
                        sound::play(Sound::Select);
                        self.put_quick_away();
                        crate::tv::ask(crate::tv::Ask::TurnOff(None));
                    }
                    Row::SleepNow if nav == Nav::Select => {
                        let sleep = quick.sleep.load(Ordering::Relaxed);
                        // Off, or still being asked when the second A comes:
                        // stopping a video for a sleep that may not come.
                        if sleep == SLEEP_OFF || (sleep == SLEEP_ASKING && quick.confirming()) {
                            sound::play(Sound::Bump);
                        } else if quick.confirming() {
                            self.close_quick();
                            self.go_to_sleep(cx);
                        } else {
                            quick.confirm = Some(now);
                            sound::play(Sound::Select);
                        }
                    }
                    _ => sound::play(Sound::Bump),
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// Stops the video, so Jellyfin keeps its place and nothing plays on
    /// after waking, then sleeps.
    pub(super) fn go_to_sleep(&mut self, cx: &mut Context<Self>) {
        if self.player.is_some() {
            // Sleeps once its last position has reached Jellyfin (the
            // playback's Stopped), or after `STOP_WAIT` if that never comes.
            self.sleep_after_stop = Some((self.playback, Instant::now() + STOP_WAIT));
            crate::jellyfin::stop_player();
            self.close_player(cx);
        } else {
            self.suspend();
        }
    }

    pub(super) fn quick_view(&mut self, window: &mut Window, k: f32, dx: f32, dy: f32) -> Option<AnyElement> {
        let now = Instant::now();
        let quick = self.quick.as_ref()?;
        if quick.shown.gone_at(now) {
            self.quick = None;
            return None;
        }
        let shown = quick.shown.value_at(now);
        if quick.shown.moving_at(now) || ease(quick.moved_at, MOVE_TIME) < 1. {
            window.request_animation_frame();
        }
        let u = |x: f32| px(x * k);
        let moved = ease(quick.moved_at, MOVE_TIME);
        let rows = quick.rows();
        let focus = if rows.contains(&quick.row) { quick.row } else { rows[0] };
        let row_views: Vec<Div> = rows.iter().map(|row| self.quick_row(*row, *row == focus, moved, k)).collect();

        let status = &self.status;
        let header = div()
            .flex()
            .flex_col()
            .gap(u(14.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_end()
                    .child(div().text_size(u(52.)).text_color(rgb(TEXT)).child("Quick settings"))
                    .child(div().text_size(u(40.)).text_color(rgb(SUBTEXT)).child(clock())),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(u(26.))
                    .child(corner::link_view(&status.link, k, true))
                    .children(status.pads.iter().map(|pad| corner::pad_view(pad, k))),
            );
        let panel = div()
            .absolute()
            .top(u(64. + dy))
            .right(u(72. - dx - (1. - shown) * 80.))
            .w(u(WIDTH))
            .h(u(952.))
            .px(u(56.))
            .py(u(48.))
            .flex()
            .flex_col()
            .justify_between()
            .rounded(u(28.))
            .bg(hsla(0., 0., 0., 1.))
            .border_2()
            .border_color(hsla(0., 0., 1., 0.16))
            .opacity(shown)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(u(40.))
                    .child(header)
                    .child(div().flex().flex_col().gap(u(10.)).children(row_views)),
            )
            .child(icons::line([Button::B.into(), "or".into(), Button::Home.into(), "to close".into()], u(26.), rgb(OVERLAY)));
        // The screen behind steps back while the panel is up.
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .bg(hsla(0., 0., 0., 0.45 * shown))
                .child(panel)
                .into_any_element(),
        )
    }

    fn quick_row(&self, row: Row, focused: bool, moved: f32, k: f32) -> Div {
        let u = |x: f32| px(x * k);
        let quick = self.quick.as_ref().expect("the panel is open");
        let sleep_off = quick.sleep.load(Ordering::Relaxed) == SLEEP_OFF;
        let hue = LAVENDER;
        let words = if focused { rgb(TEXT) } else { rgb(TEXT).opacity(0.66) };
        let tone = if focused { rgb(hue) } else { rgb(TEXT).opacity(0.6) };
        let text = |text: String| div().text_size(u(34.)).text_color(tone).child(text);
        let arrows = |value: String| if focused { format!("‹  {value}  ›") } else { value };
        let audio = quick.audio.as_ref();
        let waiting = || text(if quick.no_audio { "Not available".into() } else { "…".into() });
        let (label, sub, right): (&str, Option<String>, Div) = match row {
            Row::Volume => (
                "Volume",
                None,
                match audio {
                    Some(audio) => div()
                        .flex()
                        .items_center()
                        .gap(u(18.))
                        .child(meter(if audio.muted { 0. } else { audio.volume }, hue, focused, k))
                        .child(div().w(u(56.)).flex().justify_end().child(text(format!("{:.0}", audio.volume * 100.)))),
                    None => waiting(),
                },
            ),
            Row::Mute => ("Mute", None, match audio {
                Some(audio) => switch(audio.muted, hue, k),
                None => waiting(),
            }),
            Row::Output => {
                let name = audio
                    .and_then(|audio| audio.outputs.iter().find(|output| output.default))
                    .map_or_else(|| "–".to_string(), |output| audio::friendly(&output.name));
                // A long name (a headset's own) is cut short between its
                // arrows rather than pushed out of the panel.
                let arrow = |mark: &'static str| focused.then(|| div().flex_none().child(mark));
                let value = div()
                    .flex()
                    .items_center()
                    .gap(u(14.))
                    .min_w_0()
                    .text_size(u(34.))
                    .text_color(tone)
                    .children(arrow("‹"))
                    .child(div().min_w_0().truncate().child(name))
                    .children(arrow("›"));
                ("Sound to", None, value)
            }
            Row::Timer if sleep_off && self.sleep.choice() == 0 => {
                ("Sleep timer", Some("This machine's settings don't allow sleep".to_string()), text("Off".into()))
            }
            Row::Timer => {
                let now = Instant::now();
                let sub = self.sleep.left(now).map(|left| {
                    let unix = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) + left.as_secs();
                    format!("Sleeps at {} · {} left", clock_at(unix as i64), sleep::left_words(left))
                });
                ("Sleep timer", sub, text(arrows(sleep::choice_words(self.sleep.choice()))))
            }
            Row::Settings => ("All settings", None, text(if focused { "›".into() } else { String::new() })),
            Row::TurnOffTv => ("Turn off TV", None, text(if focused { "›".into() } else { String::new() })),
            Row::SleepNow if sleep_off => {
                ("Sleep now", Some("This machine's settings don't allow it".to_string()), text("Off".into()))
            }
            Row::SleepNow => {
                ("Sleep now", None, text(if focused { "›".into() } else { String::new() }))
            }
        };
        // A press before logind answered may have started the confirmation:
        // with sleep off it is not shown.
        let confirming = row == Row::SleepNow && quick.confirming() && !sleep_off;
        let label_color = if confirming { rgb(RED) } else { words };
        let grow = if focused { moved } else { 0. };
        // "Press (A) again to sleep" under Sleep now, with the button drawn.
        let confirm = confirming
            .then(|| icons::line(["Press".into(), Button::A.into(), "again to sleep".into()], u(26.), rgb(TEXT).opacity(0.5)));
        let height = if sub.is_some() || confirm.is_some() { 112. } else { 84. };
        div()
            .relative()
            .h(u(height))
            .flex()
            .items_center()
            .justify_between()
            .gap(u(24.))
            .child(div().absolute().left(u(-36.)).top(u(height / 2. - 5.)).w(u(22. * grow)).h(u(10.)).rounded(u(5.)).bg(rgb(hue)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .child(div().text_size(u(40.)).text_color(label_color).child(label))
                    .children(sub.map(|sub| div().text_size(u(26.)).text_color(rgb(TEXT).opacity(0.5)).child(sub)))
                    .children(confirm),
            )
            .child(div().min_w_0().child(right))
    }
}

impl Home {
    /// Puts the machine to sleep, off the interface thread. If it cannot
    /// (this machine's configuration can forbid sleep), a notice says so.
    pub(super) fn suspend(&self) {
        let events = self.events.clone();
        std::thread::spawn(move || {
            if let Err(error) = power::sleep() {
                eprintln!("molcajete: could not sleep: {error}");
                let _ = events.unbounded_send(Event::SleepFailed(sleep_failure(&error)));
            }
        });
    }
}

/// Why sleep did not happen, in words for the TV.
fn sleep_failure(error: &str) -> String {
    let lower = error.to_lowercase();
    if ["not supported", "disabled", "denied", "not allowed", "inhibit"].iter().any(|word| lower.contains(word)) {
        "This machine's settings don't allow it".into()
    } else {
        error.to_string()
    }
}

/// One step of the volume from `volume`, landing on a multiple of the step.
fn step_volume(volume: f32, step: i32) -> f32 {
    (((volume + VOLUME_STEP * step as f32) / VOLUME_STEP).round() * VOLUME_STEP).clamp(0., 1.)
}

/// The volume one press of `step` gives, or `None` at either end, where it
/// changes nothing, as on the Settings page's slider. Up at the top still
/// counts when muted: turning it up unmutes.
fn next_volume(volume: f32, muted: bool, step: i32) -> Option<f32> {
    // Set above 100 elsewhere: up is already at the top (and keeps it).
    if step > 0 && volume >= 1. {
        return muted.then_some(volume);
    }
    let to = step_volume(volume, step);
    (to != volume || (step > 0 && muted)).then_some(to)
}

/// Makes the output `step` along from the default one (going round) the
/// default, and returns its id; none when there are no outputs.
fn switch_output(outputs: &mut [audio::Output], step: i32) -> Option<u32> {
    if outputs.is_empty() {
        return None;
    }
    let count = outputs.len() as i32;
    let current = outputs.iter().position(|output| output.default).unwrap_or(0) as i32;
    let next = (current + step).rem_euclid(count) as usize;
    for (index, output) in outputs.iter_mut().enumerate() {
        output.default = index == next;
    }
    Some(outputs[next].id)
}

/// A thin track, filled as far as `value` (0 to 1).
fn meter(value: f32, hue: u32, focused: bool, k: f32) -> Div {
    let u = |x: f32| px(x * k);
    div()
        .w(u(220.))
        .h(u(12.))
        .rounded(u(6.))
        .bg(rgb(TEXT).opacity(0.14))
        .overflow_hidden()
        .child(div().h_full().w(u(220. * value.clamp(0., 1.))).rounded(u(6.)).bg(rgb(hue).opacity(if focused { 0.95 } else { 0.6 })))
}

/// An on/off switch: a thin ring with a dot that sits right when on.
fn switch(on: bool, hue: u32, k: f32) -> Div {
    let u = |x: f32| px(x * k);
    let tone = if on { rgb(hue) } else { rgb(TEXT).opacity(0.4) };
    div()
        .relative()
        .w(u(72.))
        .h(u(40.))
        .rounded(u(20.))
        .border_2()
        .border_color(tone)
        .child(div().absolute().top(u(7.)).left(u(if on { 38. } else { 8. })).size(u(22.)).rounded_full().bg(tone))
}

/// Sets the volume to the latest wanted until the panel closes.
fn volume_loop(wanted: Arc<Mutex<Option<f32>>>, alive: Arc<AtomicBool>) {
    loop {
        let next = wanted.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
        match next {
            Some(volume) => {
                let _ = audio::set_volume(volume);
            }
            // Only once nothing is left to set: a change made just before
            // closing still lands.
            None if !alive.load(Ordering::Relaxed) => return,
            None => std::thread::sleep(Duration::from_millis(40)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_update_waits_for_the_panel_only_while_it_is_in_use() {
        // Closed: nothing to wait for.
        assert!(!holds_restart(false, Duration::ZERO));
        // Open and just used: the restart waits.
        assert!(holds_restart(true, Duration::from_secs(5)));
        assert!(holds_restart(true, LEFT_OPEN - Duration::from_secs(1)));
        // Left open on an idle TV: it does not.
        assert!(!holds_restart(true, LEFT_OPEN));
        assert!(!holds_restart(true, Duration::from_secs(3 * 24 * 3600)));
    }

    #[test]
    fn why_sleep_failed() {
        assert_eq!(sleep_failure("Call to Suspend failed: Sleep verb \"suspend\" not supported"), "This machine's settings don't allow it");
        assert_eq!(sleep_failure("Call to Suspend failed: Access denied"), "This machine's settings don't allow it");
        assert_eq!(sleep_failure("systemctl: No such file or directory (os error 2)"), "systemctl: No such file or directory (os error 2)");
    }

    #[test]
    fn volume_steps_by_five_within_range() {
        assert!((step_volume(0.42, 1) - 0.45).abs() < 1e-6);
        assert!((step_volume(0.45, -1) - 0.40).abs() < 1e-6);
        assert_eq!(step_volume(0.98, 1), 1.);
        assert_eq!(step_volume(0.02, -1), 0.);
    }

    #[test]
    fn the_ends_change_nothing() {
        assert_eq!(next_volume(1., false, 1), None);
        assert_eq!(next_volume(0., false, -1), None);
        assert_eq!(next_volume(0., true, -1), None);
        // Up at the top while muted unmutes.
        assert_eq!(next_volume(1., true, 1), Some(1.));
        assert_eq!(next_volume(0.5, false, 1), Some(0.55));
        // Above 100 (set elsewhere): up stays put, down comes back to 100.
        assert_eq!(next_volume(1.2, false, 1), None);
        assert_eq!(next_volume(1.2, true, 1), Some(1.2));
        assert_eq!(next_volume(1.2, false, -1), Some(1.));
    }

    #[test]
    fn outputs_go_round() {
        let output = |id, default| audio::Output { id, name: format!("out {id}"), default };
        let mut outputs = vec![output(79, true), output(81, false), output(90, false)];
        assert_eq!(switch_output(&mut outputs, 1), Some(81));
        assert!(outputs[1].default && !outputs[0].default);
        assert_eq!(switch_output(&mut outputs, -1), Some(79));
        assert_eq!(switch_output(&mut outputs, -1), Some(90));
        assert_eq!(switch_output(&mut [], 1), None);
        assert_eq!(outputs.iter().filter(|output| output.default).count(), 1);
    }
}
