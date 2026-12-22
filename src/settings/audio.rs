//! Sound output and volume, through WirePlumber's `wpctl`.
//!
//! `wpctl status` draws a tree; the outputs are the lines under "Sinks:" in
//! the "Audio" part, the default one marked with `*`:
//!
//! ```text
//! Audio
//!  ├─ Sinks:
//!  │  *   79. GA106 High Definition Audio Controller Digital Stereo (HDMI) [vol: 0.92]
//!  │      81. Soundbar [vol: 0.40 MUTED]
//!  │
//!  ├─ Sources:
//! ```

use super::{mic, phone, run};
use crate::icons::Icon;

#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    /// PipeWire's id for it. Ids change when PipeWire restarts, so they
    /// are read again each time.
    pub id: u32,
    pub name: String,
    pub default: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Audio {
    pub outputs: Vec<Output>,
    /// The default output's volume, 0 to 1 (it can go above 1; shown as 100).
    pub volume: f32,
    pub muted: bool,
    /// The output `volume` and `muted` were read from: the default then.
    /// A change made from them goes to it or nowhere (`set_volume`).
    pub volume_of: Option<u32>,
    /// A phone and a headset over Bluetooth (phone.rs).
    pub bluetooth: phone::Bluetooth,
    /// Whatever records switches a Bluetooth headset to its mic.
    pub headset_mic: bool,
    /// The mics, and the default one's level (mic.rs).
    pub mics: mic::Mics,
}

pub fn parse_status(text: &str) -> Vec<Output> {
    let mut outputs = Vec::new();
    let mut section = "";
    let mut in_sinks = false;
    for line in text.lines() {
        // Top-level parts start at the left edge: "Audio", "Video", "Settings".
        if line.chars().next().is_some_and(|c| c.is_alphabetic()) {
            section = line.trim();
            in_sinks = false;
            continue;
        }
        // Drop the tree drawing.
        let body = line.trim_start_matches(|c: char| c.is_whitespace() || "│├└─".contains(c));
        if body.ends_with(':') && !body.chars().next().is_some_and(|c| c == '*' || c.is_ascii_digit()) {
            in_sinks = section == "Audio" && body == "Sinks:";
            continue;
        }
        if !in_sinks || body.is_empty() {
            continue;
        }
        let (default, body) = match body.strip_prefix('*') {
            Some(rest) => (true, rest.trim_start()),
            None => (false, body),
        };
        let Some((id, rest)) = body.split_once(". ") else { continue };
        let Ok(id) = id.trim().parse() else { continue };
        let name = rest.rsplit_once(" [vol:").map_or(rest, |(name, _)| name).trim().to_string();
        outputs.push(Output { id, name, default });
    }
    outputs
}

/// `wpctl get-volume @DEFAULT_AUDIO_SINK@`: "Volume: 0.45" or "Volume: 0.45 [MUTED]".
pub fn parse_volume(text: &str) -> Option<(f32, bool)> {
    let rest = text.trim().strip_prefix("Volume:")?.trim();
    let volume = rest.split_whitespace().next()?.parse().ok()?;
    Some((volume, rest.contains("[MUTED]")))
}

/// A name for the TV: "GA106 High Definition Audio Controller Digital Stereo
/// (HDMI)" says little; "TV (HDMI)" says what it is. A card with more than
/// one keeps the connector it names, "TV (HDMI 2)", so they are told apart.
pub fn friendly(name: &str) -> String {
    let lower = name.to_lowercase();
    if lower.contains("hdmi") || lower.contains("displayport") {
        let connector = name
            .rsplit_once('(')
            .and_then(|(_, rest)| rest.strip_suffix(')'))
            .filter(|inside| inside.to_lowercase().contains("hdmi") || inside.to_lowercase().contains("displayport"));
        format!("TV ({})", connector.unwrap_or("HDMI"))
    } else if lower.contains("sunshine") {
        "Streaming (Sunshine)".into()
    } else if lower.contains("headphone") {
        "Headphones".into()
    } else if lower.contains("analog stereo") || lower.contains("speaker") {
        "Laptop speakers".into()
    } else {
        name.to_string()
    }
}

/// The drawing for an output, by its friendly name.
pub fn icon(friendly: &str) -> Icon {
    match friendly {
        tv if tv.starts_with("TV (") => Icon::Tv,
        "Streaming (Sunshine)" => Icon::Globe,
        "Headphones" => Icon::Headphones,
        _ => Icon::Speaker,
    }
}

pub fn read() -> Result<Audio, String> {
    let mut outputs = parse_status(&run::read("wpctl", &["status"])?);
    // The level by the output's id, so the two are of the same output even
    // if the sound moves between reads.
    let volume_of = default_output(|| outputs.clone());
    let level = volume_of.and_then(|id| parse_volume(&run::read("wpctl", &["get-volume", &id.to_string()]).ok()?));
    let (volume, muted) = level.unwrap_or((0., false));
    // The one shown as in use is the one the level is of, should the sound
    // have moved between the two reads.
    if let Some(id) = volume_of {
        for output in &mut outputs {
            output.default = output.id == id;
        }
    }
    Ok(Audio { outputs, volume, muted, volume_of: volume_of.filter(|_| level.is_some()), headset_mic: true, ..Default::default() })
}

