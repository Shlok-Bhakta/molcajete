//! Moving through the Settings page with a controller, on made-up system
//! state. Nothing here reads or changes the real machine: changes are only
//! pretended in tests (see `run::dry`).

use super::*;

fn page() -> Settings {
    let mut page = Settings::new(|_| {});
    page.state.network = Some(Ok(network::Network {
        wifi_on: true,
        wifi_hardware: true,
        ethernet: Some(network::Device { name: "enp1s0".into(), kind: "ethernet".into(), state: "connected".into(), connection: "Wired".into() }),
        wifi_device: Some(network::Device { name: "wlan0".into(), kind: "wifi".into(), state: "connected".into(), connection: "Home".into() }),
        networks: network::parse_wifi_list(
            "*:Home:80:WPA2\n :Upstairs:60:WPA2\n :Cafe:40:\n :Campus:30:WPA2 802.1X\n",
            &[network::Profile { name: "Home".into(), uuid: "u-home".into(), kind: "802-11-wireless".into(), device: "wlan0".into(), ssid: None }],
        ),
        profiles: vec![network::Profile { name: "Home".into(), uuid: "u-home".into(), kind: "802-11-wireless".into(), device: "wlan0".into(), ssid: None }],
        ..Default::default()
    }));
    page.state.bluetooth = Some(Ok(bluetooth::Bluetooth {
        present: true,
        powered: true,
        discovering: false,
        devices: vec![bluetooth::Device {
            address: "98:7A:14:01:02:03".into(),
            name: "Xbox Wireless Controller".into(),
            icon: "input-gaming".into(),
            paired: true,
            connected: true,
            ..Default::default()
        }],
    }));
    page.state.audio = Some(Ok(audio::Audio {
        outputs: vec![audio::Output { id: 79, name: "HDMI".into(), default: true }, audio::Output { id: 81, name: "Soundbar".into(), default: false }],
        volume: 0.5,
        muted: false,
        ..Default::default()
    }));
    page.state.power = Some(power::Power {
        charge_limit: Some(60),
        charge_limit_file: Some("/nonexistent".into()),
        can_sleep: "yes".into(),
        ..Default::default()
    });
    page.state.pads = Some(Vec::new());
    page
}

fn press(page: &mut Settings, navs: &[Nav]) -> Outcome {
    let mut last = Outcome::Stay;
    for nav in navs {
        last = page.nav(*nav, false);
    }
    last
}

fn focused(page: &Settings) -> Option<Key> {
    page.in_rows.then(|| page.rows()[page.row].key.clone())
}

fn go_to(page: &mut Settings, section: Section) {
    while page.section() != section {
        page.nav(Nav::Down, false);
    }
}

#[test]
fn the_shoulder_buttons_change_section_from_its_rows_too() {
    let mut page = page();
    let first = page.section();
    press(&mut page, &[Nav::Jump { on: true }, Nav::Right, Nav::Jump { on: true }]);
    assert!(!page.in_rows);
    assert_eq!(page.section(), SECTIONS[2]);
    press(&mut page, &[Nav::Jump { on: false }, Nav::Jump { on: false }, Nav::Jump { on: false }]);
    assert_eq!(page.section(), first);
}

#[test]
fn opens_on_the_list_of_sections() {
    let page = page();
    assert_eq!(page.section(), Section::Network);
    assert!(!page.in_rows);
}

#[test]
fn up_and_down_go_through_the_sections_and_stop_at_the_ends() {
    let mut page = page();
    press(&mut page, &[Nav::Up]);
    assert_eq!(page.section(), Section::Network);
    for _ in 0..20 {
        page.nav(Nav::Down, false);
    }
    assert_eq!(page.section(), Section::About);
    press(&mut page, &[Nav::Up]);
    assert_eq!(page.section(), Section::Activity);
}

#[test]
fn right_goes_into_the_rows_and_left_or_b_back_out() {
    let mut page = page();
    press(&mut page, &[Nav::Right]);
    assert_eq!(focused(&page), Some(Key::Cable));
    press(&mut page, &[Nav::Left]);
    assert!(!page.in_rows);
    press(&mut page, &[Nav::Select, Nav::Back]);
    assert!(!page.in_rows);
    // B on the list closes the page, which then takes no more presses.
    assert_eq!(press(&mut page, &[Nav::Back]), Outcome::Close);
    assert!(!page.closing.is_none());
    assert_eq!(press(&mut page, &[Nav::Down]), Outcome::Stay);
    assert_eq!(page.section(), Section::Network);
}

