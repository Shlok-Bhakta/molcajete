//! The audio and subtitle tracks picked for a show, so its next episode
//! starts with them too: English audio stays English, subtitles turned off
//! stay off. A movie keeps its own, for the evening it is finished on. Kept
//! by series or movie in `~/.local/state/molcajete/tracks.json`.
//!
//! Tracks are matched by language, then by title and whether they are
//! forced, never by mpv's track number, which can differ between files. One
//! whose tracks were never touched is left to mpv, but for a dub made for
//! another country (`jellyfin/dubs.rs`).

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Mutex,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::jellyfin::{Media, Track};

/// A track as it was picked: what to look for in the next file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Wanted {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub forced: bool,
}

impl Wanted {
    fn of(track: &Track) -> Wanted {
        Wanted { lang: track.lang.clone(), title: track.title.clone(), forced: track.forced }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Subtitles {
    Off,
    Track(Wanted),
}

/// What was picked for one show. Either half may be unset: only what was
/// actually picked is carried over.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<Wanted>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitles: Option<Subtitles>,
}

/// A track picked in the tracks panel: an audio track, or a subtitle track
/// or none (off).
#[derive(Clone, Debug, PartialEq)]
pub struct Pick {
    pub audio: bool,
    pub track: Option<Track>,
}

impl Pick {
    /// The mpv command that selects it.
    pub fn command(&self) -> Value {
        let property = if self.audio { "aid" } else { "sid" };
        match &self.track {
            Some(track) => json!(["set_property", property, track.id]),
            None => json!(["set_property", property, "no"]),
        }
    }

    fn apply(&self, choice: &mut Choice) {
        match (self.audio, &self.track) {
            (true, Some(track)) => choice.audio = Some(Wanted::of(track)),
            // There is no "no audio" in the panel.
            (true, None) => {}
            (false, Some(track)) => choice.subtitles = Some(Subtitles::Track(Wanted::of(track))),
            (false, None) => choice.subtitles = Some(Subtitles::Off),
        }
    }
}

/// A language code without its region: `pt` of `pt-BR`.
fn base(code: &str) -> &str {
    code.split(['-', '_']).next().unwrap_or(code)
}

/// Whether two language codes name the same language: `en`, `eng` and
/// `ENG` do, and so do `fre` and `fra`, and `pt-BR` and `por`.
pub fn same_language(a: &str, b: &str) -> bool {
    let (a, b) = (base(a), base(b));
    a.eq_ignore_ascii_case(b) || crate::player::language_codes(a).is_some_and(|codes| codes.contains(&b.to_lowercase().as_str()))
}

/// The codes mpv might find a language under in a file, for `alang` and
/// `slang`: the one saved first, then the others for the same language.
fn language_codes(lang: &str) -> Vec<String> {
    let mut codes = vec![lang.to_lowercase()];
    for code in crate::player::language_codes(base(lang)).unwrap_or_default() {
        if !codes.iter().any(|known| known == code) {
            codes.push(code.to_string());
        }
    }
    codes
}

/// The track of `tracks` that best fits `wanted`: the same language (or
/// both without one), then the same title, then the same forced-ness, then
/// the same region (`pt-BR`), then the first in the file. None when no track
/// has that language.
pub fn best<'a>(wanted: &Wanted, tracks: impl IntoIterator<Item = &'a Track>) -> Option<&'a Track> {
    fn known(code: Option<&str>) -> Option<&str> {
        code.filter(|code| !code.is_empty() && *code != "und")
    }
    let wanted_lang = known(wanted.lang.as_deref());
    let title = |title: Option<&str>| title.map(|title| title.trim().to_lowercase());
    let mut best: Option<(u32, &Track)> = None;
    for track in tracks {
        let fits = match (wanted_lang, known(track.lang.as_deref())) {
            (Some(wanted), Some(code)) => same_language(wanted, code),
            (None, None) => true,
            _ => false,
        };
        if !fits {
            continue;
        }
        let mut score = 0;
        if wanted.title.is_some() && title(track.title.as_deref()) == title(wanted.title.as_deref()) {
            score += 4;
        }
        if track.forced == wanted.forced {
            score += 2;
        }
        // The language matched; the same region (or none on both) is better.
        let region = |code: &str| code.split_once(['-', '_']).map(|(_, region)| region.to_lowercase());
        if let (Some(wanted), Some(code)) = (wanted_lang, track.lang.as_deref())
            && region(wanted) == region(code)
        {
            score += 1;
        }
        if best.is_none_or(|(top, _)| score > top) {
            best = Some((score, track));
        }
    }
    best.map(|(_, track)| track)
}

