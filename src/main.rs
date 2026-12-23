//! molcajete: a TV console home screen driven by game controllers.
//!
//! Run with `--windowed` to get a 1280x720 window instead of full screen.

mod apps;
mod away;
mod choices;
mod clock;
mod cursor;
mod detail;
mod dial;
mod devtools;
mod discord;
mod english;
#[cfg(test)]
mod fuzz;
mod grab;
mod health;
mod home;
mod icons;
mod input;
mod instance;
mod jellyfin;
mod keyboard;
mod leftovers;
mod library;
mod messages;
mod motion;
mod pictures;
mod phones;
mod player;
mod plugged;
mod pointer;
mod prism;
mod requests;
mod schedule;
mod seat;
mod settings;
mod sound;
mod spot;
mod status;
mod steam;
mod text;
mod timing;
mod tools;
mod toplevel;
mod trash;
mod tv;
mod update;
mod versions;
mod watch;
mod windows;
mod youtube;

use std::borrow::Cow;

use gpui::{
    App, Bounds, KeyBinding, WindowBounds, WindowOptions, actions, prelude::*, px, size,
};
use gpui_platform::application;

actions!(molcajete, [Left, Right, Up, Down, JumpBack, JumpOn, Select, Back, Secondary, Details, Find, Quit]);

/// `MOLCAJETE_DRY_LAUNCH`: a test copy, which must not start apps or videos.
/// Steam and Chrome hand a launch to the copy already running in the real
/// session, so a hidden test run would otherwise open them on the TV.
pub fn dry_launch() -> bool {
    static DRY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DRY.get_or_init(|| std::env::var_os("MOLCAJETE_DRY_LAUNCH").is_some_and(|value| !value.is_empty() && value != "0"))
}

/// A copy run for tests or screenshots: dry (`dry_launch`), or one that
/// plays real videos but leaves the controllers alone
/// (`MOLCAJETE_NO_CONTROLLERS`). The TV's copy is neither, so the
/// `MOLCAJETE_PREVIEW_*` switches, which all ask for this, can never act
/// there whatever is in its environment.
pub fn test_copy() -> bool {
    dry_launch() || std::env::var_os("MOLCAJETE_NO_CONTROLLERS").is_some()
}

/// Keeps what was freed from piling up: the allocator gives the dozens of
/// threads that come and go pools of their own, up to eight for each core,
/// and each keeps holes that no other fills. After eight minutes of pressing
/// everything that was 100 MB of 240. (Its threshold for giving a large block
/// back whole is left alone: lower, frames with a new picture took longer.)
fn tidy_memory() {
    // SAFETY: only a setting of the allocator, before any other thread.
    unsafe { libc::mallopt(libc::M_ARENA_MAX, 4) };
}

fn main() {
    tidy_memory();
    // The packaging points LD_LIBRARY_PATH at the libraries this app opens at
    // run time (Vulkan, Wayland). The loader has already read it by now, so
    // drop it: everything launched from here (mpv, Steam, Chrome) must use
    // its own libraries, or it can load mismatched ones and fail to start.
    // Safe: nothing else is running yet.
    unsafe { std::env::remove_var("LD_LIBRARY_PATH") };

    // Started as YouTube's helper, which holds its Chrome's DevTools pipe
    // (youtube.rs): no window of its own, only Chrome's.
    let args: Vec<String> = std::env::args().collect();
    if let Some(url) = youtube::helper(&args) {
        std::process::exit(youtube::run_helper(url));
    }
    // Started as Discord's helper, which gives its Chrome the microphone and
    // then becomes it (discord.rs).
    if discord::helper(&args) {
        std::process::exit(discord::run_helper());
    }

    // One home screen per display, taken before any controller, virtual
    // device or sound is touched (instance.rs). Held until this process
    // ends.
    let (_instance, lock) = match instance::take() {
        Ok(taken) => taken,
        Err(why) => {
            eprintln!("molcajete: {why}");
            std::process::exit(2);
        }
    };
    // If the last start died soon after starting, the kept cache is set
    // aside before anything reads it (health.rs).
    health::start(&lock);

    timing::note(|| "start".into());
    let windowed = std::env::args().any(|arg| arg == "--windowed");
    settings::prefs::apply();

    application().run(move |cx: &mut App| {
        timing::note(|| "app running".into());
        cx.text_system()
            .add_fonts(vec![Cow::Borrowed(
                include_bytes!("../assets/fonts/PatrickHand-Regular.ttf").as_slice(),
            )])
            .expect("load the bundled font");

        cx.bind_keys([
            KeyBinding::new("left", Left, None),
            KeyBinding::new("right", Right, None),
            KeyBinding::new("up", Up, None),
            KeyBinding::new("down", Down, None),
            KeyBinding::new("pageup", JumpBack, None),
            KeyBinding::new("pagedown", JumpOn, None),
            KeyBinding::new("enter", Select, None),
            KeyBinding::new("escape", Back, None),
            KeyBinding::new("x", Secondary, None),
            KeyBinding::new("y", Details, None),
            KeyBinding::new("/", Find, None),
            KeyBinding::new("ctrl-q", Quit, None),
        ]);
        cx.on_action(|_: &Quit, cx| {
            health::stopped();
            cx.quit()
        });
        // Quitting, or the session gone, ends here. Dropped as usual, the
        // window and the GPU's driver go after the display does: at the end
        // of every session the driver closed its connection to an Xwayland
        // no longer there, which exits from inside the unloading and
        // aborts (a crash report, and a slower log out).
        cx.on_app_quit(|_| -> std::future::Ready<()> { health::leave(0) }).detach();

        let bounds = Bounds::centered(None, size(px(1280.), px(720.)), cx);
        let options = WindowOptions {
            titlebar: None,
            app_id: Some("molcajete".into()),
            window_bounds: Some(if windowed {
                WindowBounds::Windowed(bounds)
            } else {
                WindowBounds::Fullscreen(bounds)
            }),
            ..Default::default()
        };
        timing::note(|| "opening the window".into());
        cx.open_window(options, |window, cx| {
            timing::note(|| "window open".into());
            let shelves = library::shelves();
            timing::note(|| "games read".into());
            cx.new(|cx| home::Home::new(shelves, window, cx))
        })
        .expect("open the window");
        cx.activate(true);
    });
}
