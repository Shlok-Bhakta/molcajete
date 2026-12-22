//! Desktop mode: windows with title bars, a bar along the bottom and a
//! pointer, for what a TV screen of tiles is no use for, in the same session:
//! whatever is open (a game, a call, a download) stays open both ways. The
//! Desktop tile starts it; the TV button on its bar, Select + Start or the
//! home button goes back.
//!
//! The windows are the compositor's (labwc is an ordinary desktop's window
//! manager underneath): `console-mode`, a small program that comes with the
//! session, switches its settings between the TV's (no title bars, no mouse
//! pointer) and the desktop's. Without it there is no Desktop tile. This is
//! the rest: what is behind the windows, the bar (open windows, volume,
//! clock) and the menu of apps. The home screen's own window waits minimized.
//!
//! The controllers are the pointer all along, as over the browser, except
//! while a game is in front. The compositor draws the pointer here.

use super::{corner, *};
use crate::{apps, settings::audio};
use gpui::{AnyElement, AnyWindowHandle, ClickEvent, KeyDownEvent, MouseButton, ObjectFit, ScrollEvent, img};
use std::{path::PathBuf, sync::Arc};

/// The program that switches the session, and its tile's command.
const MODE: &str = "console-mode";
pub const COMMAND: &str = "console-mode desktop";

/// The bar's height, at 1080p.
const BAR: f32 = 60.;
/// How often the volume is read again: a real keyboard's volume keys, or
/// an app, may change it.
const SOUND_EVERY: Duration = Duration::from_secs(5);
/// The menu of apps.
const MENU: (f32, f32) = (800., 700.);
const COLUMNS: usize = 5;

/// Something the menu can start.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct App {
    name: String,
    command: String,
    app_id: String,
    icon: Option<PathBuf>,
}

pub(super) struct Desktop {
    apps: Arc<Vec<App>>,
    /// YouTube's and Discord's, which have no desktop file.
    icons: (Option<PathBuf>, Option<PathBuf>),
    behind: Option<AnyWindowHandle>,
    bar: Option<AnyWindowHandle>,
    menu: Option<AnyWindowHandle>,
    /// The output, its volume and mute, as last read.
    sound: Option<(Option<u32>, f32, bool)>,
    sound_at: Option<Instant>,
}

/// Runs `console-mode` to switch the session, one switch after the other, on
/// a thread of its own; then `done`, with whether it worked.
fn switch(to: &'static str, done: impl FnOnce(bool) + Send + 'static) {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    std::thread::spawn(move || {
        let _one = ONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let worked = match std::process::Command::new(MODE).arg(to).status() {
            Ok(status) if status.success() => true,
            Ok(status) => {
                eprintln!("molcajete: {MODE} {to}: {status}");
                false
            }
            Err(error) => {
                eprintln!("molcajete: {MODE} {to}: {error}");
                false
            }
        };
        done(worked);
    });
}

/// Has the session move the home screen's own video: `to` is a word of
/// `console-mode`'s (small_video.rs).
pub(super) fn place_video(to: &'static str, done: impl FnOnce(bool) + Send + 'static) {
    switch(to, done);
}

/// Whether `window` has a button on the bar: any but the home screen's own,
/// which the player that waits for the next video is one of (it has no file
/// open, and would only be black).
fn on_bar(window: &windows::Window) -> bool {
    let waiting = window.app_id == crate::jellyfin::PLAYER_APP_ID && window.title.starts_with("No file");
    !window.app_id.is_empty() && window.app_id != windows::HOME_APP_ID && !waiting
}

/// Whether `window` leaves full screen as the desktop starts: any but a
/// game, a video of the home screen's, or Steam's Big Picture.
fn opens_up(window: &windows::Window) -> bool {
    windows::someones_app(window) && !window.app_id.starts_with("Minecraft") || [crate::youtube::APP_ID, crate::discord::APP_ID].contains(&window.app_id.as_str())
}

/// Whether this session has a desktop to switch to: `console-mode` is there,
/// and the session was started ready for it (it says where its pointer is).
pub fn offered() -> bool {
    apps::on_path(MODE) && std::env::var_os("MOLCAJETE_CURSORS").is_some()
}

