//! The language a video starts in when nobody has picked one for it.
//!
//! mpv plays the track the file marks as its own, and in a release made for
//! another country that is that country's dub: a German SpongeBob, an
//! Italian comedy filmed in California. Such a file starts in English when
//! it has it. A file that starts in English, or in the language the title
//! was made in, is left alone: Japanese stays Japanese.
//!
//! What a title was made in comes from Jellyseerr, asked once per title and
//! only when it matters; without an answer the file has its way.

use std::{collections::HashMap, path::PathBuf, sync::Mutex, time::{Duration, Instant}};

use serde_json::Value;

use super::{Media, Session, get_within, list};
use crate::{
    choices::{Choice, Subtitles, Wanted, same_language},
    requests::{api, servers::{self, Service}},
};

/// The video waits this long for Jellyfin to say which tracks its file has
/// (it takes 10 to 25 ms)...
const TRACKS: Duration = Duration::from_millis(400);
/// ...and this long for Jellyseerr, the first time a title needs it.
const ORIGINAL: Duration = Duration::from_millis(2500);
/// A Jellyseerr that did not answer is not asked again for this long.
const LET_BE: Duration = Duration::from_secs(10 * 60);

/// English sound for a video that would start in a dub made for someone
/// else, with subtitles only where the English version has some of its own.
pub(super) fn english_instead(session: &Session, media: &Media) -> Option<Choice> {
    let episode = media.kind == "Episode";
    let title = if episode { media.series_id.as_deref()? } else { &media.id };
    let path = format!("/Items?userId={}&ids={},{title}&Fields=MediaStreams,ProviderIds", session.user_id, media.id);
    let reply = get_within(&path, Some(&session.token), TRACKS).ok()?;
    let items = list(&reply["Items"]);
    let with_id = |id: &str| items.iter().find(|item| item["Id"].as_str() == Some(id));
    let (dub, english) = foreign_start(with_id(&media.id)?)?;
    let tmdb = with_id(title)?["ProviderIds"]["Tmdb"].as_str()?;
    let original = original_language(if episode { "tv" } else { "movie" }, tmdb)?;
    (!same_tongue(&dub, &original)).then(|| {
        eprintln!("molcajete: starts in English, not its {dub} dub");
        english
    })
}

/// Whether these are one language, more or less: TMDB says `zh` or `cn` for
/// any Chinese and `no` for any Norwegian, files say which one it is. A film's
/// own sound is no dub for being called something closer.
fn same_tongue(a: &str, b: &str) -> bool {
    const KIN: [&[&str]; 3] = [
        &["chi", "zho", "zh", "cn", "cmn", "yue", "nan"],
        &["nor", "no", "nob", "nb", "nno", "nn"],
        &["sh", "srp", "sr", "hrv", "hr", "bos", "bs"],
    ];
    let of = |code: &str| KIN.iter().position(|kin| kin.contains(&code.split(['-', '_']).next().unwrap_or(code).to_lowercase().as_str()));
    same_language(a, b) || of(a).is_some_and(|kin| of(b) == Some(kin))
}

/// The language a file starts in, and the English it has instead. None when
/// it starts in English, does not say, or has no English; and none for one
/// in Japanese, which is never a dub of anything.
fn foreign_start(item: &Value) -> Option<(String, Choice)> {
    let streams = list(&item["MediaStreams"]);
    let of = |kind: &'static str| streams.iter().filter(move |stream| stream["Type"].as_str() == Some(kind));
    let is = |stream: &Value, flag: &str| stream[flag].as_bool() == Some(true);
    let lang = |stream: &Value| stream["Language"].as_str().unwrap_or("und").to_string();
    let wanted = |stream: &Value| Wanted { lang: Some(lang(stream)), title: stream["Title"].as_str().map(String::from), forced: is(stream, "IsForced") };

    let first = lang(of("Audio").find(|stream| is(stream, "IsDefault")).or_else(|| of("Audio").next())?);
    if ["und", "mul", "zxx", "mis"].contains(&first.as_str()) || same_language(&first, "eng") || same_language(&first, "jpn") {
        return None;
    }
    let audio = of("Audio").find(|stream| same_language(&lang(stream), "eng"))?;
    // A line of another language in an English film has its own subtitles.
    let subtitles = of("Subtitle").find(|stream| is(stream, "IsForced") && same_language(&lang(stream), "eng"));
    Some((first, Choice { audio: Some(wanted(audio)), subtitles: Some(subtitles.map_or(Subtitles::Off, |stream| Subtitles::Track(wanted(stream)))) }))
}