#[test]
fn rows_skip_headings_and_stop_at_the_ends() {
    let mut page = page();
    go_to(&mut page, Section::Bluetooth);
    press(&mut page, &[Nav::Right]);
    assert_eq!(focused(&page), Some(Key::BtSwitch));
    // The "Paired" heading is passed over.
    press(&mut page, &[Nav::Down]);
    assert_eq!(focused(&page), Some(Key::Bt("98:7A:14:01:02:03".into())));
    press(&mut page, &[Nav::Down, Nav::Down, Nav::Down]);
    assert_eq!(focused(&page), Some(Key::BtScan));
    press(&mut page, &[Nav::Up, Nav::Up, Nav::Up, Nav::Up]);
    assert_eq!(focused(&page), Some(Key::BtSwitch));
}

#[test]
fn every_section_can_be_entered_except_the_graphs() {
    let mut page = page();
    page.state.display = Some(Ok(None));
    page.state.storage = Some(system::Storage::default());
    page.state.about = Some(system::About::default());
    for section in SECTIONS {
        go_to(&mut page, section);
        press(&mut page, &[Nav::Right]);
        assert_eq!(page.in_rows, section != Section::Activity, "{section:?}");
        if !page.in_rows {
            continue;
        }
        // Every way out works from every section.
        press(&mut page, &[Nav::Back]);
        assert!(!page.in_rows);
        // And from the bottom row too.
        press(&mut page, &[Nav::Right]);
        for _ in 0..30 {
            page.nav(Nav::Down, false);
        }
        press(&mut page, &[Nav::Left]);
        if !matches!(page.rows().get(page.row).map(|row| &row.kind), Some(Kind::Choose { .. } | Kind::Slider(_))) {
            assert!(!page.in_rows, "{section:?}");
        }
        page.in_rows = false;
    }
    assert!(page.closing.is_none());
}

#[test]
fn controllers_start_on_the_first_row_that_takes_focus() {
    let mut page = page();
    go_to(&mut page, Section::Controllers);
    press(&mut page, &[Nav::Right]);
    // The cards take no focus.
    assert_eq!(focused(&page), Some(Key::PairPad));
}

#[test]
fn focus_stays_on_its_network_when_the_list_is_read_again() {
    let mut page = page();
    press(&mut page, &[Nav::Right, Nav::Down, Nav::Down, Nav::Down]);
    assert_eq!(focused(&page), Some(Key::Wifi("Upstairs".into())));
    // Upstairs gets stronger and moves above Cafe; another network appears first.
    let mut network = page.state.network.clone().unwrap().unwrap();
    network.networks = network::parse_wifi_list("*:Home:80:WPA2\n :Attic:90:WPA2\n :Upstairs:95:WPA2\n", &network.profiles);
    page.update(Update::Network(Ok(network.clone())));
    assert_eq!(focused(&page), Some(Key::Wifi("Upstairs".into())));
    // Then it goes out of range: focus stays where it was, on the network
    // that took its place.
    network.networks = network::parse_wifi_list("*:Home:80:WPA2\n :Attic:90:WPA2\n", &network.profiles);
    page.update(Update::Network(Ok(network)));
    assert_eq!(focused(&page), Some(Key::Wifi("Attic".into())));
}

#[test]
fn a_new_secured_network_asks_for_its_password_on_the_keyboard() {
    let mut page = page();
    press(&mut page, &[Nav::Right, Nav::Down, Nav::Down, Nav::Down]);
    assert_eq!(press(&mut page, &[Nav::Select]), Outcome::OpenKeyboard);
    assert!(page.typing());
    // Typed with the keyboard up: letters, a mistake, Backspace.
    for letter in ["h", "u", "n", "t", "e", "r", "2", "x"] {
        page.type_text(Some(letter));
    }
    page.type_text(None);
    // The keyboard's Clear key empties it; then type it again.
    page.clear_text();
    assert!(matches!(&page.popup, Some(Popup::Text { text, .. }) if text.is_empty()));
    for letter in ["h", "u", "n", "t", "e", "r", "2"] {
        page.type_text(Some(letter));
    }
    // Too short: it says so and keeps the box.
    assert_eq!(page.nav(Nav::Select, true), Outcome::Stay);
    assert!(matches!(&page.popup, Some(Popup::Text { error: Some(_), .. })));
    page.type_text(Some("!"));
    assert!(matches!(&page.popup, Some(Popup::Text { error: None, text, .. }) if text == "hunter2!"));
    // Start on the keyboard joins: the box goes, the keyboard goes, the row says so.
    assert_eq!(page.nav(Nav::Select, true), Outcome::CloseKeyboard);
    assert!(!page.typing());
    let row = page.rows().into_iter().find(|row| row.key == Key::Wifi("Upstairs".into())).unwrap();
    assert_eq!(row.busy.as_deref(), Some("Joining…"));
}

