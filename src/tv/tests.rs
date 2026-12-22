//! The TV's answers and the decisions about its power button, on made-up
//! answers. Nothing here reaches a real TV.

use std::{
    io::Cursor,
    net::{IpAddr, Ipv4Addr},
    time::{Duration, Instant},
};

use super::{samsung::*, *};

const S85F: &str = r#"{"device":{"FrameTVSupport":"false","GamePadSupport":"true","ImeSyncedSupport":"true","Language":"en_US","OS":"Tizen","PowerState":"on","TokenAuthSupport":"true","VoiceSupport":"true","WallScreenRatio":"0","WallService":"false","countryCode":"US","description":"Samsung DTV RCR","developerIP":"0.0.0.0","developerMode":"0","duid":"uuid:00000000","firmwareVersion":"Unknown","id":"uuid:00000000","ip":"192.168.1.229","model":"25_PONTUSM_OLED","modelName":"QN65S84HAEXZA","name":"65&quot; OLED","networkType":"wired","resolution":"3840x2160","smartHubAgreement":"true","type":"Samsung SmartTV","udn":"uuid:00000000","wifiMac":"a8:ee:67:00:00:00"},"id":"uuid:00000000","isSupport":"{}","name":"65&quot; OLED","remote":"1.0","type":"Samsung SmartTV","uri":"http://192.168.1.229:8001/api/v2/","version":"2.0.25"}"#;

