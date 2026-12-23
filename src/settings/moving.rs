//! Presses on the Settings page: moving between sections and rows, the
//! switches, sliders, choices and pop-ups, and the changes they start.

use super::*;
use crate::player::comfort;

impl Settings {
    /// A press while the page is in front. `keyboard` says whether the
    /// on-screen keyboard is up.
    pub fn nav(&mut self, nav: Nav, keyboard: bool) -> Outcome {
        if self.closing.is_some() {
            return Outcome::Stay;
        }
        self.last_input = Instant::now();
        if self.popup.is_some() {
            return self.popup_nav(nav, keyboard);
        }
        // LB and RB: the section before or after, from its rows too.
        if let Nav::Jump { on } = nav {
            self.in_rows = false;
            return self.list_nav(if on { Nav::Down } else { Nav::Up });
        }
        if self.in_rows { self.rows_nav(nav) } else { self.list_nav(nav) }
    }

    pub(super) fn list_nav(&mut self, nav: Nav) -> Outcome {
        match nav {
            Nav::Up | Nav::Down => {
                let to = if nav == Nav::Up { self.section.checked_sub(1) } else { Some(self.section + 1).filter(|&s| s < SECTIONS.len()) };
                match to {
                    Some(to) => self.go_to(to),
                    None => sound::play(Sound::Bump),
                }
            }
            Nav::Right | Nav::Select => self.enter_rows(),
            Nav::Back => return self.close(),
            Nav::Left => sound::play(Sound::Bump),
            _ => {}
        }
        Outcome::Stay
    }

    fn go_to(&mut self, section: usize) {
        sound::play(Sound::Shelf);
        self.section = section;
        self.section_at = Instant::now();
        self.shown.store(section, Ordering::Relaxed);
        self.refresh.fetch_or(parts_for(SECTIONS[section]), Ordering::Relaxed);
        self.scroll = Tween::new(0., MOVE_TIME);
    }

    /// The mouse moved over it: it is looked at.
    pub fn touched(&mut self) {
        self.last_input = Instant::now();
    }

    /// Whether a question or a list is up over the page, that a click beside
    /// it puts away: not a text box, and what was typed in it.
    pub fn asks(&self) -> bool {
        self.popup.as_ref().is_some_and(|popup| !matches!(popup, Popup::Text { .. }))
    }

    /// Puts the focus on what the mouse clicked: whether A is to be pressed
    /// on it then.
    pub fn point(&mut self, spot: Spot) -> bool {
        self.last_input = Instant::now();
        if let Some(popup) = self.popup.as_mut() {
            return match (popup, spot) {
                (Popup::Ask { buttons, at, .. }, Spot::Choice(to)) if to < buttons.len() => {
                    *at = to;
                    true
                }
                (Popup::List { options, at, .. }, Spot::Choice(to)) if to < options.len() => {
                    *at = to;
                    true
                }
                (Popup::Trial { at, .. } | Popup::Phones { at, .. }, Spot::Choice(to)) if to < 2 => {
                    *at = to;
                    true
                }
                (Popup::Text { focus, .. }, Spot::Choice(to)) => {
                    *focus = TextFocus::Button(to);
                    true
                }
                (Popup::Text { focus, .. }, Spot::Field) => {
                    *focus = TextFocus::Field;
                    true
                }
                _ => false,
            };
        }
        match spot {
            Spot::Section(to) if to < SECTIONS.len() => {
                self.in_rows = false;
                if to != self.section {
                    self.go_to(to);
                }
                false
            }
            Spot::Row(at) => {
                let was = self.in_rows.then_some(self.row);
                if !self.focus_row(at) {
                    return false;
                }
                match self.rows().get(at).map(|row| (&row.key, &row.kind)) {
                    // Its arrows, which come with the focus, change it.
                    Some((_, Kind::Choose { .. })) => was == Some(at),
                    Some((Key::Cable, _)) => true,
                    Some((_, Kind::Slider(_) | Kind::Info(_))) | None => false,
                    _ => true,
                }
            }
            _ => false,
        }
    }

    /// Whether it could.
    fn focus_row(&mut self, at: usize) -> bool {
        let rows = self.rows();
        let Some(row) = rows.get(at).filter(|row| nav::Place::focusable(*row)) else { return false };
        if !self.in_rows || self.row != at {
            sound::play(Sound::Move);
            self.moved_at = Instant::now();
        }
        (self.in_rows, self.row) = (true, at);
        self.keys[self.section] = Some(row.key.clone());
        true
    }