#[test]
fn a_wifi_key_typed_as_64_hex_digits_joins() {
    let mut page = page();
    press(&mut page, &[Nav::Right, Nav::Down, Nav::Down, Nav::Down]);
    assert_eq!(press(&mut page, &[Nav::Select]), Outcome::OpenKeyboard);
    // 64 letters that are not all hex digits are too long.
    page.type_text(Some(&"g".repeat(64)));
    assert_eq!(page.nav(Nav::Select, true), Outcome::Stay);
    assert!(matches!(&page.popup, Some(Popup::Text { error: Some(_), .. })));
    page.clear_text();
    page.type_text(Some(&"0123456789abcdef".repeat(4)));
    assert_eq!(page.nav(Nav::Select, true), Outcome::CloseKeyboard);
    let row = page.rows().into_iter().find(|row| row.key == Key::Wifi("Upstairs".into())).unwrap();
    assert_eq!(row.busy.as_deref(), Some("Joining…"));
    assert!(network::password_fits("hunter2!") && !network::password_fits("hunter2"));
    assert!(!network::password_fits(&"a".repeat(65)));
}

#[test]
fn a_wep_network_says_why_instead_of_asking_for_a_password() {
    let mut page = page();
    if let Some(Ok(network)) = &mut page.state.network {
        network.networks.push(network::Wifi { ssid: "Old router".into(), signal: 70, security: "WEP".into(), in_use: false, saved: None });
    }
    page.update(Update::Stats);
    press(&mut page, &[Nav::Right]);
    for _ in 0..20 {
        if focused(&page) == Some(Key::Wifi("Old router".into())) {
            break;
        }
        page.nav(Nav::Down, false);
    }
    assert_eq!(focused(&page), Some(Key::Wifi("Old router".into())));
    assert_eq!(press(&mut page, &[Nav::Select]), Outcome::Stay);
    assert!(!page.typing());
    assert!(page.note.as_ref().is_some_and(|(text, error, _)| *error && text.contains("WEP")));
}

#[test]
fn the_text_box_moves_between_its_field_and_buttons() {
    let mut page = page();
    press(&mut page, &[Nav::Right, Nav::Down, Nav::Down, Nav::Down, Nav::Select]);
    // With the keyboard put away, the controller moves around the box.
    press(&mut page, &[Nav::Down, Nav::Right]);
    assert!(matches!(&page.popup, Some(Popup::Text { focus: TextFocus::Button(1), show: false, .. })));
    press(&mut page, &[Nav::Select]);
    assert!(matches!(&page.popup, Some(Popup::Text { show: true, .. })));
    press(&mut page, &[Nav::Right, Nav::Right]);
    assert!(matches!(&page.popup, Some(Popup::Text { focus: TextFocus::Button(2), .. })));
    press(&mut page, &[Nav::Up]);
    assert_eq!(press(&mut page, &[Nav::Select]), Outcome::OpenKeyboard);
    // B with the keyboard away closes the box, back on the network.
    press(&mut page, &[Nav::Back]);
    assert!(page.popup.is_none());
    assert_eq!(focused(&page), Some(Key::Wifi("Upstairs".into())));
}

#[test]
fn the_network_in_use_offers_to_leave_or_forget_it() {
    let mut page = page();
    press(&mut page, &[Nav::Right, Nav::Down, Nav::Down, Nav::Select]);
    let Some(Popup::Ask { title, buttons, .. }) = &page.popup else { panic!("no pop-up") };
    assert_eq!(title, "Home");
    let acts: Vec<&Act> = buttons.iter().map(|(_, act)| act).collect();
    assert!(matches!(acts[0], Act::Down { uuid, .. } if uuid == "u-home"));
    assert!(matches!(acts[1], Act::Forget { uuid, .. } if uuid == "u-home"));
    assert_eq!(acts[2], &Act::Close);
    // Close is chosen to start, so a stray A changes nothing.
    assert!(matches!(&page.popup, Some(Popup::Ask { at: 2, .. })));
    press(&mut page, &[Nav::Select]);
    assert!(page.popup.is_none());
    assert!(page.busy.is_empty());
    // Forget it this time.
    press(&mut page, &[Nav::Select, Nav::Up, Nav::Select]);
    assert_eq!(page.busy, vec![(Key::Wifi("Home".into()), "Forgetting…".to_string())]);
    // A press on a row that is busy goes nowhere.
    press(&mut page, &[Nav::Select]);
    assert!(page.popup.is_none());
}

#[test]
fn open_and_enterprise_networks() {
    let mut page = page();
    // Cafe is open: A joins at once.
    press(&mut page, &[Nav::Right, Nav::Down, Nav::Down, Nav::Down, Nav::Down, Nav::Select]);
    assert!(page.popup.is_none());
    assert_eq!(page.busy, vec![(Key::Wifi("Cafe".into()), "Joining…".to_string())]);
    // Campus needs a certificate: it says so.
    press(&mut page, &[Nav::Down, Nav::Select]);
    assert!(page.popup.is_none());
    assert!(page.note.as_ref().is_some_and(|(_, error, _)| *error));
}