/// Back to the TV's settings, should the last copy have ended on the desktop.
pub fn start_on_tv() {
    if offered() {
        switch("tv", |_| ());
    }
}

/// Every app the menu offers: what the All apps page shows, and what it
/// leaves out as no use on a TV, such as a terminal.
fn installed() -> Vec<App> {
    let dirs = apps::data_dirs();
    let mut list: Vec<App> = apps::installed_with(&dirs, true)
        .into_iter()
        .filter(|app| app.id != "molcajete")
        .map(|app| App { icon: app.icon.as_deref().and_then(|icon| apps::icon(icon, &dirs)), name: app.name, command: app.command, app_id: app.app_id })
        .collect();
    // Listed twice by some packages, under an old id and a new one.
    list.dedup_by(|a, b| a.name == b.name);
    list
}

/// The app a window belongs to: by the id its desktop file gives, its last
/// part ("org.prismlauncher.PrismLauncher" for "PrismLauncher"), or its name.
fn app_of<'a>(apps: &'a [App], app_id: &str) -> Option<&'a App> {
    if app_id.is_empty() {
        return None;
    }
    // Steam's windows are its web page's.
    let app_id = if app_id == "steamwebhelper" { "steam" } else { app_id };
    let last = |id: &str| id.rsplit('.').next().unwrap_or(id).to_lowercase();
    apps.iter()
        .find(|app| app.app_id.eq_ignore_ascii_case(app_id))
        .or_else(|| apps.iter().find(|app| last(&app.app_id) == last(app_id)))
        .or_else(|| apps.iter().find(|app| app.name.eq_ignore_ascii_case(app_id)))
}

/// The apps whose name has every word typed, those that begin with it first.
fn matching<'a>(apps: &'a [App], typed: &str) -> Vec<&'a App> {
    let typed = typed.trim().to_lowercase();
    let mut found: Vec<&App> = apps.iter().filter(|app| typed.split_whitespace().all(|word| app.name.to_lowercase().contains(word))).collect();
    found.sort_by_key(|app| !app.name.to_lowercase().starts_with(&typed));
    found
}

/// The volume's icon and words.
fn sound_words(sound: Option<(Option<u32>, f32, bool)>) -> (icons::Icon, String) {
    match sound {
        Some((_, _, true)) => (icons::Icon::VolumeOff, "Muted".into()),
        Some((_, volume, _)) => (icons::Icon::Volume, format!("{:.0}", volume * 100.)),
        None => (icons::Icon::Volume, String::new()),
    }
}

impl Home {
    pub(super) fn on_desktop(&self) -> bool {
        self.desktop.is_some()
    }

    /// Switches to the desktop. What is open stays open, in windows.
    pub(super) fn enter_desktop(&mut self, cx: &mut Context<Self>) {
        if self.on_desktop() {
            return;
        }
        sound::play(Sound::Open);
        // Nothing may bring the home screen back over it.
        self.stay_home = None;
        self.leave_steam = None;
        self.cancel_pending_steam();
        self.put_quick_away();
        self.desktop = Some(Desktop { apps: Arc::default(), icons: (library::play_icon(), library::headset_icon()), behind: None, bar: None, menu: None, sound: None, sound_at: None });
        windows::DESKTOP.store(true, Ordering::Relaxed);
        let events = self.events.clone();
        let full: Vec<String> = self.screen.windows.iter().filter(|window| opens_up(window)).map(|window| window.app_id.clone()).collect();
        switch("desktop", move |worked| match worked {
            true => crate::toplevel::end_fullscreen(&full),
            false => {
                let _ = events.unbounded_send(Event::NoDesktop);
            }
        });
        windows::minimize(windows::Match::app(windows::HOME_APP_ID));
        cx.spawn(async move |this, cx| {
            let apps = cx.background_executor().spawn(async { installed() }).await;
            let _ = this.update(cx, |home, cx| {
                if let Some(desktop) = &mut home.desktop {
                    desktop.apps = Arc::new(apps);
                    cx.notify();
                }
            });
        })
        .detach();
        self.sync_desktop(cx);
        self.sync_browser(cx);
        self.sync_pads();
        cx.notify();
    }