/// mpv options that make it pick the saved languages as it opens the file,
/// before the first frame: `alang`, and `slang` or `sid=no`.
pub fn options(choice: &Choice) -> Vec<(&'static str, String)> {
    let mut options = Vec::new();
    if let Some(lang) = choice.audio.as_ref().and_then(|audio| audio.lang.as_deref()) {
        options.push(("alang", language_codes(lang).join(",")));
    }
    match &choice.subtitles {
        Some(Subtitles::Off) => options.push(("sid", "no".into())),
        Some(Subtitles::Track(Wanted { lang: Some(lang), .. })) => options.push(("slang", language_codes(lang).join(","))),
        _ => {}
    }
    options
}

/// The subtitles to read when the language picked for the sound is not in
/// the file: that language's, in full rather than only signs and songs.
/// None when the file has the sound, or has a track that does not say.
fn instead_of_sound<'a>(choice: &Choice, tracks: &'a [Track]) -> Option<&'a Track> {
    let wanted = choice.audio.as_ref()?.lang.as_deref()?;
    let is = |track: &Track| track.lang.as_deref().filter(|lang| *lang != "und").map(|lang| same_language(base(wanted), base(lang)));
    if tracks.iter().filter(|track| track.audio).any(|track| is(track) != Some(false)) {
        return None;
    }
    let partial = |track: &Track| {
        let title = track.title.as_deref().unwrap_or("").to_lowercase();
        track.forced || ["sign", "song", "forced"].iter().any(|word| title.contains(word))
    };
    tracks.iter().filter(|track| !track.audio && is(track) == Some(true)).min_by_key(|track| partial(track))
}

/// The mpv commands that change what it picked to what was saved, once the
/// file's tracks are known: the language options cannot ask for a title or
/// a forced track (signs and songs rather than full subtitles, say). Nothing
/// when it already fits, or when the file has no such track.
pub fn commands(choice: &Choice, tracks: &[Track]) -> Vec<Value> {
    let mut commands = Vec::new();
    let mut pick = |audio: bool, wanted: &Wanted| {
        if let Some(track) = best(wanted, tracks.iter().filter(|track| track.audio == audio))
            && !track.selected
        {
            commands.push(Pick { audio, track: Some(track.clone()) }.command());
        }
    };
    if let Some(audio) = &choice.audio {
        pick(true, audio);
    }
    match &choice.subtitles {
        Some(Subtitles::Track(wanted)) => pick(false, wanted),
        // Subtitles were turned off for sound they understand. This file has
        // none of it (a new episode, before its dub), so it needs them.
        Some(Subtitles::Off) if let Some(track) = instead_of_sound(choice, tracks) => {
            if !track.selected {
                commands.push(Pick { audio: false, track: Some(track.clone()) }.command());
            }
        }
        Some(Subtitles::Off) if tracks.iter().any(|track| !track.audio && track.selected) => {
            commands.push(Pick { audio: false, track: None }.command());
        }
        _ => {}
    }
    commands
}

fn file() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))?;
    Some(state.join("molcajete/tracks.json"))
}

fn load(path: &Path) -> HashMap<String, Choice> {
    std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

/// Whole or not at all, and on the disk once saved (`write_atomic`).
fn save(path: &Path, choices: &HashMap<String, Choice>) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(choices).map_err(std::io::Error::other)?;
    crate::library::write_atomic(path, |temp| std::fs::write(temp, text))
}

