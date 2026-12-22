//! A mouse on the home screen and its pages: one plugged in, the trackpad of
//! a keyboard or a phone, or the controller as one (Select + B). A click
//! goes to what is there (spot.rs) and presses A on it, the wheel moves the
//! focus along, and the right button is X on a picture, B anywhere else.
//! A video has its own (player/mouse.rs), and so has the desktop's bar.
//!
//! The TV's session draws no pointer. While one of those that are a mouse
//! moves (plugged.rs) it is told to (`sync_pointer`), whatever is in front.

use gpui::{MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, NavigationDirection, Pixels, Point, ScrollDelta, ScrollEvent};

use super::*;
use crate::{
    plugged::Plugged,
    spot::{self, Spot},
};

/// Moved less than this, a hand has only touched it.
const NUDGE: f32 = 3.;
/// The lines gpui makes of one notch of a wheel, which is one step here.
const NOTCH: f32 = 3.;
/// How far two fingers slide for one step, in 1080p pixels.
const SLIDE: f32 = 60.;
/// The second click of two this close together is not for what the first one
/// opened.
const DOUBLE: Duration = Duration::from_millis(500);
/// A wheel left this long starts afresh.
const WHEEL_REST: Duration = Duration::from_millis(400);
/// How long the pointer stays after the mouse has last moved.
const POINTER_STAYS: Duration = Duration::from_secs(15);

/// The session's pointer.
#[derive(Default)]
pub(super) struct Pointer {
    /// When a mouse last moved.
    moved: Option<Instant>,
    /// What the session was last told; the last copy may have left it there.
    shown: Option<bool>,
    /// It is being told.
    telling: bool,
    /// It has no word for it: one from before it did.
    cannot: bool,
}

/// Whether the pointer is to be there, `since` the mouse moved.
fn pointer_wanted(since: Option<Duration>, controllers: bool, game: bool) -> bool {
    since.is_some_and(|since| since < POINTER_STAYS) && !controllers && !game
}

#[derive(Default)]
pub(super) struct Mouse {
    at: Option<Point<Pixels>>,
    /// The buttons are what is used now: the pointer is to go.
    hide: bool,
    pointer: Pointer,
    /// How far the wheel has turned since the last step, and when it did.
    turned: f32,
    turned_at: Option<Instant>,
    /// When a click last brought something else in front.
    brought: Option<Instant>,
}

impl Mouse {
    /// How many steps the wheel has gone with `far` more, down more than 0.
    fn turn(&mut self, far: f32, now: Instant) -> i32 {
        if self.turned_at.is_none_or(|at| now.duration_since(at) > WHEEL_REST) || self.turned * far < 0. {
            self.turned = 0.;
        }
        self.turned_at = Some(now);
        self.turned += far;
        let steps = self.turned.trunc();
        self.turned -= steps;
        // Never a page of them at once, however it is flung.
        steps.clamp(-3., 3.) as i32
    }
}

/// What a turn of the wheel over `spot` presses: along a row of pictures, or
/// up and down.
fn wheel_nav(spot: Option<Spot>, shelves: bool, back: bool) -> Nav {
    let along = match spot {
        Some(Spot::Tile(_)) => shelves,
        Some(Spot::Season(_) | Spot::Episode(_) | Spot::Like(_)) => true,
        _ => false,
    };
    match (along, back) {
        (true, true) => Nav::Left,
        (true, false) => Nav::Right,
        (false, true) => Nav::Up,
        (false, false) => Nav::Down,
    }
}

/// Has `home` told of each such event in its window.
fn listen<E: gpui::MouseEvent>(window: &mut Window, home: &Entity<Home>, hears: impl Fn(&mut Home, &E, &mut Window, &mut Context<Home>) + 'static) {
    let home = home.clone();
    window.on_mouse_event(move |event: &E, phase, window, cx| {
        if phase == gpui::DispatchPhase::Bubble {
            home.update(cx, |home, cx| hears(home, event, window, cx));
        }
    });
}