#[test]
fn the_tv_says_what_it_is_and_whether_it_is_on() {
    let device = parse_device(S85F).expect("a TV's answer");
    assert_eq!(device.name, "65\" OLED");
    assert_eq!(device.model, "QN65S84HAEXZA");
    assert!(device.on);
    assert!(device.token_auth);
    let standby = parse_device(&S85F.replace(r#""PowerState":"on""#, r#""PowerState":"standby""#)).unwrap();
    assert!(!standby.on);
    // Off for a few hours, it still answers, with nothing in the field.
    // Taken for on, a controller could not turn it on, and going to sleep
    // pressed its power button, which turned it on.
    let long_off = parse_device(&S85F.replace(r#""PowerState":"on""#, r#""PowerState":"""#)).unwrap();
    assert!(!long_off.on);
    // An older TV that does not say is on: it answered.
    let older = parse_device(&S85F.replace(r#""PowerState":"on","#, "")).unwrap();
    assert!(older.on);
}

#[test]
fn only_a_tv_counts() {
    assert_eq!(parse_device(r#"{"device":{"type":"Samsung Speaker","name":"x"}}"#), None);
    assert_eq!(parse_device(r#"{"name":"no device"}"#), None);
    assert_eq!(parse_device("<html>"), None);
}

#[test]
fn a_bad_answer_never_panics() {
    for text in crate::fuzz::texts(S85F) {
        parse_device(&text);
        welcome(&text);
        tag(&text, "CurrentVolume");
    }
    for value in crate::fuzz::values(&serde_json::from_str(S85F).unwrap()) {
        parse_device(&value.to_string());
    }
}

#[test]
fn the_welcome_lets_in_with_a_token_or_says_why_not() {
    assert_eq!(welcome(r#"{"event":"ms.channel.connect","data":{"token":"12345678","clients":[]}}"#), Welcome::In(Some("12345678".into())));
    // Some TVs send the token as a number.
    assert_eq!(welcome(r#"{"event":"ms.channel.connect","data":{"token":12345678}}"#), Welcome::In(Some("12345678".into())));
    assert_eq!(welcome(r#"{"event":"ms.channel.connect","data":{"clients":[]}}"#), Welcome::In(None));
    assert!(matches!(welcome(r#"{"event":"ms.channel.unauthorized"}"#), Welcome::Refused(_)));
    assert!(matches!(welcome(r#"{"event":"ms.channel.timeOut"}"#), Welcome::Refused(_)));
    assert_eq!(welcome(r#"{"event":"ms.channel.clientConnect"}"#), Welcome::Other);
    assert_eq!(welcome("not json"), Welcome::Other);
}

#[test]
fn frames_go_out_masked_and_come_back_whole() {
    let mask = [1, 2, 3, 4];
    for len in [0usize, 5, 125, 126, 300, 70_000] {
        let payload: Vec<u8> = (0..len).map(|index| (index % 251) as u8).collect();
        let out = frame(0x1, &payload, mask);
        assert_eq!(out[0], 0x81);
        assert!(out[1] & 0x80 != 0, "a client's frames are masked");
        // Read back as the TV would see it: the mask is undone.
        let (fin, opcode, back) = read_frame(&mut Cursor::new(out)).unwrap();
        assert!(fin);
        assert_eq!(opcode, 1);
        assert_eq!(back, payload);
    }
}

#[test]
fn a_frame_from_the_tv_is_read_and_a_huge_one_refused() {
    // Unmasked, as a server sends: FIN, text, 5 bytes.
    let mut stream = Cursor::new(b"\x81\x05hello".to_vec());
    assert_eq!(read_frame(&mut stream).unwrap(), (true, 1, b"hello".to_vec()));
    // A length of 2^40 is not believed, and nothing that big is allocated.
    let mut huge = vec![0x81, 127];
    huge.extend_from_slice(&(1u64 << 40).to_be_bytes());
    assert!(read_frame(&mut Cursor::new(huge)).is_err());
    // Cut short.
    assert!(read_frame(&mut Cursor::new(b"\x81\x05he".to_vec())).is_err());
    for bytes in crate::fuzz::bytes(b"\x81\x05hello") {
        let _ = read_frame(&mut Cursor::new(bytes));
    }
}

#[test]
fn base64_as_the_handshake_needs() {
    assert_eq!(base64(b"molcajete"), "bW9sY2FqZXRl");
    assert_eq!(base64(b"a"), "YQ==");
    assert_eq!(base64(b"ab"), "YWI=");
    assert_eq!(base64(&[0u8; 16]).len(), 24);
}

#[test]
fn the_volume_is_read_from_upnp_answers() {
    let answer = r#"<?xml version="1.0"?><s:Envelope><s:Body><u:GetVolumeResponse xmlns:u="urn:schemas-upnp-org:service:RenderingControl:1"><CurrentVolume>17</CurrentVolume></u:GetVolumeResponse></s:Body></s:Envelope>"#;
    assert_eq!(tag(answer, "CurrentVolume"), Some("17"));
    assert_eq!(tag(answer, "CurrentMute"), None);
    assert_eq!(tag("<CurrentVolume>", "CurrentVolume"), None);
}

#[test]
fn the_hardware_address_comes_from_the_neighbour_table() {
    let table = "IP address       HW type     Flags       HW address            Mask     Device\n\
                 192.168.1.229    0x1         0x2         3C:37:86:DA:F9:48     *        wlp48s0\n\
                 192.168.1.50     0x1         0x0         00:00:00:00:00:00     *        wlp48s0\n";
    let ip = |last| IpAddr::V4(Ipv4Addr::new(192, 168, 1, last));
    assert_eq!(arp_entry(table, ip(229)), Some("3c:37:86:da:f9:48".into()));
    // An entry that never answered has no address.
    assert_eq!(arp_entry(table, ip(50)), None);
    assert_eq!(arp_entry(table, ip(22)), None);
    // .22 must not match .229.
    assert_eq!(arp_entry(table, ip(2)), None);
}

#[test]
fn the_wake_packet_is_six_ffs_and_sixteen_addresses() {
    let packet = magic_packet("3c:37:86:da:f9:48").unwrap();
    assert_eq!(packet.len(), 102);
    assert_eq!(&packet[..6], &[0xFF; 6]);
    assert_eq!(&packet[6..12], &[0x3c, 0x37, 0x86, 0xda, 0xf9, 0x48]);
    assert_eq!(&packet[96..], &[0x3c, 0x37, 0x86, 0xda, 0xf9, 0x48]);
    assert_eq!(magic_packet("3c:37:86"), None);
    assert_eq!(magic_packet("zz:37:86:da:f9:48"), None);
}

#[test]
fn the_power_button_is_pressed_only_after_a_fresh_look() {
    let rested = Some(Duration::from_secs(60));
    let just = Some(Duration::from_secs(2));
    let on = Seen { said: Some(true), screen: true };
    let standby = Seen { said: Some(false), screen: false };
    let silent = Seen { said: None, screen: false };
    // Just turned off by its own remote: it still says "on", but its screen
    // (UPnP) is gone.
    let going = Seen { said: Some(true), screen: false };
    // On only from standby; off only from on.
    assert!(may_turn_on(standby, None, None));
    assert!(!may_turn_on(on, None, None));
    assert!(!may_turn_on(going, None, None));
    // A look that failed decides nothing: an old "on" or "standby" is not
    // trusted with a button that toggles.
    assert!(!may_turn_on(silent, None, None));
    assert!(!may_turn_off(silent, None));
    assert!(may_turn_off(on, rested));
    assert!(!may_turn_off(standby, None));
    assert!(!may_turn_off(going, None));
    // Never twice in quick succession.
    assert!(!may_turn_on(standby, just, None));
    assert!(!may_turn_off(on, just));
    // A slow boot still says standby after our press: not pressed again
    // (which would turn it back off) until it has had time.
    assert!(!may_turn_on(standby, rested, Some(Duration::from_secs(20))));
    assert!(may_turn_on(standby, rested, Some(ON_SETTLE)));
}

#[test]
fn only_a_quiet_stretch_of_looks_one_after_another_counts() {
    let start = Instant::now();
    let at = |secs| start + Duration::from_secs(secs);
    let mut stretch = quiet_stretch(None, true, at(0));
    for secs in 1..=7 {
        stretch = quiet_stretch(stretch, true, at(secs));
    }
    assert_eq!(stretch, Some((at(0), at(7))));
    // An answer from its UPnP side ends it.
    assert_eq!(quiet_stretch(stretch, false, at(8)), None);
    // A quiet look long after the last starts again: a TV just turned off
    // by its remote is not taken for one quiet for minutes.
    assert_eq!(quiet_stretch(stretch, true, at(600)), Some((at(600), at(600))));
}

#[test]
fn a_tv_still_coming_up_is_not_taken_for_off() {
    let standby = Seen { said: Some(false), screen: false };
    assert!(already_off(standby, None));
    // Our press to turn it on was a moment ago: it may be booting, so going
    // to sleep must wait and turn it off, not leave it.
    assert!(!already_off(standby, Some(Duration::from_secs(5))));
    assert!(!already_off(Seen { said: None, screen: false }, None));
    assert!(!already_off(Seen { said: Some(true), screen: true }, None));
}

#[test]
fn a_tv_a_controller_woke_goes_off_only_if_left_alone() {
    let now = Instant::now();
    let woke = now.checked_sub(UNATTENDED + Duration::from_secs(1)).unwrap();
    assert!(left_alone(Some(woke), Power::On, now));
    // A press since (the mark is cleared) or a TV already off: nothing.
    assert!(!left_alone(None, Power::On, now));
    assert!(!left_alone(Some(woke), Power::Standby, now));
    // Not yet.
    assert!(!left_alone(Some(now - Duration::from_secs(30)), Power::On, now));
}

#[test]
fn the_input_comes_from_the_tvs_edid() {
    // The S85F's EDID for the input guac is plugged into: 4.0.0.0.
    assert_eq!(edid_input(include_bytes!("../settings/testdata/s85f.edid")), Some(4));
    assert_eq!(edid_input(&[0u8; 128]), None);
    assert_eq!(edid_input(&[]), None);
    for bytes in crate::fuzz::bytes(include_bytes!("../settings/testdata/s85f.edid")) {
        edid_input(&bytes);
    }
}

#[test]
fn the_pairing_file_is_read_carefully() {
    let paired = parse_paired(r#"{"ip":"192.168.1.229","mac":"3c:37:86:da:f9:48","token":"12345678"}"#).unwrap();
    assert_eq!(paired.ip, IpAddr::V4(Ipv4Addr::new(192, 168, 1, 229)));
    assert_eq!(paired.name, "");
    // No token, no pairing.
    assert_eq!(parse_paired(r#"{"ip":"192.168.1.229","token":""}"#), None);
    assert_eq!(parse_paired(r#"{"ip":"not an address","token":"1"}"#), None);
    let sample = r#"{"ip":"192.168.1.229","mac":"3c:37:86:da:f9:48","token":"12345678","name":"65\" OLED","model":"QN65S84HAEXZA"}"#;
    for text in crate::fuzz::texts(sample) {
        parse_paired(&text);
    }
    for value in crate::fuzz::values(&serde_json::from_str(sample).unwrap()) {
        parse_paired(&value.to_string());
    }
}

#[test]
fn tests_never_drive_a_tv() {
    assert!(!allowed());
    start();
    assert!(!status().running);
    assert!(!paired());
    // Asking is harmless with nothing running.
    ask(Ask::Pad(false));
    turn_off_and_wait(Duration::from_millis(10));
}

/// Against the real TV, pressing nothing: `MOLCAJETE_LIVE_TV=<pairing file>
/// cargo test live_tv -- --ignored`. Reads what it is and connects to its
/// remote with the kept token, which works while it is off too.
#[test]
#[ignore]
fn live_tv() {
    let path = std::env::var("MOLCAJETE_LIVE_TV").expect("MOLCAJETE_LIVE_TV");
    let paired = parse_paired(&std::fs::read_to_string(path).unwrap()).expect("a pairing");
    let device = device(paired.ip).expect("the TV answers");
    println!("{} {} on={}", device.name, device.model, device.on);
    let asked = Instant::now();
    println!("screen on: {} ({} ms)", screen_on(paired.ip), asked.elapsed().as_millis());
    let token = hello(paired.ip, &paired.token).expect("let in with the token");
    println!("let in, token {}", if token.as_deref() == Some(paired.token.as_str()) { "the same" } else { "new or none" });
    if device.on {
        println!("volume {:?}", volume(paired.ip));
    }
}

/// The power button through this code, against the real TV, from off:
/// on, muted at once, its volume read, mute put back, and off again.
/// `MOLCAJETE_LIVE_TV=<pairing file> cargo test live_tv_cycle -- --ignored`.
#[test]
#[ignore]
fn live_tv_cycle() {
    let path = std::env::var("MOLCAJETE_LIVE_TV").expect("MOLCAJETE_LIVE_TV");
    let paired = parse_paired(&std::fs::read_to_string(path).unwrap()).expect("a pairing");
    assert!(!device(paired.ip).unwrap().on, "starts from off");
    press(paired.ip, &paired.token, "KEY_POWER").expect("pressed");
    let on = (0..30).any(|_| {
        std::thread::sleep(Duration::from_millis(500));
        device(paired.ip).is_ok_and(|device| device.on)
    });
    // Whatever happened, it ends off.
    let finish = || {
        std::thread::sleep(Duration::from_secs(2));
        if device(paired.ip).is_ok_and(|device| device.on) {
            press(paired.ip, &paired.token, "KEY_POWER").expect("pressed off");
        }
        let off = (0..20).any(|_| {
            std::thread::sleep(Duration::from_millis(500));
            device(paired.ip).is_ok_and(|device| !device.on)
        });
        assert!(off, "back off");
        println!("off again");
    };
    assert!(on, "came on");
    println!("on");
    std::thread::sleep(Duration::from_secs(2));
    let before = volume(paired.ip);
    println!("volume before {before:?}");
    if let Ok((level, muted)) = before {
        set_mute(paired.ip, true).unwrap();
        println!("muted: {:?}", volume(paired.ip));
        set_volume(paired.ip, level).unwrap();
        set_mute(paired.ip, muted).unwrap();
        println!("put back: {:?}", volume(paired.ip));
    }
    finish();
}
