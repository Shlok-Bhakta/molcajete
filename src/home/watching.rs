//! Watching something streamed (watch.rs) from a title's page or a show's
//! row: a notice says how it is getting on while it starts (kept up, as it
//! takes about twenty seconds), then it plays. Starting another replaces
//! it; one that cannot start says why.

use super::*;
use crate::watch::{self, Step, What};

/// How often the notice is put up again while it starts, so it does not
/// time out.
const KEEP_UP: Duration = Duration::from_secs(3);
/// The longest the notice is kept up for one watch.
const KEEP_UP_LONGEST: Duration = Duration::from_secs(10 * 60);

/// What is starting: its watch number, name, the step it is on, and since when.
pub(super) struct Watching {
    pub number: u64,
    pub name: String,
    pub step: Step,
    pub since: Instant,
}

impl Home {
    pub(super) fn watch(&mut self, what: What, cx: &mut Context<Self>) {
        let Some(session) = self.jellyfin.clone() else { return self.play_signed_out(cx) };
        let number = watch::begin();
        // One that was about to play gives way to this.
        self.watch_ready = None;
        let name = what.name();
        self.watching = Some(Watching { number, name: name.clone(), step: Step::Finding, since: Instant::now() });
        self.watch_notice();
        let events = self.events.clone();
        let _ = std::thread::Builder::new().name("watch".into()).spawn(move || {
            let steps = events.clone();
            let result = watch::watch(&session, &what, number, &move |step| {
                let _ = steps.unbounded_send(Event::WatchStep(number, step));
            });
            let _ = events.unbounded_send(Event::Watched(number, result));
        });
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(KEEP_UP).await;
                let going = this.update(cx, |home, cx| {
                    // Not for ever: a notice kept up holds an update's restart
                    // back, and watching gives up well within this by itself.
                    let going = home.watching.as_ref().is_some_and(|watching| watching.number == number && watching.since.elapsed() < KEEP_UP_LONGEST);
                    if going {
                        home.watch_notice();
                        cx.notify();
                    }
                    going
                });
                if !matches!(going, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn watch_notice(&mut self) {
        let Some(watching) = &self.watching else { return };
        let (title, detail) = (format!("Starting {}", watching.name), format!("{}  ·  {}s", watching.step.words(), watching.since.elapsed().as_secs()));
        self.show_notice(title, detail, LAVENDER);
    }

    pub(super) fn on_watch_step(&mut self, number: u64, step: Step) {
        if let Some(watching) = self.watching.as_mut().filter(|watching| watching.number == number) {
            watching.step = step;
            self.watch_notice();
        }
    }

    pub(super) fn on_watched(&mut self, number: u64, result: Result<String, String>) {
        let Some(watching) = self.watching.take_if(|watching| watching.number == number) else { return };
        match result {
            Ok(id) => {
                let Some(session) = self.jellyfin.clone() else { return };
                self.show_notice(format!("Starting {}", watching.name), "Here it comes", LAVENDER);
                let events = self.events.clone();
                std::thread::spawn(move || {
                    // Ready, and about to play: not the moment to restart,
                    // until it is playing (the hold goes with the event).
                    let hold = crate::update::hold();
                    let _ = events.unbounded_send(match jellyfin::item(&session, &id) {
                        Ok(media) => Event::WatchReady(number, Box::new(media), hold),
                        Err(error) => Event::Failed(error),
                    });
                });
                // Kept for the item to come back: a newer watch replaces it.
                self.watch_ready = Some(number);
            }
            Err(why) if why == watch::STOPPED => {}
            Err(why) => self.notify(format!("Could not start {}", watching.name), why, RED),
        }
    }

    pub(super) fn on_watch_ready(&mut self, number: u64, media: jellyfin::Media, cx: &mut Context<Self>) {
        if self.watch_ready.take() != Some(number) || self.watching.is_some() {
            return;
        }
        let Some(session) = self.jellyfin.clone() else { return };
        self.notice = None;
        self.play(session, media, cx);
    }
}
