//! About: the machine, its system and hardware, its address and this home
//! screen's version.

use super::super::*;

impl Settings {
    pub(in crate::settings) fn about_rows(&self) -> Vec<Row> {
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