    /// The wheel over the list of sections, or the rows beside it.
    pub fn point_side(&mut self, rows: bool) {
        if self.popup.is_none() && rows != self.in_rows {
            if rows { self.enter_rows() } else { self.in_rows = false }
        }
    }

    /// A slider clicked or dragged to `level` of `spot::LEVELS`.
    pub fn slide_to(&mut self, row: usize, level: usize) {
        self.last_input = Instant::now();
        if self.popup.is_some() || !self.focus_row(row) {
            return;
        }
        let Some(Row { key, kind: Kind::Slider(value), .. }) = self.rows().into_iter().nth(row) else { return };
        // The TV's has a step for each of its hundred.
        let steps = if key == Key::TvVolume { 100. } else { spot::LEVELS as f32 };
        let by = (level as f32 / spot::LEVELS as f32 * steps - (value * steps).round()) as i32;
        if by != 0 {
            self.slide(&key, value, by);
        }
    }

    pub(super) fn enter_rows(&mut self) {
        let rows = self.rows();
        let key = self.keys[self.section].clone();
        let at = rows.iter().position(|row| nav::Place::focusable(row) && Some(&row.key) == key.as_ref()).or_else(|| nav::first(&rows));
        match at {
            Some(at) => {
                sound::play(Sound::Move);
                self.in_rows = true;
                self.row = at;
                self.keys[self.section] = Some(rows[at].key.clone());
                self.moved_at = Instant::now();
            }
            None => sound::play(Sound::Bump),
        }
    }

    pub(super) fn rows_nav(&mut self, nav: Nav) -> Outcome {
        let rows = self.rows();
        let Some(row) = rows.get(self.row).cloned() else {
            self.in_rows = false;
            return Outcome::Stay;
        };
        match nav {
            Nav::Up | Nav::Down => match nav::step(&rows, self.row, nav == Nav::Down) {
                Some(to) => {
                    sound::play(Sound::Move);
                    self.row = to;
                    self.keys[self.section] = Some(rows[to].key.clone());
                    self.moved_at = Instant::now();
                }
                None => sound::play(Sound::Bump),
            },
            Nav::Left | Nav::Right => {
                let by: i32 = if nav == Nav::Left { -1 } else { 1 };
                match &row.kind {
                    Kind::Slider(value) => self.slide(&row.key, *value, by),
                    Kind::Choose { options, at } => {
                        let to = crate::input::cycle(*at, options.len(), by > 0, self.repeating);
                        if to == *at {
                            sound::play(Sound::Bump);
                        } else {
                            self.choose(&row.key, to);
                        }
                    }
                    _ if nav == Nav::Left => {
                        sound::play(Sound::Shelf);
                        self.in_rows = false;
                    }
                    _ => sound::play(Sound::Bump),
                }
            }
            Nav::Back => {
                sound::play(Sound::Back);
                self.in_rows = false;
            }
            Nav::Select => return self.select(row),
            _ => {}
        }
        Outcome::Stay
    }

    pub(super) fn slide(&mut self, key: &Key, value: f32, by: i32) {
        if *key == Key::TvVolume {
            return self.slide_tv(value, by);
        }
        if *key != Key::Volume {
            return;
        }
        let to = ((value * 20.).round() + by as f32).clamp(0., 20.) / 20.;
        if to == value {
            sound::play(Sound::Bump);
            return;
        }
        self.volume = Some((to, Instant::now()));
        let mut of = None;
        if let Some(Ok(audio)) = &mut self.state.audio {
            audio.volume = to;
            of = audio.volume_of;
        }
        *self.volume_wanted.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((of, to));
        // The move sound plays at the new volume: a way to hear it.
        sound::play(Sound::Move);
    }

    /// The TV's own volume, a step of one on its 0 to 100.
    fn slide_tv(&mut self, value: f32, by: i32) {
        let level = (value * 100.).round() as i32;
        let to = (level + by).clamp(0, 100) as u8;
        if to as i32 == level {
            sound::play(Sound::Bump);
            return;
        }
        self.tv_volume = Some((to, Instant::now()));
        if let Some(Some((shown, _))) = self.state.tv.as_mut().map(|tv| tv.volume.as_mut()) {
            *shown = to;
        }
        crate::tv::ask(crate::tv::Ask::Volume(to));
        sound::play(Sound::Move);
    }

