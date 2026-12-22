//! The on-screen keyboard from the home screen: opening it over whatever is
//! in front, its keys typed into the app or the search field, and closing it.

use super::*;

impl Home {
    pub(super) fn open_keyboard(&mut self, cx: &mut Context<Self>) {
        self.open_keyboard_at(false, None, cx);
    }

    /// The overlay's edge is fixed when it is created, so moving it means
    /// closing it and opening it again at the other end, with the same
    /// `board` (focus and layer).
    pub(super) fn open_keyboard_at(&mut self, at_top: bool, board: Option<Board>, cx: &mut Context<Self>) {
        if self.keyboard.is_some() {
            return;
        }
        // On the search page the keyboard edits the home screen's own
        // field; anywhere else it types through a virtual keyboard.
        let searching = self.search_in_front() && self.screen.home_in_front();
        if !searching && self.typist.is_none() {
            match Typist::new("molcajete keyboard") {
                Ok(typist) => self.typist = Some(typist),
                Err(error) => {
                    eprintln!("molcajete: no keyboard to type with: {error}");
                    self.notify("No keyboard here", "This machine does not let it type into other apps", RED);
                    return;
                }
            }
        }
        let options = WindowOptions {
            titlebar: None,
            focus: false,
            app_id: Some("molcajete-keyboard".into()),
            window_background: WindowBackgroundAppearance::Transparent,
            // Laid out for 1920 wide and scaled to the screen, like the
            // controls: a fixed 1920 left it half size on a 4K TV at scale 1.
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: keyboard_size(self.screen(cx)),
            })),
            // An overlay along the bottom that never takes keyboard focus, so
            // what it types goes to the app underneath.
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "molcajete-keyboard".into(),
                layer: Layer::Overlay,
                anchor: Anchor::LEFT | Anchor::RIGHT | if at_top { Anchor::TOP } else { Anchor::BOTTOM },
                keyboard_interactivity: KeyboardInteractivity::None,
                ..Default::default()
            }),
            ..Default::default()
        };
        let already_grabbed = self.keyboard_open.load(Ordering::Relaxed);
        if searching {
            self.search_to_field();
        }
        let board = board.unwrap_or_else(|| Board::new(searching));
        let clicks = self.keys.clone();
        let view = |cx: &mut gpui::App| {
            cx.new(|cx| {
                let mut view = KeyboardView::new(board, clicks, cx);
                view.at_top = at_top;
                view
            })
        };
        match cx.open_window(options, |_, cx| view(cx)) {
            Ok(handle) => {
                // The keyboard takes the pads from the mouse (Select + B).
                self.set_mouse(false, cx);
                if !already_grabbed {
                    sound::play(Sound::Open);
                }
                self.keyboard = Some(handle);
                if !already_grabbed && std::env::var_os("MOLCAJETE_NO_CONTROLLERS").is_none() {
                    self.keyboard_open.store(true, Ordering::Relaxed);
                    // A flag of this opening's own: readers and the search
                    // for new pads left from one closed a moment ago must
                    // not carry on into this one.
                    self.keyboard_session = Arc::new(AtomicBool::new(true));
                    grab::grab(self.keyboard_session.clone(), self.keys.clone());
                }
            }
            Err(error) => {
                eprintln!("molcajete: the keyboard did not open: {error}");
                self.notify("The keyboard did not open", "Try once more", RED);
            }
        }
    }

    pub(super) fn close_keyboard(&mut self, cx: &mut Context<Self>) {
        if self.keyboard.is_some() {
            sound::play(Sound::Close);
        }
        self.put_keyboard_away(cx);
    }

    /// The same without a sound.
    pub(super) fn put_keyboard_away(&mut self, cx: &mut Context<Self>) {
        self.keyboard_open.store(false, Ordering::Relaxed);
        self.keyboard_session.store(false, Ordering::Relaxed);
        if let Some(handle) = self.keyboard.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    pub(super) fn keyboard_key(&mut self, key: Key, cx: &mut Context<Self>) {
        self.last_input = Instant::now();
        // The keyboard has the pads while it is up, so their presses come
        // here, not to `on_pad`: in the sleep timer's last minute they keep
        // the machine up too, rather than let it sleep mid-word.
        let seen = self.screen.home_in_front() || self.screen.player_in_front();
        let snoozed = self.snooze(cx);
        if !listen::goes_on_after_snooze(snoozed, seen) {
            return;
        }
        // Select + Start comes home from anywhere, the keyboard up or not
        // (it would otherwise type Enter into whatever is in front). After
        // the snooze above, so a press that only snoozes leaves it open.
        if key == Key::Home {
            self.close_keyboard(cx);
            return self.on_pad(Nav::Home, false, cx);
        }
        // Select + B: the mouse in the keyboard's place (it puts the
        // keyboard away).
        if key == Key::Mouse {
            return self.set_mouse(true, cx);
        }
        let Some(handle) = self.keyboard else {
            // The pads must never stay grabbed with no keyboard to show for it.
            self.close_keyboard(cx);
            return;
        };
        let Ok((action, at_top, board)) =
            handle.update(cx, |view, _, cx| (view.key(key, cx), view.at_top, view.board.clone()))
        else {
            // The window went away underneath us.
            self.keyboard = None;
            self.close_keyboard(cx);
            return;
        };
        // On the search page the keyboard stays at the bottom: at the top it
        // would cover the field.
        if key == Key::Flip && !board.direct {
            // Keep the grab and the board; only the window moves.
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            self.keyboard = None;
            self.open_keyboard_at(!at_top, Some(board), cx);
            if self.keyboard.is_none() {
                self.close_keyboard(cx);
            }
            return;
        }
        if board.direct {
            // Another app came to the front: the field being edited is no
            // longer the one on screen.
            if !self.home_active && !self.screen.home_in_front() {
                self.close_keyboard(cx);
                return;
            }
            self.search_keyboard(action, cx);
            return;
        }
        match action {
            Action::Close => self.close_keyboard(cx),
            // OK: Enter, and done with the keyboard. Not over the home screen
            // itself, which would take that Enter, arriving after the
            // keyboard is gone, as a press on the focused tile.
            Action::Accept => {
                if !self.home_active && !self.screen.home_in_front() {
                    self.type_out(action);
                }
                self.close_keyboard(cx);
                // OK saves a Requests text box, as Start does.
                if self.requests_typing() && self.screen.home_in_front() {
                    self.requests_nav(Nav::Select, cx);
                }
            }
            _ => self.type_out(action),
        }
    }

    pub(super) fn type_out(&mut self, action: Action) {
        if let Some(typist) = self.typist.as_mut() {
            typist.act(action);
        }
    }
}

/// The keyboard overlay across a screen this big: the full width, and its
/// 1080p height scaled by the same amount, so it keeps its shape.
fn keyboard_size(screen: Size<Pixels>) -> Size<Pixels> {
    let k = f32::from(screen.width) / 1920.;
    size(screen.width, px(keyboard::HEIGHT * k))
}

#[cfg(test)]
mod keyboard_size_tests {
    use gpui::{px, size};

    #[test]
    fn fills_the_width_and_keeps_its_shape() {
        let height = crate::keyboard::HEIGHT;
        // 4K at scale 1: twice the 1080p size, so the keys are not half size.
        assert_eq!(super::keyboard_size(size(px(3840.), px(2160.))), size(px(3840.), px(height * 2.)));
        // 1080p, or 4K at scale 2: as laid out.
        assert_eq!(super::keyboard_size(size(px(1920.), px(1080.))), size(px(1920.), px(height)));
    }
}
