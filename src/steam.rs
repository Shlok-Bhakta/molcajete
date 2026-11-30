//! Steam's own files, read straight from disk: which games are installed,
//! when each was last played and for how long, and what Steam is downloading.
//! No network and no Steam API, so it works offline and while Steam is closed.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

/// One block of Valve's text format (`.vdf` and `.acf` files): `"key" "value"`
/// pairs and `"key" { ... }` blocks, in the order the file has them.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Vdf(Vec<(String, Value)>);

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Text(String),
    Block(Vdf),
}

impl Vdf {
    /// Reads as much as makes sense. A file Steam is halfway through writing
    /// just comes out shorter.
    pub fn parse(text: &str) -> Vdf {
        block(&mut Tokens(text.chars().peekable()))
    }

    /// The first entry called `key`. Case is ignored: Steam writes "apps" in
    /// one place and "Apps" in another.
    fn get(&self, key: &str) -> Option<&Value> {
        self.0.iter().find(|(name, _)| name.eq_ignore_ascii_case(key)).map(|(_, value)| value)
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            Value::Text(text) => Some(text),
            Value::Block(_) => None,
        }
    }

    /// A number, or 0 when it is missing or not a number.
    pub fn number(&self, key: &str) -> u64 {
        self.text(key).and_then(|text| text.trim().parse().ok()).unwrap_or(0)
    }

    pub fn block(&self, key: &str) -> Option<&Vdf> {
        match self.get(key)? {
            Value::Block(block) => Some(block),
            Value::Text(_) => None,
        }
    }

    /// Follows `keys` down through nested blocks.
    pub fn at(&self, keys: &[&str]) -> Option<&Vdf> {
        keys.iter().try_fold(self, |block, key| block.block(key))
    }

    /// Every block inside this one, with its name.
    pub fn blocks(&self) -> impl Iterator<Item = (&str, &Vdf)> {
        self.0.iter().filter_map(|(name, value)| match value {
            Value::Block(block) => Some((name.as_str(), block)),
            Value::Text(_) => None,
        })
    }
}

enum Token {
    Text(String),
    Open,
    Close,
}

struct Tokens<'a>(std::iter::Peekable<std::str::Chars<'a>>);

impl Iterator for Tokens<'_> {
    type Item = Token;

    fn next(&mut self) -> Option<Token> {
        loop {
            match self.0.next()? {
                c if c.is_whitespace() => {}
                '{' => return Some(Token::Open),
                '}' => return Some(Token::Close),
                // A comment runs to the end of the line.
                '/' if self.0.peek() == Some(&'/') => {
                    for c in self.0.by_ref() {
                        if c == '\n' {
                            break;
                        }
                    }
                }
                '"' => {
                    let mut text = String::new();
                    while let Some(c) = self.0.next() {
                        match c {
                            '"' => break,
                            '\\' => match self.0.next() {
                                Some('n') => text.push('\n'),
                                Some('t') => text.push('\t'),
                                Some(other) => text.push(other),
                                None => break,
                            },
                            c => text.push(c),
                        }
                    }
                    return Some(Token::Text(text));
                }
                first => {
                    let mut text = first.to_string();
                    while let Some(&c) = self.0.peek() {
                        if c.is_whitespace() || c == '{' || c == '}' || c == '"' {
                            break;
                        }
                        text.push(c);
                        self.0.next();
                    }
                    // `[$WIN32]` and the like say which systems an entry is
                    // for; they are not keys or values.
                    if !(text.starts_with('[') && text.ends_with(']')) {
                        return Some(Token::Text(text));
                    }
                }
            }
        }
    }
}

fn block(tokens: &mut Tokens) -> Vdf {
    let mut entries = Vec::new();
    while let Some(token) = tokens.next() {
        let Token::Text(key) = token else {
            // A closing brace ends this block; a stray opening one is skipped
            // with everything inside it.
            if matches!(token, Token::Open) {
                block(tokens);
                continue;
            }
            break;
        };
        match tokens.next() {
            Some(Token::Text(value)) => entries.push((key, Value::Text(value))),
            Some(Token::Open) => entries.push((key, Value::Block(block(tokens)))),
            Some(Token::Close) | None => break,
        }
    }
    Vdf(entries)
}