    pub(super) fn choose(&mut self, key: &Key, to: usize) {
        sound::play(Sound::Move);
        let words = self.rows().into_iter().find(|row| row.key == *key).and_then(|row| match row.kind {
            Kind::Choose { options, .. } => options.get(to).cloned(),
            _ => None,
        });
        self.chosen.retain(|(chosen, ..)| chosen != key);
        self.chosen.extend(words.map(|words| (key.clone(), words, Instant::now())));
        match key {
            Key::NextEpisode => return prefs::save_episodes(comfort::skips_openings(), comfort::NEXTS.get(to).copied().unwrap_or_default()),
            Key::SubtitleSize => return comfort::choose(comfort::SIZES.get(to).copied().unwrap_or_default(), comfort::even()),
            _ => {}
        }
        let Some(power) = self.state.power.clone() else { return };
        match key {
            Key::ChargeLimit => {
                let limit = power.charge_limit.and_then(|limit| power::limit_choices(limit).get(to).copied());
                let (Some(file), Some(limit)) = (power.charge_limit_file.clone(), limit) else { return };
                self.spawn(key.clone(), String::new(), format!("Stops charging at {limit}%"), part::POWER, Failed::Reread, move || {
                    power::set_charge_limit(&file, limit)
                });
            }
            Key::LeftAlone => prefs::save_left_alone(crate::home::rest::LEFT_CHOICES.get(to).copied().unwrap_or(0)),
            Key::Performance => {
                let Some(mode) = power.performance_modes.get(to).cloned() else { return };
                let words = power::performance_words(&mode);
                self.spawn(key.clone(), String::new(), words, part::POWER, Failed::Reread, move || power::set_performance(&mode));
            }
            _ => {}
        }
    }

    pub(super) fn select(&mut self, row: Row) -> Outcome {
        if row.busy.is_some() {
            sound::play(Sound::Bump);
            return Outcome::Stay;
        }
        match (&row.key, &row.kind) {
            (_, Kind::Toggle(on)) => self.toggle(&row.key, *on),
            (_, Kind::Choose { options, at }) => self.choose(&row.key, (at + 1) % options.len().max(1)),
            (Key::Output(name), Kind::Radio(in_use)) => {
                if *in_use {
                    sound::play(Sound::Bump);
                } else if let Some(Ok(audio)) = &self.state.audio
                    && let Some(output) = audio.outputs.iter().find(|output| output.name == *name)
                {
                    let (id, words) = (output.id, format!("Sound plays through {}", audio::friendly(name)));
                    self.spawn(row.key.clone(), "Switching…".into(), words, part::AUDIO, Failed::Say, move || audio::set_default(id));
                }
            }
            (Key::Cable, _) => self.ask_cable(),
            (Key::Wifi(ssid), _) => return self.select_wifi(ssid.clone()),
            (Key::WifiScan, _) => {
                self.spawn(row.key.clone(), "Looking…".into(), String::new(), part::NETWORK, Failed::Say, || {
                    network::rescan()?;
                    std::thread::sleep(Duration::from_secs(3));
                    Ok(String::new())
                });
            }
            (Key::WifiHidden, _) => return self.ask_text(TextFor::HiddenName),
            (Key::Bt(address), _) => self.select_bluetooth(address.clone()),
            (Key::BtScan, _) => self.scan_bluetooth(),
            (Key::PairPad, _) => {
                sound::play(Sound::Select);
                self.section = Section::Bluetooth.index();
                self.section_at = Instant::now();
                self.shown.store(self.section, Ordering::Relaxed);
                self.keys[self.section] = Some(Key::BtScan);
                let off = matches!(&self.state.bluetooth, Some(Ok(bluetooth)) if bluetooth.present && !bluetooth.powered);
                if off {
                    // A scan needs Bluetooth on: off, it would fail without a word.
                    self.spawn(Key::BtSwitch, "Turning on…".into(), String::new(), part::BLUETOOTH, Failed::Say, || {
                        bluetooth::set_power(true)?;
                        bluetooth::scan(30).map(|()| String::new())
                    });
                } else {
                    self.scan_bluetooth();
                }
                self.settle_focus();
            }
            (Key::Phones, _) => {
                sound::play(Sound::Select);
                self.popup = Some(Popup::Phones { link: crate::phones::link(), at: 0 });
                self.popup_at = Instant::now();
            }
            (Key::Resolution | Key::Rate | Key::Scale, _) => self.open_pick(&row.key),
            (Key::Sleep, _) => {
                let allowed = self.state.power.as_ref().is_some_and(|power| !matches!(power.can_sleep.as_str(), "no" | "na"));
                if allowed {
                    self.ask("Sleep now?", vec!["Any button on a controller wakes it.".into()], vec![("Sleep".into(), Act::Sleep)]);
                } else {
                    self.say("Sleep is turned off in this machine's settings", true);
                }
            }
            (Key::Restart, _) => self.ask("Restart?", vec!["Games and videos stop. It comes back in a minute.".into()], vec![("Restart".into(), Act::Restart)]),
            (Key::TurnOff, _) => self.ask(
                "Turn off?",
                vec!["Games and videos stop. Turn it on again with its power button.".into()],
                vec![("Turn off".into(), Act::TurnOff)],
            ),
            (Key::RestartHome, _) if !self.ends_with_home.is_empty() => {
                self.ask("Restart the home screen?", self.ends_with_home.clone(), vec![("Restart".into(), Act::RestartHome)]);
            }
            (Key::RestartHome, _) => return self.act(Act::RestartHome),
            (Key::TvPair, _) => {
                self.spawn(row.key.clone(), "Looking for the TV…".into(), "Connected to the TV".into(), part::TV, Failed::Say, || {
                    let (answer, wait) = std::sync::mpsc::channel();
                    crate::tv::ask(crate::tv::Ask::Pair(answer));
                    wait.recv_timeout(crate::tv::samsung::ALLOW_WAIT + Duration::from_secs(15)).map_err(|_| "The TV did not answer".to_string())?
                });
            }
            (Key::TvOff, _) => {
                sound::play(Sound::Select);
                crate::tv::ask(crate::tv::Ask::TurnOff(None));
            }
            (Key::TvForget, _) => self.ask(
                "Forget this TV?",
                vec!["Controllers stop turning it on, and its rows go. Connecting again asks on the TV's screen.".into()],
                vec![("Forget".into(), Act::TvForget)],
            ),
            _ => sound::play(Sound::Bump),
        }
        Outcome::Stay
    }

