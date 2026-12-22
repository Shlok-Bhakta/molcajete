//! Who is talking on Discord, in the top left corner over a game, an app or
//! a video, as the overlay of Discord's desktop app shows it. Only while
//! Discord is in a call (discord/voice.rs), and not over the home screen or
//! Discord itself. Quick settings chooses how much: nothing, whoever is
//! talking, or everyone in the call.
//!
//! It is a small see-through window of its own that stays up for as long as
//! the call can be seen, drawing nothing while nobody talks, so a word said
//! never waits for a window to open. It takes no keys and no clicks.

use super::*;
use crate::discord::voice::{Call, Person};
use gpui::{AnyElement, ObjectFit, img};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::PathBuf};

/// Someone who stops talking stays this long: people pause between words.
const LINGER: Duration = Duration::from_millis(1200);
/// How soon the ring round someone's picture comes and goes.
const LIGHT: Duration = Duration::from_millis(120);
/// The most people shown at once; the rest are counted.
const FIT: usize = 8;
/// One person's height, and the gap to the next, at 1080p.
const TALL: f32 = 60.;
const GAP: f32 = 10.;
/// The window's place and size, at 1080p.
const EDGE: f32 = 40.;
const WIDE: f32 = 440.;
const HIGH: f32 = (TALL + GAP) * (FIT as f32 + 1.);
/// How bright someone silent is, with everyone shown.
const QUIET: f32 = 0.5;
/// Behind the first letter of a name that has no picture.
const HUES: [u32; 6] = [0x89b4fa, 0xcba6f7, 0xfab387, 0x94e2d5, 0xf5c2e7, 0xf9e2af];

/// How much of a call is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Show {
    Off,
    #[default]
    Talking,
    Everyone,
}

impl Show {
    pub const ALL: [Show; 3] = [Show::Off, Show::Talking, Show::Everyone];

    /// Its name in quick settings, and what that means.
    pub fn words(self) -> (&'static str, &'static str) {
        match self {
            Show::Off => ("Off", "Nothing is shown over games"),
            Show::Talking => ("As they talk", "Shown over games and videos"),
            Show::Everyone => ("Everyone", "Shown over games and videos"),
        }
    }
}

/// The call, and the window it is shown in.
#[derive(Default)]
pub(super) struct Talking {
    pub(super) call: Option<Call>,
    pub(super) show: Show,
    pub(super) window: Option<WindowHandle<TalkingView>>,
    opening: bool,
}

impl Talking {
    /// Showing as much as was last chosen.
    pub(super) fn saved() -> Self {
        Talking { show: crate::settings::prefs::load().talking, ..Talking::default() }
    }
}

/// Someone on the list, or on their way in or out of it.
struct Shown {
    person: Person,
    /// Still in the call.
    here: bool,
    /// When they were last heard.
    spoke: Option<Instant>,
    lit: Tween,
    shown: Presence,
}

impl Shown {
    fn wanted(&self, show: Show, now: Instant) -> bool {
        let heard = self.person.talking || self.spoke.is_some_and(|at| now.saturating_duration_since(at) < LINGER);
        self.here && (show == Show::Everyone || (show == Show::Talking && heard))
    }
}

/// Who is on the list and how it changes, apart from how it looks.
#[derive(Default)]
struct List {
    show: Show,
    people: Vec<Shown>,
}

impl List {
    /// The call as it is now.
    fn set(&mut self, call: Option<&Call>, show: Show, now: Instant) {
        let turned = std::mem::replace(&mut self.show, show) != show;
        let call = call.map_or(&[][..], |call| &call.people);
        for old in &mut self.people {
            old.here = false;
            // Whoever has gone is not left lit on the way out.
            old.lit.set_at(0., now);
        }
        for person in call {
            let at = self.people.iter().position(|old| old.person.id == person.id).unwrap_or_else(|| {
                self.people.push(Shown {
                    person: person.clone(),
                    here: true,
                    spoke: None,
                    lit: Tween::new(0., LIGHT),
                    shown: Presence::hidden(motion::ENTER, motion::LEAVE),
                });
                self.people.len() - 1
            });
            let old = &mut self.people[at];
            if person.talking || old.person.talking {
                old.spoke = Some(now);
            }
            old.here = true;
            old.lit.set_at(if person.talking { 1. } else { 0. }, now);
            old.person = person.clone();
        }
        // Everyone is in the call's order. Those talking are in the order
        // they began, so nobody jumps about as others join in.
        if show == Show::Everyone {
            self.people.sort_by_key(|old| call.iter().position(|person| person.id == old.person.id).unwrap_or(usize::MAX));
        } else if turned {
            self.people.sort_by_key(|old| old.spoke.is_none());
        }
        self.settle(now);
    }

