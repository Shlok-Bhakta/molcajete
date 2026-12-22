//! How a video is watched, whatever it is: how big its subtitles are and its
//! volume evened out, which hold for every video after, and how fast it plays
//! and when its subtitles come, which do not. Each has a row under the tracks
//! X opens (tracks.rs), where what it does shows at once. The ones that hold
//! are on the Settings page too (Videos), with what becomes of openings and
//! when the next episode starts.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// How big subtitles are drawn. The ones with fonts of their own (most
/// anime) are scaled too: what is said, not the signs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Size {
    Small,
    #[default]
    Normal,
    Large,
    Largest,
}

pub const SIZES: [Size; 4] = [Size::Small, Size::Normal, Size::Large, Size::Largest];

/// When the next episode starts, once this one's credits do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Next {
    /// When its card has counted down.
    #[default]
    Soon,
    /// When this one is over.
    End,
    /// Only with A on its card.
    Asked,
}

pub const NEXTS: [Next; 3] = [Next::Soon, Next::End, Next::Asked];

impl Next {
    pub fn words(self) -> &'static str {
        match self {
            Next::Soon => "After 10 seconds",
            Next::End => "When this one ends",
            Next::Asked => "Only when asked",
        }
    }
}

impl Size {
    pub fn words(self) -> &'static str {
        match self {
            Size::Small => "Small",
            Size::Normal => "Normal",
            Size::Large => "Large",
            Size::Largest => "Largest",
        }
    }

    fn scale(self) -> f64 {
        match self {
            Size::Small => 0.8,
            Size::Normal => 1.,
            Size::Large => 1.25,
            Size::Largest => 1.5,
        }
    }

    fn next(self) -> Size {
        SIZES[(self as usize + 1) % SIZES.len()]
    }
}

/// Quiet voices up, loud scenes held down: what is over -50 dB is pressed to
/// a third, and all of it made louder by about what that took. Measured on
/// seven minutes of each: Hacksaw Ridge went from -37 LUFS with a range of
/// 19 to -26 with 8, Interstellar from -35 with 24 to -27 with 16, an anime
/// mastered louder from -24 with 16 to -20 with 6. So one film is also about
/// as loud as the next. The limiter catches a sudden bang.
const EVEN_FILTER: &str = "lavfi=[acompressor=threshold=-50dB:ratio=3:attack=20:release=500:knee=8:makeup=25dB,alimiter=limit=0.89:level=false]";

/// How fast it plays, the usual first. The sound keeps its pitch (mpv).
const SPEEDS: [(f64, &str); 5] = [(1., "Normal"), (1.25, "1.25×"), (1.5, "1.5×"), (2., "2×"), (0.75, "0.75×")];

/// The subtitles are moved by at most a minute either way, in tenths of a
/// second.
const FURTHEST: i32 = 600;

static SPEED: AtomicU8 = AtomicU8::new(0);
/// How much later than the file says the subtitles come, in tenths of a
/// second; below 0, earlier.
static LATER: AtomicI32 = AtomicI32::new(0);
static SIZE: AtomicU8 = AtomicU8::new(Size::Normal as u8);
static EVEN: AtomicBool = AtomicBool::new(false);
static SKIPS: AtomicBool = AtomicBool::new(false);
static NEXT: AtomicU8 = AtomicU8::new(Next::Soon as u8);

/// As kept in the settings, at start.
pub fn set(size: Size, even: bool) {
    SIZE.store(size as u8, Ordering::Relaxed);
    EVEN.store(even, Ordering::Relaxed);
}

/// The same, for openings and the next episode.
pub fn set_episodes(skips: bool, next: Next) {
    SKIPS.store(skips, Ordering::Relaxed);
    NEXT.store(next as u8, Ordering::Relaxed);
}

/// Whether openings are skipped without a word.
pub fn skips_openings() -> bool {
    SKIPS.load(Ordering::Relaxed)
}

pub fn next() -> Next {
    NEXTS[usize::from(NEXT.load(Ordering::Relaxed)).min(NEXTS.len() - 1)]
}

/// Chosen on the Settings page: kept, and on a video that waits meanwhile.
pub fn choose(size: Size, even: bool) {
    set(size, even);
    crate::settings::prefs::save_watching(size, even);
    for row in [Row::Even, Row::Size] {
        crate::jellyfin::player_command(row.command());
    }
}

pub fn size() -> Size {
    SIZES[usize::from(SIZE.load(Ordering::Relaxed)).min(SIZES.len() - 1)]
}