    pub(super) fn toggle(&mut self, key: &Key, on: bool) {
        match key {
            Key::WifiSwitch => {
                if on && self.state.network.as_ref().is_some_and(|network| network.as_ref().is_ok_and(network::Network::only_wifi_online)) {
                    self.ask(
                        "Turn off Wi-Fi?",
                        vec!["Wi-Fi is how this console is online now. Without it, nothing can reach it over the network.".into()],
                        vec![("Turn off Wi-Fi".into(), Act::WifiOff)],
                    );
                } else {
                    let words = if on { "Wi-Fi is off" } else { "Wi-Fi is on" }.to_string();
                    self.spawn(key.clone(), String::new(), words, part::NETWORK, Failed::Say, move || network::set_wifi(!on));
                }
            }
            Key::BtSwitch => {
                let pads = self.connected_bluetooth();
                if on && pads > 0 {
                    let them = if pads == 1 { "One device is" } else { "Some devices are" };
                    let mut body = vec![format!("{them} connected through Bluetooth and will disconnect.")];
                    // A Bluetooth controller cannot turn it back on.
                    if self.connected_bluetooth_controllers() > 0 {
                        body.push("Bluetooth controllers stop working until it is on again, which takes another controller or a keyboard.".into());
                    }
                    self.ask("Turn off Bluetooth?", body, vec![("Turn off Bluetooth".into(), Act::BtOff)]);
                } else {
                    let words = if on { "Bluetooth is off" } else { "Bluetooth is on" }.to_string();
                    self.spawn(key.clone(), String::new(), words, part::BLUETOOTH, Failed::Say, move || bluetooth::set_power(!on));
                }
            }
            Key::Mute => {
                let mut of = None;
                if let Some(Ok(audio)) = &mut self.state.audio {
                    audio.muted = !on;
                    of = audio.volume_of;
                }
                self.spawn(key.clone(), String::new(), String::new(), part::AUDIO, Failed::Say, move || audio::set_mute(of, !on));
            }
            Key::TvMute => {
                if let Some(Some((_, muted))) = self.state.tv.as_mut().map(|tv| tv.volume.as_mut()) {
                    *muted = !on;
                }
                sound::play(Sound::Select);
                crate::tv::ask(crate::tv::Ask::Mute(!on));
            }
            Key::TvWake => {
                sound::play(Sound::Select);
                prefs::save_tv(!on, crate::tv::with_sleep());
            }
            Key::TvWithSleep => {
                sound::play(Sound::Select);
                prefs::save_tv(crate::tv::wakes(), !on);
            }
            Key::RestScreen => {
                sound::play(Sound::Select);
                prefs::save_rest(!on);
            }
            Key::SkipOpenings => {
                sound::play(Sound::Select);
                prefs::save_episodes(!on, comfort::next());
            }
            Key::EvenVolume => {
                sound::play(Sound::Select);
                comfort::choose(comfort::size(), !on);
            }
            Key::FullDay => {
                sound::play(Sound::Select);
                prefs::save_full_day(!on);
            }
            Key::Messages => {
                sound::play(Sound::Select);
                prefs::save_messages(!on);
            }
            Key::UiSounds => {
                sound::set_enabled(!on);
                prefs::save_sounds(!on);
                sound::play(Sound::Select);
            }
            Key::AdaptiveSync => {
                if !self.picture_ready() {
                    return;
                }
                if let Some(Ok(Some(output))) = &self.state.display
                    && let Some(setup) = output.setup()
                {
                    let next = display::Setup { adaptive_sync: Some(!on), ..setup };
                    self.try_picture(output.name.clone(), setup, next);
                }
            }
            _ => {}
        }
    }

