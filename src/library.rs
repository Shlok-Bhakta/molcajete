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
    /// For apps: the app's own icon and brand colours, drawn as a banner
    /// instead of a picture.
    pub brand: Option<Brand>,
    /// Something from Jellyfin, played in mpv instead of running `command`.
    pub media: Option<crate::jellyfin::Media>,
    /// The tile that signs in to Jellyfin.
    pub connects_jellyfin: bool,
    /// The tile that opens the search page.
    pub opens_search: bool,
}

#[derive(Clone)]
pub struct Brand {
    pub icon: Option<PathBuf>,
    /// Two colours for the banner's gradient, kept dark so the panel rests.
    pub from: u32,
    pub to: u32,
}

pub struct Shelf {
    pub name: String,
    pub items: Vec<Item>,
    /// One of Jellyfin's libraries in full, rather than a short list such as
    /// Continue watching.
    pub whole_library: bool,
}

pub fn shelves() -> Vec<Shelf> {
    let mut apps = apps();
    // Games live in Steam Big Picture. Behind the Steam tile goes a picture
    // from an installed game, a different one each start.
    let games: Vec<Item> = steam_games().into_iter().filter(|game| game.hero.is_some()).collect();
    if !games.is_empty() {
        let pick = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|time| time.as_secs() as usize)
            .unwrap_or(0)
            % games.len();
        apps[0].hero = games[pick].hero.clone();
    }
    vec![Shelf { name: "Home".into(), items: apps, whole_library: false }]
}