    /// Back to the TV: its settings, and the home screen in front.
    pub(super) fn leave_desktop(&mut self, cx: &mut Context<Self>) {
        let Some(desktop) = self.desktop.take() else { return };
        windows::DESKTOP.store(false, Ordering::Relaxed);
        switch("tv", |_| ());
        self.close_keyboard(cx);
        for handle in [desktop.menu, desktop.bar, desktop.behind].into_iter().flatten() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
        self.sync_browser(cx);
        self.sync_pads();
        cx.notify();
    }

    /// Keeps the desktop's own windows open and the volume right.
    pub(super) fn sync_desktop(&mut self, cx: &mut Context<Self>) {
        let screen = self.screen(cx);
        let k = f32::from(screen.width) / 1920.;
        let events = self.events.clone();
        let Some(desktop) = &mut self.desktop else { return };
        if desktop.sound_at.is_none_or(|at| at.elapsed() >= SOUND_EVERY) {
            desktop.sound_at = Some(Instant::now());
            std::thread::spawn(move || {
                if let Ok(audio) = audio::read() {
                    let _ = events.unbounded_send(Event::DesktopSound(audio.volume_of, audio.volume, audio.muted));
                }
            });
        }
        // Closed by the compositor (the screen went away): made again.
        let gone = |handle: &mut Option<AnyWindowHandle>, cx: &mut Context<Self>| {
            if handle.is_some_and(|handle| handle.update(cx, |_, _, _| ()).is_err()) {
                *handle = None;
            }
        };
        gone(&mut desktop.behind, cx);
        gone(&mut desktop.bar, cx);
        gone(&mut desktop.menu, cx);
        if desktop.behind.is_some() && desktop.bar.is_some() {
            return;
        }
        let picture = wallpaper().or_else(|| self.focused().hero.clone());
        let home = cx.entity();
        // They read the home screen as they are drawn, busy here.
        cx.defer(move |cx| {
            let (behind, bar) = home.read_with(cx, |home, _| home.desktop.as_ref().map_or((true, true), |desktop| (desktop.behind.is_some(), desktop.bar.is_some())));
            if !behind {
                let view = home.clone();
                let opened = cx.open_window(layer("molcajete-desktop", screen, Layer::Background, None), |_, cx| cx.new(|_| Behind { home: view, picture }));
                home.update(cx, |home, _| keep(home, opened.map(Into::into), |desktop| &mut desktop.behind));
            }
            if !bar {
                let view = home.clone();
                let opened = cx.open_window(layer("molcajete-bar", screen, Layer::Top, Some(px(BAR * k))), |_, cx| {
                    cx.new(|cx| {
                        cx.observe(&view, |_, _, cx| cx.notify()).detach();
                        Bar { home: view }
                    })
                });
                home.update(cx, |home, _| keep(home, opened.map(Into::into), |desktop| &mut desktop.bar));
            }
        });
    }

    /// The session would not switch: back to where it was.
    pub(super) fn no_desktop(&mut self, cx: &mut Context<Self>) {
        if self.on_desktop() {
            self.come_home(cx);
            self.notify("Desktop", "This session could not switch to it", RED);
        }
    }

    pub(super) fn on_desktop_sound(&mut self, sound: (Option<u32>, f32, bool)) {
        if let Some(desktop) = &mut self.desktop {
            desktop.sound = Some(sound);
        }
    }

