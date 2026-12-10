//! A phone and a headset over Bluetooth, for quick settings: the phone's
//! sound mixed in with the TV's, its calls, and the headset's mic.
//!
//! A phone paired with this machine treats it as a speaker and a car kit:
//! music from it arrives as an A2DP stream, a call as an HFP one. WirePlumber
//! creates the nodes only while sound is coming, and links them to the
//! default output and input on its own: phone sound plays alongside the
//! game or video, and on a call the default input (the headset's mic, once
//! WirePlumber has switched the headset to its headset profile) goes back
//! to the phone. Nothing here routes anything; it reads what is there from
//! `pw-dump`, sets the phone's level and mute, answers and ends calls
//! through PipeWire's own telephony service, and turns the headset's mic on
//! or off (WirePlumber's `bluetooth.autoswitch-to-headset-profile`: while it
//! is on, anything that records, a call or a game's voice chat, switches the
//! headset to its headset profile, mono and call quality).

use serde_json::Value;

use super::run;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bluetooth {
    pub phone: Option<Phone>,
    pub headset: Option<Headset>,
    /// Every node of the phone's, its call's input among them: never an
    /// output to offer.
    pub phone_nodes: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Phone {
    pub name: String,
    /// Its sound coming in now (music, or the other end of a call), as
    /// PipeWire node ids; empty while it sends nothing.
    pub streams: Vec<u32>,
    /// The first stream's level, 0 to 1, as `wpctl` shows it.
    pub volume: f32,
    pub muted: bool,
    /// The call, as the phone tells it; filled in by `read`.
    pub call: Option<Call>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    /// Its object on PipeWire's telephony service, to answer or end it.
    pub path: String,
    /// The caller's name, or their number, or nothing.
    pub who: String,
    pub state: CallState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallState {
    /// Ringing, waiting to be answered.
    Ringing,
    /// Dialling out, not answered yet.
    Calling,
    Active,
    Held,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Headset {
    /// PipeWire's device id, to switch its profile.
    pub device: u32,
    /// Its mic is in use now: the headset is on its headset profile.
    pub mic_in_use: bool,
    /// Its best music profile, to go back to when the mic is turned off.
    pub music_profile: Option<u32>,
}

/// One device's profiles: (index, name).
fn profiles(params: &Value, key: &str) -> Vec<(u32, String)> {
    params[key]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|profile| Some((u32::try_from(profile["index"].as_u64()?).ok()?, profile["name"].as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default()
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

/// The phone and headset in `pw-dump`'s output.
pub fn parse_dump(text: &str) -> Bluetooth {
    let Ok(Value::Array(objects)) = serde_json::from_str::<Value>(text) else { return Bluetooth::default() };
    let kind = |object: &Value, suffix: &str| object["type"].as_str().is_some_and(|kind| kind.ends_with(suffix));
    let props = |object: &Value| object["info"]["props"].clone();
    let id = |object: &Value| object["id"].as_u64().and_then(|id| u32::try_from(id).ok());
    let mut out = Bluetooth::default();
    for device in objects.iter().filter(|object| kind(object, ":Device")) {
        let (Some(device_id), props) = (id(device), props(device)) else { continue };
        if props["device.api"].as_str() != Some("bluez5") {
            continue;
        }
        let name = props["device.description"].as_str().or(props["device.alias"].as_str()).unwrap_or("Bluetooth").to_string();
        let params = &device["info"]["params"];
        let current = profiles(params, "Profile").into_iter().next();
        let all = profiles(params, "EnumProfile");
        let nodes: Vec<&Value> =
            objects.iter().filter(|node| kind(node, ":Node") && node["info"]["props"]["device.id"].as_u64() == Some(u64::from(device_id))).collect();
        let phone = props["device.form-factor"].as_str() == Some("phone")
            || current.as_ref().is_some_and(|(_, name)| name == "audio-gateway");
        if phone && out.phone.is_none() {
            // Off: paired and in range, but no sound can come from it.
            if current.as_ref().is_some_and(|(_, name)| name == "off") {
                continue;
            }
            // Its music and the other end of a call are playback streams,
            // linked to the default output like any app's.
            let streams: Vec<&Value> = nodes
                .iter()
                .copied()
                .filter(|node| node["info"]["props"]["media.class"].as_str().is_some_and(|class| class.starts_with("Stream/Output/Audio")))
                .collect();
            let (volume, muted) = streams.first().and_then(|node| level(&node["info"]["params"])).unwrap_or((1., false));
            out.phone_nodes = nodes.iter().filter_map(|node| id(node)).collect();
            out.phone = Some(Phone {
                name,
                streams: streams.iter().filter_map(|node| id(node)).collect(),
                volume,
                muted,
                call: None,
            });
            continue;
        }
        // A headset: something with both a music profile and a headset one.
        let headset_profile = |name: &str| name.starts_with("headset-head-unit");
        let music = |name: &str| name.starts_with("a2dp-sink");
        if out.headset.is_none() && all.iter().any(|(_, name)| headset_profile(name)) && all.iter().any(|(_, name)| music(name)) {
            // WirePlumber's own pick is the plain "a2dp-sink"; else the last
            // (the best codec) of the others.
            let music_profile = all
                .iter()
                .find(|(_, name)| name == "a2dp-sink")
                .or_else(|| all.iter().rev().find(|(_, name)| music(name)))
                .map(|(index, _)| *index);
            out.headset = Some(Headset {
                device: device_id,
                mic_in_use: current.as_ref().is_some_and(|(_, name)| headset_profile(name)),
                music_profile,
            });
        }
    }
    out
}

/// The objects in a `GetManagedObjects` reply (`busctl --json=short`).
fn managed(text: &str) -> Option<serde_json::Map<String, Value>> {
    let value: Value = serde_json::from_str(text).ok()?;
    value["data"].as_array()?.first()?.as_object().cloned()
}

/// The phones' audio gateways on PipeWire's telephony service, from its
/// root's `GetManagedObjects`.
pub fn parse_gateways(text: &str) -> Vec<String> {
    managed(text)
        .map(|objects| {
            objects.into_iter().filter(|(_, interfaces)| interfaces.get("org.pipewire.Telephony.AudioGateway1").is_some()).map(|(path, _)| path).collect()
        })
        .unwrap_or_default()
}

/// The calls on a gateway (its own `GetManagedObjects`); the one to show
/// first: ringing, then active, then the rest.
pub fn parse_calls(text: &str) -> Option<Call> {
    let objects = managed(text)?;
    let mut calls: Vec<Call> = objects
        .iter()
        .filter_map(|(path, interfaces)| {
            let call = interfaces.get("org.pipewire.Telephony.Call1")?;
            let text = |key: &str| call[key]["data"].as_str().map(str::trim).filter(|text| !text.is_empty());
            let state = match text("State")? {
                // Waiting (behind a call) is answered another way: only
                // the call already going is shown.
                "incoming" => CallState::Ringing,
                "dialing" | "alerting" => CallState::Calling,
                "active" => CallState::Active,
                "held" => CallState::Held,
                _ => return None,
            };
            let who = text("Name").or(text("LineIdentification")).unwrap_or_default().to_string();
            Some(Call { path: path.clone(), who, state })
        })
        .collect();
    let rank = |call: &Call| match call.state {
        CallState::Ringing => 0,
        CallState::Active => 1,
        CallState::Calling => 2,
        CallState::Held => 3,
    };
    calls.sort_by_key(rank);
    calls.into_iter().next()
}

const TELEPHONY: &str = "org.pipewire.Telephony";

/// Reads the phone and headset. Nothing paired or connected is no error:
/// an empty `Bluetooth`.
pub fn read() -> Bluetooth {
    let mut bluetooth = run::read("pw-dump", &[]).map(|text| parse_dump(&text)).unwrap_or_default();
    if let Some(phone) = bluetooth.phone.as_mut() {
        let objects = |path: &str| {
            run::read("busctl", &["--user", "--json=short", "call", TELEPHONY, path, "org.freedesktop.DBus.ObjectManager", "GetManagedObjects"])
        };
        // Each gateway keeps its own calls.
        let gateways = objects("/org/pipewire/Telephony").map(|text| parse_gateways(&text)).unwrap_or_default();
        phone.call = gateways.iter().find_map(|gateway| objects(gateway).ok().and_then(|text| parse_calls(&text)));
    }
    bluetooth
}

/// Whether anything that records switches the headset to its mic
/// (WirePlumber's setting; on unless turned off). `wpctl settings KEY`
/// prints "Value: true", or "Value: false (Saved: false)" once saved.
pub fn parse_setting(text: &str) -> Option<bool> {
    match text.lines().find_map(|line| line.trim().strip_prefix("Value:"))?.split_whitespace().next()? {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

const AUTOSWITCH: &str = "bluetooth.autoswitch-to-headset-profile";

pub fn headset_mic_on() -> bool {
    run::read("wpctl", &["settings", AUTOSWITCH]).ok().and_then(|text| parse_setting(&text)).unwrap_or(true)
}

/// Turns the headset's mic on or off, and keeps that after a restart. Off
/// also takes a headset on its mic now (read after the setting is saved, so
/// a call that just switched it counts) back to its music profile; on, the
/// next thing that records switches it.
pub fn set_headset_mic(on: bool) -> Result<String, String> {
    let out = run::change("wpctl", &["settings", "--save", AUTOSWITCH, if on { "true" } else { "false" }], None)?;
    if !on
        && let Some(headset) = run::read("pw-dump", &[]).ok().and_then(|text| parse_dump(&text).headset).filter(|headset| headset.mic_in_use)
        && let Some(profile) = headset.music_profile
    {
        run::change("wpctl", &["set-profile", &headset.device.to_string(), &profile.to_string()], None)?;
    }
    Ok(out)
}

/// Sets the level of the phone's sound in the mix.
pub fn set_volume(streams: &[u32], volume: f32) -> Result<String, String> {
    let mut out = Ok(String::new());
    for stream in streams {
        out = run::change("wpctl", &["set-volume", &stream.to_string(), &super::audio::volume_arg(volume)], None);
    }
    out
}

pub fn set_mute(streams: &[u32], muted: bool) -> Result<String, String> {
    let mut out = Ok(String::new());
    for stream in streams {
        out = run::change("wpctl", &["set-mute", &stream.to_string(), if muted { "1" } else { "0" }], None);
    }
    out
}

/// Answers a ringing call, or ends any other.
pub fn answer_or_end(call: &Call) -> Result<String, String> {
    let method = if call.state == CallState::Ringing { "Answer" } else { "Hangup" };
    run::change("busctl", &["--user", "call", TELEPHONY, &call.path, "org.pipewire.Telephony.Call1", method], None)
}

/// Made-up phone and headset for screenshots (`MOLCAJETE_PREVIEW_PHONE`):
/// "playing", "call" (on a call), "ringing", or anything else for a phone
/// sending nothing.
pub fn preview(what: &str) -> Bluetooth {
    let call = |state| Some(Call { path: "/org/pipewire/Telephony/ag1/call1".into(), who: "Mom".into(), state });
    let (streams, call) = match what {
        "playing" => (vec![120], None),
        "call" => (vec![121], call(CallState::Active)),
        "ringing" => (vec![], call(CallState::Ringing)),
        _ => (vec![], None),
    };
    let mic_in_use = what == "call";
    Bluetooth {
        phone: Some(Phone { name: "Shlok’s iPhone".into(), streams, volume: 0.7, muted: false, call }),
        headset: Some(Headset { device: 72, mic_in_use, music_profile: Some(131079) }),
        phone_nodes: vec![120, 121, 122],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Cut down from `pw-dump` on guac: the TV, a headset on its mic, and a
    /// phone sending music and a call.
    fn dump() -> Value {
        json!([
            { "id": 42, "type": "PipeWire:Interface:Device", "info": { "props": { "device.api": "alsa", "device.description": "GA106" }, "params": {} } },
            { "id": 71, "type": "PipeWire:Interface:Node", "info": { "props": { "device.id": 42, "media.class": "Audio/Sink" }, "params": {} } },
            { "id": 72, "type": "PipeWire:Interface:Device", "info": {
                "props": { "device.api": "bluez5", "device.description": "MOMENTUM 4", "device.form-factor": "headset" },
                "params": {
                    "EnumProfile": [
                        { "index": 0, "name": "off" },
                        { "index": 131073, "name": "a2dp-sink-sbc" },
                        { "index": 131076, "name": "a2dp-sink-aac" },
                        { "index": 131079, "name": "a2dp-sink" },
                        { "index": 196864, "name": "headset-head-unit-cvsd" },
                        { "index": 196865, "name": "headset-head-unit" }
                    ],
                    "Profile": [ { "index": 196865, "name": "headset-head-unit" } ]
                } } },
            { "id": 77, "type": "PipeWire:Interface:Node", "info": { "props": { "device.id": 72, "media.class": "Audio/Sink", "api.bluez5.profile": "headset-head-unit" }, "params": {} } },
            { "id": 88, "type": "PipeWire:Interface:Device", "info": {
                "props": { "device.api": "bluez5", "device.description": "Shlok’s iPhone", "device.form-factor": "phone" },
                "params": {
                    "EnumProfile": [ { "index": 0, "name": "off" }, { "index": 65536, "name": "audio-gateway" } ],
                    "Profile": [ { "index": 65536, "name": "audio-gateway" } ]
                } } },
            { "id": 120, "type": "PipeWire:Interface:Node", "info": {
                "props": { "device.id": 88, "media.class": "Stream/Output/Audio", "api.bluez5.profile": "a2dp-source" },
                "params": { "Props": [ { "volume": 1.0, "mute": false, "channelVolumes": [0.343, 0.343] } ] } } },
            { "id": 121, "type": "PipeWire:Interface:Node", "info": {
                "props": { "device.id": 88, "media.class": "Stream/Output/Audio", "api.bluez5.profile": "headset-audio-gateway" },
                "params": { "Props": [ { "channelVolumes": [1.0], "mute": false } ] } } },
            { "id": 122, "type": "PipeWire:Interface:Node", "info": {
                "props": { "device.id": 88, "media.class": "Stream/Input/Audio", "api.bluez5.profile": "headset-audio-gateway" },
                "params": {} } }
        ])
    }

    #[test]
    fn the_phone_and_headset_are_read() {
        let bluetooth = parse_dump(&dump().to_string());
        let phone = bluetooth.phone.expect("a phone");
        assert_eq!(phone.name, "Shlok’s iPhone");
        assert_eq!(phone.streams, vec![120, 121]);
        assert!((phone.volume - 0.7).abs() < 1e-3);
        assert!(!phone.muted);
        // The call's input to the phone is never an output to offer.
        assert_eq!(bluetooth.phone_nodes, vec![120, 121, 122]);
        let headset = bluetooth.headset.expect("a headset");
        assert_eq!(headset, Headset { device: 72, mic_in_use: true, music_profile: Some(131079) });
    }

    #[test]
    fn a_quiet_phone_has_no_streams() {
        let mut dump = dump();
        let objects = dump.as_array_mut().unwrap();
        objects.retain(|object| object["info"]["props"]["device.id"] != 88);
        let phone = parse_dump(&dump.to_string()).phone.expect("still connected");
        assert!(phone.streams.is_empty());
        assert_eq!(phone.volume, 1.);
    }

    #[test]
    fn a_phone_switched_off_is_not_shown_and_nothing_is_no_phone() {
        let mut dump = dump();
        dump[4]["info"]["params"]["Profile"] = json!([{ "index": 0, "name": "off" }]);
        assert_eq!(parse_dump(&dump.to_string()).phone, None);
        assert_eq!(parse_dump("[]"), Bluetooth::default());
        assert_eq!(parse_dump("not json"), Bluetooth::default());
    }

    #[test]
    fn a_headset_without_its_own_best_profile_takes_the_last_music_one() {
        let mut dump = dump();
        dump[2]["info"]["params"]["EnumProfile"] = json!([
            { "index": 131073, "name": "a2dp-sink-sbc" },
            { "index": 131076, "name": "a2dp-sink-aac" },
            { "index": 196865, "name": "headset-head-unit" }
        ]);
        dump[2]["info"]["params"]["Profile"] = json!([{ "index": 131076, "name": "a2dp-sink-aac" }]);
        let headset = parse_dump(&dump.to_string()).headset.unwrap();
        assert_eq!(headset.music_profile, Some(131076));
        assert!(!headset.mic_in_use);
    }

    /// The root's reply, as read from guac: the gateways, not their calls.
    const ROOT: &str = r#"{"type":"a{oa{sa{sv}}}","data":[{"/org/pipewire/Telephony/ag1":{"org.pipewire.Telephony.AudioGateway1":{"Address":{"type":"s","data":"C4:F7:C1:B1:96:84"},"SpeakerVolume":{"type":"y","data":15},"MicrophoneVolume":{"type":"y","data":15}},"org.pipewire.Telephony.AudioGatewayTransport1":{"Codec":{"type":"y","data":127},"State":{"type":"s","data":"idle"},"RejectSCO":{"type":"b","data":false}}}}]}"#;

    #[test]
    fn the_gateways_are_on_the_root_and_their_calls_on_each() {
        assert_eq!(parse_gateways(ROOT), vec!["/org/pipewire/Telephony/ag1".to_string()]);
        assert_eq!(parse_calls(ROOT), None);
        // A gateway with no calls, as read from guac.
        assert_eq!(parse_calls(r#"{"type":"a{oa{sa{sv}}}","data":[{}]}"#), None);
        assert!(parse_gateways("").is_empty());
    }

    /// A gateway's own reply with these calls.
    fn calls(calls: Value) -> String {
        let mut objects = json!({});
        for (path, call) in calls.as_object().unwrap() {
            objects[path] = json!({ "org.pipewire.Telephony.Call1": call });
        }
        json!({ "type": "a{oa{sa{sv}}}", "data": [objects] }).to_string()
    }

    #[test]
    fn calls_ringing_first_named_by_name_or_number() {
        let text = calls(json!({
            "/org/pipewire/Telephony/ag1/call1": { "State": { "type": "s", "data": "active" }, "LineIdentification": { "type": "s", "data": "+15551234567" } },
            "/org/pipewire/Telephony/ag1/call2": { "State": { "type": "s", "data": "incoming" }, "Name": { "type": "s", "data": "Mom" }, "LineIdentification": { "type": "s", "data": "+1555" } }
        }));
        assert_eq!(parse_calls(&text), Some(Call { path: "/org/pipewire/Telephony/ag1/call2".into(), who: "Mom".into(), state: CallState::Ringing }));
        let text = calls(json!({ "/org/pipewire/Telephony/ag1/call1": { "State": { "type": "s", "data": "active" }, "Name": { "type": "s", "data": " " }, "LineIdentification": { "type": "s", "data": "+15551234567" } } }));
        assert_eq!(parse_calls(&text).map(|call| (call.who, call.state)), Some(("+15551234567".into(), CallState::Active)));
        // A call that has ended, or none at all.
        assert_eq!(parse_calls(&calls(json!({ "/org/pipewire/Telephony/ag1/call1": { "State": { "type": "s", "data": "disconnected" } } }))), None);
        assert_eq!(parse_calls(&calls(json!({}))), None);
    }

    #[test]
    fn the_mic_setting() {
        assert_eq!(parse_setting("Value: true\n"), Some(true));
        assert_eq!(parse_setting("Value: false"), Some(false));
        // Once saved.
        assert_eq!(parse_setting("Value: false (Saved: false)\n"), Some(false));
        assert_eq!(parse_setting("Setting not found\n"), None);
    }

    #[test]
    fn bad_input_never_panics() {
        for value in crate::fuzz::values(&dump()) {
            parse_dump(&value.to_string());
        }
        let sample: Value = serde_json::from_str(&calls(json!({
            "/org/pipewire/Telephony/ag1/call1": { "State": { "type": "s", "data": "incoming" }, "Name": { "type": "s", "data": "Mom" } }
        })))
        .unwrap();
        for value in crate::fuzz::values(&sample) {
            parse_calls(&value.to_string());
        }
        for value in crate::fuzz::values(&serde_json::from_str(ROOT).unwrap()) {
            parse_gateways(&value.to_string());
        }
        for text in crate::fuzz::texts("Value: true\n") {
            parse_setting(&text);
        }
    }
}
