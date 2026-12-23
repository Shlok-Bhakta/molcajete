//! The browser, Discord and YouTube from the home screen: the pointer and
//! the remote's keys while they are in front, and casting to YouTube.

use super::*;

impl Home {
    /// The controller's pointer is on while the web browser, Discord or
    /// another app made for a mouse (Prism Launcher) is in front, and its
    /// cursor is drawn over it; both go when anything else
    /// comes forward, so the pointer never fights Steam or the home screen.
    /// As the mouse (Select + B) it is on, and drawn, over anything.
    pub(super) fn sync_browser(&mut self, cx: &mut Context<Self>) {
        let front = self.points();
        if !self.screen.browser_in_front() {
            // Full screen again when it next comes forward (windows.rs).
            windows::BROWSER_BARS.store(false, Ordering::Relaxed);
        }
        self.browser.store(front, Ordering::Relaxed);
        // The keys the browser buttons press are typed as by the on-screen
        // keyboard; the device is made as the browser comes forward, so the
        // compositor has it before the first press (the mouse's cursor may
        // already be up). Not for the mouse alone.
        if front && self.typist.is_none() {
            self.typist();
        }
        // The desktop has the compositor's own pointer.
        let shown = (front || self.mouse.load(Ordering::Relaxed)) && !self.on_desktop();
        if shown && self.cursor.is_none() {
            // The card of controls is the browser's (Y shows its bars), so
            // it waits for the browser rather than come up over Discord.
            let hint = self.screen.browser_in_front() && cursor::take_hint();
            let (x, y) = (crate::pointer::WIDTH / 2., crate::pointer::HEIGHT / 2.);
            let options = cursor::window_options(self.screen(cx));
            match cx.open_window(options, |window, cx| {
                cursor::click_through(window);
                cx.new(|_| CursorView::new(x, y, hint))
            }) {
                Ok(handle) => self.cursor = Some(handle),
                Err(error) => eprintln!("molcajete: no pointer window: {error}"),
            }
        } else if !shown {
            // YouTube's remote keys too.
            if self.screen.youtube_in_front() && self.typist.is_none() {
                self.typist();
            }
            if let Some(handle) = self.cursor.take() {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
        } else if let Some(handle) = self.cursor {
            // Lets the pointer fade once it rests.
            let _ = handle.update(cx, |_, _, cx| cx.notify());
        }
    }

    /// Whether the controllers drive the pointer of what is in front. Not
    /// under quick settings: A on a row there would click what is under the
    /// pointer too, and B go back a page besides closing the panel.
    fn points(&self) -> bool {
        self.screen.pointer_in_front() && !self.quick_in_front()
    }

    /// `points`, told to the thread that reads the controllers at once
    /// rather than at the next look.
    pub(super) fn tell_points(&self) {
        self.browser.store(self.points(), Ordering::Relaxed);
    }

    /// The controller becomes a mouse over anything on screen (Select + B),
    /// or stops being one. The keyboard and the mouse each want the pads to
    /// themselves, so either one opening puts the other away.
    pub(super) fn set_mouse(&mut self, on: bool, cx: &mut Context<Self>) {
        if on == self.mouse.load(Ordering::Relaxed) {
            return;
        }
        if on {
            self.close_keyboard(cx);
        }
        self.mouse.store(on, Ordering::Relaxed);
        sound::play(if on { Sound::Open } else { Sound::Close });
        // The cursor comes, or goes, now rather than at the next tick.
        self.sync_browser(cx);
    }

    pub(super) fn mouse_on(&self) -> bool {
        self.mouse.load(Ordering::Relaxed)
    }

    /// A controller press while YouTube is in front: the key its remote
    /// would press (youtube.rs).
    pub(super) fn remote(&mut self, nav: Nav) {
        if let Some(key) = youtube::remote_key(nav)
            && let Some(typist) = self.typist()
        {
            typist.chord(&[], key);
        }
    }

    /// A phone cast to YouTube (dial.rs): YouTube's TV interface opens with
    /// the phone's pairing code, in front of whatever was showing. One that
    /// is already open is started again, since the code is only read when
    /// the page loads.
    pub(super) fn cast(&mut self, cast: crate::dial::Cast) {
        let command = match cast {
            crate::dial::Cast::Launch(query) => match youtube::cast_url(&query) {
                Some(url) => Some(youtube::command(&url)),
                None => return eprintln!("molcajete: casting: refused {query:?}"),
            },
            crate::dial::Cast::Stop => None,
        };
        // Numbered: a YouTube that ends within seconds of this cast did not
        // start (cast_watch.rs).
        let number = self.cast_watch.start(command.is_some());
        if command.is_some() {
            // Nor a game waiting on its last run, over the cast.
            self.cancel_pending_steam();
            self.notify("Casting", "YouTube is opening for your phone", GREEN);
            // The cast's YouTube takes the place of one its tile was
            // opening: that one is closed for it (stop_and_wait), and its
            // quick end is not a YouTube that failed to start. Nor is its
            // window still on its way, if it was the last thing started.
            let latest = self.opening.iter().max_by_key(|(_, _, at)| *at).map(|(find, _, _)| find.app_id.clone());
            if latest.as_deref() == Some(youtube::APP_ID) {
                windows::handed_over_nothing();
            }
            self.opening.retain(|(find, _, _)| find.app_id != youtube::APP_ID);
            // Coming home a moment ago must not pull the home screen back
            // over the cast.
            self.stay_home = None;
            self.leave_steam = None;
            self.video_asked = None;
        }
        if crate::dry_launch() {
            return eprintln!("molcajete: would restart YouTube for a cast: {command:?}");
        }
        // Waiting for the old one to close takes a moment: not on this
        // thread, and one cast at a time. Casts that come together (a phone
        // that sent twice, two phones) come down to the newest, rather than
        // each closing the YouTube the other just opened.
        // The helper is watched and timed, so a YouTube that ends at once
        // (Chrome missing, or closing straight away) is said, not left at
        // "opening".
        // A cast's number and command, or None to stop.
        type Casts = std::sync::mpsc::Sender<Option<(u64, String)>>;
        static CASTS: std::sync::OnceLock<std::sync::Mutex<Casts>> = std::sync::OnceLock::new();
        let events = self.events.clone();
        let casts = CASTS.get_or_init(|| {
            std::sync::Mutex::new(crate::tools::serial("casts", true, move |cast: Option<(u64, String)>| {
                youtube::stop_and_wait();
                let Some((number, command)) = cast else { return };
                match std::process::Command::new("sh").arg("-c").arg(&command).spawn() {
                    Ok(mut child) => {
                        let (events, started) = (events.clone(), std::time::Instant::now());
                        std::thread::spawn(move || {
                            let code = child.wait().ok().and_then(|status| status.code());
                            let ended = super::cast_watch::Ended::Exit(started.elapsed(), code);
                            let _ = events.unbounded_send(Event::CastEnded(number, ended));
                        });
                    }
                    Err(error) => {
                        eprintln!("molcajete: could not start `{command}`: {error}");
                        let _ = events.unbounded_send(Event::CastEnded(number, super::cast_watch::Ended::NoShell));
                    }
                }
            }))
        });
        let _ = casts.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).send(command.map(|command| (number, command)));
    }

