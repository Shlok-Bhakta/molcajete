//! What an audio or subtitle track is called on screen. Files title their
//! tracks any way they like ("Full Subtitles / English / ASS / Crunchyroll",
//! "E-AC-3 2.0 @ 224 kb/s", "Signs & Song@EMBER"), so a title is read for
//! what tells a person which one to pick, and the rest of it is only shown
//! where two tracks would otherwise look the same.

use super::names::{language, own_names};
use super::*;

/// How much of a title is read, in letters.
const MOST: usize = 300;

/// What a track is for, by the words titles say it in. The first of each
/// list found is enough.
const KINDS: &[(&str, &[&str])] = &[
    ("No honorifics", &["no honorifics", "no honorific", "without honorifics"]),
    ("Honorifics", &["honorifics", "honorific"]),
    ("Dubtitles", &["dubtitle", "dubtitles"]),
    ("SDH", &["sdh", "cc", "hearing impaired", "closed captions"]),
    ("Audio description", &["audio description", "descriptive", "described"]),
    ("Karaoke", &["karaoke"]),
];

/// The words of the subtitles for what is on screen, and for the parts in
/// another language, in the ways titles spell them.
const SIGNS: &[&str] = &["signs", "sign", "sings"];
const SONGS: &[&str] = &["songs", "song"];
const FORCED: &[&str] = &["forced", "forcé", "forcés", "forzados", "forzado"];

/// Regions and scripts a language comes in more than once, as titles name
/// them. Only for that language: "European" is Spain's Spanish, and
/// Portugal's Portuguese.
const REGIONS: &[(&str, &str, &[&str])] = &[
    ("Spanish", "Latin America", &["latin america", "latin american", "latinoamérica", "latinoamerica", "latinoamericano", "latino", "latin"]),
    ("Spanish", "Spain", &["spain", "european", "castilian", "castellano", "españa"]),
    ("Portuguese", "Brazil", &["brazil", "brazilian", "brasil", "brasileiro", "br"]),
    ("Portuguese", "Portugal", &["portugal", "european"]),
    ("French", "Canada", &["canada", "canadian", "québec", "canadien"]),
    ("French", "France", &["france", "european", "parisian"]),
    ("Chinese", "Simplified", &["simplified", "chs", "简体"]),
    ("Chinese", "Traditional", &["traditional", "cht", "繁體", "繁体"]),
    ("Chinese", "Hong Kong", &["hong kong", "香港", "中國香港特別行政區"]),
    ("Chinese", "Taiwan", &["taiwan", "台灣"]),
    ("Serbian", "Latin", &["latin"]),
    ("Serbian", "Cyrillic", &["cyrillic"]),
];

/// Words about how a track is stored or put together, which say nothing
/// about which one to pick.
const TECHNICAL: &[&str] = &[
    "ass", "ssa", "srt", "pgs", "vobsub", "subrip", "utf-8", "aac", "lc", "he-aac", "ac3", "ac-3", "eac3", "eac-3", "e-ac3", "e-ac-3", "ddp",
    "dd", "dd+", "dolby", "digital", "plus", "atmos", "truehd", "dts", "dts-hd", "dts-x", "ma", "hd", "hra", "flac", "alac", "opus", "vorbis",
    "ogg", "mp3", "pcm", "lpcm", "stereo", "mono", "dual-mono", "surround", "khz", "hz", "bit", "bits", "kbps", "kb/s", "kbit/s", "mbps",
    "ch", "channel", "channels",
];

/// Words that only say it is a track, or the usual one.
const FILLER: &[&str] = &[
    "track", "audio", "sound", "compatibility", "full", "complete", "sub", "subs", "subtitle", "subtitles", "dialogue", "dialog", "dialogues", "dub",
    "dubbed", "text", "only", "generated", "default", "with", "and", "&", "+", "-", "–", "—", "@", "|",
];

/// The names a source or a group goes by in titles, spelled out.
const SOURCES: &[(&str, &str)] =
    &[("cr", "Crunchyroll"), ("nf", "Netflix"), ("amzn", "Amazon"), ("dsnp", "Disney+"), ("funi", "Funimation"), ("hidive", "HIDIVE"), ("atvp", "Apple TV+")];