impl Home {
    /// The whole window hears of the mouse: the first child of the root, so
    /// told last, once whatever is under it has said what it is. As a
    /// listener of the root's it would not hear of one over a panel, which
    /// keeps the mouse from all behind it. In the home screen's window, and
    /// in the one quick settings has over an app (over.rs).
    pub(super) fn mouse(home: Entity<Home>) -> impl IntoElement + use<> {
        let told = move |window: &mut Window| {
            listen(window, &home, |home, event: &MouseMoveEvent, _, cx| home.mouse_moved(event, cx));
            // Back in the window it is somewhere else, which is not moving it.
            listen(window, &home, |home, _: &MouseExitEvent, _, _| home.pointed.at = None);
            listen(window, &home, |home, event: &MouseDownEvent, _, cx| {
                let spot = spot::under(event.position);
                match event.button {
                    MouseButton::Left => home.clicked(spot, cx),
                    MouseButton::Right => home.right_clicked(spot, cx),
                    MouseButton::Navigate(NavigationDirection::Back) => home.mouse_press(Nav::Back, cx),
                    _ => {}
                }
            });
            listen(window, &home, |home, event: &ScrollEvent, window, cx| {
                let k = f32::from(window.viewport_size().width) / 1920.;
                home.wheeled(event, k, cx);
            });
        };
        gpui::canvas(|_, _, _| (), move |_, (), window, _| told(window)).absolute().size_0()
    }

    /// A button was pressed, or a key: the pointer goes, until the mouse
    /// moves again.
    pub(super) fn buttons_used(&mut self, cx: &mut Context<Self>) {
        if spot::used(false) {
            self.pointed.hide = true;
            cx.notify();
        }
    }

