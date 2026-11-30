//! The rows of each section of the Settings page, made from what was last
//! read.

use super::*;

impl Settings {
    /// The rows of the section in front.
    pub fn rows(&self) -> Vec<Row> {
        self.rows_of(self.section())
    }

    pub fn rows_of(&self, section: Section) -> Vec<Row> {
        let mut rows = match section {
            Section::Network => self.network_rows(),
            Section::Bluetooth => self.bluetooth_rows(),
            Section::Controllers => self.controller_rows(),
            Section::Sound => self.sound_rows(),
            Section::Picture => self.picture_rows(),
            Section::Power => self.power_rows(),
            Section::Storage => self.storage_rows(),
            Section::Activity => vec![Row::new(Key::Graphs, "", Kind::Graphs)],
            Section::About => self.about_rows(),
        };
        for row in &mut rows {
            if let Some((_, text)) = self.busy.iter().find(|(key, _)| *key == row.key) {
                row.busy = Some(text.clone());
            }
            if let Some((_, chosen, _)) = self.chosen.iter().find(|(key, ..)| *key == row.key)
                && let Kind::Choose { at: shown, options } = &mut row.kind
                && let Some(at) = options.iter().position(|option| option == chosen)
            {
                *shown = at;
            }
        }
        rows
    }

    pub(super) fn reading(what: &str) -> Vec<Row> {
        vec![Row::new(Key::Reading, format!("Reading {what}…"), Kind::Info(String::new()))]
    }

    pub(super) fn failed(error: &str) -> Vec<Row> {
        vec![Row::new(Key::Reading, "Could not read this", Kind::Info(String::new())).sub(error.to_string())]
    }

    pub(super) fn network_rows(&self) -> Vec<Row> {
        let network = match &self.state.network {
            None => return Self::reading("the network"),
            Some(Err(error)) => return Self::failed(error),
            Some(Ok(network)) => network,
        };
        let mut rows = Vec::new();
        if let Some(cable) = &network.ethernet {
            let value = if cable.connected() {
                match network.ethernet_details.speed.as_deref() {
                    Some(speed) => format!("Connected, {}", network::speed_words(speed)),
                    None => "Connected".into(),
                }
            } else if cable.state == "unavailable" {
                "Not plugged in".into()
            } else if cable.state.starts_with("connecting") {
                "Connecting…".into()
            } else {
                "Plugged in, not connected".into()
            };
            let sub = network.ethernet_details.address.clone().filter(|_| cable.connected()).unwrap_or_default();
            rows.push(Row::new(Key::Cable, "Cable", Kind::Info(value)).sub(sub).icon(Icon::Cable));
            // A line between the cable and Wi-Fi.
            rows.push(Row::new(Key::Heading("Wireless"), "Wireless", Kind::Heading));
        }
        if !network.wifi_hardware {
            rows.push(Row::new(Key::WifiOff, "Wi-Fi", Kind::Info("Not available".into())).icon(Icon::Wifi));
            return rows;
        }
        rows.push(Row::new(Key::WifiSwitch, "Wi-Fi", Kind::Toggle(network.wifi_on)).icon(Icon::Wifi));
        if !network.wifi_on {
            return rows;
        }
        // The networks and what to do about them sit in under the switch.
        rows.push(Row::new(Key::Heading("In range"), "Networks in range", Kind::Heading).inner());
        for wifi in &network.networks {
            let tag = if wifi.in_use {
                Some("Connected")
            } else if wifi.saved.is_some() {
                Some("Saved")
            } else {
                None
            };
            let mut row = Row::new(Key::Wifi(wifi.ssid.clone()), wifi.ssid.clone(), Kind::Wifi { bars: wifi.bars(), lock: wifi.secured(), tag })
                .inner();
            if wifi.in_use
                && let Some(address) = &network.wifi_details.address
            {
                row = row.sub(address.clone());
            }
            rows.push(row);
        }
        if network.networks.is_empty() {
            rows.push(Row::new(Key::Info("no-networks"), "No networks found", Kind::Info(String::new())).inner());
        }
        rows.push(Row::new(Key::WifiScan, "Look for networks again", Kind::Action).icon(Icon::Refresh).inner());
        rows.push(Row::new(Key::WifiHidden, "Join a hidden network", Kind::Action).sub("Type its name and password").icon(Icon::EyeOff).inner());
        rows
    }

