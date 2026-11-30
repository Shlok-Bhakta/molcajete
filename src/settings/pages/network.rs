//! Network: the cable, the Wi-Fi switch and the networks in range, and what A
//! does on them: joining, the password, a hidden network.

use super::super::*;

impl Settings {
    pub(in crate::settings) fn network_rows(&self) -> Vec<Row> {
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

    pub(in crate::settings) fn select_wifi(&mut self, ssid: String) -> Outcome {
        let Some(Ok(network)) = &self.state.network else { return Outcome::Stay };
        let Some(wifi) = network.networks.iter().find(|wifi| wifi.ssid == ssid).cloned() else { return Outcome::Stay };
        let only = network.only_wifi_online();
        // The one in use is found by the device's connection, whatever its
        // profile is called.
        let in_use = wifi.in_use.then(|| network.wifi_device.as_ref().map(|device| device.connection.clone())).flatten();
        let profile = network
            .profile_for(&ssid)
            .or_else(|| in_use.and_then(|name| network.profiles.iter().find(|profile| profile.name == name)))
            .cloned();
        if wifi.in_use {
            let mut body = vec![format!("Connected, signal {}%", wifi.signal)];
            if let Some(address) = &network.wifi_details.address {
                body.push(format!("Address {address}"));
            }
            if only {
                body.push("Leaving it takes this console off the network.".into());
            }
            let mut buttons = Vec::new();
            if let Some(profile) = profile {
                buttons.push(("Disconnect".into(), Act::Down { uuid: profile.uuid.clone(), name: ssid.clone() }));
                buttons.push(("Forget this network".into(), Act::Forget { uuid: profile.uuid, name: ssid.clone() }));
            }
            self.ask(&ssid, body, buttons);
        } else if let Some(profile) = profile {
            self.ask(
                &ssid,
                vec![format!("Saved, signal {}%", wifi.signal)],
                vec![
                    ("Connect".into(), Act::Up { uuid: profile.uuid.clone(), name: ssid.clone() }),
                    ("Forget this network".into(), Act::Forget { uuid: profile.uuid, name: ssid.clone() }),
                ],
            );
        } else if wifi.enterprise() {
            self.say("This network needs a user name and a certificate. Set it up from a computer.", true);
        } else if wifi.wep() {
            self.say("This network uses old WEP security. Set it up from a computer.", true);
        } else if wifi.secured() {
            return self.ask_text(TextFor::Password { ssid, hidden: false });
        } else {
            self.join(ssid, None, false);
        }
        Outcome::Stay
    }

    pub(in crate::settings) fn ask_cable(&mut self) {
        let Some(Ok(network)) = &self.state.network else { return };
        let Some(cable) = network.ethernet.clone() else { return };
        let details = &network.ethernet_details;
        let mut body = Vec::new();
        if cable.connected() {
            body.push(match &details.speed {
                Some(speed) => format!("Connected at {}", network::speed_words(speed)),
                None => "Connected".into(),
            });
            if let Some(address) = &details.address {
                body.push(format!("Address {address}"));
            }
            if let Some(gateway) = &details.gateway {
                body.push(format!("Router {gateway}"));
            }
        } else if cable.state == "unavailable" {
            body.push("No cable is plugged in.".into());
        } else {
            body.push("A cable is plugged in but not connected.".into());
        }
        if let Some(hardware) = &details.hardware {
            body.push(format!("Hardware address {hardware}"));
        }
        let mut buttons = Vec::new();
        if cable.connected() {
            if !network.wifi_device.as_ref().is_some_and(network::Device::connected) {
                body.push("Disconnecting takes this console off the network.".into());
            }
            buttons.push(("Disconnect".into(), Act::DeviceDown(cable.name.clone())));
        } else if cable.state != "unavailable" {
            buttons.push(("Connect".into(), Act::DeviceUp(cable.name.clone())));
        }
        self.ask("Cable", body, buttons);
    }

    pub(in crate::settings) fn join(&mut self, ssid: String, password: Option<String>, hidden: bool) {
        let device = match &self.state.network {
            Some(Ok(network)) => network.wifi_device.as_ref().map(|device| device.name.clone()),
            _ => None,
        };
        let failed = if password.is_some() { Failed::AskAgain { ssid: ssid.clone(), hidden } } else { Failed::Say };
        // A WPA3-only network takes SAE, not a WPA2 key.
        let sae = match &self.state.network {
            Some(Ok(network)) => network.networks.iter().find(|wifi| wifi.ssid == ssid).is_some_and(network::Wifi::wpa3_only),
            _ => false,
        };
        let key = if hidden { Key::WifiHidden } else { Key::Wifi(ssid.clone()) };
        let worked = format!("Connected to {ssid}");
        self.spawn(key, "Joining…".into(), worked, part::NETWORK, failed, move || {
            network::join(&ssid, password.as_deref(), hidden, sae, device.as_deref()).map_err(|error| network::join_error(&error))
        });
    }
}
