//! Reading chapter and track names: which chapter is the opening or the
//! credits, and how an audio or subtitle track is labelled, with the
//! languages it may be in.

use super::*;

fn named(name: &str, words: &[&str]) -> bool {
    let name = name.trim().to_lowercase();
    words.iter().any(|word| {
        name.strip_prefix(word).is_some_and(|rest| {
            // "OP", "OP 2", "OP2", "Opening: ...", not "Operation".
            rest.is_empty() || rest.starts_with([' ', ':', '-', '(', '[']) || rest.chars().all(|c| c.is_ascii_digit())
        })
    })
}

/// An opening or intro chapter, worth skipping.
pub fn is_opening(name: &str) -> bool {
    named(name, &["opening", "intro", "op", "title sequence"])
}

/// An ending or credits chapter: the next episode can start.
pub fn is_ending(name: &str) -> bool {
    named(name, &["ending", "credits", "ed", "end credits", "closing credits", "outro"])
}

/// Language codes as files carry them (ISO 639-1, and 639-2 in both its
/// spellings), with the language's name.
const LANGUAGES: &[(&[&str], &str)] = &[
    (&["eng", "en"], "English"),
    (&["jpn", "ja"], "Japanese"),
    (&["spa", "es"], "Spanish"),
    (&["fre", "fra", "fr"], "French"),
    (&["ger", "deu", "de"], "German"),
    (&["ita", "it"], "Italian"),
    (&["por", "pt"], "Portuguese"),
    (&["rus", "ru"], "Russian"),
    (&["chi", "zho", "zh"], "Chinese"),
    (&["kor", "ko"], "Korean"),
    (&["ara", "ar"], "Arabic"),
    (&["hin", "hi"], "Hindi"),
    (&["dut", "nld", "nl"], "Dutch"),
    (&["swe", "sv"], "Swedish"),
    (&["nor", "no"], "Norwegian"),
    (&["nob", "nb"], "Norwegian Bokmål"),
    (&["dan", "da"], "Danish"),
    (&["fin", "fi"], "Finnish"),
    (&["pol", "pl"], "Polish"),
    (&["tur", "tr"], "Turkish"),
    (&["gre", "ell", "el"], "Greek"),
    (&["heb", "he"], "Hebrew"),
    (&["tha", "th"], "Thai"),
    (&["vie", "vi"], "Vietnamese"),
    (&["ind", "id"], "Indonesian"),
    (&["cze", "ces", "cs"], "Czech"),
    (&["hun", "hu"], "Hungarian"),
    (&["ukr", "uk"], "Ukrainian"),
    // The rest of the languages with two ISO 639-2 codes.
    (&["alb", "sqi", "sq"], "Albanian"),
    (&["arm", "hye", "hy"], "Armenian"),
    (&["baq", "eus", "eu"], "Basque"),
    (&["bur", "mya", "my"], "Burmese"),
    (&["geo", "kat", "ka"], "Georgian"),
    (&["ice", "isl", "is"], "Icelandic"),
    (&["mac", "mkd", "mk"], "Macedonian"),
    (&["mao", "mri", "mi"], "Maori"),
    (&["may", "msa", "ms"], "Malay"),
    (&["per", "fas", "fa"], "Persian"),
    (&["rum", "ron", "ro"], "Romanian"),
    (&["slo", "slk", "sk"], "Slovak"),
    (&["tib", "bod", "bo"], "Tibetan"),
    (&["wel", "cym", "cy"], "Welsh"),
];

/// Every code for the language `code` is in, when it is a known one.
pub fn language_codes(code: &str) -> Option<&'static [&'static str]> {
    let code = code.to_lowercase();
    LANGUAGES.iter().find(|(codes, _)| codes.contains(&code.as_str())).map(|(codes, _)| *codes)
}

pub fn language(code: &str) -> Option<&'static str> {
    let code = code.to_lowercase();
    LANGUAGES.iter().find(|(codes, _)| codes.contains(&code.as_str())).map(|(_, name)| *name)
}

/// How a track is named on screen: "English · 5.1", "Spanish · Latin America".
pub fn track_label(track: &Track) -> String {
    let lang = track.lang.as_deref().filter(|code| *code != "und");
    let language = lang.map(|code| language(code).map(String::from).unwrap_or_else(|| code.to_uppercase()));
    let mut parts = match (language, &track.title) {
        (Some(language), Some(title)) if title.to_lowercase().contains(&language.to_lowercase()) => vec![title.clone()],
        (Some(language), Some(title)) => vec![language, title.clone()],
        (Some(language), None) => vec![language],
        (None, Some(title)) => vec![title.clone()],
        (None, None) => vec![format!("Track {}", track.id)],
    };
    let said = parts.join(" ").to_lowercase();
    if track.audio
        && let Some(channels) = track.channels
    {
        let layout = match channels {
            1 => "Mono".to_string(),
            2 => "Stereo".to_string(),
            6 => "5.1".to_string(),
            8 => "7.1".to_string(),
            n => format!("{n} channels"),
        };
        if !said.contains(&layout.to_lowercase()) {
            parts.push(layout);
        }
    }
    if track.forced && !said.contains("forced") {
        parts.push("Forced".into());
    }
    parts.join("  ·  ")
}