    /// The menu of apps, opened, or put away again.
    fn toggle_menu(&mut self, cx: &mut Context<Self>) {
        let Some(desktop) = &mut self.desktop else { return };
        if let Some(handle) = desktop.menu.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            return;
        }
        let apps = desktop.apps.clone();
        let screen = self.screen(cx);
        let home = cx.entity();
        cx.defer(move |cx| {
            // Over all but the bar, so its buttons can still be pressed.
            let size = gpui::size(screen.width, screen.height - px(BAR * f32::from(screen.width) / 1920.));
            let mut options = layer("molcajete-menu", size, Layer::Top, None);
            options.focus = true;
            if let WindowKind::LayerShell(layer) = &mut options.kind {
                // It is typed into to find an app.
                layer.keyboard_interactivity = KeyboardInteractivity::Exclusive;
            }
            let view = home.clone();
            let opened = cx.open_window(options, |window, cx| {
                cx.new(|cx| {
                    let focus = cx.focus_handle();
                    focus.focus(window, cx);
                    Menu { home: view, apps, typed: String::new(), at: 0, focus }
                })
            });
            home.update(cx, |home, _| keep(home, opened.map(Into::into), |desktop| &mut desktop.menu));
        });
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.desktop.as_ref().is_some_and(|desktop| desktop.menu.is_some()) {
            self.toggle_menu(cx);
        }
    }

    /// A window's button on the bar: brings it forward, or puts it away when
    /// it is the one in front.
    fn press_window(&mut self, window: &windows::Window) {
        let its = windows::Match::titled(&window.app_id, &window.title);
        if self.screen.active.as_ref() == Some(window) {
            windows::minimize(its);
        } else {
            windows::bring_forward(its);
        }
    }

    fn toggle_keyboard(&mut self, cx: &mut Context<Self>) {
        match self.keyboard.is_some() {
            true => self.close_keyboard(cx),
            false => self.open_keyboard(cx),
        }
    }

    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        if let Some((of, _, muted)) = self.desktop.as_mut().and_then(|desktop| desktop.sound.as_mut()) {
            *muted = !*muted;
            let (of, muted) = (*of, *muted);
            std::thread::spawn(move || audio::set_mute(of, muted));
            cx.notify();
        }
    }
}

/// A window just opened, kept if the desktop is still up, else closed again.
fn keep(home: &mut Home, opened: gpui::Result<AnyWindowHandle>, place: impl Fn(&mut Desktop) -> &mut Option<AnyWindowHandle>) {
    match (opened, &mut home.desktop) {
        (Ok(handle), Some(desktop)) => *place(desktop) = Some(handle),
        (Ok(_), None) => {}
        (Err(error), _) => eprintln!("molcajete: desktop: {error}"),
    }
}

/// A picture of the owner's own to go behind the windows.
fn wallpaper() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    ["jpg", "png", "webp"].iter().map(|kind| config.join(format!("molcajete/wallpaper.{kind}"))).find(|path| path.is_file())
}

/// A window of the desktop's own: over the whole screen but what the bar
/// takes, or (`tall`) the bar itself, which takes its height from the rest.
fn layer(name: &'static str, screen: Size<Pixels>, on: Layer, tall: Option<Pixels>) -> WindowOptions {
    let mut options = cursor::layer_options(name, screen);
    if let WindowKind::LayerShell(layer) = &mut options.kind {
        layer.layer = on;
        if let Some(tall) = tall {
            layer.anchor = Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT;
            layer.exclusive_zone = Some(tall);
            if let Some(WindowBounds::Windowed(bounds)) = &mut options.window_bounds {
                bounds.size.height = tall;
            }
        } else if on == Layer::Background {
            // Under the bar too.
            layer.exclusive_zone = Some(px(-1.));
        }
    }
    options
}

/// Lets the click's own window finish first: what it does may close it.
fn later(home: &Entity<Home>, cx: &mut gpui::App, act: impl FnOnce(&mut Home, &mut Context<Home>) + 'static) {
    let home = home.clone();
    cx.defer(move |cx| home.update(cx, act));
}

fn picture_of(icon: Option<&PathBuf>, name: &str, side: Pixels) -> AnyElement {
    match icon {
        Some(icon) => img(icon.clone()).size(side).flex_none().object_fit(ObjectFit::Contain).into_any_element(),
        None => div()
            .size(side)
            .flex_none()
            .rounded(side * 0.24)
            .bg(rgb(0x313244))
            .flex()
            .items_center()
            .justify_center()
            .text_size(side * 0.6)
            .text_color(rgb(TEXT))
            .child(name.chars().next().unwrap_or('?').to_uppercase().collect::<String>())
            .into_any_element(),
    }
}

