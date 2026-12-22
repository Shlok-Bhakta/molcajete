//! Jellyfin from the home screen: signing in at start, Quick Connect with
//! its code on screen, and reading the shelves now and then.

use super::*;

/// How long Jellyfin may take to start after a boot: about ten seconds more
/// than the home screen here.
const STARTING: Duration = Duration::from_secs(30);

impl Home {
    /// Signs in with a saved session, or offers the Connect tile.
    pub(super) fn start_jellyfin(&mut self) {
        // A test copy leaves the cache as it is.
        if !crate::dry_launch() {
            jellyfin::prune_pictures();
        }
        let events = self.events.clone();
        match Session::load() {
            // A server that is not answering yet (still starting after a
            // boot, or paged out to disk) is asked again, rather than taken
            // for a sign-in that expired: often while it may be starting,
            // then more slowly each time.
            Some(session) => {
                // The shelves as they were last time, in the very first
                // frame: after an update the server may take seconds to
                // answer, and even the first event is handled only once that
                // frame is on screen. Two small files, read in a millisecond
                // or two; anything read from the server replaces them.
                if let Some(lists) = jellyfin::kept_shelves(&session, KEPT_LISTS) {
                    self.set_media_shelves(lists, false);
                }
                if let Some(libraries) = jellyfin::kept_shelves(&session, KEPT_LIBRARIES) {
                    self.set_media_shelves(libraries, true);
                }
                crate::timing::note(|| "kept shelves up".into());
                // One poke waiting is enough: presses while it asks add none.
                let (poke, poked) = std::sync::mpsc::sync_channel::<()>(1);
                self.jellyfin_poke = Some(poke);
                std::thread::spawn(move || {
                    let mut wait = Duration::from_secs(2);
                    let (began, mut told) = (Instant::now(), false);
                    while !events.is_closed() {
                        let event = match session.check() {
                            jellyfin::SignIn::Valid => Event::SignedIn(session),
                            jellyfin::SignIn::Expired => Event::Failed(jellyfin::SIGNED_OUT.into()),
                            // Not worth a word while it may just be starting:
                            // the shelves are up, and a press on one of their
                            // tiles says so.
                            jellyfin::SignIn::Unreachable if began.elapsed() < STARTING => {
                                let _ = poked.recv_timeout(Duration::from_secs(1));
                                continue;
                            }
                            jellyfin::SignIn::Unreachable => {
                                if !std::mem::replace(&mut told, true)
                                    && events.unbounded_send(Event::Waiting("Jellyfin is not answering yet".into())).is_err()
                                {
                                    return;
                                }
                                // Or sooner, when someone presses a Jellyfin tile;
                                // that does not slow the asking down.
                                if poked.recv_timeout(wait).is_err() {
                                    wait = (wait * 2).min(Duration::from_secs(30));
                                }
                                continue;
                            }
                        };
                        let _ = events.unbounded_send(event);
                        return;
                    }
                });
            }
            None => library::add_to_home(&mut self.shelves[0].items, library::connect_jellyfin()),
        }
    }

    /// Play on a details page after the sign-in was refused while it was
    /// open: says so, and leaves the page (and the search it came from) for
    /// the Connect Jellyfin tile, so the next A signs in again.
    pub(super) fn play_signed_out(&mut self, cx: &mut Context<Self>) {
        if let Some(page) = self.detail.as_mut() {
            page.close_now();
        }
        // Quietly: the notice below makes the sound.
        self.put_search_away(cx);
        if let Some(at) = self.shelves[0].items.iter().position(|item| item.connects_jellyfin) {
            self.shelf = 0;
            self.item[0] = at;
        }
        self.notify(jellyfin::SIGNED_OUT, "A on Connect Jellyfin signs in again", YELLOW);
    }

