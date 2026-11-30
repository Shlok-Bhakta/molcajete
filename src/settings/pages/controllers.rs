//! Controllers: what is plugged in or paired, and the buttons worth knowing.

use super::super::*;

impl Settings {
    pub(in crate::settings) fn controller_rows(&self) -> Vec<Row> {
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
}