/// What is behind the windows: a picture, dim. A click on it puts the menu
/// away; the other button opens it.
struct Behind {
    home: Entity<Home>,
    picture: Option<PathBuf>,
}

impl Render for Behind {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(rgb(0x000000))
            .children(self.picture.clone().map(|picture| img(picture).size_full().object_fit(ObjectFit::Cover).opacity(0.4)))
            .on_mouse_down(MouseButton::Right, cx.listener(|view, _, _, cx| later(&view.home, cx, Home::toggle_menu)))
    }
}

struct Bar {
    home: Entity<Home>,
}

impl Bar {
    fn button(id: &'static str, k: f32) -> gpui::Stateful<gpui::Div> {
        let u = |x: f32| px(x * k);
        div()
            .id(id)
            .h(u(BAR - 12.))
            .px(u(14.))
            .flex()
            .flex_none()
            .items_center()
            .gap(u(10.))
            .rounded(u(12.))
            .text_size(u(24.))
            .text_color(rgb(TEXT))
            .hover(|style| style.bg(hsla(0., 0., 1., 0.12)))
    }
}

impl Render for Bar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let k = f32::from(window.viewport_size().width) / 1920.;
        let u = |x: f32| px(x * k);
        let home = self.home.read(cx);
        let Some(desktop) = &home.desktop else { return div() };
        let (icon, words) = sound_words(desktop.sound);
        let active = home.screen.active.clone();
        let open: Vec<(windows::Window, Option<PathBuf>)> = home
            .screen
            .windows
            .iter()
            .filter(|window| on_bar(window))
            .map(|window| {
                let icon = match window.app_id.as_str() {
                    crate::youtube::APP_ID => desktop.icons.0.clone(),
                    crate::discord::APP_ID => desktop.icons.1.clone(),
                    app_id => app_of(&desktop.apps, app_id).and_then(|app| app.icon.clone()),
                };
                (window.clone(), icon)
            })
            .collect();
        let link = corner::link_view(&home.status.link, k, false);
        let menu_up = desktop.menu.is_some();
        let tasks = open.into_iter().enumerate().map(|(n, (window, icon))| {
            let front = active.as_ref() == Some(&window);
            let name = if window.title.is_empty() { window.app_id.clone() } else { window.title.clone() };
            div()
                .id(("window", n))
                .h(u(BAR - 12.))
                .max_w(u(290.))
                .min_w(u(60.))
                .flex_1()
                .px(u(12.))
                .flex()
                .items_center()
                .gap(u(10.))
                .rounded(u(12.))
                .bg(hsla(0., 0., 1., if front { 0.16 } else { 0.05 }))
                .hover(|style| style.bg(hsla(0., 0., 1., 0.22)))
                .text_size(u(22.))
                .text_color(rgb(if front { TEXT } else { SUBTEXT }))
                .child(picture_of(icon.as_ref(), &name, u(30.)))
                .child(div().min_w_0().truncate().child(name))
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    let window = window.clone();
                    later(&view.home, cx, move |home, _| home.press_window(&window))
                }))
        });
        div()
            .size_full()
            .flex()
            .items_center()
            .gap(u(8.))
            .px(u(10.))
            .bg(rgb(0x0b0b12))
            .border_t_1()
            .border_color(hsla(0., 0., 1., 0.12))
            .font_family("Patrick Hand")
            .child(
                Self::button("tv", k)
                    .child(icons::icon(icons::Icon::Tv, u(28.), rgb(LAVENDER)))
                    .child("TV")
                    .on_click(cx.listener(|view, _: &ClickEvent, _, cx| later(&view.home, cx, Home::come_home))),
            )
            .child(
                Self::button("apps", k)
                    .when(menu_up, |button| button.bg(hsla(0., 0., 1., 0.16)))
                    .child(icons::icon(icons::Icon::Grid, u(28.), rgb(LAVENDER)))
                    .child("Apps")
                    .on_click(cx.listener(|view, _: &ClickEvent, _, cx| later(&view.home, cx, Home::toggle_menu))),
            )
            .child(div().w(u(2.)).h(u(30.)).flex_none().bg(hsla(0., 0., 1., 0.12)))
            .child(div().flex_1().min_w_0().flex().items_center().gap(u(6.)).children(tasks))
            .child(
                Self::button("keyboard", k)
                    .child(icons::icon(icons::Icon::Keyboard, u(28.), rgb(TEXT)))
                    .on_click(cx.listener(|view, _: &ClickEvent, _, cx| later(&view.home, cx, Home::toggle_keyboard))),
            )
            .child(
                Self::button("sound", k)
                    .child(icons::icon(icon, u(28.), rgb(TEXT)))
                    .child(words)
                    .on_click(cx.listener(|view, _: &ClickEvent, _, cx| later(&view.home, cx, Home::toggle_mute)))
                    .on_scroll(cx.listener(|view, event: &ScrollEvent, _, cx| {
                        let up = f32::from(event.delta.pixel_delta(px(20.)).y);
                        if up != 0. {
                            later(&view.home, cx, move |home, cx| home.step_volume(up > 0., cx));
                        }
                    })),
            )
            .child(div().px(u(8.)).child(link))
            .child(div().px(u(12.)).text_size(u(28.)).text_color(rgb(TEXT)).child(corner::clock()))
    }
}