/// A track title that is only whoever made the file, or what it was made
/// with, saying so.
fn signature(title: &str) -> bool {
    let title = title.to_lowercase();
    ["www.", "http", ".com", ".net", ".org", "galaxytv", "galaxyrg", "yify", "yts", "encoded by", "ripped by", "gpac", "audio handler", "soundhandler", "subtitlehandler", "iso media"]
        .iter()
        .any(|word| title.contains(word))
}

/// A title in lower case with everything but its words taken as spaces, and
/// a space at both ends: what a phrase is looked for in.
fn words(title: &str) -> String {
    let words: String = title.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    format!(" {} ", words.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn says(words: &str, phrase: &str) -> bool {
    words.match_indices(phrase).any(|(at, _)| words[..at].ends_with(' ') && words[at + phrase.len()..].starts_with(' '))
}

/// What a title says a commentary is: "Commentary with the director", "Cast
/// audio commentary".
fn commentary(title: &str) -> Option<String> {
    let lower = title.to_lowercase();
    // Lower case can be longer than the letter it came from: only cut where
    // the two are the same length.
    let at = lower.find("commentar").filter(|_| lower.len() == title.len())?;
    let from = [" - ", " — ", " – ", " || ", " | ", " / ", "] "].iter().filter_map(|gap| title.get(..at)?.rfind(gap).map(|start| start + gap.len())).max().unwrap_or(0);
    let said = title.get(from..)?;
    let kept: Vec<&str> = said.split_whitespace().filter(|word| !technical(word)).collect();
    // A language before it is in the label already.
    let kept: Vec<&str> = kept.iter().copied().skip_while(|word| !word.to_lowercase().starts_with("commentar") && super::names::language_named(word).is_some()).collect();
    let said = kept.join(" ");
    let mut letters = said.chars();
    letters.next().map(|first| first.to_uppercase().collect::<String>() + letters.as_str())
}

/// "5.1", "48", "192kb/s", "2ch", "AAC", but not "1996".
fn technical(word: &str) -> bool {
    let word = word.to_lowercase();
    let word = word.trim_matches(['(', ')', '[', ']', ',']);
    let unit = word.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    let number = &word[..word.len() - unit.len()];
    if number.is_empty() {
        return TECHNICAL.contains(&word);
    }
    if unit.is_empty() { number.contains('.') || number.len() != 4 } else { TECHNICAL.contains(&unit) }
}

/// What reading a track's language and title came to.
struct Read {
    /// The language, its region, and what the track is for.
    parts: Vec<String>,
    /// What else the title says, in the pieces it says it in.
    rest: Vec<String>,
    /// How it is stored, for tracks nothing else tells apart.
    stored: Vec<String>,
    layout: Option<String>,
}

fn layout(channels: u64) -> String {
    match channels {
        1 => "Mono".to_string(),
        2 => "Stereo".to_string(),
        6 => "5.1".to_string(),
        8 => "7.1".to_string(),
        n => format!("{n} channels"),
    }
}

fn read(track: &Track) -> Read {
    let title = track.title.as_deref().filter(|title| !signature(title)).unwrap_or("");
    // Far longer than any fits, and a title can be anything.
    let title = title.char_indices().nth(MOST).map_or(title, |(at, _)| &title[..at]);
    let said = words(title);
    let code = track.lang.as_deref().filter(|code| !matches!(*code, "und" | "mul" | "zxx" | ""));
    let tagged = code.and_then(language);
    // No language in the file, but the title is one: "Español".
    let named = tagged.map(|(name, _)| name).or_else(|| if code.is_none() { title.split_whitespace().find_map(super::names::language_named) } else { None });
    let mut parts: Vec<String> = Vec::new();
    match (named, code) {
        (Some(name), _) => parts.push(name.into()),
        (None, Some(code)) => parts.push(code.to_uppercase()),
        _ => {}
    }
    let mut known: Vec<&str> = Vec::new();
    let mut regions: Vec<&str> = tagged.and_then(|(_, region)| region).into_iter().collect();
    for (_, region, phrases) in REGIONS.iter().filter(|(language, ..)| Some(*language) == named) {
        if phrases.iter().any(|phrase| says(&said, phrase)) {
            known.extend(*phrases);
            // Hong Kong's Chinese is worth both; Spanish is from one place.
            if !regions.contains(region) && (regions.is_empty() || named == Some("Chinese")) {
                regions.push(region);
            }
        }
    }
    parts.extend(regions.iter().map(|region| region.to_string()));
    let commentary = commentary(title);
    if let Some(commentary) = commentary.clone() {
        parts.push(commentary);
    } else {
        let mut kinds: Vec<&str> = Vec::new();
        for (kind, phrases) in KINDS {
            // "No honorifics" says "honorifics" too.
            if phrases.iter().any(|phrase| says(&said, phrase)) && !(*kind == "Honorifics" && kinds.contains(&"No honorifics")) {
                kinds.push(kind);
            }
        }
        let any = |words: &[&str]| words.iter().any(|word| says(&said, word));
        if any(SIGNS) {
            kinds.push(if any(SONGS) { "Signs & songs" } else { "Signs" });
        } else if track.forced && !track.audio || any(FORCED) {
            kinds.push("Forced");
        }
        parts.extend(kinds.iter().map(|kind| kind.to_string()));
    }
    let names: Vec<String> = named.map(own_names).unwrap_or_default().iter().flat_map(|name| name.split(' ')).map(str::to_lowercase).collect();
    let known = |word: &str| {
        let kinds = KINDS.iter().flat_map(|(_, phrases)| *phrases).chain(SONGS).chain(SIGNS).chain(FORCED);
        kinds.chain(&known).any(|phrase| phrase.split(' ').any(|known| known == word)) || names.iter().any(|name| name == word)
    };
    let mut stored = Vec::new();
    let mut rest = Vec::new();
    for piece in pieces(title).into_iter().filter(|_| commentary.is_none()) {
        let mut left = Vec::new();
        for word in piece.split_whitespace() {
            let lower = word.to_lowercase();
            let bare = lower.trim_matches([',', '.', ':', ';']);
            if technical(bare) {
                stored.push(word.trim_matches([',', ';']).to_string());
            } else if FILLER.contains(&bare)
                || Some(bare) == named.map(str::to_lowercase).as_deref()
                || bare.split('/').all(known)
            {
            } else {
                left.push(SOURCES.iter().find(|(short, _)| *short == bare).map_or(word, |(_, name)| name));
            }
        }
        let left = left.join(" ");
        // "(SA)", "(MY)": a country's code beside its language.
        let country = left.chars().count() == 2 && left.chars().all(|c| c.is_ascii_uppercase());
        if !left.is_empty() && !country && !rest.contains(&left) {
            rest.push(left);
        }
    }
    Read { parts, rest, stored, layout: track.channels.filter(|_| track.audio && commentary.is_none()).map(layout) }
}

/// A title in the pieces its brackets, dashes and slashes make of it.
fn pieces(title: &str) -> Vec<String> {
    let mut title = title.to_string();
    for gap in [" / ", " - ", " — ", " – ", " || ", " | ", " · "] {
        title = title.replace(gap, "\n");
    }
    title.split(['\n', '[', ']', '(', ')', '@', ',', '（', '）', '，', '、']).map(|piece| piece.trim().to_string()).filter(|piece| !piece.is_empty()).collect()
}

/// How the tracks of one kind (all the audio, or all the subtitles) are named
/// on screen, in their order: "English  ·  5.1", "Spanish  ·  Latin America",
/// "English  ·  Signs & songs".
pub fn track_labels(tracks: &[&Track]) -> Vec<String> {
    let mut read: Vec<Read> = tracks.iter().map(|track| read(track)).collect();
    // Two that say the same so far: what else their titles say, without what
    // both do.
    for same in alike(&read, |read| read.parts.clone()) {
        let shared: Vec<String> = read[same[0]].rest.iter().filter(|piece| same.iter().all(|&index| read[index].rest.contains(piece))).cloned().collect();
        for &index in &same {
            let more: Vec<String> = read[index].rest.iter().filter(|piece| !shared.contains(piece)).cloned().collect();
            if !more.is_empty() {
                read[index].parts.push(more.join(" "));
            }
        }
    }
    for (read, track) in read.iter_mut().zip(tracks) {
        // Nothing known but the title: that, or its number.
        if read.parts.is_empty() {
            read.parts.push(if read.rest.is_empty() { format!("Track {}", track.id) } else { read.rest.join(" ") });
        }
        read.parts.extend(read.layout.clone());
    }
    for same in alike(&read, |read| read.parts.clone()) {
        let stored: Vec<String> = same.iter().map(|&index| read[index].stored.join(" ")).collect();
        let told = (0..stored.len()).all(|at| !stored[at].is_empty() && !stored[..at].contains(&stored[at]));
        for (at, &index) in same.iter().enumerate() {
            if told {
                read[index].parts.push(stored[at].clone());
            } else if at > 0 {
                read[index].parts.push(format!("{}", at + 1));
            }
        }
    }
    read.into_iter().map(|read| read.parts.join("  ·  ")).collect()
}

/// The tracks that come to the same by `by`, in groups of two and more.
fn alike(read: &[Read], by: impl Fn(&Read) -> Vec<String>) -> Vec<Vec<usize>> {
    let mut groups: Vec<(Vec<String>, Vec<usize>)> = Vec::new();
    for (index, read) in read.iter().enumerate() {
        let key = by(read);
        match groups.iter_mut().find(|(other, _)| *other == key) {
            Some((_, group)) => group.push(index),
            None => groups.push((key, vec![index])),
        }
    }
    groups.into_iter().map(|(_, group)| group).filter(|group| group.len() > 1).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(audio: bool, lang: Option<&str>, title: Option<&str>, channels: Option<u64>, forced: bool) -> Track {
        Track { id: 3, audio, title: title.map(String::from), lang: lang.map(String::from), channels, forced, selected: false }
    }

    fn sound(lang: &str, title: &str, channels: u64) -> Track {
        track(true, Some(lang), Some(title), Some(channels), false)
    }

    fn subtitles(lang: &str, title: &str) -> Track {
        track(false, Some(lang), Some(title), None, false)
    }

    fn labels(tracks: &[Track]) -> Vec<String> {
        track_labels(&tracks.iter().collect::<Vec<_>>())
    }

    fn label(track: Track) -> String {
        labels(&[track]).remove(0)
    }

    #[test]
    fn a_track_is_its_language_and_what_it_is_for() {
        assert_eq!(label(track(true, Some("eng"), None, Some(6), false)), "English  ·  5.1");
        assert_eq!(label(sound("jpn", "Stereo", 2)), "Japanese  ·  Stereo");
        assert_eq!(label(track(false, Some("eng"), Some("English [Forced]"), None, true)), "English  ·  Forced");
        assert_eq!(label(track(false, Some("und"), None, None, false)), "Track 3");
        assert_eq!(label(track(false, Some("tlh"), None, None, false)), "TLH");
        assert_eq!(label(subtitles("en-US", "English (CC)")), "English  ·  SDH");
        assert_eq!(label(subtitles("eng", "Signs & Song@EMBER")), "English  ·  Signs & songs");
        assert_eq!(label(subtitles("eng", "Forced (Signs only)")), "English  ·  Signs");
        // Middle English: how a second English track is set apart.
        assert_eq!(label(subtitles("enm", "Honorifics [MTBB]")), "English  ·  Honorifics");
        assert_eq!(label(subtitles("eng", "English (No Honorifics)")), "English  ·  No honorifics");
        // How it is stored, and who made the file, are not.
        assert_eq!(label(sound("jpn", "E-AC-3 2.0 @ 224 kb/s", 2)), "Japanese  ·  Stereo");
        assert_eq!(label(sound("eng", "Compatibility Track / Dolby Digital Audio / 5.1 / 48 kHz / 640 kbps", 6)), "English  ·  5.1");
        assert_eq!(label(sound("eng", "GalaxyTV - small excellence!", 6)), "English  ·  5.1");
        assert_eq!(label(track(true, Some("und"), Some("GPAC ISO Audio Handler"), Some(2), false)), "Track 3  ·  Stereo");
        assert_eq!(label(subtitles("eng", "Full Subtitles / English / ASS / Crunchyroll")), "English");
        // A title that is the language, in a file that does not say.
        assert_eq!(label(track(false, None, Some("Español"), None, false)), "Spanish");
        assert_eq!(label(track(false, None, Some("Fansub"), None, false)), "Fansub");
    }

    #[test]
    fn a_language_from_more_than_one_place_says_which() {
        // Tags with a region, as the streaming services' files have.
        assert_eq!(label(track(true, Some("ja-JP"), None, Some(2), false)), "Japanese  ·  Stereo");
        assert_eq!(label(track(false, Some("pt-BR"), None, None, false)), "Portuguese  ·  Brazil");
        assert_eq!(label(subtitles("es-419", "Español (Latinoamérica)")), "Spanish  ·  Latin America");
        assert_eq!(label(subtitles("spa", "Latin American (SDH)")), "Spanish  ·  Latin America  ·  SDH");
        assert_eq!(label(subtitles("spa", "European")), "Spanish  ·  Spain");
        assert_eq!(label(subtitles("por", "European")), "Portuguese  ·  Portugal");
        assert_eq!(label(subtitles("zho", "Traditional, Hong Kong")), "Chinese  ·  Traditional  ·  Hong Kong");
        assert_eq!(label(subtitles("zho", "中文（简体）")), "Chinese  ·  Simplified");
        // Where a language is only ever from is not worth saying.
        assert_eq!(label(subtitles("ces", "Czech (Czechia)")), "Czech");
        assert_eq!(label(subtitles("ind", "Indonesian (ID) [CR]")), "Indonesian");
        assert_eq!(label(subtitles("nob", "Norsk Bokmål")), "Norwegian Bokmål");
        assert_eq!(label(track(false, Some("nn"), None, None, false)), "Norwegian Nynorsk");
        assert_eq!(label(track(false, Some("fre"), Some("Français - Forcé"), None, true)), "French  ·  Forced");
    }

    #[test]
    fn a_commentary_says_whose() {
        assert_eq!(label(sound("eng", "[EN] Opus 70kbit/s Stereo || Commentary by Directors John Stevenson and Mark Osborne", 2)), "English  ·  Commentary by Directors John Stevenson and Mark Osborne");
        assert_eq!(label(sound("jpn", "Japanese — Cast Audio Commentary Stereo", 2)), "Japanese  ·  Cast Audio Commentary");
        assert_eq!(label(subtitles("eng", "English Commentary SRT")), "English  ·  Commentary");
    }

    #[test]
    fn any_title_at_all_is_read() {
        for sample in ["[EN] Opus 70kbit/s Stereo - Commentary with İpek & Émile", "中文（繁體，中國香港特別行政區）", "Signs/Songs / English @ 48 kHz"] {
            for text in crate::fuzz::texts(sample) {
                let tracks = [sound("eng", &text, 2), sound("eng", sample, 2), track(true, None, Some(&text), None, false)];
                assert!(labels(&tracks).iter().all(|label| !label.trim().is_empty()), "{text:?}");
            }
        }
    }

    #[test]
    fn tracks_that_look_the_same_say_what_else_their_titles_do() {
        assert_eq!(
            labels(&[subtitles("eng", "English [CR]"), subtitles("eng", "English [9volt]"), subtitles("eng", "English Forced [9volt]"), subtitles("ger", "German [CR]")]),
            ["English  ·  Crunchyroll", "English  ·  9volt", "English  ·  Forced", "German"]
        );
        // Not what both of them say.
        assert_eq!(
            labels(&[subtitles("eng", "English (No Honorifics) [someone]"), subtitles("eng", "English (No Honorifics, Localized) [someone]")]),
            ["English  ·  No honorifics", "English  ·  No honorifics  ·  Localized"]
        );
        // How they are stored, when that is all there is, then a number.
        assert_eq!(labels(&[subtitles("eng", "English SRT"), subtitles("eng", "English PGS")]), ["English  ·  SRT", "English  ·  PGS"]);
        assert_eq!(labels(&[subtitles("eng", ""), subtitles("eng", ""), subtitles("eng", "English")]), ["English", "English  ·  2", "English  ·  3"]);
        // The speakers they are for are enough.
        assert_eq!(labels(&[sound("jpn", "FLAC 2.0", 2), sound("jpn", "DTS 5.1", 6)]), ["Japanese  ·  Stereo", "Japanese  ·  5.1"]);
    }
}
