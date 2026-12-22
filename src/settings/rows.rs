//! The rows of each section of the Settings page, made from what was last
//! read.

use super::{pages::video_rows, *};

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
            Section::Videos => video_rows(),
            Section::Tv => self.tv_rows(),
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

}
