//! Storage: each drive and what uses it.

use super::super::*;

impl Settings {
    pub(in crate::settings) fn storage_rows(&self) -> Vec<Row> {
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
            let counted: u64 = parts.iter().fold(0, |sum, part| sum.saturating_add(part.bytes));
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
}
