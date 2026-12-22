//! Controllers: what is plugged in or paired, and the buttons worth knowing.

use super::super::*;

impl Settings {
    pub(in crate::settings) fn controller_rows(&self) -> Vec<Row> {
        let mut pads = self.state.pads.clone().unwrap_or_default();
        let phones = crate::phones::connected();
        pads.extend(phones.iter().map(|name| controllers::Pad { name: name.to_string(), link: "By its browser" }));
        let mut rows = vec![Row::new(Key::Pads, "", Kind::Pads(pads))];
        rows.push(Row::new(Key::PairPad, "Pair a Bluetooth controller", Kind::Action).sub("Opens Bluetooth and looks for it").icon(Icon::Bluetooth));
        let sub = match phones.len() {
            0 => "Scan a code: a remote with a keyboard, and a gamepad".to_string(),
            1 => "1 phone connected".to_string(),
            count => format!("{count} phones connected"),
        };
        rows.push(Row::new(Key::Phones, "Use a phone as a controller", Kind::Action).sub(sub).icon(Icon::Phone));
        rows.push(Row::new(Key::Heading("Buttons"), "Buttons to know", Kind::Heading));
        for (index, (buttons, what)) in GUIDE.iter().enumerate() {
            let mut row = Row::new(Key::Guide(index), *what, Kind::Info(String::new())).inner();
            row.buttons = buttons.to_vec();
            rows.push(row);
        }
        rows
    }
}
