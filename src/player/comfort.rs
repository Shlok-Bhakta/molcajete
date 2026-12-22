//! Two things about how a video is watched, whatever it is: how big its
//! subtitles are, and its volume evened out. Each has a row under the tracks
//! X opens (tracks.rs), where what it does shows at once, and holds for
//! every video after.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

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

const SIZES: [Size; 4] = [Size::Small, Size::Normal, Size::Large, Size::Largest];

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

static SIZE: AtomicU8 = AtomicU8::new(Size::Normal as u8);
static EVEN: AtomicBool = AtomicBool::new(false);

/// As kept in the settings, at start.
pub fn set(size: Size, even: bool) {
    SIZE.store(size as u8, Ordering::Relaxed);
    EVEN.store(even, Ordering::Relaxed);
}

pub fn size() -> Size {
    SIZES[usize::from(SIZE.load(Ordering::Relaxed)).min(SIZES.len() - 1)]
}

pub fn even() -> bool {
    EVEN.load(Ordering::Relaxed)
}

/// The row under a column of tracks: 0 the sound's, 1 the subtitles'.
pub fn row(column: usize) -> (&'static str, &'static str) {
    match column {
        0 => ("Even volume", if even() { "On" } else { "Off" }),
        _ => ("Size", size().words()),
    }
}

/// A on that row: the next choice, on the video now and those after.
pub fn turn(column: usize) {
    let (size, even) = match column {
        0 => (size(), !even()),
        _ => (size().next(), even()),
    };
    set(size, even);
    crate::settings::prefs::save_watching(size, even);
    let [sound, subtitles] = commands();
    crate::jellyfin::player_command(if column == 0 { sound } else { subtitles });
}

/// What tells mpv: the sound's, then the subtitles'. mpv keeps them from one
/// file to the next.
pub fn commands() -> [Value; 2] {
    [json!(["set_property", "af", if even() { EVEN_FILTER } else { "" }]), json!(["set_property", "sub-scale", size().scale()])]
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
    }
}