    pub(super) fn open_pick(&mut self, key: &Key) {
        if !self.picture_ready() {
            return;
        }
        let Some(Ok(Some(output))) = &self.state.display else { return };
        let Some(mode) = output.current() else { return };
        let (title, options, current, pick) = match key {
            Key::Resolution => {
                let sizes = output.sizes();
                let current = sizes.iter().position(|size| *size == mode.size()).unwrap_or(0);
                ("Resolution", sizes.into_iter().map(display::size_words).collect(), current, PickFor::Resolution)
            }
            Key::Rate => {
                let rates = output.rates(mode.size());
                let current = rates.iter().position(|rate| display::Mode::same_rate(rate.refresh, mode.refresh)).unwrap_or(0);
                ("Refresh rate", rates.iter().map(|rate| display::rate_words(rate.refresh)).collect(), current, PickFor::Rate)
            }
            _ => {
                let current = display::SCALES.iter().position(|scale| (scale - output.scale).abs() < 0.01).unwrap_or(0);
                ("Scale", display::SCALES.iter().map(|scale| display::scale_words(*scale)).collect::<Vec<_>>(), current, PickFor::Scale)
            }
        };
        sound::play(Sound::Select);
        self.popup = Some(Popup::List { title: title.into(), options, at: current, current, pick });
        self.popup_at = Instant::now();
    }

    pub(super) fn ask(&mut self, title: &str, body: Vec<String>, mut buttons: Vec<(String, Act)>) {
        sound::play(Sound::Select);
        buttons.push(("Cancel".into(), Act::Close));
        // A stray A must not drop the connection or turn the machine off:
        // when the first choice is one of those, Cancel is chosen to start.
        let at = if buttons[0].1.risky() { buttons.len() - 1 } else { 0 };
        self.popup = Some(Popup::Ask { title: title.into(), body, buttons, at });
        self.popup_at = Instant::now();
    }

    pub(super) fn ask_text(&mut self, purpose: TextFor) -> Outcome {
        sound::play(Sound::Select);
        self.popup = Some(Popup::Text { purpose, text: String::new(), show: false, focus: TextFocus::Field, error: None });
        self.popup_at = Instant::now();
        Outcome::OpenKeyboard
    }

    pub(super) fn end_popup(&mut self) {
        if let Some(popup) = self.popup.take() {
            self.popup_gone = Some((popup, Instant::now()));
            self.popup_at = Instant::now();
        }
    }

    pub fn popup_gone(&mut self) -> Option<(&Popup, f32)> {
        if self.popup_gone.as_ref().is_some_and(|(_, at)| at.elapsed() >= POPUP_TIME) {
            self.popup_gone = None;
        }
        self.popup_gone.as_ref().map(|(popup, at)| (popup, motion::Curve::EASE_IN.at(at.elapsed().as_secs_f32() / POPUP_TIME.as_secs_f32())))
    }