/// Steam tools that are installed like games but are not games.
const NOT_GAMES: [&str; 5] = ["Proton", "Steam Linux Runtime", "Steamworks", "Steam Controller Configs", "SteamVR"];

/// Bits of a manifest's `StateFlags`.
const UPDATE_REQUIRED: u64 = 2;
const INSTALLED: u64 = 4;
const UPDATE_PAUSED: u64 = 512;
/// Any of these means Steam is working on the game right now: update
/// running or started, reconfiguring, validating, adding files,
/// preallocating, downloading, staging or committing.
const BUSY: u64 = 256 | 1024 | 65_536 | 131_072 | 262_144 | 524_288 | 1_048_576 | 2_097_152 | 4_194_304;

/// One installed (or installing) Steam game.
#[derive(Debug, Clone, PartialEq)]
pub struct Game {
    pub id: String,
    pub name: String,
    /// Whether it can be played: fully installed, maybe with an update waiting.
    pub installed: bool,
    /// When it was last played, in seconds since 1970; 0 if never.
    pub last_played: u64,
    /// Minutes played in all.
    pub minutes: u64,
    pub download: Download,
}

/// How far a download or update has got. Steam fetches compressed chunks
/// (downloading) and writes them out into the game's files (staging), both
/// at once, so the two together say how far along it is.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Bytes {
    pub downloaded: u64,
    pub to_download: u64,
    pub staged: u64,
    pub to_stage: u64,
}

impl Bytes {
    /// 0 to 1.
    pub fn fraction(&self) -> f32 {
        let total = self.to_download + self.to_stage;
        if total == 0 { 0. } else { ((self.downloaded + self.staged) as f32 / total as f32).min(1.) }
    }