#[test]
fn a_wrong_password_asks_again() {
    let mut page = page();
    page.update(Update::Done(Done {
        key: Key::Wifi("Upstairs".into()),
        result: Err("Secrets were required, but not provided".into()),
        worked: String::new(),
        refresh: 0,
        failed: Failed::AskAgain { ssid: "Upstairs".into(), hidden: false },
        ticket: None,
    }));
    let Some(Popup::Text { purpose, error, .. }) = &page.popup else { panic!("no password box") };
    assert_eq!(purpose, &TextFor::Password { ssid: "Upstairs".into(), hidden: false });
    assert_eq!(error.as_deref(), Some("That password did not work"));
}

#[test]
fn turning_off_the_only_connection_asks_first() {
    let mut page = page();
    // With the cable connected, Wi-Fi turns off at once.
    press(&mut page, &[Nav::Right, Nav::Down, Nav::Select]);
    assert!(page.popup.is_none());
    if let Some(Ok(network)) = &mut page.state.network {
        network.ethernet.as_mut().unwrap().state = "unavailable".into();
    }
    press(&mut page, &[Nav::Select]);
    assert!(matches!(&page.popup, Some(Popup::Ask { buttons, .. }) if buttons[0].1 == Act::WifiOff));
    // B leaves it on.
    press(&mut page, &[Nav::Back]);
    assert!(page.popup.is_none());
}

#[test]
fn hidden_network_asks_for_a_name_then_a_password() {
    let mut page = page();
    press(&mut page, &[Nav::Right]);
    for _ in 0..10 {
        page.nav(Nav::Down, false);
    }
    assert_eq!(focused(&page), Some(Key::WifiHidden));
    assert_eq!(press(&mut page, &[Nav::Select]), Outcome::OpenKeyboard);
    // No name yet: it stays.
    assert_eq!(page.nav(Nav::Select, true), Outcome::Stay);
    assert!(matches!(&page.popup, Some(Popup::Text { purpose: TextFor::HiddenName, error: Some(_), .. })));
    // Longer than any Wi-Fi name can be (17 letters, 34 bytes): it says so
    // and stays.
    page.type_text(Some(&"é".repeat(17)));
    assert_eq!(page.nav(Nav::Select, true), Outcome::Stay);
    assert!(matches!(&page.popup, Some(Popup::Text { purpose: TextFor::HiddenName, error: Some(error), .. }) if error == "Network names are at most 32 letters"));
    page.clear_text();
    page.type_text(Some("Secret Lair"));
    // The keyboard stays up for the password.
    assert_eq!(page.nav(Nav::Select, true), Outcome::Stay);
    assert!(matches!(&page.popup, Some(Popup::Text { purpose: TextFor::Password { hidden: true, .. }, .. })));
    // An open hidden network has no password.
    assert_eq!(page.nav(Nav::Select, true), Outcome::CloseKeyboard);
    assert_eq!(page.busy, vec![(Key::WifiHidden, "Joining…".to_string())]);
}

#[test]
fn bluetooth_device_offers_disconnect_and_forget() {
    let mut page = page();
    go_to(&mut page, Section::Bluetooth);
    press(&mut page, &[Nav::Right, Nav::Down, Nav::Select]);
    let Some(Popup::Ask { buttons, .. }) = &page.popup else { panic!("no pop-up") };
    assert!(matches!(&buttons[0].1, Act::BtDisconnect { .. }));
    assert!(matches!(&buttons[1].1, Act::BtForget { .. }));
    // Turning Bluetooth off with a controller connected asks first.
    press(&mut page, &[Nav::Back, Nav::Up, Nav::Select]);
    assert!(matches!(&page.popup, Some(Popup::Ask { buttons, .. }) if buttons[0].1 == Act::BtOff));
}

#[test]
fn pairing_a_controller_goes_to_bluetooth_and_looks() {
    let mut page = page();
    go_to(&mut page, Section::Controllers);
    press(&mut page, &[Nav::Right, Nav::Select]);
    assert_eq!(page.section(), Section::Bluetooth);
    assert_eq!(focused(&page), Some(Key::BtScan));
    assert!(page.rows().iter().any(|row| row.label == "Looking for devices…"));
}

#[test]
fn pairing_a_controller_with_bluetooth_off_turns_it_on() {
    let mut page = page();
    if let Some(Ok(bluetooth)) = &mut page.state.bluetooth {
        bluetooth.powered = false;
    }
    go_to(&mut page, Section::Controllers);
    press(&mut page, &[Nav::Right, Nav::Select]);
    assert_eq!(page.section(), Section::Bluetooth);
    // Only the switch is there, saying it is turning on.
    assert_eq!(focused(&page), Some(Key::BtSwitch));
    assert_eq!(page.rows()[page.row].busy.as_deref(), Some("Turning on…"));
}

