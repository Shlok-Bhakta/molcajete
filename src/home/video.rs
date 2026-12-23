//! Videos from the home screen: starting one with its controls window over
//! the picture, the presses while it plays, the made-up playback for
//! screenshots, and what changes when it stops.

use std::sync::Mutex;

use super::*;

/// With nothing pressed for this many minutes, the next episode waits to be
/// asked for: someone fell asleep, or left.
const STILL_WATCHING: u32 = 180;

/// A timeline's picture: of which video, and where.
type Scene = (String, jellyfin::Trickplay, f64);

/// The one asked for last, and whether somebody is at one.
#[derive(Default)]
pub(super) struct Scenes(Mutex<(Option<Scene>, bool)>);

impl Scenes {
    /// Whether nobody is at one: whoever asks is then to be, until there is
    /// no `next`.
    fn ask(&self, scene: Scene) -> bool {
        let mut inner = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.0 = Some(scene);
        !std::mem::replace(&mut inner.1, true)
    }

    fn next(&self) -> Option<Scene> {
        let mut inner = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let next = inner.0.take();
        inner.1 = next.is_some();
        next
    }
}

impl Home {
    /// Starts playing, with the controls window over the picture.
    pub(super) fn play(&mut self, session: Session, media: jellyfin::Media, cx: &mut Context<Self>) {
        self.play_in(session, media, false, cx);
    }

    /// The next episode, by itself: where the one before it was, so in the
    /// corner if that is where it played.
    pub(super) fn play_next(&mut self, session: Session, media: jellyfin::Media, cx: &mut Context<Self>) {
        let corner = self.corner == Some(super::small_video::Corner::There);
        self.play_in(session, media, corner, cx);
    }