pub fn even() -> bool {
    EVEN.load(Ordering::Relaxed)
}

fn speed_at() -> usize {
    usize::from(SPEED.load(Ordering::Relaxed)).min(SPEEDS.len() - 1)
}

/// How fast it plays: 1 as it was made.
pub fn speed() -> f64 {
    SPEEDS[speed_at()].0
}

/// That, for the controls, unless it is as it was made.
pub fn speed_words() -> Option<&'static str> {
    (speed_at() > 0).then(|| SPEEDS[speed_at()].1)
}

/// Another file: its subtitles are as right as they come. mpv forgets too
/// (`--reset-on-next-file`). The speed stays for the next episode.
pub fn another_file() {
    LATER.store(0, Ordering::Relaxed);
}

/// The player is closed: the next video plays as it was made.
pub fn closed() {
    another_file();
    SPEED.store(0, Ordering::Relaxed);
}

/// A row under the tracks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Row {
    Even,
    Speed,
    Size,
    /// Left and right move it, once A has been pressed on it.
    Timing,
}

/// The rows under each column of tracks: the sound's, the subtitles'.
pub const ROWS: [[Row; 2]; 2] = [[Row::Even, Row::Speed], [Row::Size, Row::Timing]];

impl Row {
    pub fn name(self) -> &'static str {
        match self {
            Row::Even => "Even volume",
            Row::Speed => "Speed",
            Row::Size => "Size",
            Row::Timing => "Timing",
        }
    }

    pub fn value(self) -> String {
        match self {
            Row::Even => if even() { "On" } else { "Off" }.into(),
            Row::Speed => SPEEDS[speed_at()].1.into(),
            Row::Size => size().words().into(),
            Row::Timing => later_words(LATER.load(Ordering::Relaxed)),
        }
    }

    /// What tells mpv. It keeps all but the timing from one file to the next.
    fn command(self) -> Value {
        match self {
            Row::Even => json!(["set_property", "af", if even() { EVEN_FILTER } else { "" }]),
            Row::Speed => json!(["set_property", "speed", speed()]),
            Row::Size => json!(["set_property", "sub-scale", size().scale()]),
            Row::Timing => json!(["set_property", "sub-delay", f64::from(LATER.load(Ordering::Relaxed)) / 10.]),
        }
    }
}

fn later_words(tenths: i32) -> String {
    let seconds = f64::from(tenths.abs()) / 10.;
    match tenths {
        0 => "Normal".into(),
        1.. => format!("{seconds} s later"),
        _ => format!("{seconds} s earlier"),
    }
}

/// A on one of the rows: the next choice, on the video now.
pub fn turn(row: Row) {
    match row {
        Row::Even => set(size(), !even()),
        Row::Size => set(size().next(), even()),
        Row::Speed => SPEED.store(((speed_at() + 1) % SPEEDS.len()) as u8, Ordering::Relaxed),
        Row::Timing => return,
    }
    if matches!(row, Row::Even | Row::Size) {
        crate::settings::prefs::save_watching(size(), even());
    }
    crate::jellyfin::player_command(row.command());
}

/// The subtitles so many tenths of a second later, or earlier. False at the
/// end of how far they go.
pub fn nudge(tenths: i32) -> bool {
    let was = LATER.load(Ordering::Relaxed);
    let now = (was + tenths).clamp(-FURTHEST, FURTHEST);
    LATER.store(now, Ordering::Relaxed);
    crate::jellyfin::player_command(Row::Timing.command());
    now != was
}

/// What a new mpv is told.
pub fn commands() -> [Value; 3] {
    [Row::Even, Row::Size, Row::Speed].map(Row::command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_go_round_and_are_kept_by_name() {
        assert_eq!(SIZES.map(|size| size as usize), [0, 1, 2, 3]);
        let seen: Vec<_> = std::iter::successors(Some(Size::default()), |size| Some(size.next())).take(5).map(Size::words).collect();
        assert_eq!(seen, ["Normal", "Large", "Largest", "Small", "Normal"]);
        assert_eq!(serde_json::to_string(&Size::Largest).unwrap(), "\"largest\"");
        assert_eq!(NEXTS.map(|next| next as usize), [0, 1, 2]);
    }

    #[test]
    fn subtitles_say_which_way_they_are_moved() {
        assert_eq!([0, 5, -12, 600].map(later_words), ["Normal", "0.5 s later", "1.2 s earlier", "60 s later"]);
        assert_eq!(SPEEDS[0].0, 1.);
    }
}