    /// Whether there is still something to fetch, as against writing out.
    fn fetching(&self) -> bool {
        self.downloaded < self.to_download
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub enum Download {
    /// Up to date, nothing to do.
    #[default]
    None,
    /// Steam knows of an update but has not started on it. Its size.
    Waiting(u64),
    /// Downloading or installing now.
    Running(Bytes),
    Paused(Bytes),
}

impl Download {
    /// From a manifest's `StateFlags` and byte counts. The byte counts stay
    /// behind after an update ends, so they only count while the flags say
    /// something is going on.
    pub fn from_flags(flags: u64, bytes: Bytes) -> Download {
        if flags & UPDATE_PAUSED != 0 {
            Download::Paused(bytes)
        } else if flags & BUSY != 0 {
            Download::Running(bytes)
        } else if flags & UPDATE_REQUIRED != 0 {
            Download::Waiting(bytes.to_download)
        } else {
            Download::None
        }
    }

    pub fn running(&self) -> bool {
        matches!(self, Download::Running(_))
    }

    /// How full its bar is, for a download that has started.
    pub fn bar(&self) -> Option<f32> {
        match self {
            Download::Running(bytes) | Download::Paused(bytes) => Some(bytes.fraction()),
            _ => None,
        }
    }
}

impl Game {
    /// What Steam is doing with it, as a line under its title:
    /// "Updating  ·  340 MB of 1.2 GB". `None` when it is up to date.
    pub fn download_line(&self) -> Option<String> {
        let verb = if self.installed { "Updating" } else { "Downloading" };
        Some(match self.download {
            Download::None => return None,
            Download::Waiting(0) => "Update ready".into(),
            Download::Waiting(size) => format!("Update ready  ·  {}", bytes_text(size)),
            Download::Running(bytes) if bytes.fetching() => {
                format!("{verb}  ·  {} of {}", bytes_text(bytes.downloaded), bytes_text(bytes.to_download))
            }
            Download::Running(bytes) => format!("Installing  ·  {}%", (bytes.fraction() * 100.) as u32),
            Download::Paused(bytes) if bytes.fetching() => {
                format!("Paused  ·  {} of {}", bytes_text(bytes.downloaded), bytes_text(bytes.to_download))
            }
            Download::Paused(bytes) => format!("Paused  ·  {}%", (bytes.fraction() * 100.) as u32),
        })
    }

    /// When it was last played and for how long, given how many days ago
    /// that was: "Played 2 days ago  ·  115 h".
    pub fn played_line(&self, days_ago: i64) -> String {
        if self.last_played == 0 {
            return "Not played yet".into();
        }
        let when = match days_ago {
            ..=0 => "today".to_string(),
            1 => "yesterday".into(),
            2..=6 => format!("{days_ago} days ago"),
            7..=13 => "last week".into(),
            14..=59 => format!("{} weeks ago", days_ago / 7),
            60..=364 => format!("{} months ago", days_ago / 30),
            365..=729 => "a year ago".into(),
            _ => format!("{} years ago", days_ago / 365),
        };
        match self.minutes {
            0 => format!("Played {when}"),
            1..=59 => format!("Played {when}  ·  {} min", self.minutes),
            _ => format!("Played {when}  ·  {} h", self.minutes / 60),
        }
    }
}

/// "340 MB", "1.2 GB": decimal units, like Steam's own downloads page.
pub fn bytes_text(bytes: u64) -> String {
    const MB: f64 = 1e6;
    const GB: f64 = 1e9;
    let bytes = bytes as f64;
    if bytes >= 100. * GB {
        format!("{:.0} GB", bytes / GB)
    } else if bytes >= GB {
        format!("{:.1} GB", bytes / GB)
    } else if bytes >= 10. * MB || bytes == 0. {
        format!("{:.0} MB", bytes / MB)
    } else {
        format!("{:.1} MB", bytes / MB)
    }
}

/// Steam's folder. Its usual place, or where the `~/.steam/steam` link points.
/// `MOLCAJETE_STEAM_ROOT` points a test copy at a made-up one instead, so
/// downloads can be tried out without touching Steam.
pub fn root() -> Option<PathBuf> {
    if let Some(root) = std::env::var_os("MOLCAJETE_STEAM_ROOT").filter(|root| !root.is_empty()) {
        return Some(PathBuf::from(root));
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    [home.join(".local/share/Steam"), home.join(".steam/steam")].into_iter().find(|path| path.join("steamapps").is_dir())
}

/// Steam's download log. Steam writes to it whenever a download starts,
/// moves on or ends, so a change to it is the moment to look again.
pub fn content_log() -> Option<PathBuf> {
    Some(root()?.join("logs/content_log.txt"))
}

/// The game's picture called `name` ("header.jpg", "library_hero.jpg").
pub fn art(id: &str, name: &str) -> Option<PathBuf> {
    art_in(&root()?.join("appcache/librarycache"), id, name)
}

/// `art`, in the library cache folder `cache`. Newer Steam keeps some
/// pictures one folder deeper, under a folder named by a hash; older Steam
/// kept them all in one folder as `<id>_<name>`.
fn art_in(cache: &Path, id: &str, name: &str) -> Option<PathBuf> {
    let own = cache.join(id);
    let direct = [own.join(name), cache.join(format!("{id}_{name}"))];
    if let Some(found) = direct.into_iter().find(|path| path.is_file()) {
        return Some(found);
    }
    let mut deeper: Vec<PathBuf> = fs::read_dir(&own)
        .ok()?
        .flatten()
        .map(|entry| entry.path().join(name))
        .filter(|path| path.is_file())
        .collect();
    deeper.sort();
    deeper.into_iter().next()
}

/// Where logos fetched from Steam's store are kept.
fn fetched_logos() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache/molcajete/steam-logos"))
}

/// The game's own title logo: Steam's copy in its library cache, or else
/// one `fetch_logo` fetched from Steam's store earlier.
pub fn logo(id: &str) -> Option<PathBuf> {
    logo_in(&root()?.join("appcache/librarycache"), fetched_logos().as_deref(), id)
}

fn logo_in(cache: &Path, fetched: Option<&Path>, id: &str) -> Option<PathBuf> {
    art_in(cache, id, "logo.png").or_else(|| fetched.map(|dir| dir.join(format!("{id}.png"))).filter(|path| path.is_file()))
}

/// Where Steam's store keeps a game's logo, tried in turn.
const LOGO_URLS: [&str; 2] = [
    "https://cdn.cloudflare.steamstatic.com/steam/apps/{id}/logo.png",
    "https://shared.steamstatic.com/store_item_assets/steam/apps/{id}/logo.png",
];

/// A game the store had no logo for is asked about again after this long.
const NO_LOGO_FOR: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 60 * 60);

/// Fetches game `id`'s logo from Steam's store when Steam has none of its
/// own, into `~/.cache/molcajete/steam-logos`. Asks once per game per run,
/// and when the store has none, not again for a week. Says whether it saved
/// one, or `None` when the store could not be reached, to try again later.
/// Call it off the interface thread.
pub fn fetch_logo(id: &str) -> Option<bool> {
    use std::{
        collections::HashSet,
        sync::Mutex,
        time::{Duration, SystemTime},
    };
    static ANSWERED: Mutex<Option<HashSet<String>>> = Mutex::new(None);
    let answered = |id: &str| {
        if let Ok(mut answered) = ANSWERED.lock() {
            answered.get_or_insert_with(HashSet::new).insert(id.to_string());
        }
    };
    // Only plain app ids go into a web address or a file name.
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) || logo(id).is_some() {
        return Some(false);
    }
    if ANSWERED.lock().ok().is_none_or(|answered| answered.as_ref().is_some_and(|answered| answered.contains(id))) {
        return Some(false);
    }
    let dir = fetched_logos()?;
    let none = dir.join(format!("{id}.none"));
    let checked = fs::metadata(&none).and_then(|meta| meta.modified()).ok();
    if checked.is_some_and(|at| SystemTime::now().duration_since(at).is_ok_and(|age| age < NO_LOGO_FOR)) {
        answered(id);
        return Some(false);
    }
    let mut reached = true;
    for url in LOGO_URLS {
        let reply = ureq::get(url.replace("{id}", id)).config().timeout_global(Some(Duration::from_secs(10))).build().call();
        match reply {
            Ok(mut reply) => {
                let Ok(bytes) = reply.body_mut().with_config().limit(8 * 1024 * 1024).read_to_vec() else {
                    reached = false;
                    continue;
                };
                if image::guess_format(&bytes).ok() != Some(image::ImageFormat::Png) {
                    continue;
                }
                let path = dir.join(format!("{id}.png"));
                let saved = fs::create_dir_all(&dir).and_then(|()| crate::library::write_atomic(&path, |temp| fs::write(temp, &bytes)));
                answered(id);
                return Some(saved.is_ok());
            }
            // The store answered: it has no logo there.
            Err(ureq::Error::StatusCode(_)) => {}
            // No answer (offline, say).
            Err(_) => reached = false,
        }
    }
    if !reached {
        return None;
    }
    let _ = fs::create_dir_all(&dir).and_then(|()| fs::write(&none, ""));
    answered(id);
    Some(false)
}