    fn play_in(&mut self, session: Session, media: jellyfin::Media, corner: bool, cx: &mut Context<Self>) {
        // A game waiting on its last run is not started over the video.
        self.cancel_pending_steam();
        // Its show's page is where it is left for.
        if let Some(page) = self.detail.as_mut().filter(|_| !corner) {
            page.follow(&media);
        }
        // The mpv already open plays it, and may be behind the home screen
        // (the home button was pressed during the last video): forward.
        // Out of the corner it comes by itself, once it is the whole screen.
        if !corner && self.corner.is_some() {
            self.grow_video(true, cx);
        } else if !corner && jellyfin::player_open() && !self.screen.player_in_front() {
            windows::bring_forward(windows::Match::app(jellyfin::PLAYER_APP_ID));
        }
        // The speed is kept for the next episode, not for something else that
        // is started in its place.
        let before = self.player.and_then(|handle| handle.read(cx).ok().map(|view| (view.media.id.clone(), view.media.series_id.clone())));
        let goes_on = before.is_some_and(|(id, series)| id == media.id || series.is_some() && series == media.series_id);
        if goes_on { player::comfort::another_file() } else { player::comfort::closed() }
        // mpv first: it starts on its own thread while the controls window
        // opens here, rather than after it.
        let events = self.events.clone();
        let playback = jellyfin::play(session.clone(), media.clone(), move |playback, event| {
            let _ = events.unbounded_send(Event::Player(playback, event));
        });
        self.playback = Some(playback);
        self.video_asked = Some(self.launches);
        self.aside = None;
        self.sleep.playing(&media.kind);
        let then = self.after_video_words();
        if let Some(old) = self.player.take() {
            let _ = old.update(cx, |_, window, _| window.remove_window());
        }
        let options = player_window_options(self.screen(cx));
        let view_media = media.clone();
        // An mpv already in front (one video replacing another) keeps the
        // controls; otherwise they appear when mpv takes the focus or first
        // reports. Until then the "Starting" card answers the press, and
        // presses are the video's (see `video_takes_presses`).
        let in_front = self.screen.player_in_front();
        let shrinks = self.corner_here;
        let view = move |cx: &mut gpui::App| {
            cx.new(|cx| {
                let mut view = PlayerView::new(view_media, cx);
                view.in_front = in_front;
                view.then = then;
                view.small = corner;
                view.shrinks = shrinks;
                // No card over what is in front, nor its presses.
                if !corner {
                    view.starting_now();
                }
                view
            })
        };
        if let Ok(handle) = cx.open_window(options, |_, cx| view(cx)) {
            self.player = Some(handle);
            if let Ok(view) = handle.entity(cx) {
                cx.subscribe(&view, |home, _, pointed, cx| home.on_pointed(pointed, cx)).detach();
            }
            if corner {
                self.put_aside(cx);
            }
            // The episode after this one, asked for once per playback, off
            // this thread. It goes to this playback's own controls window.
            if media.kind == "Episode" {
                let (send, receive) = futures::channel::oneshot::channel();
                let (session, current) = (session.clone(), media.clone());
                // A watch asked for after this starts stops the one ahead.
                let number = crate::watch::latest();
                std::thread::spawn(move || {
                    // Not in the library: streamed in now, if it is out.
                    let next = jellyfin::next_episode(&session, &current).or_else(|| crate::watch::bring_next(&session, &current, number).then(|| jellyfin::next_episode(&session, &current)).flatten());
                    let _ = send.send(next);
                });
                cx.spawn(async move |_, cx| {
                    if let Ok(Some(next)) = receive.await {
                        let _ = handle.update(cx, |view, _, cx| {
                            view.up_next = Some(next);
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
        }
    }

    /// Continue watching, Next up and an open details page change after
    /// something has been watched.
    pub(super) fn reload_watch_data(&mut self) {
        // Pages kept from earlier would offer the old position for a moment.
        jellyfin::forget_details();
        if let Some(page) = &self.detail {
            page.refresh();
        }
        if let Some(session) = self.jellyfin.clone() {
            let events = self.events.clone();
            std::thread::spawn(move || {
                let asked = ask_number();
                // As last shown (kept on each read), for a list that cannot
                // be read now.
                let lists = jellyfin::kept_shelves(&session, super::KEPT_LISTS).unwrap_or_default();
                if let Ok(shelves) = jellyfin::shelves(&session, &lists) {
                    let missing = browse::missing_tiles(&shelves);
                    if events.unbounded_send(Event::Shelves(asked, shelves)).is_ok() {
                        browse::fetch_tiles(&session, missing, &events, || true);
                    }
                }
            });
        }
    }

    /// With the sleep timer to end with the video playing (sleep.rs): what
    /// happens then, for its controls.
    fn after_video_words(&self) -> Option<&'static str> {
        let tv = self.timer_ends() == super::sleep::Ends::TvOff;
        self.sleep.after_video().then_some(if tv { "then the TV goes off" } else { "then it sleeps" })
    }

    /// Takes the controls away.
    pub(super) fn close_player(&mut self, cx: &mut Context<Self>) {
        self.sleep.closed();
        player::comfort::closed();
        self.aside = None;
        self.corner = None;
        // A test copy's playback never starts, so sends no reports.
        if let Some(playback) = self.playback.take().filter(|_| !crate::dry_launch()) {
            self.reports_pending = Some((playback, Instant::now() + super::REPORTS_WAIT));
        }
        if let Some(handle) = self.player.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            // The controls window's pictures and drawing were freed with it:
            // about 20 MB the allocator would otherwise keep.
            crate::pictures::give_back_memory();
        }
        self.settle_quick_app();
    }

    /// Whether controller presses are for the video playing (or starting)
    /// rather than the home screen. From the press that starts a video the
    /// home screen is still in front for a while, so without this a second A
    /// would start the video over.
    pub(super) fn video_takes_presses(&self, cx: &gpui::App) -> bool {
        self.playback.is_some() && self.player.is_some_and(|handle| handle.read(cx).is_ok_and(PlayerView::takes_presses))
    }

    /// B stops the video: the controls go and the home screen comes to the
    /// front now, while mpv is ended and Jellyfin told behind it. Waiting
    /// for mpv to close its full-screen window first took a second or more
    /// at 4K.
    pub(super) fn leave_video(&mut self, cx: &mut Context<Self>) {
        jellyfin::stop_player();
        self.close_player(cx);
        self.left_video = Some(Instant::now());
        // On the desktop its windows are what is under the video.
        if self.on_desktop() {
            return self.sync_pads();
        }
        windows::bring_forward(windows::Match::app(windows::HOME_APP_ID));
        self.handed_over = None;
        self.own_pads.store(true, Ordering::Relaxed);
    }

    /// Whether B stopped a video less than `BACK_GUARD` ago: more B presses
    /// then do nothing.
    pub(super) fn back_guarded(&self, nav: Nav) -> bool {
        nav == Nav::Back && self.left_video.is_some_and(|at| at.elapsed() < BACK_GUARD)
    }

    /// Whether a video B stopped is still on its way out (see
    /// `LEFT_VIDEO_FOR`), and no other has been started since.
    pub(super) fn leaving_video(&self) -> bool {
        self.playback.is_none() && self.left_video.is_some_and(|at| at.elapsed() < LEFT_VIDEO_FOR)
    }

    /// Whether the home screen has the presses: in front as the watcher saw
    /// it, or in front of a video B stopped that the watcher still sees.
    pub(super) fn home_in_front(&self) -> bool {
        self.screen.home_in_front() || (self.leaving_video() && self.screen.player_in_front() && !self.on_desktop())
    }

    /// The home screen was asked for over the video: its controls hide now
    /// rather than when the watcher next looks.
    pub(super) fn player_behind(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.player {
            let _ = handle.update(cx, |view, _, cx| {
                view.in_front = false;
                cx.notify();
            });
        }
    }

    /// The mouse, over the video's controls (player/mouse.rs).
    fn on_pointed(&mut self, pointed: &player::Pointed, cx: &mut Context<Self>) {
        let Some(handle) = self.player else { return };
        let (starting, tracks) = handle.read(cx).map_or((true, false), |view| (view.starting(), view.tracks_open()));
        match pointed {
            player::Pointed::Press(nav) => return self.player_nav(*nav, cx),
            // Beside the panel: it closes.
            player::Pointed::Pause if tracks => return self.player_nav(Nav::Back, cx),
            _ => self.last_input = Instant::now(),
        }
        if self.snooze(cx) || starting {
            return;
        }
        match *pointed {
            // The second click of the two that started it.
            player::Pointed::Pause if handle.read(cx).is_ok_and(PlayerView::just_started) => {}
            player::Pointed::Pause => self.pause_video(cx),
            player::Pointed::To(at) => {
                jellyfin::player_command(serde_json::json!(["seek", at, "absolute+exact"]));
                let _ = handle.update(cx, |view, _, cx| {
                    view.seeked(at);
                    cx.notify();
                });
            }
            player::Pointed::Past(at) => {
                if let Ok(media) = handle.read(cx).map(|view| view.media.clone()) {
                    self.picture_at(&media, at);
                }
            }
            player::Pointed::Leave => {
                sound::play(Sound::Back);
                self.leave_video(cx);
            }
            player::Pointed::Press(_) => {}
        }
    }

    /// A key of a keyboard's over the video: as the button it stands for.
    pub(super) fn video_key(&mut self, key: jellyfin::VideoKey, held: bool, cx: &mut Context<Self>) {
        match key {
            // What the on-screen keyboard types is text, not commands.
            _ if self.keyboard.is_some() || self.key_wakes(cx) => {}
            jellyfin::VideoKey::Press(nav) => {
                // Not the buttons, which are the mouse's then.
                self.set_mouse(false, cx);
                self.on_pad(nav, held, cx);
            }
            jellyfin::VideoKey::Pause => self.pause_video(cx),
        }
    }

    /// A key that does nothing but pause, or play on: not "Skip opening",
    /// whatever A would do. Quick settings over the video stays up.
    pub(super) fn pause_video(&mut self, cx: &mut Context<Self>) {
        self.last_input = Instant::now();
        let starting = self.player.is_none_or(|handle| handle.read(cx).map_or(true, |view| view.starting()));
        if !self.snooze(cx) && !starting {
            jellyfin::player_command(serde_json::json!(["cycle", "pause"]));
        }
    }

    /// Asks for the picture there, for the timeline. One at a time, and then
    /// the last one asked for: dragged along a film it asks for dozens a
    /// second, each on a sheet of a hundred to be fetched and cut up.
    fn picture_at(&self, media: &jellyfin::Media, at: f64) {
        let (Some(session), Some(trickplay)) = (self.jellyfin.clone(), media.trickplay.clone()) else { return };
        let (scenes, events) = (self.scenes.clone(), self.events.clone());
        if scenes.ask((media.id.clone(), trickplay, at)) {
            std::thread::spawn(move || {
                while let Some((id, trickplay, at)) = scenes.next() {
                    if let Some(path) = jellyfin::preview(&session, &id, &trickplay, at) {
                        let _ = events.unbounded_send(Event::Preview(id, at, path));
                    }
                }
            });
        }
    }

    /// The controller while a video plays. Any press shows the controls,
    /// except A and B on "Skip opening" or the next episode card.
    pub(super) fn player_nav(&mut self, nav: Nav, cx: &mut Context<Self>) {
        use serde_json::json;
        self.last_input = Instant::now();
        if self.snooze(cx) {
            return;
        }
        let Some(handle) = self.player else {
            // Not ours (mpv started some other way): just pause and stop.
            match nav {
                Nav::Select => jellyfin::player_command(json!(["cycle", "pause"])),
                Nav::Back => jellyfin::stop_player(),
                _ => {}
            }
            return;
        };
        let held = self.repeating;
        let mut past = None;
        let mut play_next = None;
        let mut english = None;
        let mut close = false;
        let mut leave = false;
        let mut small = false;
        let corner_here = self.corner_here;
        let _ = handle.update(cx, |view, _, cx| {
            view.tick();
            cx.notify();
            // The made-up playback for screenshots has no mpv to update it.
            let demo = view.demo.is_some();
            let seek = |view: &mut PlayerView, to: f64| {
                jellyfin::player_command(json!(["seek", to, "absolute+exact"]));
                view.seeked(to);
            };

            // A pressed once more while it was starting is no pause.
            if nav == Nav::Select && view.just_started() {
                return;
            }
            // While it starts, B gives up on it; nothing else does anything.
            if view.starting() {
                if view.start_nav(nav) == player::StartPress::Cancel {
                    sound::play(Sound::Back);
                    if demo {
                        close = true;
                    } else {
                        leave = true;
                    }
                }
                return;
            }

            // Y in the tracks panel, over an episode with no English sound:
            // its show switches to English when it's out (home/english.rs).
            if view.tracks_open() && nav == Nav::Details && view.lacks_english() {
                if !demo {
                    english = Some(view.media.clone());
                }
                return sound::play(Sound::Select);
            }
            // The tracks panel takes every press while it is open.
            if view.tracks_open() {
                match view.tracks_nav(nav, held) {
                    Some(crate::player::Chosen::Comfort) => sound::play(Sound::Select),
                    Some(crate::player::Chosen::Track(pick)) => {
                        jellyfin::player_command(pick.command());
                        // The show's next episodes start with it too.
                        if !demo {
                            crate::choices::remember(&view.media, &pick);
                        }
                        sound::play(Sound::Select);
                    }
                    None if matches!(nav, Nav::Back | Nav::Secondary) => sound::play(Sound::Back),
                    None if matches!(nav, Nav::Up | Nav::Down | Nav::Left | Nav::Right) => sound::play(Sound::Move),
                    None => {}
                }
                return;
            }

            // A and B answer a pop-up first, unless a scrub is waiting.
            if view.scrub.is_none() {
                match nav {
                    Nav::Select if view.skip_up() => {
                        if let Some(to) = view.close_skip(true) {
                            seek(view, to);
                        }
                        return sound::play(Sound::Select);
                    }
                    Nav::Back if view.skip_up() => {
                        view.close_skip(false);
                        return sound::play(Sound::Back);
                    }
                    Nav::Select if view.next_up() => {
                        play_next = view.close_next(true);
                        if demo && play_next.take().is_some() {
                            view.say("The next episode would start now");
                            view.show();
                        }
                        return sound::play(Sound::Select);
                    }
                    Nav::Back if view.next_up() => {
                        view.close_next(false);
                        return sound::play(Sound::Back);
                    }
                    _ => {}
                }
            }

            // Into the corner: no controls on the way.
            if nav == Nav::Details && corner_here {
                return small = true;
            }

            let was_visible = view.visible();
            view.show();
            match nav {
                Nav::Select => match view.scrub.take() {
                    Some(at) => seek(view, at),
                    None if view.late_for_scrub() => {}
                    None => {
                        jellyfin::player_command(json!(["cycle", "pause"]));
                        if demo {
                            view.paused = !view.paused;
                        }
                    }
                },
                Nav::Left | Nav::Right => {
                    let at = view.scrub_by(if nav == Nav::Left { -1. } else { 1. });
                    sound::play(Sound::Move);
                    past = Some((view.media.clone(), at));
                }
                Nav::Jump { on } => {
                    let at = view.scrub_minute(on);
                    sound::play(Sound::Move);
                    past = Some((view.media.clone(), at));
                }
                Nav::Up => {
                    let from = view.scrub.take().unwrap_or(view.position);
                    let to = view.next_chapter(from).unwrap_or(from + 60.);
                    seek(view, to);
                    sound::play(Sound::Shelf);
                }
                Nav::Down => {
                    let from = view.scrub.take().unwrap_or(view.position);
                    let to = view.previous_chapter(from).unwrap_or((from - 60.).max(0.));
                    seek(view, to);
                    sound::play(Sound::Shelf);
                }
                Nav::Secondary => {
                    if view.tracks.is_empty() {
                        // mpv has not said what the file holds yet.
                        jellyfin::player_command(json!(["cycle", "sub"]));
                        view.say("Subtitles changed");
                    } else {
                        view.open_tracks();
                        sound::play(Sound::Select);
                    }
                }
                Nav::Back => {
                    if view.scrub.take().is_some() {
                        sound::play(Sound::Back);
                    } else if was_visible {
                        view.hide();
                    } else {
                        sound::play(Sound::Back);
                        if demo {
                            close = true;
                        } else {
                            leave = true;
                        }
                    }
                }
                _ => {}
            }
        });
        if let Some((media, at)) = past {
            self.picture_at(&media, at);
        }
        if let Some(media) = english {
            self.english_from_player(&media);
        }
        if let (Some(media), Some(session)) = (play_next, self.jellyfin.clone()) {
            self.play(session, media, cx);
        } else if leave {
            self.leave_video(cx);
        } else if close {
            self.close_player(cx);
        } else if small {
            self.shrink_video(cx);
        }
    }

    /// Twice a second while something plays: applies a settled scrub and
    /// starts the next episode when its countdown has run out.
    pub(super) fn player_tick(&mut self, cx: &mut Context<Self>) {
        self.settle_scrub(cx);
        let Some(handle) = self.player else { return };
        let then = self.after_video_words();
        let shrinks = self.corner_here;
        let small = self.corner == Some(super::small_video::Corner::There);
        let unattended = self.unpressed() >= rest::minute() * STILL_WATCHING;
        let covered = !small && self.quick_over() && self.quick_in_front();
        let due = handle.update(cx, |view, _, cx| {
            view.then = then;
            view.small = small;
            view.covered = covered;
            view.shrinks = shrinks;
            view.unattended = unattended;
            // This can be the tick that hides the controls. With nothing
            // else to paint for (a paused video, a stream that stands
            // still) they stayed on the screen for good.
            let shown = view.wants_ticks();
            view.tick();
            if shown {
                cx.notify();
            }
            if let Some(to) = view.skip_due() {
                jellyfin::player_command(serde_json::json!(["seek", to, "absolute+exact"]));
                view.seeked(to);
                cx.notify();
            }
            let due = view.next_due()?;
            if view.demo.is_some() {
                view.say("The next episode would start now");
                view.show();
                cx.notify();
                return None;
            }
            Some(due)
        });
        if let (Ok(Some(media)), Some(session)) = (due, self.jellyfin.clone()) {
            self.play_next(session, media, cx);
        }
    }

    /// For screenshots (`MOLCAJETE_PREVIEW_PLAYER`): the controls over a
    /// made-up episode, with no mpv and nothing sent to Jellyfin. The scene
    /// is `opening` (in the opening), `next` (as the credits start),
    /// `tracks` (the tracks panel open), `starting` (the card shown while
    /// mpv starts), or anything else for the middle of the episode. Pictures
    /// come from the cache, when there are any.
    pub(super) fn preview_player(&mut self, scene: &str, cx: &mut Context<Self>) {
        let mut pictures: Vec<std::path::PathBuf> = std::env::var_os("HOME")
            .and_then(|home| std::fs::read_dir(std::path::PathBuf::from(home).join(".cache/molcajete/jellyfin")).ok())
            .into_iter()
            .flatten()
            .filter_map(|entry| Some(entry.ok()?.path()))
            .collect();
        pictures.sort();
        let named = |end: &str| -> Vec<std::path::PathBuf> {
            pictures.iter().filter(|path| path.to_string_lossy().ends_with(end)).cloned().collect()
        };
        let frame = named("-Backdrop-1920.jpg").into_iter().next();
        let still = named("-Thumb-720.jpg").into_iter().nth(1);
        let chapters = [(0., "Prologue"), (95., "Opening"), (185., "Part A"), (760., "Part B"), (1290., "Ending"), (1380., "Preview")];
        let media = jellyfin::Media {
            id: "preview".into(),
            kind: "Episode".into(),
            series_id: None,
            season_id: None,
            title: "Harbor Lights".into(),
            line: "Season 1, episode 7  ·  The Lighthouse Keeper".into(),
            tile: None,
            hero: None,
            still_tag: None,
            logo: None,
            path: None,
            resume_ticks: 0,
            progress: None,
            seen: Default::default(),
            chapters: chapters.iter().map(|(start, name)| (*start, name.to_string())).collect(),
            trickplay: None,
            art: Default::default(),
        };
        let next = jellyfin::Episode {
            media: jellyfin::Media { id: "preview-next".into(), line: "Season 1, episode 8  ·  Fog Over the Bay".into(), ..media.clone() },
            season_number: Some(1),
            number: Some(8),
            name: "Fog Over the Bay".into(),
            overview: String::new(),
            runtime_ticks: 0,
            played: false,
            still,
            audio: Vec::new(),
            missing: None,
        };
        let track = |id: i64, audio: bool, lang: &str, title: Option<&str>, channels: Option<u64>, forced: bool, selected: bool| {
            jellyfin::Track { id, audio, title: title.map(String::from), lang: Some(lang.into()), channels, forced, selected }
        };
        let tracks = vec![
            track(1, true, "jpn", None, Some(2), false, true),
            track(2, true, "eng", None, Some(6), false, false),
            track(1, false, "eng", Some("Full"), None, false, true),
            track(2, false, "eng", Some("Signs and songs"), None, true, false),
            track(3, false, "spa", Some("Latin America"), None, false, false),
        ];
        let position = match scene {
            "opening" => 96.,
            "next" => 1289.,
            _ => 312.,
        };
        let tracks_open = scene == "tracks";
        let starting = scene == "starting";
        if let Some(old) = self.player.take() {
            let _ = old.update(cx, |_, window, _| window.remove_window());
        }
        let options = player_window_options(self.screen(cx));
        let opened = cx.open_window(options, move |_, cx| {
            cx.new(|cx| {
                let mut view = PlayerView::new(media, cx);
                view.position = position;
                view.duration = 1420.;
                view.set_tracks(tracks);
                view.up_next = Some(next);
                view.demo = Some(player::Demo::new(frame));
                if tracks_open {
                    view.open_tracks();
                }
                if starting {
                    view.starting_now();
                }
                view
            })
        });
        if let Ok(handle) = opened {
            self.player = Some(handle);
        }
    }

    /// Applies a scrub once the stick has been still for a moment.
    pub(super) fn settle_scrub(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.player {
            let _ = handle.update(cx, |view, _, cx| {
                if let Some(at) = view.scrub
                    && view.scrubbed_at.elapsed() >= player::SCRUB_SETTLE
                {
                    jellyfin::player_command(serde_json::json!(["seek", at, "absolute+exact"]));
                    view.seeked(at);
                    view.scrub = None;
                    view.settled_at = Some(Instant::now());
                    cx.notify();
                }
            });
        }
    }
}

/// The controls window: a see-through layer above every other window, mpv
/// included, that never takes the keyboard. It is as big as the screen in
/// layout pixels, so it covers it at any resolution and scale: 3840x2160 for
/// 4K at scale 1, 1920x1080 at scale 2. (A fixed 1920x1080 sat as a small
/// box in the middle of a 4K screen at scale 1.)
fn player_window_options(screen: Size<Pixels>) -> WindowOptions {
    WindowOptions {
        titlebar: None,
        focus: false,
        app_id: Some("molcajete-player".into()),
        window_background: WindowBackgroundAppearance::Transparent,
        window_bounds: Some(WindowBounds::Windowed(Bounds { origin: point(px(0.), px(0.)), size: screen })),
        kind: WindowKind::LayerShell(LayerShellOptions {
            namespace: "molcajete-player".into(),
            layer: Layer::Overlay,
            // The whole screen, as the video has: not less the desktop's bar.
            exclusive_zone: Some(px(-1.)),
            anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            keyboard_interactivity: KeyboardInteractivity::None,
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn of_the_pictures_asked_for_only_the_last_is_made() {
        let trickplay = jellyfin::Trickplay { width: 320, tile_width: 320, tile_height: 180, columns: 10, rows: 10, count: 700, interval: 10. };
        let scenes = Scenes::default();
        let ask = |at: f64| scenes.ask(("film".into(), trickplay.clone(), at));
        assert_eq!([ask(10.), ask(20.), ask(30.)], [true, false, false]);
        assert_eq!(scenes.next().map(|(.., at)| at), Some(30.));
        // Asked for while that one is made, and nobody else is to start.
        assert!(!ask(40.));
        assert_eq!(scenes.next().map(|(.., at)| at), Some(40.));
        assert!(scenes.next().is_none());
        assert!(ask(50.));
    }
}