#[test]
fn volume_moves_in_steps_and_stops_at_the_ends() {
    let mut page = page();
    go_to(&mut page, Section::Sound);
    press(&mut page, &[Nav::Right, Nav::Down, Nav::Down]);
    assert_eq!(focused(&page), Some(Key::Volume));
    press(&mut page, &[Nav::Right, Nav::Right]);
    assert_eq!(page.volume.map(|(volume, _)| volume), Some(0.6));
    for _ in 0..20 {
        page.nav(Nav::Left, false);
    }
    assert_eq!(page.volume.map(|(volume, _)| volume), Some(0.));
    // Left on a slider changes it; it does not leave the rows.
    assert!(page.in_rows);
    // A read from before the change does not move the slider back.
    page.update(Update::Audio(Ok(audio::Audio { volume: 0.5, ..Default::default() })));
    let row = page.rows().into_iter().find(|row| row.key == Key::Volume).unwrap();
    assert_eq!(row.kind, Kind::Slider(0.));
    // The sound gone to another output (a headset dropped): its own level
    // shows at once, not the one set for the other.
    page.update(Update::Audio(Ok(audio::Audio { volume: 0.3, volume_of: Some(81), ..Default::default() })));
    let row = page.rows().into_iter().find(|row| row.key == Key::Volume).unwrap();
    assert_eq!(row.kind, Kind::Slider(0.3));
}

#[test]
fn choices_go_round_both_ways() {
    let mut page = page();
    go_to(&mut page, Section::Power);
    press(&mut page, &[Nav::Right]);
    assert_eq!(focused(&page), Some(Key::ChargeLimit));
    let at = |page: &Settings| match &page.rows()[page.row].kind {
        Kind::Choose { at, .. } => *at,
        _ => panic!("not a choice"),
    };
    assert_eq!(at(&page), 1);
    press(&mut page, &[Nav::Right]);
    assert_eq!(at(&page), 2);
    press(&mut page, &[Nav::Left, Nav::Left, Nav::Left]);
    assert_eq!(at(&page), 3);
    press(&mut page, &[Nav::Select]);
    assert_eq!(at(&page), 0);
}

#[test]
fn a_charge_limit_set_elsewhere_shows_as_it_is() {
    let mut page = page();
    if let Some(power) = &mut page.state.power {
        power.charge_limit = Some(75);
    }
    go_to(&mut page, Section::Power);
    press(&mut page, &[Nav::Right]);
    let shown = |page: &Settings| match &page.rows()[page.row].kind {
        Kind::Choose { options, at } => options[*at].clone(),
        _ => panic!("not a choice"),
    };
    assert_eq!(shown(&page), "75%");
    press(&mut page, &[Nav::Right]);
    assert_eq!(shown(&page), "80%");
    // Read back after the write: 75 is no longer among the choices, and
    // the row still shows the one chosen.
    page.update(Update::Power(power::Power {
        charge_limit: Some(80),
        charge_limit_file: Some("/nonexistent".into()),
        can_sleep: "yes".into(),
        ..Default::default()
    }));
    assert_eq!(shown(&page), "80%");
}

#[test]
fn power_actions_ask_first() {
    let mut page = page();
    go_to(&mut page, Section::Power);
    press(&mut page, &[Nav::Right, Nav::Down]);
    assert_eq!(focused(&page), Some(Key::Sleep));
    press(&mut page, &[Nav::Select]);
    assert!(matches!(&page.popup, Some(Popup::Ask { buttons, .. }) if buttons[0].1 == Act::Sleep));
    press(&mut page, &[Nav::Back, Nav::Down, Nav::Select]);
    assert!(matches!(&page.popup, Some(Popup::Ask { buttons, .. }) if buttons[0].1 == Act::Restart));
    press(&mut page, &[Nav::Back, Nav::Down, Nav::Select]);
    assert!(matches!(&page.popup, Some(Popup::Ask { buttons, .. }) if buttons[0].1 == Act::TurnOff));
    press(&mut page, &[Nav::Back]);
    // Sleep turned off on this machine: it says so instead.
    page.state.power.as_mut().unwrap().can_sleep = "no".into();
    press(&mut page, &[Nav::Up, Nav::Up, Nav::Select]);
    assert!(page.popup.is_none());
    assert!(page.note.is_some());
}

/// Waits for the picture changes asked for so far to finish (they only
/// pretend, on the ordered worker), tells the page each one worked, then
/// gives it the picture as read afterwards.
fn picture_settles(page: &mut Settings, changes: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while PICTURE_PENDING.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    for _ in 0..changes {
        // A trial waits for its own apply.
        let ticket = match &page.popup {
            Some(Popup::Trial { ticket, .. }) => *ticket,
            _ => None,
        };
        page.update(Update::Done(Done {
            key: Key::Screen,
            result: Ok(String::new()),
            worked: String::new(),
            refresh: 0,
            failed: Failed::Say,
            ticket,
        }));
    }
    let display = page.state.display.clone().unwrap();
    page.update(Update::Display(Some(PICTURE_DONE.load(Ordering::SeqCst)), display));
}