/// Every show's and movie's choices, read from the file the first time they are needed.
static CHOICES: Mutex<Option<HashMap<String, Choice>>> = Mutex::new(None);

fn with_choices<T>(then: impl FnOnce(&mut HashMap<String, Choice>, Option<&Path>) -> T) -> T {
    let mut held = CHOICES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let path = file();
    let choices = held.get_or_insert_with(|| path.as_deref().map(load).unwrap_or_default());
    then(choices, path.as_deref())
}

/// What a video's picks are kept under: its show, or the movie itself.
fn kept_under(media: &Media) -> Option<&str> {
    match media.kind.as_str() {
        "Episode" => media.series_id.as_deref(),
        "Movie" => Some(&media.id),
        _ => None,
    }
}

/// What was picked for a video's show, or for the movie, if anything.
pub fn made_for(media: &Media) -> Option<Choice> {
    let key = kept_under(media)?;
    with_choices(|choices, _| choices.get(key).cloned())
}

/// Notes a pick from the tracks panel, and saves it.
pub fn remember(media: &Media, pick: &Pick) {
    let Some(key) = kept_under(media) else { return };
    with_choices(|choices, path| {
        pick.apply(choices.entry(key.to_string()).or_default());
        if let Some(path) = path
            && let Err(error) = save(path, choices)
        {
            eprintln!("molcajete: could not save the track choices: {error}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: i64, audio: bool, lang: Option<&str>, title: Option<&str>, forced: bool, selected: bool) -> Track {
        Track { id, audio, title: title.map(String::from), lang: lang.map(String::from), channels: None, forced, selected }
    }

    #[test]
    fn subtitles_come_back_for_an_episode_without_the_sound_that_was_picked() {
        let english = |subtitles| Choice { audio: Some(want(Some("eng"), None, false)), subtitles: Some(subtitles) };
        let japanese = track(1, true, Some("ja-JP"), None, false, true);
        let subs = [track(1, false, Some("en-US"), Some("Signs & Songs"), false, false), track(2, false, Some("en-US"), Some("English"), false, false), track(3, false, Some("fr-FR"), None, false, false)];
        let file: Vec<Track> = std::iter::once(japanese.clone()).chain(subs.clone()).collect();
        assert_eq!(commands(&english(Subtitles::Off), &file), [json!(["set_property", "sid", 2])]);
        // With the dub there, off is off.
        let dubbed: Vec<Track> = file.iter().cloned().chain([track(2, true, Some("eng"), None, false, false)]).collect();
        assert_eq!(commands(&english(Subtitles::Off), &dubbed), [json!(["set_property", "aid", 2])]);
        // Off with sound that does not say what it is: it may well be English.
        let unsaid: Vec<Track> = std::iter::once(track(1, true, None, None, false, true)).chain(subs).collect();
        assert_eq!(commands(&english(Subtitles::Off), &unsaid), Vec::<Value>::new());
        // Nothing to read in it: nothing to do.
        assert_eq!(commands(&english(Subtitles::Off), &[japanese]), Vec::<Value>::new());
    }

    #[test]
    fn a_show_shares_its_picks_and_a_movie_keeps_its_own() {
        let read = |item: serde_json::Value| crate::jellyfin::media(&item, None, false).unwrap();
        let episode = read(json!({ "Id": "item", "Type": "Episode", "Name": "One", "SeriesId": "show", "SeriesName": "Show" }));
        assert_eq!(kept_under(&episode), Some("show"));
        let movie = read(json!({ "Id": "item", "Type": "Movie", "Name": "Film" }));
        assert_eq!(kept_under(&movie), Some("item"));
        // A clip is nothing to remember, nor is an episode of nothing.
        assert_eq!(kept_under(&Media { kind: "Video".into(), ..movie }), None);
        assert_eq!(kept_under(&Media { series_id: None, ..episode }), None);
    }

    fn want(lang: Option<&str>, title: Option<&str>, forced: bool) -> Wanted {
        Wanted { lang: lang.map(String::from), title: title.map(String::from), forced }
    }

    #[test]
    fn languages_match_by_name_not_by_spelling() {
        assert!(same_language("eng", "en") && same_language("ENG", "eng") && same_language("fre", "fra"));
        assert!(!same_language("eng", "jpn"));
        // Codes nobody has named still match themselves.
        assert!(same_language("tlh", "TLH") && !same_language("tlh", "eng"));
        assert_eq!(language_codes("eng"), ["eng", "en"]);
        assert_eq!(language_codes("ja"), ["ja", "jpn"]);
        assert_eq!(language_codes("tlh"), ["tlh"]);
        // Regions are the same language, as mpv sees it.
        assert!(same_language("pt-BR", "por") && same_language("por", "pt_PT") && !same_language("pt-BR", "spa"));
        assert_eq!(language_codes("pt-BR"), ["pt-br", "por", "pt"]);
        // Both ISO 639-2 spellings of a language match.
        assert!(same_language("rum", "ron") && same_language("ro", "rum") && same_language("wel", "cym"));
    }

    #[test]
    fn the_best_track_has_the_language_then_the_title_then_the_forcedness() {
        // Track numbers differ from the file the choice was made in.
        let tracks = [
            track(4, false, Some("jpn"), None, false, true),
            track(5, false, Some("en"), Some("Full Subtitles"), false, false),
            track(6, false, Some("eng"), Some("Signs & Songs"), true, false),
            track(7, false, None, Some("Commentary"), false, false),
        ];
        let best_id = |wanted: Wanted| best(&wanted, &tracks).map(|track| track.id);
        assert_eq!(best_id(want(Some("eng"), Some("Signs & Songs"), true)), Some(6));
        assert_eq!(best_id(want(Some("eng"), Some("signs & songs "), false)), Some(6), "title over forcedness, any case");
        assert_eq!(best_id(want(Some("eng"), Some("Full"), false)), Some(5), "no title fits: not forced");
        assert_eq!(best_id(want(Some("eng"), None, true)), Some(6));
        assert_eq!(best_id(want(Some("spa"), None, false)), None, "no such language: mpv's own pick stays");
        assert_eq!(best_id(want(None, Some("Commentary"), false)), Some(7));
        // An untitled pick does not favour another untitled track: the
        // forced one it was still wins.
        let untitled = [track(1, false, Some("eng"), None, false, false), track(2, false, Some("eng"), Some("Signs"), true, false)];
        assert_eq!(best(&want(Some("eng"), None, true), &untitled).map(|track| track.id), Some(2));
        // The same region is preferred, but any region of the language fits.
        let regions = [track(1, false, Some("pt-PT"), None, false, false), track(2, false, Some("pt-BR"), None, false, false)];
        assert_eq!(best(&want(Some("pt-BR"), None, false), &regions).map(|track| track.id), Some(2));
        assert_eq!(best(&want(Some("por"), None, false), &regions).map(|track| track.id), Some(1));
        let regions = [track(1, false, Some("pt-PT"), None, false, false), track(2, false, Some("pt_BR"), None, false, false)];
        assert_eq!(best(&want(Some("pt-BR"), None, false), &regions).map(|track| track.id), Some(2), "either separator");
        let regions = [track(1, false, Some("por-PT"), None, false, false), track(2, false, Some("por-BR"), None, false, false)];
        assert_eq!(best(&want(Some("pt-BR"), None, false), &regions).map(|track| track.id), Some(2), "any spelling of the language");
        // Ties go to the first in the file.
        let twins = [track(2, true, Some("eng"), None, false, false), track(3, true, Some("eng"), None, false, false)];
        assert_eq!(best(&want(Some("eng"), Some("Stereo"), false), &twins).map(|track| track.id), Some(2));
    }

    #[test]
    fn a_picked_track_is_asked_for_by_language_and_then_fixed_up() {
        let tracks = [
            track(1, true, Some("jpn"), None, false, true),
            track(2, true, Some("eng"), None, false, false),
            track(1, false, Some("eng"), Some("Full"), false, true),
            track(2, false, Some("eng"), Some("Signs"), true, false),
        ];
        let english = Choice {
            audio: Some(want(Some("eng"), None, false)),
            subtitles: Some(Subtitles::Track(want(Some("eng"), Some("Signs"), true))),
        };
        assert_eq!(options(&english), [("alang", "eng,en".to_string()), ("slang", "eng,en".to_string())]);
        assert_eq!(
            commands(&english, &tracks),
            [json!(["set_property", "aid", 2]), json!(["set_property", "sid", 2])]
        );

        let off = Choice { audio: None, subtitles: Some(Subtitles::Off) };
        assert_eq!(options(&off), [("sid", "no".to_string())]);
        assert_eq!(commands(&off, &tracks), [json!(["set_property", "sid", "no"])]);

        // Already right, or nothing saved: nothing to send.
        let japanese = Choice { audio: Some(want(Some("ja"), None, false)), subtitles: None };
        assert!(commands(&japanese, &tracks).is_empty());
        assert!(commands(&Choice::default(), &tracks).is_empty() && options(&Choice::default()).is_empty());
        let tracks_off = [track(1, true, Some("jpn"), None, false, true), track(1, false, Some("eng"), None, false, false)];
        assert!(commands(&off, &tracks_off).is_empty());
    }

    #[test]
    fn picks_build_up_a_choice_and_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("molcajete-choices-{}", std::process::id()));
        let path = dir.join("tracks.json");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(load(&path).is_empty(), "no file yet: nothing saved");

        let mut choices: HashMap<String, Choice> = HashMap::new();
        let english = track(2, true, Some("eng"), Some("Dub"), false, false);
        Pick { audio: true, track: Some(english) }.apply(choices.entry("show".into()).or_default());
        Pick { audio: false, track: None }.apply(choices.entry("show".into()).or_default());
        save(&path, &choices).unwrap();

        let read = load(&path);
        assert_eq!(
            read.get("show"),
            Some(&Choice { audio: Some(want(Some("eng"), Some("Dub"), false)), subtitles: Some(Subtitles::Off) })
        );
        // Turning subtitles back on keeps the audio.
        let mut choice = read["show"].clone();
        Pick { audio: false, track: Some(track(3, false, Some("eng"), None, true, false)) }.apply(&mut choice);
        assert_eq!(choice.audio, Some(want(Some("eng"), Some("Dub"), false)));
        assert_eq!(choice.subtitles, Some(Subtitles::Track(want(Some("eng"), None, true))));

        // A broken file is as good as none.
        std::fs::write(&path, "{not json").unwrap();
        assert!(load(&path).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn picks_tell_mpv_what_to_select() {
        let sub = track(3, false, Some("eng"), None, false, false);
        assert_eq!(Pick { audio: false, track: Some(sub) }.command(), json!(["set_property", "sid", 3]));
        assert_eq!(Pick { audio: false, track: None }.command(), json!(["set_property", "sid", "no"]));
    }

    #[test]
    fn a_bad_tracks_file_never_panics() {
        let choice = Choice { audio: Some(want(Some("eng"), Some("Dub"), false)), subtitles: Some(Subtitles::Off) };
        let saved = serde_json::to_value(HashMap::from([("show".to_string(), choice)])).unwrap();
        let tracks = vec![track(1, true, Some("jpn"), None, false, true), track(2, false, Some("eng"), Some("Signs"), true, false)];
        for value in crate::fuzz::values(&saved) {
            let Ok(choices) = serde_json::from_value::<HashMap<String, Choice>>(value) else { continue };
            for choice in choices.values() {
                options(choice);
                commands(choice, &tracks);
                commands(choice, &[]);
                if let Some(wanted) = &choice.audio {
                    best(wanted, &tracks);
                }
            }
        }
        for text in crate::fuzz::texts(&saved.to_string()) {
            let _ = serde_json::from_str::<HashMap<String, Choice>>(&text);
            same_language(&text, "en");
            language_codes(&text);
        }
    }
}