/// What Jellyseerr has said so far (`tv/387` is `en`), and when it last
/// said nothing.
struct Known {
    languages: HashMap<String, String>,
    silent: Option<Instant>,
}

static KNOWN: Mutex<Option<Known>> = Mutex::new(None);

fn file() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache/molcajete/original-languages.json"))
}

/// The language a title was made in, as `en`: kept for good once known.
fn original_language(kind: &str, tmdb: &str) -> Option<String> {
    let key = format!("{kind}/{tmdb}");
    let mut known = KNOWN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let known = known.get_or_insert_with(|| Known {
        languages: file().and_then(|path| std::fs::read(path).ok()).and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default(),
        silent: None,
    });
    if let Some(language) = known.languages.get(&key) {
        return Some(language.clone());
    }
    if known.silent.is_some_and(|at| at.elapsed() < LET_BE) {
        return None;
    }
    let server = servers::load().resolve(Service::Jellyseerr);
    let answer = api::call_within(&server, "GET", &format!("/api/v1/{key}"), None, ORIGINAL);
    let Some(language) = answer.ok().and_then(|body| body["originalLanguage"].as_str().filter(|language| !language.is_empty()).map(String::from)) else {
        known.silent = Some(Instant::now());
        return None;
    };
    known.languages.insert(key, language.clone());
    if let Some(path) = file()
        && let Ok(text) = serde_json::to_vec_pretty(&known.languages)
    {
        let _ = crate::library::write_cache(&path, |temp| std::fs::write(temp, &text));
    }
    Some(language)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn file(streams: &[(&str, &str, bool, bool)]) -> Value {
        let streams: Vec<Value> = streams
            .iter()
            .map(|(kind, lang, default, forced)| json!({ "Type": kind, "Language": lang, "IsDefault": default, "IsForced": forced }))
            .collect();
        json!({ "MediaStreams": streams })
    }

    fn eng(forced: bool) -> Wanted {
        Wanted { lang: Some("eng".into()), title: None, forced }
    }

    #[test]
    fn a_films_own_sound_is_no_dub_under_a_closer_name() {
        for (file, tmdb) in [("yue", "cn"), ("chi", "cn"), ("cmn", "zh"), ("zh-Hans", "cn"), ("nob", "no"), ("fre", "fr")] {
            assert!(same_tongue(file, tmdb), "{file} {tmdb}");
        }
        for (file, tmdb) in [("ita", "en"), ("chi", "ja"), ("dan", "no"), ("und", "zh")] {
            assert!(!same_tongue(file, tmdb), "{file} {tmdb}");
        }
    }

    #[test]
    fn a_dub_in_another_language_has_english_to_go_to() {
        // An Italian release, whose forced subtitles are for its own dub.
        let film = file(&[("Audio", "ita", true, false), ("Audio", "eng", false, false), ("Subtitle", "ita", true, true), ("Subtitle", "eng", false, false)]);
        assert_eq!(foreign_start(&film), Some(("ita".into(), Choice { audio: Some(eng(false)), subtitles: Some(Subtitles::Off) })));
        // With forced subtitles in English, those come along.
        let film = file(&[("Audio", "fra", true, false), ("Audio", "eng", false, false), ("Subtitle", "eng", false, true)]);
        assert_eq!(foreign_start(&film).unwrap().1.subtitles, Some(Subtitles::Track(eng(true))));
        // No track is marked: mpv starts with the first.
        assert_eq!(foreign_start(&file(&[("Audio", "deu", false, false), ("Audio", "eng", false, false)])).unwrap().0, "deu");
    }

    #[test]
    fn everything_else_is_left_to_the_file() {
        // English already, whatever else is there.
        assert_eq!(foreign_start(&file(&[("Audio", "deu", false, false), ("Audio", "eng", true, false)])), None);
        // Japanese is the show's own.
        assert_eq!(foreign_start(&file(&[("Audio", "jpn", true, false), ("Audio", "eng", false, false)])), None);
        // Nothing to go to, or nothing said.
        assert_eq!(foreign_start(&file(&[("Audio", "deu", true, false)])), None);
        assert_eq!(foreign_start(&file(&[("Audio", "und", true, false), ("Audio", "eng", false, false)])), None);
        assert_eq!(foreign_start(&json!({ "MediaStreams": [{ "Type": "Audio" }, { "Type": "Audio", "Language": "eng" }] })), None);
        assert_eq!(foreign_start(&json!({})), None);
    }
}