#[test]
fn a_picture_change_goes_back_unless_kept() {
    let mut page = page();
    page.state.display = Some(display::parse(
        r#"[{"name":"HDMI-A-1","make":"Samsung Electric Company","model":"S85F","enabled":true,"scale":2.0,
            "modes":[{"width":3840,"height":2160,"refresh":119.879997,"current":true},
                     {"width":1920,"height":1080,"refresh":60.0}]}]"#,
    )
    .map(|outputs| outputs.into_iter().next()));
    picture_settles(&mut page, 0);
    go_to(&mut page, Section::Picture);
    press(&mut page, &[Nav::Right, Nav::Down, Nav::Select]);
    let Some(Popup::List { options, at, .. }) = &page.popup else { panic!("no list") };
    assert_eq!(options.len(), 2);
    assert_eq!(*at, 0);
    // The one in use changes nothing.
    press(&mut page, &[Nav::Select]);
    assert!(page.popup.is_none());
    // 1080p is tried.
    press(&mut page, &[Nav::Select, Nav::Down, Nav::Select]);
    let Some(Popup::Trial { before, applied: false, .. }) = page.popup.clone() else { panic!("no trial") };
    assert_eq!(before.mode.width, 3840);
    // Until the new picture is up, there is nothing to keep, and no countdown.
    if let Some(Popup::Trial { until, .. }) = &mut page.popup {
        *until = Instant::now();
    }
    assert!(!page.tick());
    press(&mut page, &[Nav::Select]);
    assert!(matches!(&page.popup, Some(Popup::Trial { applied: false, .. })));
    // An earlier change finishing (a revert) does not start it either.
    page.update(Update::Done(Done {
        key: Key::Screen,
        result: Ok(String::new()),
        worked: String::new(),
        refresh: 0,
        failed: Failed::Say,
        ticket: Some(u64::MAX),
    }));
    assert!(matches!(&page.popup, Some(Popup::Trial { applied: false, .. })));
    // Once it is up, the countdown starts.
    picture_settles(&mut page, 1);
    assert!(matches!(&page.popup, Some(Popup::Trial { applied: true, until, .. }) if *until > Instant::now() + Duration::from_secs(10)));
    // Nobody answers: it goes back by itself.
    if let Some(Popup::Trial { until, .. }) = &mut page.popup {
        *until = Instant::now();
    }
    assert!(page.tick());
    assert!(page.popup.is_none());
    // Until the going back has finished and the picture has been read
    // after it, no new change starts: it would not know what to go back to.
    // A read from while it was running does not count.
    page.update(Update::Display(None, page.state.display.clone().unwrap()));
    press(&mut page, &[Nav::Select]);
    assert!(page.popup.is_none());
    assert!(page.note.as_ref().is_some_and(|(text, ..)| text.contains("still changing")));
    picture_settles(&mut page, 1);
    // B on the trial goes back too; A on "Keep it" keeps it.
    press(&mut page, &[Nav::Select, Nav::Down, Nav::Select]);
    picture_settles(&mut page, 1);
    press(&mut page, &[Nav::Back]);
    assert!(page.popup.is_none());
    picture_settles(&mut page, 1);
    press(&mut page, &[Nav::Select, Nav::Down, Nav::Select]);
    picture_settles(&mut page, 1);
    press(&mut page, &[Nav::Select]);
    assert!(page.popup.is_none());
    assert!(page.note.as_ref().is_some_and(|(text, ..)| text.starts_with("Kept")));
}

#[test]
fn the_name_box_has_no_show_button_to_land_on() {
    let mut page = page();
    press(&mut page, &[Nav::Right]);
    for _ in 0..10 {
        page.nav(Nav::Down, false);
    }
    press(&mut page, &[Nav::Select, Nav::Down, Nav::Right]);
    assert!(matches!(&page.popup, Some(Popup::Text { focus: TextFocus::Button(2), .. })));
    press(&mut page, &[Nav::Left]);
    assert!(matches!(&page.popup, Some(Popup::Text { focus: TextFocus::Button(0), .. })));
}

#[test]
fn rows_say_when_they_are_still_being_read() {
    let page = Settings::new(|_| {});
    for section in SECTIONS {
        let rows = page.rows_of(section);
        assert!(!rows.is_empty(), "{section:?}");
    }
    assert_eq!(page.rows_of(Section::Network)[0].key, Key::Reading);
}

#[test]
fn a_failed_read_says_why() {
    let mut page = page();
    page.update(Update::Network(Err("nmcli: not found".into())));
    let rows = page.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].sub.as_deref(), Some("nmcli: not found"));
}