    /// The virtual keyboard, made the first time it is needed.
    pub(super) fn typist(&mut self) -> Option<&mut Typist> {
        if self.typist.is_none() {
            match Typist::new("molcajete keyboard") {
                Ok(typist) => self.typist = Some(typist),
                Err(error) => eprintln!("molcajete: no virtual keyboard: {error}"),
            }
        }
        self.typist.as_mut()
    }

    /// The pointer moved, or a browser button was pressed (input.rs).
    pub(super) fn on_browse(&mut self, news: Browse, cx: &mut Context<Self>) {
        use evdev::KeyCode as K;
        // News from just before something else came forward.
        if !self.screen.pointer_in_front() && !self.mouse_on() {
            return;
        }
        if let Some(handle) = self.cursor {
            let _ = handle.update(cx, |view, _, cx| {
                match news {
                    Browse::Cursor { x, y, pressed } => {
                        view.moved(x, y, pressed);
                        if pressed {
                            view.dismiss_hint();
                        }
                    }
                    _ => view.dismiss_hint(),
                }
                cx.notify();
            });
        }
        match news {
            Browse::Cursor { .. } => {}
            Browse::Back => {
                let pages = self.screen.browser_in_front() || self.screen.discord_in_front();
                if let Some(typist) = self.typist() {
                    if pages {
                        typist.chord(&[K::KEY_LEFTALT], K::KEY_LEFT);
                    } else {
                        typist.chord(&[], K::KEY_ESC);
                    }
                }
            }
            Browse::Tab { next } => {
                let held: &[K] = if next { &[K::KEY_LEFTCTRL] } else { &[K::KEY_LEFTCTRL, K::KEY_LEFTSHIFT] };
                if let Some(typist) = self.typist() {
                    typist.chord(held, K::KEY_TAB);
                }
            }
            // Discord stays full screen: its page has nothing for the
            // address bar to do (discord.rs).
            Browse::Bars if !self.screen.browser_in_front() => {}
            Browse::Bars => {
                // Out of full screen and filling the screen, which shows the
                // browser's own tabs and address bar; again to go back.
                let bars = !windows::BROWSER_BARS.load(Ordering::Relaxed);
                windows::BROWSER_BARS.store(bars, Ordering::Relaxed);
                crate::toplevel::set_fullscreen(windows::BROWSER_APP_ID, !bars);
            }
        }
    }
}
