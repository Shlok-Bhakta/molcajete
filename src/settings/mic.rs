//! Microphones, for quick settings: which one is used (PipeWire's default
//! source), its level and mute, and a short test that records a few seconds
//! with a live meter and plays them back.
//!
//! The mics are the `Audio/Source` nodes in `pw-dump`. A Bluetooth headset
//! has two while it is on its mic: WirePlumber's own source, there whether
//! or not the headset is on its mic (recording from it switches the headset
//! over), and the headset's real one, there only while it is. Only the first
//! is offered; a level set on it is set on the real one too, which has a
//! level of its own: at 0 it sends only silence, whatever the other says.

use std::{
    io::{Read, Write},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use serde_json::Value;

use super::run;

#[derive(Clone, Debug, PartialEq)]
pub struct Mic {
    /// PipeWire's id, to make it the default.
    pub id: u32,
    /// What PipeWire calls it ("500 Series Chipset Family HD Audio Digital
    /// Microphone"); `friendly` makes it shorter.
    pub name: String,
    pub default: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mics {
    pub mics: Vec<Mic>,
    /// The default mic's level, 0 to 1, as `wpctl` shows it.
    pub volume: f32,
    pub muted: bool,
    /// Other nodes of the default mic's whose level goes with its own: a
    /// Bluetooth headset's real mic while it is on it.
    pub linked: Vec<u32>,
}

impl Mics {
    pub fn current(&self) -> Option<&Mic> {
        self.mics.iter().find(|mic| mic.default)
    }

    /// The nodes a change of level goes to, by id: the default mic, then
    /// its linked ones. By id, not as "the default", so a change still on
    /// its way when another mic is picked cannot land on that one.
    pub fn nodes(&self) -> Vec<u32> {
        self.current().map(|mic| mic.id).into_iter().chain(self.linked.iter().copied()).collect()
    }
}

/// A node's level and mute from its `Props`: the channel volumes are the
/// cube of what `wpctl` shows.
fn level(params: &Value) -> Option<(f32, bool)> {
    let props = params["Props"].as_array()?.iter().find(|props| props["channelVolumes"].is_array())?;
    let volumes: Vec<f64> = props["channelVolumes"].as_array()?.iter().filter_map(Value::as_f64).collect();
    if volumes.is_empty() {
        return None;
    }
    let linear = volumes.iter().sum::<f64>() / volumes.len() as f64;
    let volume = linear.max(0.).cbrt() as f32;
    volume.is_finite().then(|| (volume, props["mute"].as_bool().unwrap_or(false)))
}

/// The mics in `pw-dump`'s output, leaving out `skip` (a phone's nodes: on a
/// call it is a source too, of the other end's voice).
pub fn parse_dump(text: &str, skip: &[u32]) -> Mics {
    let Ok(Value::Array(objects)) = serde_json::from_str::<Value>(text) else { return Mics::default() };
    let id = |object: &Value| object["id"].as_u64().and_then(|id| u32::try_from(id).ok());
    fn props(object: &Value) -> &Value {
        &object["info"]["props"]
    }
    // The default, by name, from the "default" metadata.
    let default_name = objects
        .iter()
        .filter(|object| object["type"].as_str().is_some_and(|kind| kind.ends_with(":Metadata")) && object["props"]["metadata.name"] == "default")
        .filter_map(|object| object["metadata"].as_array())
        .flatten()
        .find(|entry| entry["key"] == "default.audio.source")
        .and_then(|entry| entry["value"]["name"].as_str().map(str::to_string));
    let sources: Vec<&Value> = objects
        .iter()
        .filter(|object| object["type"].as_str().is_some_and(|kind| kind.ends_with(":Node")))
        .filter(|node| props(node)["media.class"] == "Audio/Source")
        .filter(|node| id(node).is_some_and(|id| !skip.contains(&id)))
        .filter(|node| plugged_in(&objects, node))
        .collect();
    // A Bluetooth device's real mic, beside WirePlumber's own source for it:
    // not offered, but its level follows.
    let real = |node: &Value| {
        props(node)["api.bluez5.profile"].is_string()
            && sources.iter().any(|other| {
                !props(other)["api.bluez5.profile"].is_string()
                    && !props(other)["device.id"].is_null()
                    && props(other)["device.id"] == props(node)["device.id"]
                    && id(other) != id(node)
            })
    };
    let mut mics = Mics::default();
    for node in sources.iter().filter(|node| !real(node)) {
        let Some(node_id) = id(node) else { continue };
        let name = props(node)["node.description"].as_str().or(props(node)["node.nick"].as_str()).or(props(node)["node.name"].as_str()).unwrap_or("Mic");
        let default = default_name.is_some() && props(node)["node.name"].as_str() == default_name.as_deref();
        if default {
            (mics.volume, mics.muted) = level(&node["info"]["params"]).unwrap_or((1., false));
            let linked: Vec<&&Value> =
                sources.iter().filter(|other| real(other) && props(other)["device.id"] == props(node)["device.id"]).collect();
            // What gets through is the quieter of the two: a real source at
            // 0 or muted sends silence whatever the front one says. Shown
            // that way, turning it up or unmuting sets both again.
            for other in &linked {
                if let Some((volume, muted)) = level(&other["info"]["params"]) {
                    mics.volume = mics.volume.min(volume);
                    mics.muted |= muted;
                }
            }
            mics.linked = linked.iter().filter_map(|other| id(other)).collect();
        }
        mics.mics.push(Mic { id: node_id, name: name.to_string(), default });
    }
    mics
}

/// Whether something can be heard through a mic: not a socket with nothing
/// plugged into it. Its device says, by the route (the socket) behind the
/// node's `card.profile.device`: the route in use, or else the routes that
/// could be. WirePlumber never makes an unplugged one the default, so
/// offering it would only seem to do nothing. The same test as
/// WirePlumber's own (`haveAvailableRoutes`); a node with no such device,
/// a Bluetooth headset's, always counts.
fn plugged_in(objects: &[Value], node: &Value) -> bool {
    let props = &node["info"]["props"];
    let (Some(profile_device), Some(device_id)) = (props["card.profile.device"].as_u64(), props["device.id"].as_u64()) else { return true };
    let Some(device) = objects.iter().find(|object| object["id"].as_u64() == Some(device_id)) else { return true };
    let params = &device["info"]["params"];
    let list = |key: &str| params[key].as_array().cloned().unwrap_or_default();
    if let Some(route) = list("Route").iter().find(|route| route["device"].as_u64() == Some(profile_device)) {
        return route["available"] != "no";
    }
    let routes: Vec<Value> = list("EnumRoute")
        .into_iter()
        .filter(|route| route["devices"].as_array().is_some_and(|devices| devices.iter().any(|device| device.as_u64() == Some(profile_device))))
        .collect();
    routes.is_empty() || routes.iter().any(|route| route["available"] != "no")
}

/// A name for a mic: "500 Series Chipset Family HD Audio Digital
/// Microphone" is the laptop's own; a headset's is its own name.
pub fn friendly(name: &str) -> String {
    let lower = name.to_lowercase();
    if lower.contains("digital microphone") || lower.contains("internal mic") || lower.contains("built-in") {
        "Laptop mic".into()
    } else if lower.contains("stereo microphone") || lower.contains("headset mic") || lower.contains("analog") {
        // The headphone socket's mic: nothing in it hears nothing.
        "Mic socket".into()
    } else {
        name.to_string()
    }
}

/// Whether the default mic lets nothing through.
pub fn silent(mics: &Mics) -> bool {
    mics.current().is_some() && (mics.muted || mics.volume < 0.005)
}

/// Sets the level of `nodes` (`Mics::nodes`): the mic and its real one.
pub fn set_volume(nodes: &[u32], volume: f32) -> Result<String, String> {
    let level = super::audio::volume_arg(volume);
    let mut out = Ok(String::new());
    for id in nodes {
        out = run::change("wpctl", &["set-volume", &id.to_string(), &level], None);
    }
    out
}

/// Mutes or unmutes `nodes` (`Mics::nodes`). Unmuting unmutes the real one
/// too; muting the one in front is enough.
pub fn set_mute(nodes: &[u32], muted: bool) -> Result<String, String> {
    let to = if muted { "1" } else { "0" };
    let nodes = if muted { &nodes[..nodes.len().min(1)] } else { nodes };
    let mut out = Ok(String::new());
    for id in nodes {
        out = run::change("wpctl", &["set-mute", &id.to_string(), to], None);
    }
    out
}

pub fn set_default(id: u32) -> Result<String, String> {
    run::change("wpctl", &["set-default", &id.to_string()], None)
}

/// Makes the mic `step` along from the default one (going round) the
/// default, and returns its id; none when there is nothing to switch to.
pub fn switch(mics: &mut [Mic], step: i32) -> Option<u32> {
    if mics.len() < 2 {
        return None;
    }
    let count = mics.len() as i32;
    let current = mics.iter().position(|mic| mic.default).unwrap_or(0) as i32;
    let next = (current + step).rem_euclid(count) as usize;
    for (index, mic) in mics.iter_mut().enumerate() {
        mic.default = index == next;
    }
    Some(mics[next].id)
}

/// Made-up mics for screenshots (`MOLCAJETE_PREVIEW_PHONE`).
pub fn preview(what: &str) -> Mics {
    let mic = |id, name: &str, default| Mic { id, name: name.into(), default };
    Mics {
        mics: vec![mic(54, "500 Series Chipset Family HD Audio Digital Microphone", false), mic(89, "MOMENTUM 4", true)],
        volume: if what == "micoff" { 0. } else { 0.8 },
        muted: what == "micmuted",
        linked: Vec::new(),
    }
}

/// How long the test records, and then plays back.
pub const TEST_TIME: Duration = Duration::from_secs(5);
const RATE: usize = 48_000;
/// How much longer than the recording playing it back may take.
const PLAY_SPARE: Duration = Duration::from_secs(3);
/// The meter's reading is the loudest sample in each slice this long.
const SLICE: usize = RATE / 25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Recording,
    Playing,
    /// Done: whether anything was heard.
    Heard(bool),
    /// pw-record could not be started, or stopped at once.
    Failed,
}

/// A mic test running on threads of its own: recording `TEST_TIME`, then
/// playing it back to the default output. The panel reads `stage` and
/// `level` as it draws.
pub struct Test {
    pub started: Instant,
    stage: Arc<Mutex<Stage>>,
    /// The meter, 0 to 1, as an `f32`'s bits.
    level: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
}

/// The loudest a slice of a test must reach to count as heard: well above a
/// quiet room's hiss, well below talking.
const HEARD: f32 = 0.06;

impl Test {
    pub fn start() -> Test {
        let test = Test {
            started: Instant::now(),
            stage: Arc::new(Mutex::new(Stage::Recording)),
            level: Arc::new(AtomicU32::new(0)),
            stop: Arc::new(AtomicBool::new(false)),
        };
        let (stage, level, stop) = (test.stage.clone(), test.level.clone(), test.stop.clone());
        std::thread::spawn(move || {
            let set_stage = |to| *stage.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = to;
            if crate::dry_launch() {
                // A test copy makes up a voice rather than record and play.
                let started = Instant::now();
                while started.elapsed() < TEST_TIME * 2 && !stop.load(Ordering::Relaxed) {
                    let t = started.elapsed().as_secs_f32();
                    level.store(((t * 7.).sin().abs() * 0.7).to_bits(), Ordering::Relaxed);
                    if started.elapsed() >= TEST_TIME {
                        set_stage(Stage::Playing);
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }
                level.store(0, Ordering::Relaxed);
                set_stage(Stage::Heard(true));
                return;
            }
            let samples = match record(&level, &stop) {
                Some(samples) if !samples.is_empty() => samples,
                _ => {
                    level.store(0, Ordering::Relaxed);
                    set_stage(Stage::Failed);
                    return;
                }
            };
            let heard = peaks(&samples).any(|peak| peak >= HEARD);
            if !stop.load(Ordering::Relaxed) {
                set_stage(Stage::Playing);
                play(&samples, &level, &stop);
            }
            level.store(0, Ordering::Relaxed);
            set_stage(Stage::Heard(heard));
        });
        test
    }

    pub fn stage(&self) -> Stage {
        *self.stage.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    pub fn running(&self) -> bool {
        matches!(self.stage(), Stage::Recording | Stage::Playing)
    }
}

impl Drop for Test {
    /// A test left behind (the panel closed) stops recording or playing.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The loudest sample of each slice, 0 to 1.
fn peaks(samples: &[i16]) -> impl Iterator<Item = f32> + '_ {
    samples.chunks(SLICE).map(|slice| slice.iter().map(|sample| sample.unsigned_abs()).max().unwrap_or(0) as f32 / f32::from(i16::MAX))
}

/// Shown louder than it is: a voice at a normal distance peaks well under
/// half of full scale, and the meter should move with it.
fn shown(peak: f32) -> f32 {
    peak.clamp(0., 1.).sqrt()
}

fn raw_args(program: &str) -> Command {
    let mut command = Command::new(program);
    command.args(["--raw", "--rate", "48000", "--channels", "1", "--format", "s16", "--media-role", "Communication", "-"]);
    command
}

/// Records `TEST_TIME` from the default mic, the meter following.
fn record(level: &AtomicU32, stop: &AtomicBool) -> Option<Vec<i16>> {
    let mut child = raw_args("pw-record").stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut out = child.stdout.take()?;
    // Read on a thread of its own, so a recorder that sends nothing (a
    // headset still switching to its mic) cannot hold up the deadline or a
    // closed panel: the child is killed on time either way, which ends it.
    let (chunks, read) = std::sync::mpsc::channel::<Vec<u8>>();
    let reader = std::thread::spawn(move || {
        let mut bytes = [0u8; SLICE * 2];
        while let Ok(count @ 1..) = out.read(&mut bytes) {
            if chunks.send(bytes[..count].to_vec()).is_err() {
                return;
            }
        }
    });
    let mut samples: Vec<i16> = Vec::with_capacity(RATE * TEST_TIME.as_secs() as usize);
    let started = Instant::now();
    let mut odd: Option<u8> = None;
    while started.elapsed() < TEST_TIME && !stop.load(Ordering::Relaxed) {
        let bytes = match read.recv_timeout(Duration::from_millis(40)) {
            Ok(bytes) => bytes,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        };
        let mut chunk: Vec<u8> = odd.take().into_iter().collect();
        chunk.extend_from_slice(&bytes);
        if chunk.len() % 2 == 1 {
            odd = chunk.pop();
        }
        let new: Vec<i16> = chunk.as_chunks::<2>().0.iter().map(|pair| i16::from_le_bytes(*pair)).collect();
        if let Some(peak) = peaks(&new).reduce(f32::max) {
            level.store(shown(peak).to_bits(), Ordering::Relaxed);
        }
        samples.extend(new);
    }
    stop_child(&mut child);
    let _ = reader.join();
    Some(samples)
}

/// Plays `samples` to the default output, the meter following the part
/// being heard.
fn play(samples: &[i16], level: &AtomicU32, stop: &AtomicBool) {
    let Ok(mut child) = raw_args("pw-play").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return };
    let Some(mut input) = child.stdin.take() else { return };
    let bytes: Vec<u8> = samples.iter().flat_map(|sample| sample.to_le_bytes()).collect();
    // Written all at once on a thread: pw-play takes it in as it plays.
    let writer = std::thread::spawn(move || {
        let _ = input.write_all(&bytes);
    });
    let peaks: Vec<f32> = peaks(samples).collect();
    let started = Instant::now();
    let length = Duration::from_secs_f32(samples.len() as f32 / RATE as f32);
    // It ends on its own once it has played what it was given (a Bluetooth
    // output can take a while to start); the cap is for one that stalls.
    while started.elapsed() < length + PLAY_SPARE && !stop.load(Ordering::Relaxed) {
        let at = (started.elapsed().as_secs_f32() * RATE as f32 / SLICE as f32) as usize;
        level.store(shown(peaks.get(at).copied().unwrap_or(0.)).to_bits(), Ordering::Relaxed);
        if matches!(child.try_wait(), Ok(Some(_))) {
            break;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    // Played through, stalled, or the panel closed: stopped before the writer is
    // waited for, since a writer blocked on a stalled pw-play only ends once
    // its pipe closes.
    stop_child(&mut child);
    let _ = writer.join();
}

fn stop_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Cut down from `pw-dump` on guac: the laptop's two mics, a headset on
    /// its mic (WirePlumber's source for it and its real one), a phone on a
    /// call, and the default mic.
    fn dump() -> Value {
        json!([
            { "id": 58, "type": "PipeWire:Interface:Node", "info": { "props": {
                "media.class": "Audio/Source", "device.id": 47,
                "node.name": "alsa_input.pci-0000_00_1f.3-platform-skl_hda_dsp_generic.HiFi__Mic2__source",
                "node.description": "500 Series Chipset Family HD Audio Stereo Microphone" },
                "params": { "Props": [ { "channelVolumes": [1.0, 1.0], "mute": false } ] } } },
            { "id": 59, "type": "PipeWire:Interface:Node", "info": { "props": {
                "media.class": "Audio/Source", "device.id": 47,
                "node.name": "alsa_input.pci-0000_00_1f.3-platform-skl_hda_dsp_generic.HiFi__Mic1__source",
                "node.description": "500 Series Chipset Family HD Audio Digital Microphone" },
                "params": { "Props": [ { "channelVolumes": [0.099999, 0.099999], "mute": false } ] } } },
            { "id": 89, "type": "PipeWire:Interface:Node", "info": { "props": {
                "media.class": "Audio/Source", "device.id": 84, "node.name": "bluez_input.80:C3:BA:C0:36:71", "node.description": "MOMENTUM 4" },
                "params": { "Props": [ { "channelVolumes": [0.512], "mute": true } ] } } },
            { "id": 82, "type": "PipeWire:Interface:Node", "info": { "props": {
                "media.class": "Audio/Source", "device.id": 84, "node.name": "bluez_input.80_C3_BA_C0_36_71.0",
                "node.description": "MOMENTUM 4", "api.bluez5.profile": "headset-head-unit" },
                "params": { "Props": [ { "channelVolumes": [0.0], "mute": false } ] } } },
            { "id": 120, "type": "PipeWire:Interface:Node", "info": { "props": {
                "media.class": "Audio/Source", "device.id": 80, "node.name": "bluez_input.C4_F7_C1_B1_96_84.2", "api.bluez5.profile": "headset-audio-gateway" } } },
            { "id": 73, "type": "PipeWire:Interface:Node", "info": { "props": {
                "media.class": "Stream/Input/Audio/Internal", "device.id": 84, "node.name": "bluez_capture_internal.80:C3:BA:C0:36:71" } } },
            { "id": 41, "type": "PipeWire:Interface:Metadata", "props": { "metadata.name": "default" }, "metadata": [
                { "subject": 0, "key": "default.configured.audio.source", "value": { "name": "alsa_input.usb-gone" } },
                { "subject": 0, "key": "default.audio.source", "value": { "name": "bluez_input.80:C3:BA:C0:36:71" } }
            ] }
        ])
    }

    #[test]
    fn the_mics_and_the_default_ones_level() {
        let mics = parse_dump(&dump().to_string(), &[120]);
        let names: Vec<(u32, &str, bool)> = mics.mics.iter().map(|mic| (mic.id, mic.name.as_str(), mic.default)).collect();
        assert_eq!(
            names,
            vec![
                (58, "500 Series Chipset Family HD Audio Stereo Microphone", false),
                (59, "500 Series Chipset Family HD Audio Digital Microphone", false),
                // The headset once, by WirePlumber's own source; its real one goes along.
                (89, "MOMENTUM 4", true),
            ]
        );
        // The headset's real mic is at 0: that is what gets through.
        assert_eq!(mics.volume, 0.);
        assert!(mics.muted);
        assert_eq!(mics.linked, vec![82]);
        assert_eq!(mics.nodes(), vec![89, 82]);
        assert!(silent(&mics));
        // At 50 and unmuted it caps the front one's 80; muted, it mutes it.
        let mut dump = dump();
        dump[2]["info"]["params"]["Props"][0]["mute"] = json!(false);
        dump[3]["info"]["params"]["Props"][0]["channelVolumes"] = json!([0.125]);
        let mics = parse_dump(&dump.to_string(), &[120]);
        assert!((mics.volume - 0.5).abs() < 1e-3 && !mics.muted);
        dump[3]["info"]["params"]["Props"][0]["mute"] = json!(true);
        assert!(parse_dump(&dump.to_string(), &[120]).muted);
    }

    #[test]
    fn the_laptops_mic_as_the_default() {
        let mut dump = dump();
        dump[6]["metadata"][1]["value"]["name"] = json!("alsa_input.pci-0000_00_1f.3-platform-skl_hda_dsp_generic.HiFi__Mic1__source");
        let mics = parse_dump(&dump.to_string(), &[120]);
        assert_eq!(mics.current().map(|mic| mic.id), Some(59));
        assert!((mics.volume - 0.464).abs() < 1e-2);
        assert!(!mics.muted && mics.linked.is_empty() && !silent(&mics));
        // A phone not known to be one is offered like any mic.
        assert_eq!(parse_dump(&dump.to_string(), &[]).mics.len(), 4);
    }

    #[test]
    fn no_default_and_no_mics() {
        let mut dump = dump();
        dump.as_array_mut().unwrap().pop();
        let mics = parse_dump(&dump.to_string(), &[]);
        assert!(mics.current().is_none() && !silent(&mics));
        assert_eq!(parse_dump("[]", &[]), Mics::default());
        assert_eq!(parse_dump("not json", &[]), Mics::default());
    }

    #[test]
    fn a_socket_with_nothing_in_it_is_not_offered() {
        // As on guac: the laptop's sound card, its digital mic (route Mic1,
        // in use) and the mic socket (route Mic2, nothing plugged in).
        let mut dump = dump();
        let list = dump.as_array_mut().unwrap();
        list.push(json!({ "id": 47, "type": "PipeWire:Interface:Device", "info": { "props": { "device.api": "alsa" }, "params": {
            "Route": [ { "name": "[In] Mic1", "device": 5, "available": "unknown" } ],
            "EnumRoute": [
                { "name": "[In] Mic2", "devices": [4], "available": "no" },
                { "name": "[In] Mic1", "devices": [5], "available": "unknown" }
            ] } } }));
        list[0]["info"]["props"]["card.profile.device"] = json!(4);
        list[1]["info"]["props"]["card.profile.device"] = json!(5);
        let ids = |dump: &Value| parse_dump(&dump.to_string(), &[120]).mics.iter().map(|mic| mic.id).collect::<Vec<_>>();
        assert_eq!(ids(&dump), vec![59, 89]);
        // Something plugged in: offered.
        dump[7]["info"]["params"]["EnumRoute"][0]["available"] = json!("yes");
        assert_eq!(ids(&dump), vec![58, 59, 89]);
        // The route in use says, over the others.
        dump[7]["info"]["params"]["Route"][0]["available"] = json!("no");
        assert_eq!(ids(&dump), vec![58, 89]);
        // A device that says nothing of its routes: all counted.
        dump[7]["info"]["params"] = json!({});
        assert_eq!(ids(&dump), vec![58, 59, 89]);
    }

    #[test]
    fn names_for_mics() {
        assert_eq!(friendly("500 Series Chipset Family HD Audio Digital Microphone"), "Laptop mic");
        assert_eq!(friendly("500 Series Chipset Family HD Audio Stereo Microphone"), "Mic socket");
        assert_eq!(friendly("MOMENTUM 4"), "MOMENTUM 4");
    }

    #[test]
    fn mics_go_round() {
        let mut mics = preview("");
        assert_eq!(switch(&mut mics.mics, 1), Some(54));
        assert!(mics.mics[0].default && !mics.mics[1].default);
        assert_eq!(switch(&mut mics.mics, -1), Some(89));
        assert_eq!(switch(&mut mics.mics[..1], 1), None);
    }

    #[test]
    fn the_meter_reads_the_loudest_of_each_slice() {
        let mut samples = vec![0i16; SLICE * 2];
        samples[SLICE + 3] = -i16::MAX;
        samples[5] = i16::MAX / 4;
        let read: Vec<f32> = peaks(&samples).collect();
        assert_eq!(read.len(), 2);
        assert!((read[0] - 0.25).abs() < 1e-3 && (read[1] - 1.).abs() < 1e-6);
        assert!((shown(0.25) - 0.5).abs() < 1e-6);
        assert_eq!(peaks(&[]).count(), 0);
    }

    #[test]
    fn bad_input_never_panics() {
        for value in crate::fuzz::values(&dump()) {
            let mics = parse_dump(&value.to_string(), &[120]);
            silent(&mics);
        }
        for text in crate::fuzz::texts("500 Series Chipset Family HD Audio Digital Microphone") {
            friendly(&text);
        }
    }
}