/// The output sound goes to now: by `wpctl inspect`, or else the one
/// `wpctl status` stars (`outputs`, only read if needed).
fn default_output(outputs: impl FnOnce() -> Vec<Output>) -> Option<u32> {
    run::read("wpctl", &["inspect", "@DEFAULT_AUDIO_SINK@"])
        .ok()
        .and_then(|text| parse_inspect_id(&text))
        .or_else(|| outputs().into_iter().find(|output| output.default).map(|output| output.id))
}

/// `read`, with a Bluetooth phone and headset too, for quick settings.
pub fn read_all() -> Result<Audio, String> {
    if crate::dry_launch()
        && let Ok(what) = std::env::var("MOLCAJETE_PREVIEW_PHONE")
    {
        return Ok(preview(&what));
    }
    let mut audio = read()?;
    let dump = run::read("pw-dump", &[]).unwrap_or_default();
    audio.bluetooth = phone::read_from(&dump);
    audio.mics = mic::parse_dump(&dump, &audio.bluetooth.phone_nodes);
    // A phone on a call takes sound from here, but is not somewhere to
    // send the TV's.
    audio.outputs.retain(|output| !audio.bluetooth.phone_nodes.contains(&output.id));
    audio.headset_mic = audio.bluetooth.headset.is_none() || phone::headset_mic_on();
    Ok(audio)
}

/// Whether any program but this one can be heard, or could be: its sound is
/// running, though it may be playing silence. An error when PipeWire does
/// not say.
pub fn sounding() -> Result<bool, String> {
    sounding_in(&run::read("pw-dump", &[])?).ok_or_else(|| "pw-dump could not be read".into())
}

fn sounding_in(dump: &str) -> Option<bool> {
    let nodes: serde_json::Value = serde_json::from_str(dump).ok()?;
    Some(nodes.as_array()?.iter().map(|node| &node["info"]).any(|info| {
        let props = &info["props"];
        props["media.class"] == "Stream/Output/Audio"
            && info["state"] == "running"
            // The home screen's own stream stays open for its bubbles.
            && !props["node.name"].as_str().is_some_and(|name| name.contains("molcajete"))
    }))
}

/// Made-up sound for screenshots (`MOLCAJETE_PREVIEW_PHONE`, phone.rs).
fn preview(what: &str) -> Audio {
    let output = |id, name: &str, default| Output { id, name: name.into(), default };
    Audio {
        outputs: vec![output(71, "GA106 High Definition Audio Controller Digital Stereo (HDMI)", false), output(77, "MOMENTUM 4", true)],
        volume: 0.45,
        muted: false,
        volume_of: Some(77),
        bluetooth: phone::preview(what),
        headset_mic: what != "nomic",
        mics: mic::preview(what),
    }
}

/// Volume as wpctl takes it: "0.65".
pub fn volume_arg(volume: f32) -> String {
    format!("{:.2}", volume.clamp(0., 1.))
}

/// `wpctl inspect`'s first line: "id 54, type PipeWire:Interface:Node".
pub fn parse_inspect_id(text: &str) -> Option<u32> {
    text.lines().next()?.trim().strip_prefix("id ")?.split(',').next()?.trim().parse().ok()
}

/// A volume to set, and the output it was read from (`Audio::volume_of`).
pub type OutputLevel = (Option<u32>, f32);

/// What sound went elsewhere says (`set_volume`).
pub const MOVED: &str = "The sound went to another output";

/// Whether the default output is still `of`, the one a volume was read
/// from; with none known, nothing is set. A headset that drops
/// hands the sound to the TV, and until the next read shows the TV's own
/// level, a press would set the TV a step from the headset's: at night, a
/// step down from a headset at 100 is the TV at 95. What to set is then the
/// id just checked, not the default, which could change again meanwhile.
/// The id is only good just after the check: PipeWire gives a gone node's
/// id to the next one, so it is not kept.
fn still_default(of: Option<u32>) -> Result<String, String> {
    if run::dry() {
        return Ok("@DEFAULT_AUDIO_SINK@".into());
    }
    let outputs = || parse_status(&run::read("wpctl", &["status"]).unwrap_or_default());
    match (of, default_output(outputs)) {
        (Some(of), Some(now)) if now == of => Ok(now.to_string()),
        _ => Err(MOVED.into()),
    }
}

/// Sets the volume of `of`, the output it was read from, while it is still
/// the default.
pub fn set_volume(of: Option<u32>, volume: f32) -> Result<String, String> {
    let output = still_default(of)?;
    run::change("wpctl", &["set-volume", "-l", "1.0", &output, &volume_arg(volume)], None)
}

pub fn set_mute(of: Option<u32>, muted: bool) -> Result<String, String> {
    let output = still_default(of)?;
    run::change("wpctl", &["set-mute", &output, if muted { "1" } else { "0" }], None)
}

