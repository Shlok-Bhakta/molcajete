//! molcajete: a TV console home screen driven by game controllers.
//!
//! Run with `--windowed` to get a 1280x720 window instead of full screen.

mod grab;
mod home;
mod input;
mod jellyfin;
mod keyboard;
mod library;
mod update;
mod windows;

use std::borrow::Cow;

use gpui::{
    App, Bounds, KeyBinding, WindowBounds, WindowOptions, actions, prelude::*, px, size,
};
use gpui_platform::application;

actions!(molcajete, [Left, Right, Up, Down, Select, Back, Secondary, Quit]);

fn main() {
    let windowed = std::env::args().any(|arg| arg == "--windowed");

    application().run(move |cx: &mut App| {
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
            KeyBinding::new("enter", Select, None),
            KeyBinding::new("escape", Back, None),
            KeyBinding::new("x", Secondary, None),
            KeyBinding::new("ctrl-q", Quit, None),
        ]);
        cx.on_action(|_: &Quit, cx| cx.quit());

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
        cx.open_window(options, |window, cx| {
            cx.new(|cx| home::Home::new(library::shelves(), window, cx))
        })
        .expect("open the window");
        cx.activate(true);
    });
}
