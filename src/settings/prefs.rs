//! The few choices the Settings page keeps itself, in
//! `~/.config/molcajete/settings.json`. Everything else belongs to the
//! system (NetworkManager, BlueZ, PipeWire) and is kept there.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// The interface sounds.
    pub sounds: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { sounds: true }
    }
}

pub(crate) fn path() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(config.join("molcajete/settings.json"))
}

pub fn parse(text: &str) -> Prefs {
    serde_json::from_str(text).unwrap_or_default()
}

pub fn load() -> Prefs {
    path().and_then(|path| std::fs::read_to_string(path).ok()).map(|text| parse(&text)).unwrap_or_default()
}

fn save(prefs: &Prefs) {
    let Some(path) = path() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(text) = serde_json::to_string_pretty(prefs) {
        let _ = crate::library::write_atomic(&path, |temp| std::fs::write(temp, text));
    }
}

/// Applies what was saved, at start.
pub fn apply() {
    crate::sound::set_enabled(load().sounds);
}

pub fn save_sounds(on: bool) {
    // A test copy leaves the owner's choices alone.
    if super::run::dry() {
        return;
    }
    save(&Prefs { sounds: on });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_broken_settings_are_the_defaults() {
        assert_eq!(parse(""), Prefs::default());
        assert_eq!(parse("{"), Prefs::default());
        assert_eq!(parse("{}"), Prefs { sounds: true });
        assert_eq!(parse(r#"{"sounds": false, "later": 3}"#), Prefs { sounds: false });
    }

    #[test]
    fn a_bad_prefs_file_never_panics() {
        for text in crate::fuzz::texts(r#"{"sounds": false, "later": 3}"#) {
            parse(&text);
        }
        for value in crate::fuzz::values(&serde_json::json!({"sounds": false})) {
            parse(&value.to_string());
        }
    }
}
