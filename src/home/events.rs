//! News for the home screen from its background threads: Jellyfin (signing
//! in, Quick Connect, the shelves and their pictures, search answers, what a
//! details page has read), the Steam games watcher, videos and their seek
//! previews, Settings and quick settings, the status corner, the sleep timer
//! and phones casting.

use super::*;

impl Home {
    pub(super) fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Cast(cast) => self.cast(cast),
            Event::CastEnded(number, code) => {
                if self.cast_waiting == Some(number) {
                    self.cast_waiting = None;
                    self.notify("YouTube did not start", cast_failure(code), RED);
                }
            }
            Event::Code(attempt, code, link) => {
                // Not after signing in meanwhile (an earlier code approved).
                if attempt == self.connect_attempt && self.jellyfin.is_none() {
                    self.connect_asking = false;
                    self.connect_code = Some(code);
                    self.connect_link = Some(link);
                }
            }
            Event::ConnectFailed(attempt, error) => {
                if attempt == self.connect_attempt && self.jellyfin.is_none() {
                    self.connect_asking = false;
                    return self.on_event(Event::Failed(error), cx);
                }
                eprintln!("molcajete: an earlier Quick Connect code ended: {error}");
            }
            Event::SignedIn(session) => {
                crate::timing::note(|| "signed in".into());
                self.connect_link = None;
                let fresh = self.connect_code.take().is_some();
                // Any attempt still running is over: its code or its end
                // would come up out of nowhere, even after a sign-out.
                self.connect_attempt += 1;
                self.connect_asking = false;
                self.shelves[0].items.retain(|item| !item.connects_jellyfin);
                self.item[0] = self.item[0].min(self.shelves[0].items.len() - 1);
                if fresh {
                    self.notify("Jellyfin connected", "Your shows and movies are on the way", GREEN);
                }
                self.load_library(session.clone());
                self.jellyfin = Some(session);
                // A video chosen from here starts in an mpv already open.
                jellyfin::keep_spare_player();
            }
            // A read that started earlier but finished later is stale.
            // Reads are numbered from 1; the shelves remembered from last
            // time went up before any (connect.rs).
            Event::Shelves(asked, media) => {
                crate::timing::note(|| "media shelves in".into());
                if asked >= self.shelves_asked {
                    self.shelves_asked = asked;
                    // Remembered in the order they are shown, so an older
                    // read can never replace a newer one.
                    if let Some(session) = &self.jellyfin {
                        jellyfin::keep_shelves(session, KEPT_LISTS, media.clone());
                    }
                    self.set_media_shelves(media, false);
                    // A remembered tile had no way to fetch its background.
                    self.want_hero();
                }
            }
            Event::Library(media) => {
                crate::timing::note(|| "libraries in".into());
                self.set_media_shelves(media, true);
                self.want_hero();
                self.on_libraries(cx);
            }
            Event::Pictures(pictures) => self.apply_pictures(pictures),
            Event::Found(asked, result) => self.on_found(asked, result),
            // Reloading watch data is right whichever playback stopped.
            Event::Player(playback, PlayerEvent::Stopped) => {
                // The stopped video's last position has reached Jellyfin:
                // now it can sleep. An earlier video's late stop does not count.
                if self.sleep_after_stop.is_some_and(|(waiting, _)| waiting == Some(playback)) {
                    self.sleep_after_stop = None;
                    self.suspend();
                }
                // Reports go in order, so this one's stop means every earlier
                // one has gone too.
                if self.reports_pending.is_some_and(|(waiting, _)| waiting <= playback) {
                    self.reports_pending = None;
                }
                self.reload_watch_data()
            }
            Event::Player(playback, _) if self.playback != Some(playback) => {}
            Event::Player(_, PlayerEvent::Exited { finished }) => {
                // A file played to its end goes on to the next episode,
                // unless its card was dismissed, in the same mpv window.
                let next = self.player.and_then(|handle| handle.read(cx).ok().and_then(|view| view.next_after_end(finished)));
                match (next, self.jellyfin.clone()) {
                    (Some(media), Some(session)) => self.play(session, media, cx),
                    // mpv waits for a next file: close it, and come back
                    // here at once if it was in front.
                    _ if self.screen.player_in_front() => self.leave_video(cx),
                    _ => {
                        jellyfin::stop_player();
                        self.close_player(cx);
                    }
                }
            }
            Event::Player(_, PlayerEvent::Tracks(tracks)) => {
                if let Some(handle) = self.player {
                    let _ = handle.update(cx, |view, _, cx| {
                        view.tracks = tracks;
                        cx.notify();
                    });
                }
            }
            Event::Player(playback, PlayerEvent::Minimized) => {
                if self.hidden != Some((playback, false)) {
                    self.hidden = Some((playback, true));
                }
            }
            Event::Player(playback, PlayerEvent::Position { position, duration, paused }) => {
                if let Some(handle) = self.player {
                    // A spare's first video plays in its minimized window
                    // (spare.rs) until it is brought forward here.
                    let hidden = self.hidden.filter(|(hidden, _)| *hidden == playback);
                    let behind = hidden.is_some_and(|(_, reveal)| !reveal) && !self.screen.player_in_front();
                    let first = handle.update(cx, |view, _, cx| {
                        let first = view.starting();
                        view.report(position, duration, paused);
                        // The home screen was chosen while it started: it
                        // stays behind.
                        if first && behind {
                            view.in_front = false;
                        }
                        cx.notify();
                        first
                    });
                    if first.unwrap_or(false)
                        && let Some((_, reveal)) = hidden
                    {
                        self.hidden = None;
                        if reveal {
                            windows::bring_forward(windows::Match::app(jellyfin::PLAYER_APP_ID));
                        }
                    }
                }
            }
            Event::Player(_, PlayerEvent::Failed(error)) => {
                self.close_player(cx);
                self.notify("Could not play", error, RED);
            }
            Event::Preview(id, at, path) => {
                if let Some(handle) = self.player {
                    let _ = handle.update(cx, |view, _, cx| {
                        // Only the frame for this video and the scrub still shown.
                        if view.media.id == id && view.scrub == Some(at) {
                            view.preview = Some((at, path));
                            cx.notify();
                        }
                    });
                }
            }
            Event::Detail(update) => {
                if let Some(page) = &mut self.detail {
                    page.update(*update);
                }
            }
            Event::Games(shelves, finished) => self.set_game_shelves(shelves, finished),
            Event::Settings(page, update) => self.on_settings_update(page, *update),
            Event::Requests(page, update) => self.on_requests_update(page, *update, cx),
            Event::OpenMedia(media) => self.open_details(*media, cx),
            Event::Status(status) => self.on_status(status, cx),
            Event::QuickAudio(panel, audio) => self.on_quick_audio(&panel, audio),
            Event::SleepFailed(why) => self.notify("Could not sleep", why, RED),
            Event::NotStarted(number, title, command, why) => {
                // Not opening after all. If nothing has been handed over
                // since, nothing is on its way either; otherwise the newer
                // handoff is left alone.
                self.opening.retain(|(_, started, _)| *started != command);
                if number == self.launches {
                    windows::handed_over_nothing();
                    self.handed_over = None;
                }
                self.notify(format!("{title} did not start"), why, RED);
            }
            Event::Waiting(what) => self.notify("Jellyfin", format!("{what}; trying again"), YELLOW),
            // Signed out from now on, as at a start with a revoked sign-in.
            Event::SignedOut => {
                self.jellyfin = None;
                return self.on_event(Event::Failed(jellyfin::SIGNED_OUT.into()), cx);
            }
            Event::Failed(error) => {
                self.connect_code = None;
                // Shelves remembered from last time are no use signed out.
                if self.jellyfin.is_none() {
                    // A saved sign-in the server refused is no longer on its way.
                    self.jellyfin_poke = None;
                    self.replace_shelves(|kind| matches!(kind, library::Kind::Lists | library::Kind::Library), Vec::new());
                }
                if self.jellyfin.is_none() && !self.shelves[0].items.iter().any(|item| item.connects_jellyfin) {
                    library::add_to_home(&mut self.shelves[0].items, library::connect_jellyfin());
                }
                self.notify("Jellyfin", error, RED);
            }
        }
        cx.notify();
    }
}

/// Why a cast's YouTube ended before its window showed, from its helper's
/// exit code (127 and 126 as from a shell: see youtube::run_helper).
fn cast_failure(code: Option<i32>) -> &'static str {
    match code {
        Some(127) => "Chrome is not installed",
        Some(126) => "Chrome cannot run",
        _ => "It closed before it opened",
    }
}

#[cfg(test)]
mod cast_tests {
    use super::cast_failure;

    #[test]
    fn a_cast_that_did_not_start_says_why() {
        assert_eq!(cast_failure(Some(127)), "Chrome is not installed");
        assert_eq!(cast_failure(Some(126)), "Chrome cannot run");
        assert_eq!(cast_failure(Some(1)), "It closed before it opened");
        // Killed by a signal: no code.
        assert_eq!(cast_failure(None), "It closed before it opened");
    }
}
