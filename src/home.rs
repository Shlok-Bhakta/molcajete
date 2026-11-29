//! The home screen: the focused item's art across the whole TV, graded into
//! black, with the shelf names on the left and one ribbon of tiles at the bottom.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures::StreamExt;
use gpui::{
    Context, FocusHandle, ObjectFit, Window, div, hsla, img, linear_color_stop, linear_gradient, prelude::*, px,
    rgb,
};

use crate::{
    Back, Down, Left, Right, Secondary, Select, Up,
    input::{self, Nav},
    library::{Item, Shelf},
    windows::{self, Snapshot},
};

// Catppuccin Mocha. The background is true black so an OLED panel turns those pixels off.
const TEXT: u32 = 0xcdd6f4;
const SUBTEXT: u32 = 0xa6adc8;
const OVERLAY: u32 = 0x6c7086;
const LAVENDER: u32 = 0xb4befe;
const GREEN: u32 = 0xa6e3a1;

/// Seconds for one loop of the whole-screen drift that keeps pixels from resting.
const DRIFT_PERIOD: f32 = 420.0;
/// How far the drift moves, at 1080p. Scales with the screen.
const DRIFT_REACH: f32 = 14.0;

pub struct Home {
    shelves: Vec<Shelf>,
    shelf: usize,
    /// Focused item in each shelf, remembered when moving between shelves.
    item: Vec<usize>,
    started: Instant,
    focus: FocusHandle,
    /// What is open on screen, from the compositor. Controllers are read
    /// straight from the kernel, so this is how the home screen knows to stop
    /// steering while a game is in front.
    screen: Snapshot,
}