    pub(super) fn bluetooth_rows(&self) -> Vec<Row> {
        let bluetooth = match &self.state.bluetooth {
            None => return Self::reading("Bluetooth"),
            Some(Err(error)) => return Self::failed(error),
            Some(Ok(bluetooth)) => bluetooth,
        };
        if !bluetooth.present {
            return vec![Row::new(Key::BtNone, "Bluetooth", Kind::Info("Not available".into())).icon(Icon::Bluetooth)];
        }
        let mut rows = vec![Row::new(Key::BtSwitch, "Bluetooth", Kind::Toggle(bluetooth.powered)).icon(Icon::Bluetooth)];
        if !bluetooth.powered {
            return rows;
        }
        let device_row = |device: &bluetooth::Device| {
            let tag = if device.connected {
                "Connected"
            } else if device.paired {
                "Paired"
            } else {
                "Pair"
            };
            Row::new(Key::Bt(device.address.clone()), device.name.clone(), Kind::Device { tag, on: device.connected, battery: device.battery })
                .sub(device.kind())
                .icon(bluetooth::icon(device.kind()))
                .inner()
        };
        let (paired, nearby): (Vec<_>, Vec<_>) = bluetooth.devices.iter().partition(|device| device.paired);
        if !paired.is_empty() {
            rows.push(Row::new(Key::Heading("Paired"), "Paired", Kind::Heading).inner());
            rows.extend(paired.into_iter().map(device_row));
        }
        if bluetooth.discovering || !nearby.is_empty() {
            rows.push(Row::new(Key::Heading("Nearby"), "Nearby", Kind::Heading).inner());
            rows.extend(nearby.into_iter().map(device_row));
        }
        let scan = if bluetooth.discovering {
            Row::new(Key::BtScan, "Looking for devices…", Kind::Action).sub("Put the device in pairing mode")
        } else {
            Row::new(Key::BtScan, "Look for devices", Kind::Action).sub("Controllers, headphones, speakers")
        };
        rows.push(scan.icon(Icon::Search).inner());
        rows
    }

    pub(super) fn controller_rows(&self) -> Vec<Row> {
        let pads = self.state.pads.clone().unwrap_or_default();
        let mut rows = vec![Row::new(Key::Pads, "", Kind::Pads(pads))];
        rows.push(Row::new(Key::PairPad, "Pair a Bluetooth controller", Kind::Action).sub("Opens Bluetooth and looks for it").icon(Icon::Bluetooth));
        rows.push(Row::new(Key::Heading("Buttons"), "Buttons to know", Kind::Heading));
        for (index, (buttons, what)) in GUIDE.iter().enumerate() {
            let mut row = Row::new(Key::Guide(index), *what, Kind::Info(String::new())).inner();
            row.buttons = buttons.to_vec();
            rows.push(row);
        }
        rows
    }

