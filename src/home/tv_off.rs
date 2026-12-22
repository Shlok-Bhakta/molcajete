//! The TV turned off with its own remote, with something playing. Nothing
//! else here would stop for it: the episode plays on to nobody, the ones
//! after it start by themselves, and in the morning a season has been
//! watched. So what plays is paused where it is and waits for someone.
//!
//! Not where the sound goes somewhere else than the TV: with headphones, or
//! with the picture streamed to another room, the TV being off is no sign of
//! nobody being there.

use super::*;
use crate::{
    settings::{audio, players},
    tv::{self, Power},
};

/// Whether the TV going from `was` on to `power` is it being turned off,
/// and whether it counts as on from here. One gone from the network says
/// nothing either way: it may be the network.
fn turned(was_on: bool, power: Power) -> (bool, bool) {
    match power {
        Power::On => (false, true),
        Power::Standby => (was_on, false),
        Power::Away | Power::Unknown => (false, was_on),
    }
}

/// Whether sound to this output (as Settings calls it) stops with the TV.
fn with_the_tv(output: Option<&str>) -> bool {
    output.is_none_or(|name| name.starts_with("TV (") || name == "Laptop speakers")
}

impl Home {
    /// Called with every tick.
    pub(super) fn sync_tv(&mut self, cx: &mut Context<Self>) {
        let was_on = self.tv_on;
        let (off, on) = turned(was_on, tv::power());
        self.tv_on = on;
        // Back on, with the video still waiting: where it was, and how it
        // goes on.
        if on && !was_on && let Some(handle) = self.player {
            let _ = handle.update(cx, |view, _, cx| {
                if view.paused {
                    view.show();
                    cx.notify();
                }
            });
        }
        // People talking are there, and what they hear is not to stop.
        if !off || self.talking.call.is_some() {
            return;
        }
        let video = self.player.is_some();
        std::thread::spawn(move || {
            let output = audio::read().ok().and_then(|audio| audio.outputs.into_iter().find(|output| output.default)).map(|output| audio::friendly(&output.name));
            if !with_the_tv(output.as_deref()) {
                return;
            }
            eprintln!("molcajete: the TV was turned off: pausing what plays");
            if video {
                jellyfin::player_command(serde_json::json!(["set_property", "pause", true]));
            }
            players::pause_all();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_tv_seen_on_is_turned_off() {
        assert_eq!(turned(true, Power::On), (false, true));
        assert_eq!(turned(true, Power::Standby), (true, false));
        // Still off, and off when this copy started.
        assert_eq!(turned(false, Power::Standby), (false, false));
        assert_eq!(turned(false, Power::Unknown), (false, false));
        // Gone from the network, then found off: it was turned off.
        assert_eq!(turned(true, Power::Away), (false, true));
        assert_eq!(turned(true, Power::Standby), (true, false));
    }

    #[test]
    fn sound_elsewhere_goes_on() {
        assert!(with_the_tv(Some(&audio::friendly("GA106 High Definition Audio Controller Digital Stereo (HDMI)"))));
        assert!(with_the_tv(Some("Laptop speakers")));
        assert!(with_the_tv(None));
        assert!(!with_the_tv(Some("Headphones")));
        assert!(!with_the_tv(Some(&audio::friendly("Sunshine sink"))));
        assert!(!with_the_tv(Some("WH-1000XM4")));
    }
}
