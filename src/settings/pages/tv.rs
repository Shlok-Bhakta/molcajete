//! TV: the TV this machine is plugged into, over the home network (tv.rs):
//! connecting to it the first time, whether it is on, its own volume, and
//! whether a controller turns it on and sleep turns it off.

use super::super::*;
use crate::tv::Power;

impl Settings {
    pub(in crate::settings) fn tv_rows(&self) -> Vec<Row> {
        let Some(tv) = &self.state.tv else { return Self::reading("the TV") };
        if !tv.running {
            return vec![
                Row::new(Key::TvState, "TV", Kind::Info("Not run from here".into())).sub("A test copy leaves the TV alone").icon(Icon::Tv),
            ];
        }
        let Some((name, model)) = &tv.paired else {
            let row = Row::new(Key::TvPair, "Connect to the TV", Kind::Action)
                .sub(tv.busy.clone().unwrap_or_else(|| "A Samsung TV on this network. It asks on its screen: choose Allow with its remote".into()))
                .icon(Icon::Tv);
            return vec![row];
        };
        let mut rows = Vec::new();
        let state = match tv.power {
            Power::On => "On",
            Power::Standby => "Off",
            Power::Away => "Not answering",
            Power::Unknown => "…",
        };
        let label = if name.is_empty() { "TV".to_string() } else { name.clone() };
        let sub = match tv.power {
            // Off and not listening: only its own remote turns it on.
            Power::Away => "Turn on Power On with Mobile in the TV's Expert Settings".to_string(),
            _ => model.clone(),
        };
        rows.push(Row::new(Key::TvState, label, Kind::Info(state.into())).sub(sub).icon(Icon::Tv));
        if tv.power == Power::On {
            rows.push(Row::new(Key::Heading("TV sound"), "", Kind::Heading));
            match tv.volume {
                Some((level, muted)) => {
                    let level = self.tv_volume.filter(|(_, at)| at.elapsed() < VOLUME_SETTLE).map_or(level, |(level, _)| level);
                    rows.push(
                        Row::new(Key::TvVolume, "TV volume", Kind::Slider(level as f32 / 100.))
                            .sub(format!("{level} on the TV's own scale. Volume in Sound is this machine's"))
                            .icon(Icon::Volume),
                    );
                    rows.push(Row::new(Key::TvMute, "Mute the TV", Kind::Toggle(muted)).icon(Icon::VolumeOff));
                }
                None => rows.push(Row::new(Key::TvVolume, "TV volume", Kind::Info("Reading…".into())).icon(Icon::Volume)),
            }
        }
        rows.push(Row::new(Key::Heading("TV power"), "Power", Kind::Heading));
        rows.push(
            Row::new(Key::TvWake, "Turn on with a controller", Kind::Toggle(crate::tv::wakes()))
                .sub("When one connects, or any button is pressed")
                .icon(Icon::Gamepad),
        );
        rows.push(
            Row::new(Key::TvWithSleep, "Turn off with this machine", Kind::Toggle(crate::tv::with_sleep()))
                .sub("When it sleeps, by the timer too, or turns off")
                .icon(Icon::Moon),
        );
        rows.push(Row::new(Key::TvOff, "Turn off the TV", Kind::Action).icon(Icon::Power));
        rows.push(Row::new(Key::TvForget, "Forget this TV", Kind::Action).sub("Connect again to use it").icon(Icon::Trash));
        rows
    }
}