    pub(super) fn sound_rows(&self) -> Vec<Row> {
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

    pub(super) fn picture_rows(&self) -> Vec<Row> {
        let output = match &self.state.display {
            None => return Self::reading("the picture"),
            Some(Err(error)) => return Self::failed(error),
            Some(Ok(None)) => return vec![Row::new(Key::Screen, "Screen", Kind::Info("None found".into())).icon(Icon::Tv)],
            Some(Ok(Some(output))) => output,
        };
        // The screen, and its settings in under it.
        let mut rows = vec![Row::new(Key::Screen, "Screen", Kind::Info(output.label())).sub(output.name.clone()).icon(Icon::Tv)];
        if let Some(mode) = output.current() {
            rows.push(Row::new(Key::Resolution, "Resolution", Kind::Pick(display::size_words(mode.size()))).icon(Icon::Monitor).inner());
            rows.push(Row::new(Key::Rate, "Refresh rate", Kind::Pick(display::rate_words(mode.refresh))).icon(Icon::Gauge).inner());
        }
        rows.push(
            Row::new(Key::Scale, "Scale", Kind::Pick(display::scale_words(output.scale)))
                .sub("How big Steam and the browser draw things")
                .icon(Icon::Scale)
                .inner(),
        );
        if let Some(on) = output.adaptive_sync {
            rows.push(
                Row::new(Key::AdaptiveSync, "Variable refresh", Kind::Toggle(on))
                    .sub("Smoother games on a TV that supports it")
                    .icon(Icon::Activity)
                    .inner(),
            );
        }
        if let Some(hdr) = &output.hdr {
            rows.push(Row::new(Key::Hdr, "HDR", Kind::Info("Not available".into())).sub(hdr.words()).icon(Icon::Image).inner());
        }
        rows
    }

    pub(super) fn power_rows(&self) -> Vec<Row> {
        let Some(power) = &self.state.power else { return Self::reading("the power") };
        let mut rows = Vec::new();
        // The charge limit sits in under the battery, when there is one to show.
        let under_battery = |row: Row| if power.battery.is_some() { row.inner() } else { row };
        if let Some(battery) = &power.battery {
            let percent = (battery.charge * 100.).round() as u32;
            let icon = Icon::battery(percent, battery.status == "Charging");
            rows.push(Row::new(Key::Battery, "Battery", Kind::Info(power::battery_words(battery, power.plugged_in))).icon(icon));
        }
        // Without permission to change them, the limit and the mode are just
        // shown. Either way the row says when the battery is not keeping to it.
        if let Some(limit) = power.charge_limit {
            let (value, problem) = power::limit_words(limit, power.battery.as_ref());
            let row = if power.charge_limit_file.is_none() {
                Row::new(Key::ChargeLimit, "Stops charging at", Kind::Info(value.clone())).sub("Set in the system's configuration")
            } else {
                let limits = power::limit_choices(limit);
                let options: Vec<String> = limits.iter().map(|limit| format!("{limit}%")).collect();
                let at = limits.iter().position(|option| *option == limit).unwrap_or_default();
                Row::new(Key::ChargeLimit, "Stop charging at", Kind::Choose { options, at }).sub("Lower is kinder to a battery that never leaves")
            };
            // A chooser shows the chosen limit, so a limit that is not
            // working says so in the small print.
            let chooser = matches!(row.kind, Kind::Choose { .. });
            let row = match problem {
                Some(problem) if chooser && value == "Not working" => row.sub(format!("Not working. {problem}")),
                Some(problem) => row.sub(problem),
                None => row,
            };
            rows.push(under_battery(row.icon(Icon::Plug)));
        } else if power.battery.is_some() {
            rows.push(under_battery(
                Row::new(Key::ChargeLimit, "Charge limit", Kind::Info("Not available".into()))
                    .sub("The battery's driver doesn't offer one")
                    .icon(Icon::Plug),
            ));
        }
        if let Some(mode) = &power.performance
            && power.performance_modes.is_empty()
        {
            rows.push(
                Row::new(Key::Performance, "Performance", Kind::Info(power::performance_words(mode)))
                    .sub("Set in the system's configuration")
                    .icon(Icon::Gauge),
            );
        }
        if let Some(mode) = &power.performance
            && !power.performance_modes.is_empty()
        {
            let options: Vec<String> = power.performance_modes.iter().map(|mode| power::performance_words(mode)).collect();
            let at = power.performance_modes.iter().position(|option| option == mode).unwrap_or(0);
            rows.push(Row::new(Key::Performance, "Performance", Kind::Choose { options, at }).sub("Fans and speed").icon(Icon::Gauge));
        }
        if !rows.is_empty() {
            rows.push(Row::new(Key::Heading("Turn off"), "Sleep, restart and turn off", Kind::Heading));
        }
        rows.push(
            match power.can_sleep.as_str() {
                "no" | "na" => Row::new(Key::Sleep, "Sleep", Kind::Info("Off".into())).sub("Turned off in this machine's configuration"),
                _ => Row::new(Key::Sleep, "Sleep now", Kind::Action).sub("Any button wakes it"),
            }
            .icon(Icon::Moon),
        );
        rows.push(Row::new(Key::Restart, "Restart", Kind::Action).icon(Icon::Restart));
        rows.push(Row::new(Key::TurnOff, "Turn off", Kind::Action).icon(Icon::Power));
        rows.push(Row::new(Key::RestartHome, "Restart the home screen", Kind::Action).sub("Games and apps keep running").icon(Icon::House));
        rows
    }

    pub(super) fn storage_rows(&self) -> Vec<Row> {
        let Some(storage) = &self.state.storage else { return Self::reading("the drives") };
        let mut rows = Vec::new();
        for (index, drive) in storage.drives.iter().enumerate() {
            let parts = match (&storage.breakdown, drive.device) {
                (Some(breakdown), Some(device)) => breakdown.on(device),
                _ => Vec::new(),
            };
            let share = |bytes: u64| if drive.size == 0 { 0. } else { (bytes as f64 / drive.size as f64) as f32 };
            let mut libraries = 0;
            let colors: Vec<u32> = parts
                .iter()
                .map(|part| {
                    let color = storage::color(part.what, libraries);
                    libraries += usize::from(part.what == storage::What::Library);
                    color
                })
                .collect();
            let counted: u64 = parts.iter().map(|part| part.bytes).sum();
            let other = drive.taken().saturating_sub(counted);
            let mut bar: Vec<(f32, u32)> = parts.iter().zip(&colors).map(|(part, color)| (share(part.bytes), *color)).collect();
            if !bar.is_empty() {
                bar.push((share(other), storage::OTHER));
            }
            let mut row = Row::new(
                Key::Drive(drive.mount.clone()),
                drive.label(),
                Kind::Bar { value: system::drive_words(drive), used: drive.used_share(), parts: bar },
            )
            .icon(Icon::HardDrive);
            // The first drive says when a count is under way.
            if index == 0 && storage.counting {
                row = row.sub(if parts.is_empty() { "Counting what uses the space…" } else { "Counting again…" });
            }
            rows.push(row);
            if parts.is_empty() {
                continue;
            }
            rows.push(Row::new(Key::Heading("Using space"), "What takes the space", Kind::Heading));
            for (part, color) in parts.iter().zip(&colors) {
                let (sub, icon) = match part.what {
                    storage::What::Library => (format!("Jellyfin library, {}", part.folders.join(", ")), Icon::Tv),
                    storage::What::Downloads => (part.folders.join(", "), Icon::Download),
                    storage::What::Steam => ("Games, their Proton folders and Steam itself".into(), Icon::Gamepad),
                    storage::What::Pictures => (String::new(), Icon::Image),
                };
                rows.push(
                    Row::new(
                        Key::Part(part.name.clone(), part.device),
                        part.name.clone(),
                        Kind::Swatch { value: stats::bytes_short(part.bytes as f64), color: *color },
                    )
                    .sub(sub)
                    .icon(icon),
                );
            }
            rows.push(
                Row::new(Key::Other(drive.mount.clone()), "System and other", Kind::Swatch { value: stats::bytes_short(other as f64), color: storage::OTHER })
                    .sub("Apps, the system, and room Linux keeps back")
                    .icon(Icon::Chip),
            );
        }
        if rows.is_empty() {
            rows.push(Row::new(Key::Info("no-drives"), "No drives found", Kind::Info(String::new())).icon(Icon::HardDrive));
        }
        rows
    }

    pub(super) fn about_rows(&self) -> Vec<Row> {
        let Some(about) = &self.state.about else { return Self::reading("this machine") };
        let mut rows = vec![Row::new(Key::Info("name"), "Name", Kind::Info(about.name.clone())).icon(Icon::Tv)];
        let mut info = |key: &'static str, label: &str, icon: Icon, value: &Option<String>| {
            if let Some(value) = value {
                rows.push(Row::new(Key::Info(key), label, Kind::Info(value.clone())).icon(icon));
            }
        };
        info("model", "Model", Icon::Laptop, &about.model);
        info("system", "System", Icon::Info, &about.system);
        info("kernel", "Linux", Icon::Terminal, &about.kernel);
        info("processor", "Processor", Icon::Chip, &about.processor);
        info("graphics", "Graphics", Icon::Monitor, &about.graphics);
        info("memory", "Memory", Icon::Memory, &about.memory.map(|bytes| format!("{} GB", (bytes as f64 / 1e9).round())));
        let address = match &self.state.network {
            Some(Ok(network)) => network.ethernet_details.address.clone().or_else(|| network.wifi_details.address.clone()),
            _ => None,
        };
        info("address", "Address on the network", Icon::Globe, &address);
        rows.push(Row::new(Key::Heading("Home screen"), "Home screen", Kind::Heading));
        let version = about.version.as_deref().map(|version| version.get(..7).unwrap_or(version).to_string());
        rows.push(Row::new(Key::Info("version"), "Version", Kind::Info(version.unwrap_or_else(|| "Test build".into()))).icon(Icon::Tag));
        rows.push(
            Row::new(Key::Updates, "Updates", Kind::Info(String::new()))
                .sub(system::update_words(about.update.as_ref(), about.version.as_deref()))
                .icon(Icon::Download),
        );
        rows
    }
}