fn apps() -> Vec<Item> {
    let app = |title: &str, line: &str, command: &str, window: Match, icon: &str, from: u32, to: u32| Item {
        title: title.into(),
        line: line.into(),
        tile: None,
        hero: None,
        command: command.into(),
        window: Some(window),
        is_running_game: false,
        brand: Some(Brand { icon: icon_path(icon), from, to }),
        media: None,
        connects_jellyfin: false,
        opens_search: false,
    };
    vec![
        app(
            "Steam",
            "Games, store and friends, in Big Picture",
            // A running Steam takes the link; a stopped one has to be started
            // straight into Big Picture, or it opens its desktop window.
            "if pgrep -x steam > /dev/null; then steam steam://open/bigpicture; else steam -gamepadui; fi",
            Match::titled("steamwebhelper", "Steam Big Picture Mode"),
            "steam",
            0x171a21,
            0x1b2838,
        ),
        app(
            "Jellyfin",
            "Shows and movies on this machine",
            // Jellyfin's own client in its TV layout: moves with a controller
            // and plays through mpv.
            "jellyfin-desktop --tv --fullscreen",
            Match::app("org.jellyfin.JellyfinDesktop"),
            "org.jellyfin.JellyfinDesktop",
            0x1d0f2a,
            0x062636,
        ),
        app(
            "Browser",
            "Chrome, for anything with a web page",
            "google-chrome-stable --start-fullscreen --ozone-platform=wayland",
            Match::app("google-chrome"),
            "google-chrome",
            0x111a2e,
            0x0f1f17,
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
            .find_map(|name| existing(&art.join(id).join(name)))
            .and_then(|path| tile_picture(&path)),
        hero: existing(&art.join(id).join("library_hero.jpg")),
        command: format!("steam steam://rungameid/{id}"),
        window: Some(Match::app(&format!("steam_app_{id}"))),
        is_running_game: false,
        brand: None,
        media: None,
        connects_jellyfin: false,
        opens_search: false,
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

/// The tile shown until the home screen is signed in to Jellyfin.
pub fn connect_jellyfin() -> Item {
    Item {
        title: "Connect Jellyfin".into(),
        line: "Show your shows and movies right here".into(),
        tile: None,
        hero: None,
        command: String::new(),
        window: None,
        is_running_game: false,
        brand: Some(Brand { icon: icon_path("org.jellyfin.JellyfinDesktop"), from: 0x1d0f2a, to: 0x062636 }),
        media: None,
        connects_jellyfin: true,
        opens_search: false,
    }
}

/// The tile that opens the search page, shown once Jellyfin is signed in.
pub fn search_tile() -> Item {
    Item {
        title: "Search".into(),
        line: "Find a show, a movie or an episode".into(),
        tile: None,
        hero: None,
        command: String::new(),
        window: None,
        is_running_game: false,
        brand: Some(Brand { icon: magnifier(), from: 0x1e1b2e, to: 0x14202e }),
        media: None,
        connects_jellyfin: false,
        opens_search: true,
    }
}

/// A magnifying glass for the Search tile, written once to the cache as an
/// SVG so it is drawn like the app icons. Thin lavender lines only.
pub fn magnifier() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("HOME")?).join(".cache/molcajete/search.svg");
    if !path.exists() {
        fs::create_dir_all(path.parent()?).ok()?;
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><g fill="none" stroke="#b4befe" stroke-width="5" stroke-linecap="round"><circle cx="27" cy="27" r="16"/><path d="M39 39 L54 54"/></g></svg>"##;
        write_atomic(&path, |temp| fs::write(temp, svg)).ok()?;
    }
    Some(path)
}

/// A shelf of things from Jellyfin.
pub fn media_shelf(shelf: crate::jellyfin::MediaShelf, whole_library: bool) -> Shelf {
    Shelf {
        whole_library,
        name: shelf.name,
        items: shelf
            .items
            .into_iter()
            .map(|media| Item {
                title: media.title.clone(),
                line: media.line.clone(),
                tile: media.tile.clone(),
                hero: media.hero.clone(),
                command: String::new(),
                window: None,
                is_running_game: false,
                brand: None,
                media: Some(media),
                connects_jellyfin: false,
                opens_search: false,
            })
            .collect(),
    }
}

/// Writes a cache file so that it appears whole or not at all: other threads
/// take a file that exists as finished. `write` fills a temporary file in the
/// same folder, which is then renamed over `path`.
pub fn write_atomic(path: &Path, write: impl FnOnce(&Path) -> std::io::Result<()>) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().ok_or(std::io::ErrorKind::InvalidInput)?.to_string_lossy();
    let temp = path.with_file_name(format!(
        ".{name}.{}-{}.part",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let written = write(&temp).and_then(|()| fs::rename(&temp, path));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

/// Saves a picture as a JPEG with `write_atomic`.
pub fn save_jpeg(picture: &image::RgbImage, path: &Path) -> std::io::Result<()> {
    write_atomic(path, |temp| picture.save_with_format(temp, image::ImageFormat::Jpeg).map_err(std::io::Error::other))
}

/// Returns a copy of a tile picture cropped to exactly 16:9 (from the middle),
/// made once and kept in `~/.cache/molcajete/tiles`. Tiles are 16:9 inside,
/// so the picture fills them exactly and all four corners round.
pub fn tile_picture(path: &Path) -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("HOME")?).join(".cache/molcajete/tiles");
    let name = path.to_string_lossy().replace('/', "_");
    let out = dir.join(format!("{name}.jpg"));
    if out.exists() {
        return Some(out);
    }
    let picture = image::open(path).ok()?;
    let (width, height) = (picture.width(), picture.height());
    let (crop_w, crop_h) = if width * 9 > height * 16 { (height * 16 / 9, height) } else { (width, width * 9 / 16) };
    if (crop_w, crop_h) == (width, height) {
        return Some(path.to_path_buf());
    }
    let cropped = picture.crop_imm((width - crop_w) / 2, (height - crop_h) / 2, crop_w, crop_h).to_rgb8();
    std::fs::create_dir_all(&dir).ok()?;
    save_jpeg(&cropped, &out).ok()?;
    Some(out)
}

/// Finds an installed app's icon in the usual icon folders, biggest first.
/// Nothing is bundled: the icon comes with the app.
fn icon_path(name: &str) -> Option<PathBuf> {
    let dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/run/current-system/sw/share:/usr/share".into());
    let sizes = ["scalable", "512x512", "256x256", "128x128"];
    for dir in dirs.split(':').filter(|dir| !dir.is_empty()) {
        for size in sizes {
            for ext in ["svg", "png"] {
                let path = PathBuf::from(dir).join(format!("icons/hicolor/{size}/apps/{name}.{ext}"));
                if path.exists() {
                    return Some(path);
                }
            }
        }
    }
    None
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_atomic_leaves_whole_files_only() {
        let dir = std::env::temp_dir().join(format!("molcajete-atomic-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("picture.jpg");

        // A write that fails halfway leaves neither the file nor its part.
        let failed = write_atomic(&path, |temp| {
            fs::write(temp, b"half")?;
            Err(std::io::Error::other("connection dropped"))
        });
        assert!(failed.is_err());
        assert!(!path.exists());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

        // While a write runs, the file does not exist yet.
        write_atomic(&path, |temp| {
            assert!(!path.exists());
            fs::write(temp, b"whole")
        })
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"whole");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        // A JPEG saved this way decodes.
        let jpeg = dir.join("tile.jpg");
        save_jpeg(&image::RgbImage::new(16, 9), &jpeg).unwrap();
        assert_eq!(image::open(&jpeg).unwrap().width(), 16);
        fs::remove_dir_all(&dir).unwrap();
    }
}