#[test]
fn rows_lost_from_under_focus_hand_it_to_what_is_left() {
    let mut page = page();
    go_to(&mut page, Section::Bluetooth);
    press(&mut page, &[Nav::Right, Nav::Down]);
    page.update(Update::Bluetooth(Ok(bluetooth::Bluetooth::default())));
    // Only the "Not available" row is left, and focus is on it.
    assert_eq!(focused(&page), Some(Key::BtNone));
}

#[test]
fn preview_opens_where_asked() {
    let mut page = page();
    page.preview("sound:2");
    assert_eq!(page.section(), Section::Sound);
    assert!(page.in_rows);
    page.preview("network:password");
    assert!(page.typing());
}

#[test]
fn what_a_switch_turns_on_sits_in_under_it() {
    let page = page();
    let rows = page.rows_of(Section::Network);
    let depth = |key: Key| rows.iter().find(|row| row.key == key).map(|row| row.depth);
    assert_eq!(depth(Key::Cable), Some(0));
    assert_eq!(depth(Key::WifiSwitch), Some(0));
    assert_eq!(depth(Key::Wifi("Home".into())), Some(1));
    assert_eq!(depth(Key::WifiScan), Some(1));
    assert_eq!(depth(Key::WifiHidden), Some(1));
    // A line between the cable and Wi-Fi.
    let switch = rows.iter().position(|row| row.key == Key::WifiSwitch).unwrap();
    assert_eq!(rows[switch - 1].kind, Kind::Heading);
    // Bluetooth's devices sit under its switch, drawn as what they are, with
    // the battery handed to the right-hand side rather than the words.
    let devices: Vec<Row> = page.rows_of(Section::Bluetooth).into_iter().filter(|row| matches!(row.key, Key::Bt(_))).collect();
    assert!(!devices.is_empty());
    for device in devices {
        assert_eq!((device.depth, device.icon, device.sub.as_deref()), (1, Some(Icon::Gamepad), Some("Controller")));
    }
}

#[test]
fn every_row_has_a_drawing_and_the_guide_shows_buttons() {
    let page = page();
    for section in [Section::Network, Section::Bluetooth, Section::Controllers, Section::Sound, Section::Power] {
        for row in page.rows_of(section).iter().filter(|row| nav::Place::focusable(*row)) {
            assert!(row.icon.is_some() || !row.buttons.is_empty() || matches!(row.kind, Kind::Wifi { .. }), "{section:?} {:?}", row.key);
        }
    }
    let guide: Vec<Vec<Button>> = page.rows_of(Section::Controllers).into_iter().filter(|row| matches!(row.key, Key::Guide(_))).map(|row| row.buttons).collect();
    assert!(guide.contains(&vec![Button::Select, Button::Start]));
    assert!(guide.iter().all(|buttons| !buttons.is_empty()));
}

#[test]
fn a_charge_limit_that_is_not_working_says_so() {
    let mut page = page();
    if let Some(power) = &mut page.state.power {
        power.battery = Some(stats::Battery { charge: 0.98, status: "Charging".into(), watts: None });
    }
    let row = page.rows_of(Section::Power).into_iter().find(|row| row.key == Key::ChargeLimit).unwrap();
    // The chooser still shows the chosen limit; the small print says it is not kept.
    assert!(matches!(row.kind, Kind::Choose { at: 1, .. }));
    assert_eq!(row.sub.as_deref(), Some("Not working. Set to 60%, but it is still charging at 98%"));
}

#[test]
fn the_update_line_follows_the_updater_while_about_is_open() {
    let mut page = page();
    page.state.about = Some(system::About { version: Some("1111111aaaa".into()), ..system::About::default() });
    let updates = |page: &Settings| page.rows_of(Section::About).into_iter().find(|row| row.key == Key::Updates).and_then(|row| row.sub);
    assert_eq!(updates(&page).as_deref(), Some("Version 1111111"));
    let downloading = crate::update::Status {
        state: crate::update::State::Downloading,
        version: "2222222bbbb".into(),
        message: String::new(),
        fresh: true,
    };
    page.update(Update::Updater(Some(downloading)));
    assert_eq!(updates(&page).as_deref(), Some("Downloading 2222222"));
    // The status file gone again: back to the version.
    page.update(Update::Updater(None));
    assert_eq!(updates(&page).as_deref(), Some("Version 1111111"));
}

fn tv(power: crate::tv::Power, volume: Option<(u8, bool)>) -> crate::tv::Status {
    crate::tv::Status { running: true, paired: Some(("65\" OLED".into(), "QN65S84HAEXZA".into())), power, volume, busy: None }
}

fn tv_keys(page: &Settings) -> Vec<Key> {
    page.rows().into_iter().map(|row| row.key).filter(|key| !matches!(key, Key::Heading(_))).collect()
}