    pub(super) fn popup_nav(&mut self, nav: Nav, keyboard: bool) -> Outcome {
        let Some(popup) = self.popup.as_mut() else { return Outcome::Stay };
        match popup {
            Popup::Ask { buttons, at, .. } => match nav {
                Nav::Up | Nav::Left => step_button(at, buttons.len(), false),
                Nav::Down | Nav::Right => step_button(at, buttons.len(), true),
                Nav::Select => {
                    let act = buttons[*at].1.clone();
                    self.end_popup();
                    return self.act(act);
                }
                Nav::Back => {
                    sound::play(Sound::Back);
                    self.end_popup();
                }
                _ => {}
            },
            Popup::List { options, at, current, pick, .. } => match nav {
                Nav::Up => step_button(at, options.len(), false),
                Nav::Down => step_button(at, options.len(), true),
                Nav::Select => {
                    let (choice, same, pick) = (*at, *at == *current, *pick);
                    self.end_popup();
                    if same {
                        sound::play(Sound::Back);
                    } else {
                        return self.act(Act::Pick(pick, choice));
                    }
                }
                Nav::Back | Nav::Left => {
                    sound::play(Sound::Back);
                    self.end_popup();
                }
                _ => {}
            },
            Popup::Trial { at, applied, .. } => match nav {
                Nav::Left | Nav::Up => step_button(at, 2, false),
                Nav::Right | Nav::Down => step_button(at, 2, true),
                Nav::Select if *at == 0 && !*applied => sound::play(Sound::Bump),
                Nav::Select => {
                    let act = if *at == 0 { Act::KeepPicture } else { Act::RevertPicture };
                    return self.act(act);
                }
                Nav::Back => return self.act(Act::RevertPicture),
                _ => {}
            },
            Popup::Phones { at, .. } => match nav {
                Nav::Up | Nav::Left => step_button(at, 2, false),
                Nav::Down | Nav::Right => step_button(at, 2, true),
                Nav::Select if *at == 1 => {
                    self.end_popup();
                    return self.act(Act::ForgetPhones);
                }
                Nav::Select | Nav::Back => {
                    sound::play(Sound::Back);
                    self.end_popup();
                }
                _ => {}
            },
            Popup::Text { focus, show, purpose, .. } => {
                let hidden_name = *purpose == TextFor::HiddenName;
                // With the keyboard up, the arrows are its own; Enter (Start
                // on the keyboard) finishes, and Escape puts it away (the
                // home screen does that).
                if keyboard {
                    return match nav {
                        Nav::Select => self.submit_text(),
                        _ => Outcome::Stay,
                    };
                }
                match (*focus, nav) {
                    (TextFocus::Field, Nav::Select) => return Outcome::OpenKeyboard,
                    (TextFocus::Field, Nav::Down) => {
                        sound::play(Sound::Move);
                        *focus = TextFocus::Button(0);
                    }
                    (TextFocus::Button(_), Nav::Up) => {
                        sound::play(Sound::Move);
                        *focus = TextFocus::Field;
                    }
                    (TextFocus::Button(index), Nav::Left | Nav::Right) => {
                        let mut at = index;
                        step_button(&mut at, 3, nav == Nav::Right);
                        // The name box has no Show button: step over it.
                        if at == 1 && hidden_name {
                            step_button(&mut at, 3, nav == Nav::Right);
                            if at == 1 {
                                at = index;
                            }
                        }
                        *focus = TextFocus::Button(at);
                    }
                    (TextFocus::Button(0), Nav::Select) => return self.submit_text(),
                    (TextFocus::Button(1), Nav::Select) => {
                        sound::play(Sound::Select);
                        *show = !*show;
                    }
                    (TextFocus::Button(_), Nav::Select) | (_, Nav::Back) => {
                        sound::play(Sound::Back);
                        self.end_popup();
                    }
                    _ => sound::play(Sound::Bump),
                }
            }
        }
        Outcome::Stay
    }

    /// Typed text for the text box: letters, or `None` for Backspace.
    pub fn type_text(&mut self, typed: Option<&str>) {
        let Some(Popup::Text { text, error, .. }) = self.popup.as_mut() else { return };
        match typed {
            None => {
                text.pop();
            }
            Some(typed) => {
                if text.chars().count() + typed.chars().count() <= MAX_TEXT {
                    text.push_str(typed);
                }
            }
        }
        *error = None;
        self.last_input = Instant::now();
    }

