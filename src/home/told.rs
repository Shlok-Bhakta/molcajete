//! Other apps' messages (messages.rs) as notices, one after the other. Not
//! over a video of ours, nor on a screen that rests with nobody there: those
//! are let go.

use super::*;
use crate::messages::{self, Message};
use std::collections::VecDeque;

/// How long one stays when another waits behind it.
const EACH: Duration = Duration::from_millis(3500);
/// The most that wait: a busy channel is not read out to the end.
const MOST: usize = 4;

/// The ones yet to be shown, and the number of the last that was
/// (`Notice::from` says whether it still is).
#[derive(Default)]
pub(super) struct Told {
    waiting: VecDeque<Message>,
    shown: Option<u32>,
    pub(super) closer: Option<messages::Closer>,
}

impl Told {
    /// A message came, or was changed: the ones let go of for it.
    fn add(&mut self, message: Message) -> Option<u32> {
        if let Some(old) = self.waiting.iter_mut().find(|old| old.id == message.id) {
            *old = message;
            return None;
        }
        self.waiting.push_back(message);
        (self.waiting.len() > MOST).then(|| self.waiting.pop_front()).flatten().map(|old| old.id)
    }

    fn close(&self, id: u32) {
        if let Some(closer) = &self.closer {
            closer.close(id);
        }
    }
}

impl Home {
    pub(super) fn on_message(&mut self, message: Result<Message, u32>, cx: &mut Context<Self>) {
        let message = match message {
            Ok(message) => message,
            // Taken back: read elsewhere, say.
            Err(id) => {
                self.told.waiting.retain(|message| message.id != id);
                if let Some(notice) = self.notice.as_mut().filter(|notice| notice.from == Some(id)) {
                    notice.shown.hide_at(Instant::now());
                    cx.notify();
                }
                return;
            }
        };
        if !messages::enabled() || self.rest.resting() || self.screen.player_in_front() {
            return self.told.close(message.id);
        }
        // The one on screen, changed: in its place.
        if let Some(notice) = self.notice.as_mut().filter(|notice| notice.from == Some(message.id)) {
            (notice.title, notice.detail) = (message.title, message.text);
            return cx.notify();
        }
        if let Some(old) = self.told.add(message) {
            self.told.close(old);
        }
        self.sync_told(cx);
    }

    /// The next one, once there is room: after a notice of ours has had its
    /// time, or another message has been up for a moment.
    pub(super) fn sync_told(&mut self, cx: &mut Context<Self>) {
        // One is only seen out where it is drawn. With something opened over
        // it meanwhile it is not, and would keep the next ones waiting.
        self.notice.take_if(|notice| notice.since.elapsed() >= super::NOTICE_TIME + Duration::from_secs(1));
        let up = self.notice.as_ref().map(|notice| (notice.since.elapsed(), notice.from));
        let room = up.is_none_or(|(up, from)| from.is_some() && up >= EACH);
        if room && let Some(next) = self.told.waiting.pop_front() {
            // Without a sound: the app has made one, if it wanted to.
            self.show_notice(next.title, next.text, LAVENDER);
            self.notice.as_mut().into_iter().for_each(|notice| notice.from = Some(next.id));
            cx.notify();
        }
        let now = self.notice.as_ref().and_then(|notice| notice.from);
        if self.told.shown != now
            && let Some(old) = std::mem::replace(&mut self.told.shown, now)
        {
            self.told.close(old);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_keeps_its_last_few() {
        let mut told = Told::default();
        let message = |id: u32, text: &str| Message { id, title: "sam".into(), text: text.into() };
        let gone: Vec<Option<u32>> = (1..=6).map(|id| told.add(message(id, "hi"))).collect();
        assert_eq!(gone, [None, None, None, None, Some(1), Some(2)]);
        assert_eq!(told.add(message(4, "changed")), None);
        let left: Vec<(u32, &str)> = told.waiting.iter().map(|message| (message.id, message.text.as_str())).collect();
        assert_eq!(left, [(3, "hi"), (4, "changed"), (5, "hi"), (6, "hi")]);
    }
}