#[test]
fn the_tv_section_says_when_a_test_copy_leaves_the_tv_alone() {
    let mut page = page();
    go_to(&mut page, Section::Tv);
    assert_eq!(page.rows()[0].key, Key::Reading);
    page.update(Update::Tv(crate::tv::Status::default()));
    let rows = page.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, Kind::Info("Not run from here".into()));
}

#[test]
fn an_unpaired_tv_offers_to_connect_and_says_what_to_do_meanwhile() {
    let mut page = page();
    go_to(&mut page, Section::Tv);
    page.update(Update::Tv(crate::tv::Status { running: true, ..Default::default() }));
    assert_eq!(tv_keys(&page), [Key::TvPair]);
    page.update(Update::Tv(crate::tv::Status { running: true, busy: Some("Choose Allow on the TV, with its remote".into()), ..Default::default() }));
    assert_eq!(page.rows()[0].sub.as_deref(), Some("Choose Allow on the TV, with its remote"));
}

#[test]
fn the_tv_volume_shows_only_while_it_is_on() {
    let mut page = page();
    go_to(&mut page, Section::Tv);
    page.update(Update::Tv(tv(crate::tv::Power::On, Some((17, false)))));
    assert_eq!(
        tv_keys(&page),
        [Key::TvState, Key::TvVolume, Key::TvMute, Key::TvWake, Key::TvWithSleep, Key::TvOff, Key::TvForget]
    );
    page.update(Update::Tv(tv(crate::tv::Power::Standby, None)));
    assert_eq!(tv_keys(&page), [Key::TvState, Key::TvWake, Key::TvWithSleep, Key::TvOff, Key::TvForget]);
    // Off and not listening: the row says which setting on the TV fixes it.
    page.update(Update::Tv(tv(crate::tv::Power::Away, None)));
    let state = &page.rows()[0];
    assert_eq!(state.kind, Kind::Info("Not answering".into()));
    assert!(state.sub.as_deref().is_some_and(|sub| sub.contains("Power On with Mobile")));
}

#[test]
fn the_tv_volume_steps_by_one_and_a_stale_read_does_not_move_it_back() {
    let mut page = page();
    go_to(&mut page, Section::Tv);
    page.update(Update::Tv(tv(crate::tv::Power::On, Some((17, false)))));
    press(&mut page, &[Nav::Right]);
    assert_eq!(focused(&page), Some(Key::TvState));
    press(&mut page, &[Nav::Down]);
    assert_eq!(focused(&page), Some(Key::TvVolume));
    press(&mut page, &[Nav::Right, Nav::Right]);
    assert_eq!(page.tv_volume.map(|(level, _)| level), Some(19));
    page.update(Update::Tv(tv(crate::tv::Power::On, Some((17, false)))));
    let row = page.rows().into_iter().find(|row| row.key == Key::TvVolume).unwrap();
    assert_eq!(row.kind, Kind::Slider(0.19));
    assert!(page.in_rows);
    // The ends change nothing.
    page.tv_volume = None;
    page.update(Update::Tv(tv(crate::tv::Power::On, Some((0, false)))));
    press(&mut page, &[Nav::Left]);
    assert_eq!(page.tv_volume, None);
}

#[test]
fn forgetting_the_tv_asks_first_with_close_chosen() {
    let mut page = page();
    go_to(&mut page, Section::Tv);
    page.update(Update::Tv(tv(crate::tv::Power::On, Some((17, false)))));
    press(&mut page, &[Nav::Right]);
    for _ in 0..10 {
        page.nav(Nav::Down, false);
    }
    assert_eq!(focused(&page), Some(Key::TvForget));
    press(&mut page, &[Nav::Select]);
    let Some(Popup::Ask { buttons, at, .. }) = &page.popup else { panic!("asks") };
    assert_eq!(buttons[*at].1, Act::Close);
}

/// The only test that changes these: they are the whole program's.
#[test]
fn how_episodes_go_on_is_chosen_under_videos() {
    use crate::player::comfort::{self, Next};
    let mut page = page();
    go_to(&mut page, Section::Videos);
    press(&mut page, &[Nav::Right]);
    assert_eq!(focused(&page), Some(Key::SkipOpenings));
    assert!(!comfort::skips_openings());
    press(&mut page, &[Nav::Select, Nav::Down, Nav::Right, Nav::Right]);
    assert!(comfort::skips_openings());
    assert_eq!(comfort::next(), Next::Asked);
    let shown = page.rows().into_iter().find(|row| row.key == Key::NextEpisode).map(|row| row.kind);
    assert!(matches!(shown, Some(Kind::Choose { at: 2, .. })));
    press(&mut page, &[Nav::Left, Nav::Left, Nav::Up, Nav::Select]);
    assert!(!comfort::skips_openings() && comfort::next() == Next::Soon);
}