pub fn set_default(id: u32) -> Result<String, String> {
    run::change("wpctl", &["set-default", &id.to_string()], None)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = "PipeWire 'pipewire-0' [1.6.6, shlok@guac, cookie:510496258]\n \
└─ Clients:\n        33. WirePlumber                         [1.6.6, shlok@guac, pid:397656]\n\n\
Audio\n \
├─ Devices:\n \
│      42. GA106 High Definition Audio Controller [alsa]\n \
│  \n \
├─ Sinks:\n \
│  *   79. GA106 High Definition Audio Controller Digital Stereo (HDMI) [vol: 0.92]\n \
│      81. Soundbar [vol: 0.40 MUTED]\n \
│  \n \
├─ Sources:\n \
│      51. 500 Series Chipset Family HD Audio Stereo Microphone [vol: 1.00]\n \
│  *   52. 500 Series Chipset Family HD Audio Digital Microphone [vol: 0.46]\n \
│  \n \
├─ Filters:\n \
│  \n \
└─ Streams:\n        66. PipeWire ALSA [.molcajete-wrapped]\n             71. output_FL       > S85F:playback_FL\t[active]\n\n\
Video\n \
├─ Devices:\n \
│      47. Integrated Camera                   [v4l2]\n \
├─ Sinks:\n \
│  \n \
├─ Sources:\n \
│  *   49. Integrated Camera (V4L2)\n\n\
Settings\n \
└─ Default Configured Devices:\n         0. Audio/Sink    sink-sunshine-stereo\n";

    #[test]
    fn only_other_programs_sounds_count_as_playing() {
        let stream = |name: &str, state: &str| format!(r#"{{"info": {{"state": "{state}", "props": {{"media.class": "Stream/Output/Audio", "node.name": "{name}"}}}}}}"#);
        let sink = r#"{"info": {"state": "running", "props": {"media.class": "Audio/Sink", "node.name": "hdmi"}}}, {"id": 0}"#;
        let ours = stream("alsa_playback..molcajete-wrapped", "running");
        assert_eq!(sounding_in(&format!("[{sink}, {ours}]")), Some(false));
        assert_eq!(sounding_in(&format!("[{sink}, {ours}, {}]", stream("Steam", "idle"))), Some(false));
        assert_eq!(sounding_in(&format!("[{sink}, {ours}, {}]", stream("Google Chrome", "running"))), Some(true));
        assert_eq!(sounding_in(""), None);
    }

    #[test]
    fn outputs_are_the_audio_sinks() {
        let outputs = parse_status(STATUS);
        assert_eq!(
            outputs,
            vec![
                Output { id: 79, name: "GA106 High Definition Audio Controller Digital Stereo (HDMI)".into(), default: true },
                Output { id: 81, name: "Soundbar".into(), default: false },
            ]
        );
    }

    #[test]
    fn no_sinks() {
        assert!(parse_status("Audio\n ├─ Sinks:\n │  \n ├─ Sources:\n │  *   52. Mic [vol: 0.46]\n").is_empty());
        assert!(parse_status("").is_empty());
    }

    #[test]
    fn volume_and_mute() {
        assert_eq!(parse_volume("Volume: 0.92\n"), Some((0.92, false)));
        assert_eq!(parse_volume("Volume: 0.40 [MUTED]\n"), Some((0.40, true)));
        assert_eq!(parse_volume("Connection failure\n"), None);
    }

    #[test]
    fn names_for_the_tv() {
        assert_eq!(friendly("GA106 High Definition Audio Controller Digital Stereo (HDMI)"), "TV (HDMI)");
        // A card with several says which.
        assert_eq!(friendly("GA106 High Definition Audio Controller Digital Stereo (HDMI 2)"), "TV (HDMI 2)");
        assert_eq!(friendly("Navi 31 HDMI/DP Audio Digital Stereo (DisplayPort 3)"), "TV (DisplayPort 3)");
        assert_eq!(friendly("HDMI Output"), "TV (HDMI)");
        assert_eq!(icon(&friendly("Something (HDMI 3)")), Icon::Tv);
        assert_eq!(friendly("Built-in Audio Analog Stereo"), "Laptop speakers");
        assert_eq!(friendly("WH-1000XM4"), "WH-1000XM4");
    }

    #[test]
    fn the_default_outputs_id() {
        assert_eq!(parse_inspect_id("id 54, type PipeWire:Interface:Node\n    alsa.card = \"0\"\n"), Some(54));
        assert_eq!(parse_inspect_id("Object '@DEFAULT_AUDIO_SINK@' not found\n"), None);
        assert_eq!(parse_inspect_id(""), None);
    }

    #[test]
    fn volume_is_kept_within_range() {
        assert_eq!(volume_arg(0.654), "0.65");
        assert_eq!(volume_arg(1.4), "1.00");
        assert_eq!(volume_arg(-0.1), "0.00");
    }

    #[test]
    fn bad_wpctl_output_never_panics() {
        for text in crate::fuzz::texts(&format!("{STATUS}\nVolume: 0.40 [MUTED]\n")) {
            for output in parse_status(&text) {
                icon(&friendly(&output.name));
            }
            parse_volume(&text);
            parse_inspect_id(&text);
            icon(&friendly(&text));
        }
    }
}