    /// A Jellyfin tile (one remembered from last time) pressed before the
    /// server has answered: says so, and asks it again at once.
    /// Not signed in at all: says where to sign in.
    pub(super) fn jellyfin_not_yet(&mut self) {
        match &self.jellyfin_poke {
            Some(poke) => {
                let _ = poke.try_send(());
                self.notify("Jellyfin is not answering yet", "Trying again now", YELLOW);
            }
            None => self.notify("Not signed in to Jellyfin", "A on Connect Jellyfin signs in", YELLOW),
        }
    }

    /// A Jellyfin search asked for (Start, or a Search Shows tile, on a
    /// remembered shelf) before the server has answered: says so, as a
    /// tile does.
    pub(super) fn search_not_yet(&mut self) {
        let jellyfin_shelf = self.shelves.get(self.shelf).is_some_and(|shelf| matches!(shelf.kind, library::Kind::Lists | library::Kind::Library));
        if jellyfin_shelf && self.jellyfin.is_none() && self.jellyfin_poke.is_some() {
            self.jellyfin_not_yet();
        }
    }

    pub(super) fn connect_jellyfin(&mut self) {
        let events = self.events.clone();
        self.connect_attempt += 1;
        self.connect_asking = true;
        let attempt = self.connect_attempt;
        std::thread::spawn(move || {
            let result = jellyfin::quick_connect_start().and_then(|(code, secret)| {
                let link = format!("{}/web/#/quickconnect", jellyfin::phone_address());
                let _ = events.unbounded_send(Event::Code(attempt, code, link));
                jellyfin::quick_connect_finish(&secret)
            });
            // A code approved after all is a sign-in whichever attempt it was.
            let _ = events.unbounded_send(match result {
                Ok(session) => Event::SignedIn(session),
                Err(error) => Event::ConnectFailed(attempt, error),
            });
        });
    }

    /// Reads the media shelves in the background, now and every two minutes:
    /// the short lists first, then every library (browse.rs).
    pub(super) fn load_library(&self, session: Session) {
        let events = self.events.clone();
        std::thread::spawn(move || {
            let mut libraries_at = Instant::now();
            // After a failed read, the next comes sooner than in two minutes,
            // but later each time while the server stays away.
            let mut retry = Duration::from_secs(10);
            while !events.is_closed() {
                let asked = ask_number();
                // Their tiles with no picture yet, fetched once they are up.
                let mut first = Vec::new();
                // The short lists as last shown (kept on each read the home
                // screen took, this one's or a newer one's after a video),
                // for one that cannot be read now.
                let lists = jellyfin::kept_shelves(&session, KEPT_LISTS).unwrap_or_default();
                let read = match jellyfin::shelves(&session, &lists) {
                    Ok(shelves) => {
                        first = browse::missing_tiles(&shelves);
                        events.unbounded_send(Event::Shelves(asked, shelves)).is_ok()
                    }
                    // Revoked while signed in: say so now, and stop reading.
                    Err(error) if jellyfin::signed_out(&error) => {
                        let _ = events.unbounded_send(Event::SignedOut);
                        return;
                    }
                    Err(error) => {
                        eprintln!("molcajete: could not read Jellyfin: {error}");
                        false
                    }
                };
                // The libraries keep their own two minutes, whatever the
                // short lists did.
                // The short lists' missing pictures come in while the
                // libraries are read, not after.
                let alive = std::thread::scope(|scope| {
                    let lists = scope.spawn(|| first.is_empty() || browse::fetch_tiles(&session, first, &events, || true));
                    let libraries = if Instant::now() >= libraries_at {
                        libraries_at = Instant::now() + Duration::from_secs(120);
                        browse::load(&session, &events)
                    } else {
                        true
                    };
                    lists.join().unwrap_or(true) && libraries
                });
                if !alive {
                    return;
                }
                // A failed read is tried again soon rather than in two minutes:
                // after 10 seconds, then 20, 40 and 80 while it keeps failing.
                let wait = if read { Duration::from_secs(120) } else { retry };
                retry = if read { Duration::from_secs(10) } else { (retry * 2).min(Duration::from_secs(120)) };
                std::thread::sleep(wait);
            }
        });
    }

