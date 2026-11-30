//! Sound: the output, the volume, mute and the interface sounds.

use super::super::*;

impl Settings {
    pub(in crate::settings) fn sound_rows(&self) -> Vec<Row> {
        let audio = match &self.state.audio {
            None => return Self::reading("the sound"),
            Some(Err(error)) => return Self::failed(error),
            Some(Ok(audio)) => audio,
        };
        let mut rows = Vec::new();
        if audio.outputs.len() > 1 {
            rows.push(Row::new(Key::Heading("Output"), "Play sound through", Kind::Heading));
        }
        for output in &audio.outputs {
            let friendly = audio::friendly(&output.name);
            let sub = if friendly != output.name { output.name.clone() } else { String::new() };
            let icon = audio::icon(&friendly);
            let row = Row::new(Key::Output(output.name.clone()), friendly, Kind::Radio(output.default)).sub(sub).icon(icon);
            rows.push(if audio.outputs.len() > 1 { row.inner() } else { row });
        }
        if audio.outputs.is_empty() {
            rows.push(Row::new(Key::Info("no-output"), "No sound output", Kind::Info(String::new())).icon(Icon::VolumeOff));
        }
        // Only a line: the rows under it say what they are.
        rows.push(Row::new(Key::Heading("Level"), "", Kind::Heading));
        let volume = self.volume.filter(|(_, at)| at.elapsed() < VOLUME_SETTLE).map_or(audio.volume, |(volume, _)| volume);
        rows.push(Row::new(Key::Volume, "Volume", Kind::Slider(volume.clamp(0., 1.))).icon(Icon::Volume));
        rows.push(Row::new(Key::Mute, "Mute", Kind::Toggle(audio.muted)).icon(Icon::VolumeOff));
        rows.push(Row::new(Key::UiSounds, "Interface sounds", Kind::Toggle(sound::enabled())).sub("The soft bubbles as you move").icon(Icon::Music));
        rows
    }
}