struct Menu {
    home: Entity<Home>,
    apps: Arc<Vec<App>>,
    typed: String,
    at: usize,
    focus: FocusHandle,
}

impl Menu {
    fn start(&mut self, command: String, cx: &mut Context<Self>) {
        later(&self.home, cx, move |home, cx| {
            home.close_menu(cx);
            sound::play(Sound::Select);
            super::apps::launch_on_desktop(&command);
        });
    }

    fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let count = matching(&self.apps, &self.typed).len();
        let last = count.saturating_sub(1);
        match event.keystroke.key.as_str() {
            "escape" => return later(&self.home, cx, Home::close_menu),
            "enter" => {
                if let Some(app) = matching(&self.apps, &self.typed).get(self.at) {
                    let command = app.command.clone();
                    self.start(command, cx);
                }
                return;
            }
            "backspace" => {
                self.typed.pop();
                self.at = 0;
            }
            "left" => self.at = self.at.saturating_sub(1),
            "right" => self.at = (self.at + 1).min(last),
            "up" => self.at = self.at.saturating_sub(COLUMNS),
            "down" => self.at = (self.at + COLUMNS).min(last),
            _ => {
                let Some(typed) = event.keystroke.key_char.as_ref().filter(|typed| !typed.chars().any(char::is_control)) else { return };
                if self.typed.chars().count() < 40 {
                    self.typed.push_str(typed);
                }
                self.at = 0;
            }
        }
        cx.notify();
    }
}

