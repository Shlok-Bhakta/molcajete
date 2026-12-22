//! Reading chapter and track names: which chapter is the opening or the
//! credits, and the languages a track may be in (labels.rs has what a track
//! is called).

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
    (&["nno", "nn"], "Norwegian Nynorsk"),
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
    // Others films and shows come in.
    (&["bos", "bs"], "Bosnian"),
    (&["bul", "bg"], "Bulgarian"),
    (&["cat", "ca"], "Catalan"),
    (&["hrv", "hr"], "Croatian"),
    (&["est", "et"], "Estonian"),
    (&["fil", "tgl", "tl"], "Filipino"),
    (&["glg", "gl"], "Galician"),
    (&["lav", "lv"], "Latvian"),
    (&["lit", "lt"], "Lithuanian"),
    (&["srp", "sr"], "Serbian"),
    (&["slv", "sl"], "Slovenian"),
    (&["yue"], "Cantonese"),
    (&["cmn"], "Mandarin"),
    (&["khm", "km"], "Khmer"),
    (&["lao", "lo"], "Lao"),
    (&["mon", "mn"], "Mongolian"),
    (&["ben", "bn"], "Bengali"),
    (&["guj", "gu"], "Gujarati"),
    (&["kan", "kn"], "Kannada"),
    (&["mal", "ml"], "Malayalam"),
    (&["mar", "mr"], "Marathi"),
    (&["pan", "pa"], "Punjabi"),
    (&["tam", "ta"], "Tamil"),
    (&["tel", "te"], "Telugu"),
    (&["urd", "ur"], "Urdu"),
    (&["afr", "af"], "Afrikaans"),
    (&["swa", "sw"], "Swahili"),
    (&["zul", "zu"], "Zulu"),
    (&["gle", "ga"], "Irish"),
    (&["lat", "la"], "Latin"),
    // Middle English, which is how files set a second English track (one
    // with the honorifics left in, say) apart from the first.
    (&["enm"], "English"),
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
pub(super) fn language(tag: &str) -> Option<(&'static str, Option<&'static str>)> {
    let tag = tag.to_lowercase();
    let mut parts = tag.split(['-', '_']);
    let code = parts.next()?;
    let name = LANGUAGES.iter().find(|(codes, _)| codes.contains(&code)).map(|(_, name)| *name)?;
    let region = parts.next().and_then(|region| REGIONS.iter().find(|(code, _)| *code == region)).map(|(_, name)| *name);
    Some((name, region))
}

/// What languages call themselves, as files often title their tracks: said
/// in English already, so left out ("Danish", not "Danish · Dansk")
/// (labels.rs).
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
    ("Norwegian Nynorsk", &["Norsk Nynorsk", "Nynorsk", "Norsk"]),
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

/// What `language` calls itself.
pub(super) fn own_names(language: &str) -> &'static [&'static str] {
    OWN_NAMES.iter().find(|(name, _)| *name == language).map_or(&[], |(_, names)| *names)
}

/// The language a word is the name of, in English or its own.
pub(super) fn language_named(word: &str) -> Option<&'static str> {
    let word = word.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    let own = || OWN_NAMES.iter().find(|(_, names)| names.iter().any(|name| name.to_lowercase() == word)).map(|(name, _)| *name);
    LANGUAGES.iter().map(|(_, name)| *name).find(|name| name.to_lowercase() == word).or_else(own)
}

/// A language's name from its code (`jpn`, `en`, `pt-BR`), or the code itself
/// for one there is no name for.
pub fn language_name(code: &str) -> String {
    match code {
        "" | "und" => String::new(),
        code => language(code).map_or_else(|| code.to_uppercase(), |(name, _)| name.to_string()),
    }
}

/// Which one it is, from its tile's line: without how much was left when the
/// tile was read, which the video has moved on from.
pub fn which(line: &str) -> &str {
    let left = |last: &str| last.starts_with(|c: char| c.is_ascii_digit()) && last.ends_with(" left") || last.starts_with("resume at ");
    match line.rsplit_once("  ·  ") {
        Some((which, last)) if left(last) => which,
        None if left(line) => "",
        _ => line,
    }
}