/// Every installed or installing game in every library folder, tools left out.
pub fn games() -> Vec<Game> {
    let Some(root) = root() else { return Vec::new() };
    let folders = fs::read_to_string(root.join("steamapps/libraryfolders.vdf"))
        .map(|text| library_folders(&Vdf::parse(&text)))
        .unwrap_or_default();
    let played = newest_local_config(&root)
        .and_then(|path| fs::read_to_string(path).ok())
        .map(|text| play_times(&Vdf::parse(&text)))
        .unwrap_or_default();

    let mut games: Vec<Game> = Vec::new();
    for folder in std::iter::once(root.clone()).chain(folders) {
        let Ok(entries) = fs::read_dir(folder.join("steamapps")) else { continue };
        for entry in entries.flatten() {
            let file = entry.file_name();
            let file = file.to_string_lossy();
            if !(file.starts_with("appmanifest_") && file.ends_with(".acf")) {
                continue;
            }
            let Ok(text) = fs::read_to_string(entry.path()) else { continue };
            let Some(mut game) = manifest_game(&Vdf::parse(&text)) else { continue };
            if games.iter().any(|other| other.id == game.id) {
                continue;
            }
            if let Some(&(last, minutes)) = played.get(&game.id) {
                game.last_played = game.last_played.max(last);
                game.minutes = minutes;
            }
            games.push(game);
        }
    }
    games.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.id.cmp(&b.id)));
    games
}