    /// Lets in whoever is wanted and sends away whoever is not.
    fn settle(&mut self, now: Instant) {
        let show = self.show;
        for at in 0..self.people.len() {
            let wanted = self.people[at].wanted(show, now);
            // Heard again after being away: after those already there.
            let back = wanted && show == Show::Talking && self.people[at].shown.gone_at(now);
            self.people[at].shown.set_at(wanted, now);
            if back {
                let last = self.people[at..].iter().rposition(|old| old.shown.up()).map_or(at, |after| at + after);
                self.people[at..=last].rotate_left(1);
            }
        }
        self.people.retain(|old| old.here || !old.shown.gone_at(now));
    }

    fn moving(&self, now: Instant) -> bool {
        self.people.iter().any(|old| old.shown.moving_at(now) || old.lit.moving_at(now))
    }

    fn seen(&self, now: Instant) -> impl Iterator<Item = &Shown> {
        self.people.iter().filter(move |old| !old.shown.gone_at(now))
    }
}

pub(super) struct TalkingView {
    list: List,
    /// People's pictures by file name, once looked for; None for one that
    /// is not here (yet).
    pictures: HashMap<String, Option<PathBuf>>,
}

impl TalkingView {
    fn new(call: Option<&Call>, show: Show, cx: &mut Context<Self>) -> Self {
        let mut view = TalkingView { list: List::default(), pictures: HashMap::new() };
        view.set(call, show, cx);
        view
    }

