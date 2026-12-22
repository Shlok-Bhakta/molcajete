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

/// Regions worth telling apart, as language tags carry them (`pt-BR`): the
/// ones a language is dubbed or subtitled in more than once.
const REGIONS: &[(&str, &str)] = &[
    ("419", "Latin America"),
    ("br", "Brazil"),
    ("ca", "Canada"),
    ("cn", "Simplified"),
    ("es", "Spain"),
    ("fr", "France"),
    ("gb", "UK"),
    ("hans", "Simplified"),
    ("hant", "Traditional"),
    ("hk", "Hong Kong"),
    ("mx", "Mexico"),
    ("pt", "Portugal"),
    ("tw", "Taiwan"),
];

/// A language tag's name, and its region's when that is worth saying:
/// `en-US` is English, `pt-BR` Portuguese from Brazil.
fn language(tag: &str) -> Option<(&'static str, Option<&'static str>)> {
    let tag = tag.to_lowercase();
    let mut parts = tag.split(['-', '_']);
    let code = parts.next()?;
    let name = LANGUAGES.iter().find(|(codes, _)| codes.contains(&code)).map(|(_, name)| *name)?;
    let region = parts.next().and_then(|region| REGIONS.iter().find(|(code, _)| *code == region)).map(|(_, name)| *name);
    Some((name, region))
}

/// What languages call themselves, as files often title their tracks: said
/// in English already, so left out ("Danish", not "Danish · Dansk").
const OWN_NAMES: &[(&str, &[&str])] = &[
    ("Arabic", &["العربية"]),
    ("Basque", &["Euskara"]),
    ("Chinese", &["中文"]),
    ("Czech", &["Čeština"]),
    ("Danish", &["Dansk"]),
    ("Dutch", &["Nederlands"]),
    ("Finnish", &["Suomi"]),
    ("French", &["Français"]),
    ("German", &["Deutsch"]),
    ("Greek", &["Ελληνικά"]),
    ("Hebrew", &["עברית"]),
    ("Hindi", &["हिन्दी"]),
    ("Hungarian", &["Magyar"]),
    ("Indonesian", &["Bahasa Indonesia"]),
    ("Italian", &["Italiano"]),
    ("Japanese", &["日本語"]),
    ("Korean", &["한국어"]),
    ("Malay", &["Bahasa Melayu"]),
    ("Norwegian", &["Norsk Bokmål", "Norsk"]),
    ("Norwegian Bokmål", &["Norsk Bokmål", "Norsk"]),
    ("Polish", &["Polski"]),
    ("Portuguese", &["Português"]),
    ("Romanian", &["Română"]),
    ("Russian", &["Русский"]),
    ("Slovak", &["Slovenčina"]),
    ("Spanish", &["Español"]),
    ("Swedish", &["Svenska"]),
    ("Thai", &["ไทย"]),
    ("Turkish", &["Türkçe"]),
    ("Ukrainian", &["Українська"]),
    ("Vietnamese", &["Tiếng Việt"]),
];

/// A track's title without what `language` calls itself at its start:
/// "Español (Latinoamérica)" is "Latinoamérica", "Dansk" nothing.
fn without_own_name<'a>(language: &str, title: &'a str) -> Option<&'a str> {
    let names = OWN_NAMES.iter().find(|(name, _)| *name == language).map(|(_, names)| *names)?;
    let rest = names.iter().find_map(|name| {
        let end = title.char_indices().nth(name.chars().count()).map_or(title.len(), |(at, _)| at);
        let (start, rest) = title.split_at(end);
        // The whole word, not the start of a longer one.
        (start.to_lowercase() == name.to_lowercase() && !rest.starts_with(char::is_alphabetic)).then_some(rest)
    })?;
    let rest = rest.trim().trim_start_matches(['-', '·', ':', '/']).trim();
    Some(rest.strip_prefix('(').and_then(|rest| rest.strip_suffix(')')).filter(|rest| !rest.contains(['(', ')'])).unwrap_or(rest))
}

/// A track title that is only whoever made the file saying so.
fn signature(title: &str) -> bool {
    let title = title.to_lowercase();
    ["www.", "http", ".com", ".net", ".org", "galaxytv", "galaxyrg", "encoded by", "ripped by"].iter().any(|word| title.contains(word))
}

/// How a track is named on screen: "English · 5.1", "Spanish · Latin America".
pub fn track_label(track: &Track) -> String {
    let lang = track.lang.as_deref().filter(|code| *code != "und");
    let known = lang.and_then(language);
    let region = known.and_then(|(_, region)| region);
    let language = lang.map(|code| known.map(|(name, _)| name.to_string()).unwrap_or_else(|| code.to_uppercase()));
    let title = track.title.as_deref().filter(|title| !signature(title));
    let title = match language.as_deref().zip(title).and_then(|(language, title)| without_own_name(language, title)) {
        // The region as the tag has it is in English too.
        Some(rest) => Some(rest).filter(|rest| !rest.is_empty() && region.is_none()),
        None => title,
    }
    .map(str::to_string);
    let mut parts = match (language, title) {
        (Some(language), Some(title)) if title.to_lowercase().contains(&language.to_lowercase()) => vec![title],
        (Some(language), Some(title)) => vec![language, title],
        (Some(language), None) => std::iter::once(language).chain(region.map(String::from)).collect(),
        (None, Some(title)) => vec![title],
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
