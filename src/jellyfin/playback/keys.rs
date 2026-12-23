//! A keyboard's keys over a video. mpv's window has the keyboard while one
//! plays, and would do what mpv's own keys do: Escape and F left full
//! screen, to be put back a moment later, Q ended it, and the arrows went
//! mpv's own steps with none of the controls shown. It keeps none of them,
//! and passes on those that mean something on the home screen.

use std::time::{Duration, Instant};

use crate::input::Nav;

/// What a key is over a video.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VideoKey {
    /// This button of the controller's.
    Press(Nav),
    Pause,
}

/// By mpv's names, and whether it is said again while held.
const KEYS: [(&str, VideoKey, bool); 13] = [
    ("LEFT", VideoKey::Press(Nav::Left), true),
    ("RIGHT", VideoKey::Press(Nav::Right), true),
    ("UP", VideoKey::Press(Nav::Up), true),
    ("DOWN", VideoKey::Press(Nav::Down), true),
    ("PGUP", VideoKey::Press(Nav::Jump { on: false }), false),
    ("PGDWN", VideoKey::Press(Nav::Jump { on: true }), false),
    ("ENTER", VideoKey::Press(Nav::Select), false),
    ("KP_ENTER", VideoKey::Press(Nav::Select), false),
    ("ESC", VideoKey::Press(Nav::Back), false),
    ("BS", VideoKey::Press(Nav::Back), false),
    ("SPACE", VideoKey::Pause, false),
    ("x", VideoKey::Press(Nav::Secondary), false),
    ("y", VideoKey::Press(Nav::Details), false),
];

/// The keyboard says a held key 25 times a second; a held button is about
/// this often (input.rs).
const EVERY: Duration = Duration::from_millis(90);
/// Said again within this, it was held in between.
const HELD: Duration = Duration::from_millis(150);

/// What mpv is told, to say them: a line for each.
pub(super) fn binds() -> String {
    let bind = |(key, _, repeats): &(&str, VideoKey, bool)| {
        let how = if *repeats { "repeatable" } else { "nonrepeatable" };
        format!("{}\n", serde_json::json!({"command": ["keybind", key, format!("{how} script-message key {key}")]}))
    };
    KEYS.iter().map(bind).collect()
}

/// The last one heard.
#[derive(Default)]
pub(super) struct Keys {
    last: Option<(usize, Instant)>,
    passed: Option<Instant>,
}

impl Keys {
    /// mpv has said `key`: what it is, and whether it is only still held.
    pub fn heard(&mut self, key: &str, now: Instant) -> Option<(VideoKey, bool)> {
        let at = KEYS.iter().position(|(name, ..)| *name == key)?;
        let (_, what, repeats) = KEYS[at];
        let held = repeats && self.last.replace((at, now)).is_some_and(|(last, when)| last == at && now.duration_since(when) < HELD);
        if held && self.passed.is_some_and(|when| now.duration_since(when) < EVERY) {
            return None;
        }
        self.passed = Some(now);
        Some((what, held))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_key_is_a_press_and_then_as_often_as_a_button() {
        let mut keys = Keys::default();
        let start = Instant::now();
        let right = VideoKey::Press(Nav::Right);
        assert_eq!(keys.heard("RIGHT", start), Some((right, false)));
        // It starts to repeat after a while, 40 ms apart.
        let from = start + Duration::from_millis(600);
        let heard: Vec<_> = (0..10).filter_map(|n| keys.heard("RIGHT", from + Duration::from_millis(40 * n))).collect();
        assert_eq!(heard, [(right, false), (right, true), (right, true), (right, true)]);
        // Another key is a press, and so is one pressed twice.
        let then = from + Duration::from_millis(400);
        assert_eq!(keys.heard("LEFT", then), Some((VideoKey::Press(Nav::Left), false)));
        assert_eq!(keys.heard("SPACE", then), Some((VideoKey::Pause, false)));
        assert_eq!(keys.heard("SPACE", then + Duration::from_millis(100)), Some((VideoKey::Pause, false)));
        assert_eq!(keys.heard("q", then), None);
    }

    #[test]
    fn mpv_is_asked_for_each() {
        let binds = binds();
        assert_eq!(binds.lines().count(), KEYS.len());
        assert!(binds.contains(r#"{"command":["keybind","ESC","nonrepeatable script-message key ESC"]}"#));
        assert!(binds.contains("repeatable script-message key LEFT"));
    }
}