/// The folders listed in `libraryfolders.vdf`.
pub fn library_folders(vdf: &Vdf) -> Vec<PathBuf> {
    let Some(list) = vdf.block("libraryfolders") else { return Vec::new() };
    let mut folders: Vec<PathBuf> = Vec::new();
    for (_, folder) in list.blocks() {
        if let Some(path) = folder.text("path").map(PathBuf::from)
            && !folders.contains(&path)
        {
            folders.push(path);
        }
    }
    folders
}

/// A game from its `appmanifest_<id>.acf`, or `None` for tools, runtimes
/// and games that are neither installed nor on their way.
fn manifest_game(vdf: &Vdf) -> Option<Game> {
    let app = vdf.block("AppState")?;
    let id = app.text("appid")?.to_string();
    let name = app.text("name").filter(|name| !name.is_empty())?.to_string();
    if NOT_GAMES.iter().any(|tool| name.starts_with(tool)) {
        return None;
    }
    let flags = app.number("StateFlags");
    let bytes = Bytes {
        downloaded: app.number("BytesDownloaded"),
        to_download: app.number("BytesToDownload"),
        staged: app.number("BytesStaged"),
        to_stage: app.number("BytesToStage"),
    };
    let game = Game {
        id,
        name,
        installed: flags & INSTALLED != 0,
        last_played: app.number("LastPlayed"),
        minutes: 0,
        download: Download::from_flags(flags, bytes),
    };
    (game.installed || game.download != Download::None).then_some(game)
}

/// When each game was last played and minutes played in all, by app id,
/// from a user's `localconfig.vdf`.
fn play_times(vdf: &Vdf) -> HashMap<String, (u64, u64)> {
    let Some(apps) = vdf.at(&["UserLocalConfigStore", "Software", "Valve", "Steam", "apps"]) else {
        return HashMap::new();
    };
    apps.blocks().map(|(id, app)| (id.to_string(), (app.number("LastPlayed"), app.number("Playtime")))).collect()
}

/// The `localconfig.vdf` of whoever used Steam last on this machine: Steam
/// writes it as it runs, so the newest is the signed-in user's.
fn newest_local_config(root: &Path) -> Option<PathBuf> {
    fs::read_dir(root.join("userdata"))
        .ok()?
        .flatten()
        .map(|user| user.path().join("config/localconfig.vdf"))
        .filter_map(|path| Some((fs::metadata(&path).ok()?.modified().ok()?, path)))
        .max()
        .map(|(_, path)| path)
}

/// The local calendar day `seconds` after 1970 falls on, counted from then.
/// Two of these subtract to "days ago" the way a person counts them.
pub fn local_day(seconds: u64) -> i64 {
    let time = seconds as libc::time_t;
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    // Safe: localtime_r only writes the `tm` it is given.
    let offset = if unsafe { libc::localtime_r(&time, &mut local) }.is_null() { 0 } else { local.tm_gmtoff };
    (seconds as i64 + offset as i64).div_euclid(86_400)
}