    pub(super) fn hide_pointer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.pointed.hide) {
            crate::cursor::hide_pointer(window, cx);
        }
    }

    /// A mouse plugged in has moved, or a key of a keyboard's that means the
    /// same over anything was pressed.
    pub(super) fn on_plugged(&mut self, done: Plugged, cx: &mut Context<Self>) {
        if matches!(done, Plugged::Home | Plugged::Play) && self.key_wakes(cx) {
            return;
        }
        if done == Plugged::Home && self.keyboard.is_some() {
            self.close_keyboard(cx);
        }
        match done {
            Plugged::Moved => self.mouse_used(),
            // The apps menu, as on any desktop.
            Plugged::Home if self.on_desktop() => self.toggle_menu(cx),
            // Steam has its own use for a controller's, but not for this.
            Plugged::Home if self.screen.steam_in_front() => self.on_pad(Nav::Home, false, cx),
            Plugged::Home => self.on_pad(Nav::HomeButton, false, cx),
            Plugged::Volume { up } => self.on_pad(Nav::Volume { up }, false, cx),
            Plugged::Mute => self.mute(cx),
            // Ours alone: YouTube and the browser hear of the key themselves.
            Plugged::Play if self.screen.player_in_front() || self.screen.small_video => self.pause_video(cx),
            Plugged::Play => {}
        }
    }

    /// A mouse has moved, over whatever is in front.
    fn mouse_used(&mut self) {
        self.pointed.pointer.moved = Some(Instant::now());
        self.sync_pointer();
    }

    /// Has the session draw the pointer while a mouse is used, and stop once
    /// it is not. Not over a game, which has its own or wants none, nor
    /// beside the controller's (cursor.rs). With each tick.
    pub(super) fn sync_pointer(&mut self) {
        let controllers = self.mouse_on();
        let desktop = self.on_desktop();
        let game = self.screen.active.as_ref().is_some_and(windows::is_game);
        let pointer = &mut self.pointed.pointer;
        if desktop {
            // It shows there, and leaving hides it.
            pointer.shown = Some(false);
            return;
        }
        let wanted = pointer_wanted(pointer.moved.map(|at| at.elapsed()), controllers, game);
        if pointer.telling || pointer.cannot || pointer.shown == Some(wanted) || !desktop::offered() {
            return;
        }
        pointer.telling = true;
        let events = self.events.clone();
        desktop::show_pointer(wanted, move |worked| {
            let _ = events.unbounded_send(Event::PointerShown(wanted, worked));
        });
    }

    pub(super) fn on_pointer_shown(&mut self, shown: bool, worked: bool) {
        let pointer = &mut self.pointed.pointer;
        pointer.telling = false;
        pointer.cannot = !worked;
        pointer.shown = Some(shown);
    }

    fn mouse_moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let spot = spot::under(event.position);
        let from = *self.pointed.at.get_or_insert(event.position);
        let moved = event.position - from;
        if f32::from(moved.x).abs().max(f32::from(moved.y).abs()) < NUDGE {
            return;
        }
        self.pointed.at = Some(event.position);
        self.mouse_used();
        self.last_input = Instant::now();
        if let Some(page) = self.settings.as_mut() {
            page.touched();
        }
        if spot::used(true) {
            cx.notify();
        }
        if event.pressed_button == Some(MouseButton::Left)
            && let Some(Spot::Level(row, level)) = spot
        {
            self.slide_to(row, level, cx);
        }
    }

    /// One that is not for what is on screen: a video starting, the sleep
    /// timer's last minute, or a dimmed screen, which it only wakes.
    fn mouse_wakes(&mut self, cx: &mut Context<Self>) -> bool {
        self.repeating = false;
        self.from_keys = false;
        spot::used(true);
        cx.notify();
        // Quick settings may be over a video, whose presses these are not.
        let wakes = !self.quick_in_front() && (self.shelves_woken() || self.video_takes_presses(cx));
        wakes || self.snooze(cx)
    }

    /// The same as `nav`, but for quick settings over a video.
    fn press(&mut self, nav: Nav, cx: &mut Context<Self>) {
        if self.quick_in_front() { self.quick_nav(nav, cx) } else { self.nav(nav, cx) }
    }

    fn mouse_press(&mut self, nav: Nav, cx: &mut Context<Self>) {
        if !self.mouse_wakes(cx) {
            self.press(nav, cx);
        }
    }

    /// Which page or panel is in front, and whether a second press is asked
    /// for: two clicks close together are not both of those.
    fn shown(&self) -> [bool; 8] {
        let page = self.detail.as_ref().is_some_and(Detail::is_open);
        [self.quick_in_front(), self.settings_in_front(), self.requests_in_front(), page, self.search_in_front(), self.panel_in_front(), self.quick_asks(), self.closing_asked.is_some()]
    }

    fn clicked(&mut self, spot: Option<Spot>, cx: &mut Context<Self>) {
        if self.mouse_wakes(cx) || self.pointed.brought.is_some_and(|at| at.elapsed() < DOUBLE) {
            return;
        }
        let before = self.shown();
        match spot {
            Some(Spot::Nothing) => {}
            Some(Spot::Press(nav)) => self.press(nav, cx),
            Some(Spot::Level(row, level)) => self.slide_to(row, level, cx),
            Some(spot) => {
                // A question about a game's last run is not what was clicked.
                self.leftover_nav(Nav::Back);
                if self.point_at(spot, cx) {
                    self.press(Nav::Select, cx);
                }
            }
            // Beside a panel or a question: it goes.
            None if self.panel_in_front() => self.press(Nav::Back, cx),
            None => {}
        }
        if self.shown() != before {
            self.pointed.brought = Some(Instant::now());
        }
        cx.notify();
    }

    fn right_clicked(&mut self, spot: Option<Spot>, cx: &mut Context<Self>) {
        if self.mouse_wakes(cx) {
            return;
        }
        match spot {
            Some(spot @ (Spot::Tile(_) | Spot::Episode(_))) => {
                self.point_at(spot, cx);
                // X closes what runs: not for a click that only asks what
                // there is to do.
                if !(self.shelves_in_front() && self.running(self.focused())) {
                    self.press(Nav::Secondary, cx);
                }
            }
            _ => self.press(Nav::Back, cx),
        }
        cx.notify();
    }

    fn wheeled(&mut self, event: &ScrollEvent, k: f32, cx: &mut Context<Self>) {
        let spot = spot::under(event.position);
        let turned = match event.delta {
            ScrollDelta::Lines(lines) => gpui::point(lines.x / NOTCH, lines.y / NOTCH),
            ScrollDelta::Pixels(far) => gpui::point(f32::from(far.x) / (SLIDE * k), f32::from(far.y) / (SLIDE * k)),
        };
        // Whichever way it goes more; the page goes the other way.
        let sideways = turned.x.abs() > turned.y.abs();
        let steps = self.pointed.turn(-if sideways { turned.x } else { turned.y }, Instant::now());
        if steps == 0 || self.mouse_wakes(cx) {
            return;
        }
        let nav = match (sideways, steps < 0) {
            (true, true) => Nav::Left,
            (true, false) => Nav::Right,
            (false, back) => wheel_nav(spot, self.shelves_in_front(), back),
        };
        if sideways && !matches!(spot, Some(Spot::Tile(_) | Spot::Season(_) | Spot::Episode(_) | Spot::Like(_))) {
            return;
        }
        // The list it is over is the one that moves.
        match spot {
            Some(Spot::Section(_)) => self.point_side(false),
            Some(Spot::Row(_) | Spot::Level(..)) => self.point_side(true),
            Some(Spot::Season(_) | Spot::Episode(_) | Spot::Like(_)) => self.point_row(spot),
            _ => {}
        }
        // It stops at the ends, as a held button does.
        self.repeating = true;
        for _ in 0..steps.abs() {
            self.press(nav, cx);
        }
        self.repeating = false;
    }

    /// Whether what is in front is a panel or a question over a page.
    fn panel_in_front(&self) -> bool {
        self.quick_in_front()
            || self.settings.as_ref().is_some_and(crate::settings::Settings::asks)
            || self.requests.as_ref().is_some_and(crate::requests::Requests::asks)
            || self.detail.as_ref().is_some_and(|page| page.panel().is_some())
            || self.tile_menu.is_some()
    }

    /// Puts the focus on `spot`, if what is in front has it: whether A is to
    /// be pressed on it then. In the order `nav` has them.
    fn point_at(&mut self, spot: Spot, cx: &mut Context<Self>) -> bool {
        self.last_input = Instant::now();
        if self.quick_in_front() {
            return matches!(spot, Spot::Row(row) if self.quick_point(row));
        }
        if self.settings_in_front() {
            return self.settings.as_mut().is_some_and(|page| page.point(spot));
        }
        if self.requests_in_front() {
            return self.requests.as_mut().is_some_and(|page| page.point(spot));
        }
        if let Some(page) = self.detail.as_mut() {
            return page.is_open() && page.point(spot);
        }
        if let Some(menu) = self.tile_menu.as_mut() {
            return matches!(spot, Spot::Row(row) if menu.point(row));
        }
        if self.search_in_front() {
            return self.search_point(spot, cx);
        }
        let before = (self.shelf, self.item[self.shelf]);
        match spot {
            Spot::Tile(at) if at < self.shelves[self.shelf].items.len() => {
                self.item[self.shelf] = at;
                if before.1 != at {
                    self.focus_moved(before, cx);
                }
                true
            }
            Spot::Section(shelf) if shelf < self.shelves.len() && shelf != self.shelf => {
                self.shelf = shelf;
                sound::play(Sound::Shelf);
                self.focus_moved(before, cx);
                false
            }
            _ => false,
        }
    }

    /// The wheel over the list on the left of Settings or Downloads, or over
    /// the rows beside it: that is what moves.
    fn point_side(&mut self, rows: bool) {
        if self.quick_in_front() {
            return;
        }
        if self.settings_in_front() {
            if let Some(page) = self.settings.as_mut() {
                page.point_side(rows);
            }
        } else if self.requests_in_front()
            && let Some(page) = self.requests.as_mut()
        {
            page.point_side(rows);
        }
    }

    /// The wheel over a row of a page's: the focus goes into it.
    fn point_row(&mut self, spot: Option<Spot>) {
        let Some(spot) = spot else { return };
        if self.requests_in_front() {
            if let Some(page) = self.requests.as_mut() {
                page.point_row(spot);
            }
        } else if let Some(page) = self.detail.as_mut() {
            page.point_row(spot);
        }
    }

    /// A slider clicked or dragged to `level`.
    fn slide_to(&mut self, row: usize, level: usize, cx: &mut Context<Self>) {
        if self.quick_in_front() {
            self.quick_slide(row, level, cx);
        } else if self.settings_in_front()
            && let Some(page) = self.settings.as_mut()
        {
            page.slide_to(row, level);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_is_there_while_a_mouse_is_used() {
        let now = Some(Duration::ZERO);
        assert!(pointer_wanted(now, false, false));
        assert!(!pointer_wanted(None, false, false) && !pointer_wanted(Some(POINTER_STAYS), false, false));
        assert!(!pointer_wanted(now, true, false) && !pointer_wanted(now, false, true));
    }

    #[test]
    fn the_wheel_steps_once_a_notch_and_two_fingers_once_a_slide() {
        let mut mouse = Mouse::default();
        let now = Instant::now();
        assert_eq!(mouse.turn(1., now), 1);
        assert_eq!([mouse.turn(0.4, now), mouse.turn(0.4, now), mouse.turn(0.4, now)], [0, 0, 1]);
        // The other way starts afresh, and so does one left for a while.
        assert_eq!([mouse.turn(-0.9, now), mouse.turn(-0.2, now)], [0, -1]);
        assert_eq!([mouse.turn(-0.8, now), mouse.turn(-0.8, now + Duration::from_secs(1))], [0, 0]);
        assert_eq!(mouse.turn(40., now + Duration::from_secs(3)), 3);
    }

    #[test]
    fn the_wheel_goes_along_pictures_and_down_everything_else() {
        assert_eq!(wheel_nav(Some(Spot::Tile(2)), true, false), Nav::Right);
        // Search results are in rows, one under the other.
        assert_eq!(wheel_nav(Some(Spot::Tile(2)), false, false), Nav::Down);
        assert_eq!(wheel_nav(Some(Spot::Episode(2)), false, true), Nav::Left);
        assert_eq!(wheel_nav(Some(Spot::Row(2)), false, true), Nav::Up);
        assert_eq!(wheel_nav(None, true, false), Nav::Down);
    }
}