    /// Empties the text box.
    pub fn clear_text(&mut self) {
        if let Some(Popup::Text { text, error, .. }) = self.popup.as_mut() {
            text.clear();
            *error = None;
        }
    }

    pub(super) fn submit_text(&mut self) -> Outcome {
        let Some(Popup::Text { purpose, text, error, .. }) = self.popup.as_mut() else { return Outcome::Stay };
        match purpose.clone() {
            TextFor::HiddenName => {
                let name = text.trim().to_string();
                if name.is_empty() {
                    *error = Some("Type the network's name".into());
                    sound::play(Sound::Error);
                    return Outcome::Stay;
                }
                // Wi-Fi names are at most 32 bytes: a longer one would only
                // fail later, after the password.
                if name.len() > 32 {
                    *error = Some("Network names are at most 32 letters".into());
                    sound::play(Sound::Error);
                    return Outcome::Stay;
                }
                sound::play(Sound::Select);
                self.popup = Some(Popup::Text {
                    purpose: TextFor::Password { ssid: name, hidden: true },
                    text: String::new(),
                    show: false,
                    focus: TextFocus::Field,
                    error: None,
                });
                self.popup_at = Instant::now();
                Outcome::Stay
            }
            TextFor::Password { ssid, hidden } => {
                let password = text.clone();
                // An open hidden network has no password.
                if !(hidden && password.is_empty()) && !network::password_fits(&password) {
                    *error = Some("Wi-Fi passwords are 8 to 63 letters, or 64 hex digits".into());
                    sound::play(Sound::Error);
                    return Outcome::Stay;
                }
                self.end_popup();
                self.join(ssid, (!password.is_empty()).then_some(password), hidden);
                Outcome::CloseKeyboard
            }
        }
    }

    /// Carries out a pop-up's choice.
    pub(super) fn act(&mut self, act: Act) -> Outcome {
        let say = Failed::Say;
        match act {
            Act::Close => sound::play(Sound::Back),
            Act::WifiOff => self.spawn(Key::WifiSwitch, String::new(), "Wi-Fi is off".into(), part::NETWORK, say, || network::set_wifi(false)),
            Act::Up { uuid, name } => {
                let worked = format!("Connected to {name}");
                self.spawn(Key::Wifi(name.clone()), "Connecting…".into(), worked, part::NETWORK, say, move || network::up(&uuid))
            }
            Act::Down { uuid, name } => {
                let worked = format!("Left {name}");
                self.spawn(Key::Wifi(name.clone()), "Leaving…".into(), worked, part::NETWORK, say, move || network::down(&uuid))
            }
            Act::Forget { uuid, name } => {
                let worked = format!("Forgot {name}");
                self.spawn(Key::Wifi(name.clone()), "Forgetting…".into(), worked, part::NETWORK, say, move || network::forget(&uuid))
            }
            Act::DeviceUp(device) => {
                self.spawn(Key::Cable, "Connecting…".into(), "Cable connected".into(), part::NETWORK, say, move || network::device_up(&device))
            }
            Act::DeviceDown(device) => self.spawn(Key::Cable, "Disconnecting…".into(), "Cable disconnected".into(), part::NETWORK, say, move || {
                network::device_down(&device)
            }),
            Act::BtOff => self.spawn(Key::BtSwitch, String::new(), "Bluetooth is off".into(), part::BLUETOOTH, say, || bluetooth::set_power(false)),
            Act::BtConnect { address, name } => {
                let worked = format!("{name} connected");
                self.spawn(Key::Bt(address.clone()), "Connecting…".into(), worked, part::BLUETOOTH | part::PADS, say, move || {
                    bluetooth::connect(&address)
                })
            }
            Act::BtDisconnect { address, name } => {
                let worked = format!("{name} disconnected");
                self.spawn(Key::Bt(address.clone()), "Disconnecting…".into(), worked, part::BLUETOOTH | part::PADS, say, move || {
                    bluetooth::disconnect(&address)
                })
            }
            Act::BtForget { address, name } => {
                let worked = format!("Forgot {name}");
                self.spawn(Key::Bt(address.clone()), "Forgetting…".into(), worked, part::BLUETOOTH | part::PADS, say, move || {
                    bluetooth::forget(&address)
                })
            }
            Act::Sleep => self.spawn(Key::Sleep, "Going to sleep…".into(), String::new(), 0, say, power::sleep),
            Act::Restart => self.spawn(Key::Restart, "Restarting…".into(), String::new(), 0, say, power::restart),
            Act::TurnOff => self.spawn(Key::TurnOff, "Turning off…".into(), String::new(), 0, say, power::turn_off),
            Act::RestartHome => {
                if run::dry() {
                    self.say("A test copy does not restart", false);
                } else {
                    sound::play(Sound::Select);
                    return Outcome::RestartHome;
                }
            }
            Act::Pick(pick, choice) => self.pick(pick, choice),
            Act::TvForget => {
                sound::play(Sound::Select);
                crate::tv::ask(crate::tv::Ask::Forget);
                self.refresh.fetch_or(part::TV, Ordering::Relaxed);
                self.say("Forgot the TV", false);
            }
            Act::ForgetPhones => {
                sound::play(Sound::Select);
                crate::phones::forget();
                self.say("Forgotten. Phones need the new code", false);
            }
            Act::KeepPicture => {
                sound::play(Sound::Select);
                self.end_popup();
                self.say("Kept. It goes back to the usual picture when the session restarts", false);
            }
            Act::RevertPicture => {
                if let Some(Popup::Trial { before, output, .. }) = self.popup.clone() {
                    sound::play(Sound::Back);
                    self.end_popup();
                    self.revert_picture(output, before, "Went back");
                }
            }
        }
        Outcome::Stay
    }