/// Seconds since 1970, now.
pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|time| time.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Shaped like the real files on the TV machine, trimmed.
    const MANIFEST: &str = r#""AppState"
{
	"appid"		"1127500"
	"universe"		"1"
	"name"		"Mini Motorways"
	"StateFlags"		"6"
	"installdir"		"Mini Motorways"
	"LastUpdated"		"1751598949"
	"LastPlayed"		"1751678293"
	"SizeOnDisk"		"213030836"
	"BytesToDownload"		"68003753"
	"BytesDownloaded"		"0"
	"BytesToStage"		"0"
	"BytesStaged"		"0"
	"InstalledDepots"
	{
		"1127501"
		{
			"manifest"		"68192256756138572"
			"size"		"213030836"
		}
	}
	"UserConfig"
	{
		"language"		"english"
	}
}
"#;

    const LIBRARY_FOLDERS: &str = r#""libraryfolders"
{
	"0"
	{
		"path"		"/home/shlok/.local/share/Steam"
		"label"		""
		"apps"
		{
			"228980"		"428214602"
		}
	}
	"1"
	{
		"path"		"/home/shlok/Games"
		"label"		""
		"totalsize"		"988620103680"
		"apps"
		{
			"1145360"		"11899644249"
			"504230"		"1164449173"
		}
	}
}
"#;

    const LOCAL_CONFIG: &str = r#""UserLocalConfigStore"
{
	"Software"
	{
		"Valve"
		{
			"Steam"
			{
				"apps"
				{
					"7"
					{
						"cloud"
						{
							"last_sync_state"		"synchronized"
						}
					}
					"105600"
					{
						"LastPlayed"		"1795933446"
						"Playtime"		"6916"
						"PlaytimeDisconnected"		"774"
					}
					"1127500"
					{
						"LastPlayed"		"1751678293"
						"Playtime"		"42"
					}
				}
			}
		}
	}
}
"#;

    fn manifest(name: &str, flags: u64, bytes: [u64; 4]) -> String {
        format!(
            "\"AppState\"\n{{\n\t\"appid\"\t\t\"1\"\n\t\"name\"\t\t\"{name}\"\n\t\"StateFlags\"\t\t\"{flags}\"\n\t\"BytesToDownload\"\t\t\"{}\"\n\t\"BytesDownloaded\"\t\t\"{}\"\n\t\"BytesToStage\"\t\t\"{}\"\n\t\"BytesStaged\"\t\t\"{}\"\n}}\n",
            bytes[0], bytes[1], bytes[2], bytes[3]
        )
    }

    #[test]
    fn reads_a_manifest() {
        let game = manifest_game(&Vdf::parse(MANIFEST)).unwrap();
        assert_eq!(game.id, "1127500");
        assert_eq!(game.name, "Mini Motorways");
        assert!(game.installed);
        assert_eq!(game.last_played, 1_751_678_293);
        // StateFlags 6: installed, with an update Steam has not started.
        assert_eq!(game.download, Download::Waiting(68_003_753));
        assert_eq!(game.download_line().as_deref(), Some("Update ready  ·  68 MB"));
        // Blocks inside are read too.
        let depots = Vdf::parse(MANIFEST);
        assert_eq!(depots.at(&["AppState", "InstalledDepots", "1127501"]).unwrap().number("size"), 213_030_836);
    }

    #[test]
    fn reads_state_flags() {
        let game = |flags, bytes| manifest_game(&Vdf::parse(&manifest("Hades", flags, bytes)));
        // Installed, with byte counts left over from the last update: done.
        let done = game(4, [1_785_184, 1_785_184, 2_259_960, 2_259_960]).unwrap();
        assert_eq!(done.download, Download::None);
        assert_eq!(done.download_line(), None);

        // Installed and updating (1030): partly downloaded.
        let updating = game(1030, [1_200_000_000, 340_000_000, 0, 0]).unwrap();
        assert!(updating.download.running());
        assert_eq!(updating.download_line().as_deref(), Some("Updating  ·  340 MB of 1.2 GB"));

        // A first download (1026): not playable yet, but listed.
        let new = game(1026, [2_360_647_536, 0, 5_859_517_331, 0]).unwrap();
        assert!(!new.installed);
        assert_eq!(new.download_line().as_deref(), Some("Downloading  ·  0 MB of 2.4 GB"));
        assert_eq!(new.download.bar(), Some(0.));

        // Everything fetched, still being written out.
        let staging = game(1030, [100, 100, 300, 200]).unwrap();
        assert_eq!(staging.download_line().as_deref(), Some("Installing  ·  75%"));
        assert_eq!(staging.download.bar(), Some(0.75));

        // Paused (512 on top of the rest).
        let paused = game(1542, [1_000_000_000, 500_000_000, 0, 0]).unwrap();
        assert_eq!(paused.download, Download::Paused(Bytes { downloaded: 500_000_000, to_download: 1_000_000_000, staged: 0, to_stage: 0 }));
        assert_eq!(paused.download_line().as_deref(), Some("Paused  ·  500 MB of 1.0 GB"));

        // Uninstalled (1) and doing nothing: not a game here.
        assert!(game(1, [0; 4]).is_none());
    }

    #[test]
    fn leaves_out_tools() {
        for tool in ["Proton Experimental", "Proton 11.0", "Steam Linux Runtime 3.0 (sniper)", "Steamworks Common Redistributables"] {
            assert!(manifest_game(&Vdf::parse(&manifest(tool, 4, [0; 4]))).is_none(), "{tool}");
        }
        assert!(manifest_game(&Vdf::parse(&manifest("Celeste", 4, [0; 4]))).is_some());
    }

    #[test]
    fn reads_library_folders() {
        let folders = library_folders(&Vdf::parse(LIBRARY_FOLDERS));
        assert_eq!(folders, [PathBuf::from("/home/shlok/.local/share/Steam"), PathBuf::from("/home/shlok/Games")]);
    }

    #[test]
    fn reads_play_times() {
        let played = play_times(&Vdf::parse(LOCAL_CONFIG));
        assert_eq!(played.get("105600"), Some(&(1_795_933_446, 6916)));
        assert_eq!(played.get("1127500"), Some(&(1_751_678_293, 42)));
        // An app with only cloud settings was never played.
        assert_eq!(played.get("7"), Some(&(0, 0)));
    }

    #[test]
    fn reads_odd_text() {
        // Escapes, comments, unquoted words and platform tags.
        let vdf = Vdf::parse("// made by hand\n\"a\" { \"path\" \"C:\\\\Games\\\\Steam\" \"quote\" \"say \\\"hi\\\"\" key value [$WIN32] }");
        let a = vdf.block("A").unwrap();
        assert_eq!(a.text("path"), Some("C:\\Games\\Steam"));
        assert_eq!(a.text("quote"), Some("say \"hi\""));
        assert_eq!(a.text("key"), Some("value"));
        // A file cut off halfway gives what was there.
        let cut = Vdf::parse(&MANIFEST[..MANIFEST.find("SizeOnDisk").unwrap()]);
        assert_eq!(cut.block("AppState").unwrap().text("name"), Some("Mini Motorways"));
        assert_eq!(Vdf::parse(""), Vdf::default());
    }

    #[test]
    fn says_when_it_was_played() {
        let mut game = manifest_game(&Vdf::parse(MANIFEST)).unwrap();
        game.minutes = 6916;
        assert_eq!(game.played_line(0), "Played today  ·  115 h");
        assert_eq!(game.played_line(2), "Played 2 days ago  ·  115 h");
        assert_eq!(game.played_line(9), "Played last week  ·  115 h");
        assert_eq!(game.played_line(20), "Played 2 weeks ago  ·  115 h");
        assert_eq!(game.played_line(150), "Played 5 months ago  ·  115 h");
        assert_eq!(game.played_line(800), "Played 2 years ago  ·  115 h");
        game.minutes = 42;
        assert_eq!(game.played_line(1), "Played yesterday  ·  42 min");
        game.last_played = 0;
        assert_eq!(game.played_line(0), "Not played yet");
    }

    #[test]
    fn sizes_read_like_steam() {
        assert_eq!(bytes_text(340_000_000), "340 MB");
        assert_eq!(bytes_text(4_348_569_245), "4.3 GB");
        assert_eq!(bytes_text(1_785_184), "1.8 MB");
        assert_eq!(bytes_text(120_000_000_000), "120 GB");
    }

    #[test]
    fn finds_the_logo_wherever_steam_keeps_it() {
        let dir = std::env::temp_dir().join(format!("molcajete-logos-{}", std::process::id()));
        let (cache, fetched) = (dir.join("librarycache"), dir.join("steam-logos"));
        let put = |path: PathBuf| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"png").unwrap();
            path
        };
        // Steam of 2024 on: in the game's own folder, or one deeper under a hash.
        let own = put(cache.join("105600/logo.png"));
        let deeper = put(cache.join("3405340/2c685b11/logo.png"));
        put(cache.join("3405340/4baa233e/library_hero.jpg"));
        // Older Steam: all in one folder.
        let old = put(cache.join("287980_logo.png"));
        // Only the store has one.
        fs::create_dir_all(cache.join("504230")).unwrap();
        let store = put(fetched.join("504230.png"));
        // Steam's copy comes before the store's.
        put(fetched.join("105600.png"));

        let logo = |id: &str| logo_in(&cache, Some(&fetched), id);
        assert_eq!(logo("105600"), Some(own));
        assert_eq!(logo("3405340"), Some(deeper));
        assert_eq!(logo("287980"), Some(old));
        assert_eq!(logo("504230"), Some(store));
        assert_eq!(logo("391540"), None);
        assert_eq!(logo_in(&cache, None, "504230"), None);
        fs::remove_dir_all(&dir).unwrap();
    }
}