    pub(super) fn connect_view(&mut self, window: &mut Window, k: f32) -> Option<gpui::AnyElement> {
        // The code comes up over the shelves, and fades away once approved
        // or put away.
        let now = Instant::now();
        match (&self.connect_code, &mut self.connect_shown) {
            (Some(code), Some(drawn)) => {
                drawn.code = code.clone();
                drawn.link = self.connect_link.clone();
                drawn.shown.show_at(now);
            }
            (Some(code), None) => {
                let shown = Presence::entering_at(motion::ENTER, motion::LEAVE, now);
                self.connect_shown = Some(ConnectShown { code: code.clone(), link: self.connect_link.clone(), shown });
            }
            (None, Some(drawn)) => {
                drawn.shown.hide_at(now);
                if drawn.shown.gone_at(now) {
                    self.connect_shown = None;
                }
            }
            (None, None) => {}
        }
        let drawn = self.connect_shown.as_ref()?;
        let shown = drawn.shown.value_at(now);
        if drawn.shown.moving_at(now) {
            window.request_animation_frame();
        }
        let code = &drawn.code;
        let link = &drawn.link;
        let u = |x: f32| px(x * k);
        let spaced: String = code.chars().flat_map(|c| [c, ' ']).collect();
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(hsla(0., 0., 0., 0.75))
                .opacity(shown)
                .child(
                    div()
                        .relative()
                        .top(u(24. * (1. - shown)))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(u(18.))
                        .p(u(48.))
                        .rounded(u(28.))
                        .bg(hsla(0., 0., 0., 0.95))
                        .border_2()
                        .border_color(rgb(LAVENDER))
                        .child(div().text_size(u(40.)).text_color(rgb(TEXT)).child("Connect Jellyfin"))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(u(56.))
                                .children(link.as_deref().and_then(|link| qr_view(link, 300., k)))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(u(14.))
                                        .max_w(u(620.))
                                        .child(div().text_size(u(24.)).text_color(rgb(SUBTEXT)).child("Scan with your phone, sign in, and enter"))
                                        .child(div().text_size(u(110.)).text_color(rgb(TEXT)).child(spaced.trim().to_string()))
                                        .child(
                                            div()
                                                .text_size(u(22.))
                                                .text_color(rgb(SUBTEXT))
                                                .child("Or in any Jellyfin app: your profile, then Quick Connect."),
                                        )
                                        .children(link.clone().map(|link| {
                                            div().text_size(u(20.)).text_color(rgb(OVERLAY)).child(link)
                                        })),
                                ),
                        )
                        .child(icons::line([Button::B.into(), "to put this away".into()], u(22.), rgb(OVERLAY))),
                )
                .into_any_element(),
        )
    }
}

/// A QR code drawn from squares: dark modules on a light card, since some
/// phone cameras will not read light-on-dark codes. It is only up while
/// signing in, so the light square is no burn-in risk.
pub(crate) fn qr_view(text: &str, size: f32, k: f32) -> Option<gpui::AnyElement> {
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let width = code.width();
    let colors = code.to_colors();
    let quiet = 2;
    let cells = width + quiet * 2;
    let cell = size / cells as f32;
    let u = |x: f32| px(x * k);
    let rows = (0..width).map(|y| {
        div().flex().children((0..width).map(|x| {
            let dark = colors[y * width + x] == qrcode::Color::Dark;
            div().w(u(cell)).h(u(cell)).bg(rgb(if dark { 0x11111b } else { TEXT }))
        }))
    });
    Some(
        div()
            .flex_none()
            .p(u(cell * quiet as f32))
            .rounded(u(12.))
            .bg(rgb(TEXT))
            .child(div().flex().flex_col().children(rows))
            .into_any_element(),
    )
}