    pub(super) fn pick(&mut self, pick: PickFor, choice: usize) {
        let Some(Ok(Some(output))) = &self.state.display else { return };
        let Some(setup) = output.setup() else { return };
        let next = match pick {
            PickFor::Resolution => {
                let Some(size) = output.sizes().get(choice).copied() else { return };
                let Some(mode) = output.closest(size, setup.mode.refresh) else { return };
                display::Setup { mode, ..setup }
            }
            PickFor::Rate => {
                let Some(mode) = output.rates(setup.mode.size()).get(choice).copied() else { return };
                display::Setup { mode, ..setup }
            }
            PickFor::Scale => {
                let Some(scale) = display::SCALES.get(choice).copied() else { return };
                display::Setup { scale, ..setup }
            }
        };
        self.try_picture(output.name.clone(), setup, next);
    }

    /// Runs a change off the interface thread. The row says `busy` until it
    /// is done, then the page says `worked` (or what went wrong) and reads
    /// `refresh` again.
    pub(super) fn spawn(
        &mut self,
        key: Key,
        busy: String,
        worked: String,
        refresh: u32,
        failed: Failed,
        work: impl FnOnce() -> Result<String, String> + Send + 'static,
    ) {
        self.start_change(key, busy, worked, refresh, failed, work);
    }

    /// `spawn`, returning a picture change's number.
    pub(super) fn start_change(
        &mut self,
        key: Key,
        busy: String,
        worked: String,
        refresh: u32,
        failed: Failed,
        work: impl FnOnce() -> Result<String, String> + Send + 'static,
    ) -> Option<u64> {
        if !busy.is_empty() {
            self.busy.retain(|(other, _)| *other != key);
            self.busy.push((key.clone(), busy));
        }
        let job_key = key.clone();
        let picture = key == Key::Screen;
        let ticket = picture.then(|| {
            PICTURE_PENDING.fetch_add(1, Ordering::SeqCst);
            PICTURE_ASKED.fetch_add(1, Ordering::SeqCst)
        });
        let send = self.send.clone();
        let job = move || {
            let result = work();
            if picture {
                PICTURE_DONE.fetch_add(1, Ordering::SeqCst);
                PICTURE_PENDING.fetch_sub(1, Ordering::SeqCst);
            }
            send(Update::Done(Done { key, result, worked, refresh, failed, ticket }));
        };
        // The picture's changes and the choices' writes go one after another
        // in the order asked: a revert must never overtake its apply, nor an
        // older choice land after a newer one. The rest run side by side.
        if ordered(&job_key) {
            in_order(Box::new(job));
        } else {
            let _ = std::thread::Builder::new().name("settings-change".into()).spawn(job);
        }
        ticket
    }
}
