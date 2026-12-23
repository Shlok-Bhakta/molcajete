//! News for the home screen from its background threads: Jellyfin (signing
//! in, Quick Connect, the shelves and their pictures, search answers, what a
//! details page has read), the Steam games watcher, videos and their seek
//! previews, Settings and quick settings, the status corner, the sleep timer
//! and phones casting.

use super::*;

/// How long the window watcher gets to report an app's window after its
/// command ended, before the app counts as not started.
const WINDOW_GRACE: Duration = Duration::from_secs(2);

/// What the home screen says about a video that ended without being played
/// out or put away.
fn ended_notice(ended: Ended) -> Option<(&'static str, &'static str)> {
    match ended {
        Ended::Cut => Some(("The video stopped early", "The rest of it could not be read")),
        Ended::NotOpened => Some(("The video did not play", "It could not be opened")),
        Ended::Finished | Ended::Stopped => None,
    }
}

impl Home {
    pub(super) fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Cast(cast) => self.cast(cast),
            Event::CastEnded(number, ended) => {
                if let Some(why) = self.cast_watch.ended(number, ended) {
                    self.notify("YouTube did not start", why, RED);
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
                self.english_signed_in(&session);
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
                    self.want_logos();
                }
            }
            Event::Library(media) => {
                crate::timing::note(|| "libraries in".into());
                self.set_media_shelves(media, true);
                self.want_hero();
                self.want_logos();
                self.on_libraries(cx);
            }
            Event::Pictures(pictures) => self.apply_pictures(pictures),
            // Drawn again with it.
            Event::Logo => {}
            Event::Found(asked, result) => self.on_found(asked, result),
            Event::FoundMore(asked, found) => self.on_found_more(asked, found),
            Event::SearchAgain(asked) => self.search_again(asked),
            Event::MorePictures(asked, pictures) => self.on_more_pictures(asked, pictures),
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
            Event::Player(_, PlayerEvent::Exited { ended }) => {
                // A file played to its end goes on to the next episode,
                // unless its card was dismissed, in the same mpv window.
                let finished = ended == Ended::Finished;
                // With the sleep timer set to end with it, nothing plays
                // after it. (Closed by hand is not its end.)
                let last = self.sleep.after_video() && ended != Ended::Stopped;
                let next = self.player.and_then(|handle| handle.read(cx).ok().and_then(|view| view.next_after_end(finished && !last)));
                // One cut off (the network, Jellyfin or the disk) or never
                // opened says so rather than just closing.
                if let Some((title, detail)) = ended_notice(ended) {
                    self.notify(title, detail, RED);
                }
                match (next, self.jellyfin.clone()) {
                    (Some(media), Some(session)) => self.play_next(session, media, cx),
                    // mpv waits for a next file: close it, and come back
                    // here at once if it was in front.
                    _ if self.screen.player_in_front() => self.leave_video(cx),
                    _ => {
                        jellyfin::stop_player();
                        self.close_player(cx);
                    }
                }
                if last {
                    self.sleep.leave(Instant::now());
                }
            }
            Event::Player(_, PlayerEvent::Tracks(tracks)) => {
                if let Some(handle) = self.player {
                    let _ = handle.update(cx, |view, _, cx| {
                        view.set_tracks(tracks);
                        cx.notify();
                    });
                }
            }
            Event::Player(_, event @ (PlayerEvent::Opening | PlayerEvent::Stalled(_))) => {
                if let Some(handle) = self.player {
                    let _ = handle.update(cx, |view, _, cx| {
                        match event {
                            PlayerEvent::Stalled(stalled) => view.stalled(stalled),
                            _ => view.opening(),
                        }
                        cx.notify();
                    });
                }
            }
            Event::Player(_, PlayerEvent::Clicked) => self.video_clicked(cx),
            Event::Player(_, PlayerEvent::Key(key, held)) => self.video_key(key, held, cx),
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
                        self.sync_aside(cx);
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
            Event::Slow(title, detail) => self.show_notice(title, detail, LAVENDER),
            Event::Detail(update) => {
                if let Some(page) = &mut self.detail {
                    page.update(*update);
                }
            }
            Event::English(news) => self.on_english(news),
            Event::AddFound(asked, page, found) => self.on_add_found(asked, page, found),
            Event::Games(shelves, finished) => {
                self.set_game_shelves(shelves, finished);
                self.on_games();
            }
            Event::Marked(mark, result) => self.on_marked(*mark, result),
            Event::Trashed(ask, result) => self.on_trashed(*ask, result, cx),
            Event::Swapped(ask, result) => self.on_swapped(*ask, result, cx),
            Event::WatchStep(number, step) => self.on_watch_step(number, step),
            Event::Watched(number, result) => self.on_watched(number, result),
            Event::WatchReady(number, media, _hold) => self.on_watch_ready(number, *media, cx),
            Event::Settings(page, update) => self.on_settings_update(page, *update),
            Event::Requests(page, update) => self.on_requests_update(page, *update, cx),
            Event::OpenMedia(media) => self.open_details(*media, cx),
            Event::Status(status) => self.on_status(status, cx),
            Event::QuickAudio(panel, audio) => self.on_quick_audio(&panel, audio),
            Event::Level(asked, audio) => self.on_level(&asked, audio),
            Event::Sounding(sound) => self.on_sounding(sound),
            Event::Scaled(result) => self.on_scaled(result, cx),
            Event::VideoPlaced { small, worked } => self.on_video_placed(small, worked, cx),
            Event::Message(message) => self.on_message(message, cx),
            Event::NoDesktop => self.no_desktop(cx),
            Event::PointerShown(shown, worked) => self.on_pointer_shown(shown, worked),
            Event::NotOnDesktop(name, why) => self.not_on_desktop(&name, why),
            Event::DesktopSound(of, volume, muted) => self.on_desktop_sound((of, volume, muted)),
            Event::Voice(call) => self.on_voice(call, cx),
            Event::SleepFailed(why) => self.notify("Could not sleep", why, RED),
            Event::Leftovers(number, item, found) => self.on_leftovers(number, *item, found),
            Event::LeftoversEnded(number, item, at) => self.on_leftovers_ended(number, *item, at),
            Event::NotStarted(number, title, command, why) => {
                // Not opening after all. If nothing has been handed over
                // since, nothing is on its way either; otherwise the newer
                // handoff is left alone.
                self.opening.retain(|(_, started, _)| *started != command);
                self.search_waits.take_if(|launch| *launch == number);
                if number == self.launches {
                    windows::handed_over_nothing();
                    self.handed_over = None;
                }
                self.notify(format!("{title} did not start"), why, RED);
            }
            // Only while its tile still says "Opening": a window that showed
            // means it started, whatever its launcher did after.
            // A launcher may exit just as its app's window is coming: the
            // window watcher is given a moment first. Then only if this is
            // still the latest launch and its tile still says "Opening".
            Event::ClosedAtOnce(number, title, command, window) => {
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(WINDOW_GRACE).await;
                    let _ = this.update(cx, |home, cx| {
                        // Its own entry: the same command and the same window.
                        let still_opening =
                            home.opening.iter().any(|(find, started, _)| *started == command && Some(find) == window.as_ref());
                        if number == home.launches && still_opening {
                            // Only this tile stops opening; the handoff made
                            // for it (the latest) is undone.
                            home.opening.retain(|(find, started, _)| !(*started == command && Some(find) == window.as_ref()));
                            windows::handed_over_nothing();
                            home.handed_over = None;
                            home.search_waits = None;
                            home.notify(format!("{title} did not start"), "It closed before it opened", RED);
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            Event::Waiting(what) => self.notify(what, "Trying again", YELLOW),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_video_cut_off_or_never_opened_is_spoken_of() {
        assert_eq!(ended_notice(Ended::Cut), Some(("The video stopped early", "The rest of it could not be read")));
        assert_eq!(ended_notice(Ended::NotOpened), Some(("The video did not play", "It could not be opened")));
        assert_eq!(ended_notice(Ended::Finished), None);
        assert_eq!(ended_notice(Ended::Stopped), None);
    }
}
