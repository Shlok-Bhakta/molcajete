//! The few choices the Settings page keeps itself, in
//! `~/.config/molcajete/settings.json`. Everything else belongs to the
//! system (NetworkManager, BlueZ, PipeWire) and is kept there.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{home::{on_row::Chosen, talking::Show}, player::comfort::{self, Next, Size}};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// The interface sounds.
    pub sounds: bool,
    /// The TV comes on when a controller connects or a button is pressed.
    pub tv_wake: bool,
    /// The TV goes off when this machine sleeps or turns off.
    pub tv_with_sleep: bool,
    /// How much of a Discord call is shown over games.
    pub talking: Show,
    /// The screen dims with nobody there (home/rest.rs).
    pub rest: bool,
    /// Minutes with nobody there before it goes off (home/rest.rs); 0 is
    /// never.
    pub left_alone: u32,
    /// How big subtitles are, and a video's volume evened out
    /// (player/comfort.rs).
    pub subtitle_size: Size,
    pub even_volume: bool,
    /// Openings are skipped by themselves, and when the next episode starts.
    pub skip_openings: bool,
    pub next_episode: Next,
    /// The time is written 19:42, not 7:42.
    pub full_day: bool,
    /// Other apps' messages are shown (home/told.rs).
    pub messages: bool,
    /// Which apps are on the Home row (home/on_row.rs).
    pub row: Chosen,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            sounds: true,
            tv_wake: true,
            tv_with_sleep: true,
            talking: Show::default(),
            rest: true,
            left_alone: 0,
            subtitle_size: Size::default(),
            even_volume: false,
            skip_openings: false,
            next_episode: Next::default(),
            full_day: false,
            messages: true,
            row: Chosen::default(),
        }
    }
}

fn path() -> Option<PathBuf> {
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
    let prefs = load();
    crate::sound::set_enabled(prefs.sounds);
    crate::tv::set_choices(prefs.tv_wake, prefs.tv_with_sleep);
    crate::home::rest::set_enabled(prefs.rest);
    crate::home::rest::set_left_alone(prefs.left_alone);
    comfort::set(prefs.subtitle_size, prefs.even_volume);
    comfort::set_episodes(prefs.skip_openings, prefs.next_episode);
    crate::clock::set_full_day(prefs.full_day);
    crate::messages::set_enabled(prefs.messages);
}

/// Changes one choice and keeps the others as saved.
fn change(edit: impl FnOnce(&mut Prefs)) {
    // A test copy leaves the owner's choices alone.
    if super::run::dry() {
        return;
    }
    let mut prefs = load();
    edit(&mut prefs);
    save(&prefs);
}

pub fn save_watching(size: Size, even: bool) {
    change(|prefs| {
        prefs.subtitle_size = size;
        prefs.even_volume = even;
    });
}

pub fn save_episodes(skips: bool, next: Next) {
    comfort::set_episodes(skips, next);
    change(|prefs| {
        prefs.skip_openings = skips;
        prefs.next_episode = next;
    });
}

pub fn save_full_day(on: bool) {
    crate::clock::set_full_day(on);
    change(|prefs| prefs.full_day = on);
}

pub fn save_messages(on: bool) {
    crate::messages::set_enabled(on);
    change(|prefs| prefs.messages = on);
}

pub fn save_row(edit: impl FnOnce(&mut Chosen)) {
    change(|prefs| edit(&mut prefs.row));
}

pub fn save_sounds(on: bool) {
    change(|prefs| prefs.sounds = on);
}

pub fn save_tv(wake: bool, with_sleep: bool) {
    crate::tv::set_choices(wake, with_sleep);
    change(|prefs| {
        prefs.tv_wake = wake;
        prefs.tv_with_sleep = with_sleep;
    });
}

pub fn save_rest(on: bool) {
    crate::home::rest::set_enabled(on);
    change(|prefs| prefs.rest = on);
}

pub fn save_left_alone(minutes: u32) {
    crate::home::rest::set_left_alone(minutes);
    change(|prefs| prefs.left_alone = minutes);
}

pub fn save_talking(show: Show) {
    change(|prefs| prefs.talking = show);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_broken_settings_are_the_defaults() {
        assert_eq!(parse(""), Prefs::default());
        assert_eq!(parse("{"), Prefs::default());
        assert_eq!(parse("{}"), Prefs::default());
        assert_eq!(parse(r#"{"sounds": false, "later": 3}"#), Prefs { sounds: false, ..Prefs::default() });
        // Kept from before the TV's choices: they start on.
        let old = parse(r#"{"sounds": false}"#);
        assert!(old.tv_wake && old.tv_with_sleep && old.rest && old.left_alone == 0);
        assert_eq!(parse(r#"{"talking": "everyone"}"#), Prefs { talking: Show::Everyone, ..Prefs::default() });
        assert_eq!(parse(r#"{"tv_wake": false}"#), Prefs { tv_wake: false, ..Prefs::default() });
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
