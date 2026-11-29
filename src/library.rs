//! What the home screen can show: the installed Steam games and a few apps.

use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::windows::Match;

/// One thing on a shelf.
#[derive(Clone)]
pub struct Item {
    pub title: String,
    /// One line under the title.
    pub line: String,
    /// Wide picture for the tile.
    pub tile: Option<PathBuf>,
    /// Large picture shown behind the screen while the item has focus.
    pub hero: Option<PathBuf>,
    /// Shell command that opens it.
    pub command: String,
    /// How to find its window once it is open.
    pub window: Option<Match>,
    /// A tile added because the game is running, removed when it closes.
    pub is_running_game: bool,
}

pub struct Shelf {
    pub name: &'static str,
    pub items: Vec<Item>,
}

pub fn shelves() -> Vec<Shelf> {
    let mut apps = apps();
    // Games live in Steam Big Picture. The Steam tile borrows a picture from
    // an installed game, a different one each start.
    let games = steam_games();
    if !games.is_empty() {
        let pick = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|time| time.as_secs() as usize)
            .unwrap_or(0)
            % games.len();
        apps[0].hero = games[pick].hero.clone();
        apps[0].tile = games[pick].tile.clone();
    }
    vec![Shelf { name: "Home", items: apps }]
}

fn apps() -> Vec<Item> {
    let app = |title: &str, line: &str, command: &str, window: Match| Item {
        title: title.into(),
        line: line.into(),
        tile: None,
        hero: None,
        command: command.into(),
        window: Some(window),
        is_running_game: false,
    };
    vec![
        app(
            "Steam",
            "Games, store and friends, in Big Picture",
            // A running Steam takes the link; a stopped one has to be started
            // straight into Big Picture, or it opens its desktop window.
            "if pgrep -x steam > /dev/null; then steam steam://open/bigpicture; else steam -gamepadui; fi",
            Match::titled("steamwebhelper", "Steam Big Picture Mode"),
        ),
        app(
            "Jellyfin",
            "Shows and movies on this machine",
            // Jellyfin's own client in its TV layout: moves with a controller
            // and plays through mpv.
            "jellyfin-desktop --tv --fullscreen",
            Match::app("org.jellyfin.JellyfinDesktop"),
        ),
        app(
            "Browser",
            "Chrome, for anything with a web page",
            "google-chrome-stable --start-fullscreen --ozone-platform=wayland",
            Match::app("google-chrome"),
        ),
    ]
}

/// Steam tools that are installed like games but are not games.
const NOT_GAMES: [&str; 4] = ["Proton", "Steam Linux Runtime", "Steamworks Common", "Steam Controller Configs"];

/// Installed Steam games, read from Steam's own files. No network, no Steam API.
fn steam_games() -> Vec<Item> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    let steam = home.join(".local/share/Steam");
    let art = steam.join("appcache/librarycache");

    // `libraryfolders.vdf` lists every folder games are installed in.
    let mut folders = vec![steam.clone()];
    if let Ok(text) = fs::read_to_string(steam.join("steamapps/libraryfolders.vdf")) {
        for line in text.lines() {
            if let Some(path) = vdf_value(line, "path") {
                let path = PathBuf::from(path);
                if !folders.contains(&path) {
                    folders.push(path);
                }
            }
        }
    }

    let mut games = Vec::new();
    for folder in folders {
        let Ok(entries) = fs::read_dir(folder.join("steamapps")) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !(name.starts_with("appmanifest_") && name.ends_with(".acf")) {
                continue;
            }
            let Ok(text) = fs::read_to_string(entry.path()) else { continue };
            let (mut id, mut title) = (None, None);
            for line in text.lines() {
                id = id.or_else(|| vdf_value(line, "appid"));
                title = title.or_else(|| vdf_value(line, "name"));
            }
            let (Some(id), Some(title)) = (id, title) else { continue };
            if NOT_GAMES.iter().any(|tool| title.starts_with(tool)) {
                continue;
            }
            games.push(game_item(&art, &id, title));
        }
    }
    games.sort_by_key(|game| game.title.to_lowercase());
    games
}

fn game_item(art: &Path, id: &str, title: String) -> Item {
    Item {
        line: "Installed".into(),
        // Steam names the wide picture differently from game to game.
        tile: ["header.jpg", "library_header.jpg", "library_hero.jpg"]
            .iter()
            .find_map(|name| existing(&art.join(id).join(name))),
        hero: existing(&art.join(id).join("library_hero.jpg")),
        command: format!("steam steam://rungameid/{id}"),
        window: Some(Match::app(&format!("steam_app_{id}"))),
        is_running_game: false,
        title,
    }
}

/// A tile for a Steam game that has a window open, so it can be returned to
/// or closed from the home screen. `None` for windows that are not Steam games.
pub fn running_game(window: &crate::windows::Window) -> Option<Item> {
    let id = window.app_id.strip_prefix("steam_app_")?;
    let art = PathBuf::from(std::env::var_os("HOME")?).join(".local/share/Steam/appcache/librarycache");
    let title = if window.title.is_empty() { "Game".to_string() } else { window.title.clone() };
    Some(game_item(&art, id, title))
}

/// Reads `"key"  "value"` from one line of Valve's text format.
fn vdf_value(line: &str, key: &str) -> Option<String> {
    let mut parts = line.trim().split('"');
    (parts.next()? == "" && parts.next()? == key).then_some(())?;
    parts.next()?;
    Some(parts.next()?.replace("\\\\", "\\"))
}

fn existing(path: &Path) -> Option<PathBuf> {
    path.exists().then(|| path.to_path_buf())
}
