//! Bluetooth: the switch, the paired devices and the devices nearby, and
//! pairing, connecting and forgetting them.

use super::super::*;

impl Settings {
    pub(in crate::settings) fn bluetooth_rows(&self) -> Vec<Row> {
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

    pub(in crate::settings) fn connected_bluetooth(&self) -> usize {
        match &self.state.bluetooth {
            Some(Ok(bluetooth)) => bluetooth.devices.iter().filter(|device| device.connected).count(),
            _ => 0,
        }
    }

    pub(in crate::settings) fn connected_bluetooth_controllers(&self) -> usize {
        match &self.state.bluetooth {
            Some(Ok(bluetooth)) => bluetooth.devices.iter().filter(|device| device.connected && device.kind() == "Controller").count(),
            _ => 0,
        }
    }

    pub(in crate::settings) fn select_bluetooth(&mut self, address: String) {
        let Some(Ok(bluetooth)) = &self.state.bluetooth else { return };
        let Some(device) = bluetooth.devices.iter().find(|device| device.address == address).cloned() else { return };
        let name = device.name.clone();
        if !device.paired {
            // Keep looking while it pairs: a device that stops being seen
            // cannot be paired with.
            let _ = bluetooth::keep_scanning(40);
            self.say(format!("Pairing with {name}. Keep it in pairing mode."), false);
            let worked = format!("{name} is paired and connected");
            self.spawn(Key::Bt(address.clone()), "Pairing…".into(), worked, part::BLUETOOTH | part::PADS, Failed::Say, move || {
                bluetooth::pair(&address)
            });
            return;
        }
        let mut body = vec![format!("{}, {}", device.kind(), if device.connected { "connected" } else { "not connected" })];
        if let Some(battery) = device.battery {
            body.push(format!("Battery {battery}%"));
        }
        // Forgetting the one controller there is leaves nothing to pair it
        // again with: the page needs a controller (or a keyboard) to use.
        if device.connected && device.kind() == "Controller" && self.connected_bluetooth_controllers() == 1 {
            body.push("It is the only Bluetooth controller connected: once forgotten, pairing it again takes another controller or a keyboard.".into());
        } else {
            body.push("Forgetting it means pairing it again to use it.".into());
        }
        let toggle = if device.connected {
            ("Disconnect".to_string(), Act::BtDisconnect { address: address.clone(), name: name.clone() })
        } else {
            ("Connect".to_string(), Act::BtConnect { address: address.clone(), name: name.clone() })
        };
        self.ask(&name, body, vec![toggle, ("Forget this device".into(), Act::BtForget { address, name: name.clone() })]);
    }

    pub(in crate::settings) fn scan_bluetooth(&mut self) {
        match bluetooth::scan(30) {
            Ok(()) => {
                sound::play(Sound::Select);
                if let Some(Ok(bluetooth)) = &mut self.state.bluetooth {
                    bluetooth.discovering = true;
                }
                self.refresh.fetch_or(part::BLUETOOTH, Ordering::Relaxed);
            }
            Err(error) => self.say(error, true),
        }
    }
}