impl Render for Menu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let k = f32::from(window.viewport_size().width) / 1920.;
        let u = |x: f32| px(x * k);
        let cell = (MENU.0 - 48.) / COLUMNS as f32;
        let found: Vec<App> = matching(&self.apps, &self.typed).into_iter().cloned().collect();
        let none = found.is_empty();
        let tiles = found.into_iter().enumerate().map(|(n, app)| {
            let command = app.command.clone();
            div()
                .id(("app", n))
                .w(u(cell))
                .h(u(142.))
                .p(u(8.))
                .flex()
                .flex_col()
                .items_center()
                .gap(u(8.))
                .rounded(u(16.))
                .when(n == self.at, |tile| tile.bg(hsla(0., 0., 1., 0.08)))
                .hover(|style| style.bg(hsla(0., 0., 1., 0.14)))
                .child(picture_of(app.icon.as_ref(), &app.name, u(64.)))
                .child(div().w_full().text_center().text_size(u(21.)).line_height(u(24.)).line_clamp(2).child(app.name))
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| view.start(command.clone(), cx)))
        });
        let field = match self.typed.is_empty() {
            true => div().text_color(rgb(OVERLAY)).child("Type to find an app"),
            false => div().text_color(rgb(TEXT)).child(self.typed.clone()),
        };
        div()
            .size_full()
            .relative()
            .font_family("Patrick Hand")
            .text_color(rgb(TEXT))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|view, event, _, cx| view.key(event, cx)))
            // Anywhere else puts it away.
            .on_any_mouse_down(cx.listener(|view, _, _, cx| later(&view.home, cx, Home::close_menu)))
            .child(
                div()
                    .absolute()
                    .left(u(12.))
                    .bottom(u(12.))
                    .w(u(MENU.0))
                    .h(u(MENU.1))
                    .p(u(24.))
                    .flex()
                    .flex_col()
                    .gap(u(18.))
                    .rounded(u(24.))
                    .bg(hsla(240. / 360., 0.24, 0.06, 0.98))
                    .border_1()
                    .border_color(hsla(0., 0., 1., 0.16))
                    .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .h(u(56.))
                            .flex_none()
                            .px(u(18.))
                            .flex()
                            .items_center()
                            .gap(u(14.))
                            .rounded(u(14.))
                            .bg(hsla(0., 0., 1., 0.07))
                            .text_size(u(26.))
                            .child(icons::icon(icons::Icon::Search, u(26.), rgb(SUBTEXT)))
                            .child(field),
                    )
                    .child(match none {
                        true => div().p(u(12.)).text_size(u(26.)).text_color(rgb(SUBTEXT)).child("No app by that name").into_any_element(),
                        false => div().id("apps").flex_1().min_h_0().overflow_y_scroll().flex().flex_wrap().content_start().children(tiles).into_any_element(),
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, app_id: &str) -> App {
        App { name: name.into(), command: name.to_lowercase(), app_id: app_id.into(), icon: None }
    }

    #[test]
    fn a_window_finds_its_app() {
        let apps = [app("Prism Launcher", "org.prismlauncher.PrismLauncher"), app("Foot", "foot"), app("Google Chrome", "google-chrome"), app("Steam", "steam")];
        let name = |app_id: &str| app_of(&apps, app_id).map(|app| app.name.as_str());
        assert_eq!(name("google-chrome"), Some("Google Chrome"));
        assert_eq!(name("PrismLauncher"), Some("Prism Launcher"));
        assert_eq!(name("Foot"), Some("Foot"));
        assert_eq!(name("steamwebhelper"), Some("Steam"));
        assert_eq!(name("something.else"), None);
        assert_eq!(name(""), None);
    }

    #[test]
    fn games_and_big_picture_stay_full_screen() {
        let window = |app_id: &str, title: &str| windows::Window { app_id: app_id.into(), title: title.into(), game: None };
        assert!(opens_up(&window("google-chrome", "New Tab")) && opens_up(&window("molcajete-discord", "Discord")));
        assert!(!opens_up(&window("steamwebhelper", "Steam Big Picture Mode")) && !opens_up(&window("Minecraft 1.8.9", "Minecraft 1.8.9")));
        assert!(!opens_up(&window("molcajete", "molcajete")) && !on_bar(&window("molcajete", "molcajete")));
        assert!(on_bar(&window("steamwebhelper", "Steam Big Picture Mode")) && on_bar(&window("molcajete-youtube", "YouTube")));
        assert!(on_bar(&window("mpv", "Frieren - mpv")) && !on_bar(&window("mpv", "No file - mpv")));
    }

    #[test]
    fn typing_narrows_the_menu() {
        let apps = [app("Blueman Manager", "a"), app("Files", "b"), app("Image Viewer", "c"), app("Manager", "d")];
        let names = |typed: &str| matching(&apps, typed).iter().map(|app| app.name.as_str()).collect::<Vec<_>>();
        assert_eq!(names("").len(), 4);
        assert_eq!(names("man"), ["Manager", "Blueman Manager"]);
        assert_eq!(names(" view im "), ["Image Viewer"]);
        assert!(names("zzz").is_empty());
    }

    #[test]
    fn the_volume_says_when_it_is_muted() {
        assert_eq!(sound_words(Some((None, 0.45, false))).1, "45");
        assert_eq!(sound_words(Some((None, 0.45, true))).1, "Muted");
        assert_eq!(sound_words(None).1, "");
    }
}