    fn set(&mut self, call: Option<&Call>, show: Show, cx: &mut Context<Self>) {
        self.list.set(call, show, Instant::now());
        for (file, from) in call.iter().flat_map(|call| &call.people).filter_map(Person::picture) {
            if self.pictures.contains_key(&file) {
                continue;
            }
            let here = crate::discord::picture_here(&file);
            let fetch = here.is_none();
            self.pictures.insert(file.clone(), here);
            if fetch {
                cx.spawn(async move |this, cx| {
                    let name = file.clone();
                    let picture = cx.background_executor().spawn(async move { crate::discord::fetch_picture(&name, &from) }).await;
                    let _ = this.update(cx, |view, cx| {
                        view.pictures.insert(file, picture);
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        // Whoever just stopped goes once they have been quiet a while.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LINGER + Duration::from_millis(20)).await;
            let _ = this.update(cx, |view, cx| {
                view.list.settle(Instant::now());
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn person(&self, old: &Shown, k: f32, now: Instant) -> AnyElement {
        let u = |x: f32| px(x * k);
        let person = &old.person;
        let (shown, lit) = (old.shown.value_at(now), old.lit.value_at(now));
        let picture = person.picture().and_then(|(file, _)| self.pictures.get(&file).cloned().flatten());
        let face = match picture {
            Some(path) => img(path).size_full().rounded_full().object_fit(ObjectFit::Cover).into_any_element(),
            None => {
                let hue = HUES[person.id.bytes().map(usize::from).sum::<usize>() % HUES.len()];
                let letter: String = person.name.chars().find(|c| c.is_alphanumeric()).unwrap_or('?').to_uppercase().collect();
                div()
                    .size_full()
                    .rounded_full()
                    .bg(rgb(hue))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(u(30.))
                    .text_color(rgb(0x11111b))
                    .child(letter)
                    .into_any_element()
            }
        };
        let quiet = match (person.deaf, person.muted) {
            (true, _) => Some(icons::Icon::HeadphonesOff),
            (_, true) => Some(icons::Icon::MicOff),
            _ => None,
        };
        let bright = if self.list.show == Show::Everyone { QUIET + (1. - QUIET) * lit } else { 1. };
        // Closes up as it goes, so those under it glide into its place.
        div()
            .h(u((TALL + GAP) * shown))
            .flex_none()
            .child(
                div()
                    .relative()
                    .left(u((shown - 1.) * 40.))
                    .h(u(TALL))
                    .flex()
                    .items_center()
                    .gap(u(12.))
                    .opacity(shown * bright)
                    .child(
                        div()
                            .size(u(TALL))
                            .flex_none()
                            .p(u(6.))
                            .rounded_full()
                            .bg(hsla(0., 0., 0., 0.6))
                            .border(u(4.))
                            .border_color(rgb(GREEN).opacity(lit))
                            .child(face),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(u(10.))
                            .px(u(16.))
                            .py(u(4.))
                            .rounded(u(14.))
                            .bg(hsla(0., 0., 0., 0.72))
                            .child(div().min_w_0().truncate().text_size(u(28.)).text_color(mix(SUBTEXT, TEXT, lit)).child(person.name.clone()))
                            .children(quiet.map(|icon| icons::icon(icon, u(24.), rgb(RED)))),
                    ),
            )
            .into_any_element()
    }
}

impl Render for TalkingView {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        self.list.settle(now);
        if self.list.moving(now) {
            window.request_animation_frame();
        }
        let k = f32::from(window.viewport_size().width) / WIDE;
        let u = |x: f32| px(x * k);
        let seen: Vec<&Shown> = self.list.seen(now).collect();
        let more = seen.len().saturating_sub(FIT);
        let people: Vec<AnyElement> = seen.into_iter().take(FIT).map(|old| self.person(old, k, now)).collect();
        div().size_full().overflow_hidden().font_family("Patrick Hand").flex().flex_col().children(people).children((more > 0).then(|| {
            let words = format!("and {more} more");
            div()
                .flex()
                .child(div().px(u(16.)).py(u(4.)).rounded(u(14.)).bg(hsla(0., 0., 0., 0.72)).text_size(u(26.)).text_color(rgb(SUBTEXT)).child(words))
        }))
    }
}

impl Home {
    /// News from Discord's helper: the call, or that there is none.
    pub(super) fn on_voice(&mut self, call: Option<Call>, cx: &mut Context<Self>) {
        self.talking.call = call;
        self.tell_talking(cx);
    }

    pub(super) fn show_talking(&mut self, show: Show, cx: &mut Context<Self>) {
        self.talking.show = show;
        crate::settings::prefs::save_talking(show);
        self.tell_talking(cx);
    }

    /// Whether Discord has something for quick settings to choose about.
    pub(super) fn discord_open(&self) -> bool {
        self.talking.call.is_some() || self.screen.windows.iter().any(|window| window.app_id == crate::discord::APP_ID)
    }

    fn tell_talking(&mut self, cx: &mut Context<Self>) {
        self.sync_talking(cx);
        if let Some(handle) = self.talking.window {
            let _ = handle.update(cx, |view, _, cx| view.set(self.talking.call.as_ref(), self.talking.show, cx));
        }
    }

    /// Opens the window when there is a call to show over what is in front,
    /// and closes it when there is not.
    pub(super) fn sync_talking(&mut self, cx: &mut Context<Self>) {
        // Closed by the compositor (its screen went away): made again.
        if self.talking.window.is_some_and(|handle| handle.update(cx, |_, _, _| ()).is_err()) {
            self.talking.window = None;
        }
        let over = self.screen.active.is_some() && !self.screen.home_in_front() && !self.screen.discord_in_front();
        let wanted = over && self.talking.call.is_some() && self.talking.show != Show::Off;
        if !wanted {
            if let Some(handle) = self.talking.window.take() {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
            return;
        }
        if self.talking.window.is_some() || self.talking.opening {
            return;
        }
        // Once the home screen is free, as `sync_over` opens its own.
        self.talking.opening = true;
        let k = f32::from(self.screen(cx).width) / 1920.;
        let home = cx.entity();
        cx.defer(move |cx| {
            let (call, show) = home.read_with(cx, |home, _| (home.talking.call.clone(), home.talking.show));
            let options = cursor::corner_options("molcajete-talking", size(px(WIDE * k), px(HIGH * k)), px(EDGE * k));
            let opened = cx.open_window(options, |window, cx| {
                cursor::click_through(window);
                cx.new(|cx| TalkingView::new(call.as_ref(), show, cx))
            });
            home.update(cx, |home, _| {
                home.talking.opening = false;
                match opened {
                    Ok(handle) => home.talking.window = Some(handle),
                    Err(error) => {
                        eprintln!("molcajete: cannot show who is talking: {error}");
                        // Not tried again at every tick.
                        home.talking.call = None;
                    }
                }
            });
        });
    }

    /// For screenshots (`MOLCAJETE_PREVIEW_VOICE`): a made-up call where
    /// someone else talks every so often.
    pub(super) fn preview_voice(&mut self, show: &str, cx: &mut Context<Self>) {
        self.talking.show = if show == "everyone" { Show::Everyone } else { Show::Talking };
        cx.spawn(async move |this, cx| {
            for turn in 0_usize.. {
                let names = ["Ana", "Bo", "Christopher the Third of Somewhere", "Dee", "zoë"];
                let people = names.iter().enumerate().map(|(n, name)| Person {
                    id: (n + 1).to_string(),
                    name: name.to_string(),
                    avatar: (n == 1).then(|| "preview".to_string()),
                    talking: n < 3 && (turn % 4 == n || turn % 7 == n),
                    muted: n == 3,
                    deaf: n == 4,
                });
                let call = Call { channel: "General".into(), people: people.collect() };
                if this.update(cx, |home, cx| home.on_voice(Some(call), cx)).is_err() {
                    return;
                }
                cx.background_executor().timer(Duration::from_millis(1500)).await;
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(people: &[(&str, bool)]) -> Call {
        let person = |(id, talking): &(&str, bool)| Person { id: id.to_string(), name: id.to_string(), talking: *talking, ..Person::default() };
        Call { channel: String::new(), people: people.iter().map(person).collect() }
    }

    fn names(list: &List, now: Instant) -> String {
        list.people.iter().filter(|old| old.shown.up() && !old.shown.gone_at(now)).map(|old| old.person.id.as_str()).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn those_talking_are_shown_in_the_order_they_began() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut list = List::default();
        list.set(Some(&call(&[("a", false), ("b", true), ("c", false)])), Show::Talking, at(0));
        assert_eq!(names(&list, at(100)), "b");
        list.set(Some(&call(&[("a", true), ("b", true), ("c", false)])), Show::Talking, at(500));
        assert_eq!(names(&list, at(600)), "b a");
        // Quiet for a moment, then for good.
        list.set(Some(&call(&[("a", true), ("b", false), ("c", false)])), Show::Talking, at(1000));
        list.settle(at(1900));
        assert_eq!(names(&list, at(1900)), "b a");
        list.settle(at(2300));
        assert_eq!(names(&list, at(2300)), "a");
        // Back later, after the one who went on talking.
        list.settle(at(4000));
        list.set(Some(&call(&[("a", true), ("b", true), ("c", false)])), Show::Talking, at(5000));
        assert_eq!(names(&list, at(5100)), "a b");
        // Out of the call: everyone goes, and is then forgotten.
        list.set(None, Show::Talking, at(6000));
        assert!(list.moving(at(6050)));
        list.settle(at(7000));
        assert!(list.people.is_empty() && !list.moving(at(7000)));
    }

    #[test]
    fn everyone_is_shown_in_the_calls_order_whoever_talks() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut list = List::default();
        list.set(Some(&call(&[("b", true), ("c", false)])), Show::Everyone, at(0));
        assert_eq!(names(&list, at(50)), "b c");
        list.set(Some(&call(&[("a", false), ("b", false), ("c", true)])), Show::Everyone, at(1000));
        assert_eq!(names(&list, at(5000)), "a b c");
        // Only those talking from now on, then nobody.
        list.set(Some(&call(&[("a", false), ("b", false), ("c", true)])), Show::Talking, at(9000));
        assert_eq!(names(&list, at(9050)), "c");
        list.set(Some(&call(&[("a", false), ("b", false), ("c", true)])), Show::Off, at(9500));
        assert_eq!(names(&list, at(9550)), "");
    }

    #[test]
    fn someone_who_leaves_is_not_left_lit() {
        let now = Instant::now();
        let mut list = List::default();
        list.set(Some(&call(&[("a", true)])), Show::Everyone, now);
        assert!(list.people[0].lit.target() == 1.);
        list.set(Some(&call(&[])), Show::Everyone, now + Duration::from_secs(1));
        assert!(list.people[0].lit.target() == 0. && !list.people[0].shown.up());
    }
}