impl Home {
    pub fn new(shelves: Vec<Shelf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        let mut screen = windows::watch();
        cx.spawn(async move |this, cx| {
            while let Some(snapshot) = screen.next().await {
                if this.update(cx, |this, cx| {
                    this.screen = snapshot;
                    cx.notify();
                })
                .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        // Controllers feed the same moves as the keyboard.
        let mut pads = input::controllers();
        cx.spawn(async move |this, cx| {
            while let Some(nav) = pads.next().await {
                let sent = this.update(cx, |this, cx| {
                    if nav == Nav::Home {
                        // Steam also reacts to the home button by opening Big
                        // Picture, a moment later. Raise the home screen, then
                        // tuck Big Picture away if it popped up.
                        launch(
                            "wlrctl toplevel focus app_id:molcajete; sleep 1.2; \
                             wlrctl toplevel minimize 'title:Steam Big Picture Mode'; \
                             wlrctl toplevel focus app_id:molcajete",
                        );
                    } else if nav == Nav::Close {
                        // Works from inside a game or app: close what is in front.
                        if !this.screen.home_in_front() {
                            launch("wlrctl toplevel close state:active");
                        }
                    } else if this.screen.home_in_front() {
                        this.nav(nav, cx);
                    }
                });
                if sent.is_err() {
                    break;
                }
            }
        })
        .detach();

        // Repaint twice a second: moves the drift along and keeps the clock right.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();

        Home {
            item: vec![0; shelves.len()],
            shelves,
            shelf: 0,
            started: Instant::now(),
            focus,
            screen: Snapshot::default(),
        }
    }

    fn focused(&self) -> &Item {
        &self.shelves[self.shelf].items[self.item[self.shelf]]
    }

    /// Whether the item's app or game has a window open.
    fn running(&self, item: &Item) -> bool {
        item.window.as_ref().is_some_and(|find| self.screen.windows.iter().any(|window| find.finds(window)))
    }

    fn nav(&mut self, nav: Nav, cx: &mut Context<Self>) {
        let count = self.shelves[self.shelf].items.len();
        let item = &mut self.item[self.shelf];
        match nav {
            Nav::Left => *item = item.saturating_sub(1),
            Nav::Right => *item = (*item + 1).min(count - 1),
            Nav::Up => self.shelf = self.shelf.saturating_sub(1),
            Nav::Down => self.shelf = (self.shelf + 1).min(self.shelves.len() - 1),
            // A running item comes back to the front instead of starting again.
            Nav::Select => match &self.focused().window {
                Some(find) if self.running(self.focused()) => launch(&find.wlrctl("focus")),
                _ => launch(&self.focused().command),
            },
            Nav::Secondary => {
                if let Some(find) = &self.focused().window
                    && self.running(self.focused())
                {
                    launch(&find.wlrctl("close"));
                }
            }
            Nav::Back | Nav::Home | Nav::Close => {}
        }
        cx.notify();
    }
}

impl Render for Home {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Everything is laid out for 1920x1080 and scaled to the real screen.
        let view = window.viewport_size();
        let k = f32::from(view.width) / 1920.0;
        let u = |x: f32| px(x * k);

        // Slow loop that shifts the whole interface, so no bright pixel stays put.
        let phase = self.started.elapsed().as_secs_f32() / DRIFT_PERIOD * std::f32::consts::TAU;
        let (dx, dy) = (phase.sin() * DRIFT_REACH, (phase * 2.0).sin() * DRIFT_REACH * 0.6);

        let shelf = &self.shelves[self.shelf];
        let focused_index = self.item[self.shelf];
        let focused = self.focused();
        let focused_running = self.running(focused);
        let black = hsla(0., 0., 0., 1.);
        let clear = hsla(0., 0., 0., 0.);

        let art = focused.hero.clone().map(|hero| {
            div()
                .absolute()
                .top(u(dy * 0.5))
                .right(u(-dx * 0.5))
                .w(u(1400.))
                .h(u(1080.))
                .child(img(hero).size_full().object_fit(ObjectFit::Cover))
                // Grade the picture into black on the left and along the bottom.
                .child(div().absolute().top_0().left_0().w(u(760.)).h_full().bg(linear_gradient(
                    90.,
                    linear_color_stop(black, 0.),
                    linear_color_stop(clear, 1.),
                )))
                .child(div().absolute().bottom_0().left_0().w_full().h(u(560.)).bg(linear_gradient(
                    0.,
                    linear_color_stop(black, 0.12),
                    linear_color_stop(clear, 1.),
                )))
        });

        let shelf_names = div().flex().flex_col().gap(u(10.)).children(
            self.shelves.iter().enumerate().map(|(index, other)| {
                let on = index == self.shelf;
                div()
                    .text_size(u(if on { 46. } else { 34. }))
                    .text_color(rgb(if on { TEXT } else { OVERLAY }))
                    .child(other.name)
            }),
        );

        let ribbon = div().flex().items_end().gap(u(26.)).children(
            shelf.items.iter().enumerate().skip(focused_index.saturating_sub(1)).take(6).map(|(index, item)| {
                let on = index == focused_index;
                let running = self.running(item);
                let (w, h) = if on { (368., 172.) } else { (300., 140.) };
                let face = match &item.tile {
                    Some(tile) => img(tile.clone())
                        .size_full()
                        .rounded(u(14.))
                        .object_fit(ObjectFit::Cover)
                        .into_any_element(),
                    None => div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(u(14.))
                        .border_2()
                        .border_color(rgb(OVERLAY))
                        .text_size(u(40.))
                        .text_color(rgb(TEXT))
                        .child(item.title.clone())
                        .into_any_element(),
                };
                // Focus is a ring, never a filled block: a thin bright line
                // is something the drift can sweep off a pixel.
                // A running app keeps a thin green ring even without focus.
                let ring = match (on, running) {
                    (true, _) => rgb(LAVENDER).into(),
                    (false, true) => rgb(GREEN).into(),
                    (false, false) => clear,
                };
                div()
                    .relative()
                    .w(u(w))
                    .h(u(h))
                    .p(u(6.))
                    .rounded(u(20.))
                    .border_4()
                    .border_color(ring)
                    .opacity(if on || running { 1. } else { 0.5 })
                    .child(face)
                    .children(running.then(|| {
                        div()
                            .absolute()
                            .top(u(14.))
                            .right(u(14.))
                            .size(u(18.))
                            .rounded_full()
                            .bg(rgb(GREEN))
                            .border_2()
                            .border_color(black)
                    }))
            }),
        );

        div()
            .id("home")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Left, _, cx| this.nav(Nav::Left, cx)))
            .on_action(cx.listener(|this, _: &Right, _, cx| this.nav(Nav::Right, cx)))
            .on_action(cx.listener(|this, _: &Up, _, cx| this.nav(Nav::Up, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.nav(Nav::Down, cx)))
            .on_action(cx.listener(|this, _: &Select, _, cx| this.nav(Nav::Select, cx)))
            .on_action(cx.listener(|this, _: &Back, _, cx| this.nav(Nav::Back, cx)))
            .on_action(cx.listener(|this, _: &Secondary, _, cx| this.nav(Nav::Secondary, cx)))
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(black)
            .font_family("Patrick Hand")
            .children(art)
            .child(
                div()
                    .absolute()
                    .left(u(96. + dx))
                    .top(u(64. + dy))
                    .w(u(1728.))
                    .h(u(952.))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .child(div().flex().justify_end().text_size(u(40.)).text_color(rgb(SUBTEXT)).child(clock()))
                    .child(shelf_names)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(u(22.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(div().text_size(u(92.)).text_color(rgb(TEXT)).child(focused.title.clone()))
                                    .child(
                                        div()
                                            .text_size(u(32.))
                                            .text_color(rgb(if focused_running { GREEN } else { SUBTEXT }))
                                            .child(if focused_running {
                                                "Running  ·  A to go back  ·  X to close".to_string()
                                            } else {
                                                focused.line.clone()
                                            }),
                                    ),
                            )
                            .child(ribbon),
                    ),
            )
    }
}

/// Local wall-clock time as `7:42`. The offset comes from the `TZ`-aware libc
/// call through `date`, read once; good enough until a proper clock crate is needed.
fn clock() -> String {
    static OFFSET: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    let offset = *OFFSET.get_or_init(|| {
        std::process::Command::new("date")
            .arg("+%z")
            .output()
            .ok()
            .and_then(|out| String::from_utf8(out.stdout).ok())
            .and_then(|z| {
                let z = z.trim();
                let sign = if z.starts_with('-') { -1 } else { 1 };
                let hours: i64 = z.get(1..3)?.parse().ok()?;
                let minutes: i64 = z.get(3..5)?.parse().ok()?;
                Some(sign * (hours * 3600 + minutes * 60))
            })
            .unwrap_or(0)
    });
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) + offset;
    let (hour, minute) = ((now / 3600).rem_euclid(24), (now / 60).rem_euclid(60));
    format!("{}:{minute:02}", if hour % 12 == 0 { 12 } else { hour % 12 })
}

/// Starts a command and forgets about it. A thread waits so it leaves no zombie.
fn launch(command: &str) {
    match std::process::Command::new("sh").arg("-c").arg(command).spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(error) => eprintln!("molcajete: could not start `{command}`: {error}"),
    }
}
