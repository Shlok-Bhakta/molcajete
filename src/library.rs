//! What the home screen can show: the installed Steam games and the apps.

use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::{steam, windows::Match};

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
    /// The tile at the front of a shelf that opens the search of that
    /// shelf's kind ("Search Games").
    pub opens_search: bool,
    /// The tile that opens the All apps page.
    pub opens_apps: bool,
    /// The tile that opens the Settings page, always the last on Home.
    pub opens_settings: bool,
    /// The tile that opens the Downloads page (src/requests).
    pub opens_requests: bool,
    /// The tile that opens the Add page: finding shows and movies to stream
    /// or download (search.rs, `Scope::Add`).
    pub opens_add: bool,
    /// For Steam games: what Steam's files say about it, for the download
    /// bar on its tile.
    pub game: Option<steam::Game>,
    /// A show or movie that is not in the library: A opens its page to
    /// stream or ask for it (search's "Not in your library").
    pub request: Option<Box<crate::requests::api::Found>>,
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
    pub kind: Kind,
    /// For a Jellyfin library shelf, the library's id: its search looks in
    /// that library alone.
    pub library: Option<String>,
}

/// What a shelf holds. Shelves are kept in this order, so each source of
/// shelves can replace its own without moving anyone else's.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Kind {
    /// The apps, and running games in front of them.
    Home,
    /// Jump back in and Downloads, from Steam's files.
    Games,
    /// Jellyfin's short lists: Continue watching and the rest.
    Lists,
    /// One of Jellyfin's libraries in full.
    Library,
    /// Every installed game, after the Jellyfin libraries as one more.
    GameLibrary,
}

pub fn shelves() -> Vec<Shelf> {
    let games = steam::games();
    let mut apps = apps();
    // A few installed players, games and web apps follow the ones above;
    // the All apps tile has every app.
    let front = installed_apps()
        .into_iter()
        .filter(|(app, _)| app.categories.iter().any(|category| FRONT_ROW.contains(&category.as_str())));
    apps.extend(front.take(ROW_APPS).map(|(_, item)| item));
    // Behind the Steam tile goes a picture from an installed game, a
    // different one each start.
    let heroes: Vec<PathBuf> = games.iter().filter(|game| game.installed).filter_map(|game| steam::art(&game.id, "library_hero.jpg")).collect();
    if !heroes.is_empty() {
        apps[0].hero = Some(heroes[steam::now() as usize % heroes.len()].clone());
    }
    // As changed since with X's menu.
    let mut apps = crate::settings::prefs::load().row.row(apps, all_apps);
    apps.push(all_apps_tile());
    // Only in a session that can switch to one.
    if crate::home::desktop::offered() {
        apps.push(desktop_tile());
    }
    apps.push(add_tile());
    // The game shelves come a moment later from the home screen's watcher
    // (home/games.rs), which may first have tile pictures to make.
    apps.push(requests_tile());
    apps.push(settings_tile());
    vec![Shelf { name: "Home".into(), items: apps, kind: Kind::Home, library: None }]
}

/// How many of the installed apps get a tile on the Home row.
const ROW_APPS: usize = 4;
/// The kinds of installed app that get a tile on the row by themselves.
/// Anything else (a tool for a mouse or a headset, say) is only under All
/// apps, until it is put on (home/on_row.rs).
const FRONT_ROW: &[&str] = &["AudioVideo", "Video", "Audio", "Game", "Network"];

/// Every app that can be opened from here, A to Z, for the All apps page:
/// the ones the Home row always has and the installed ones.
pub fn all_apps() -> Vec<Item> {
    let mut all: Vec<Item> = apps().into_iter().chain(installed_apps().into_iter().map(|(_, item)| item)).collect();
    all.sort_by_key(|item| item.title.to_lowercase());
    all
}

/// The installed apps (apps.rs), less the ones the row has its own tiles
/// for, as tiles.
fn installed_apps() -> Vec<(crate::apps::App, Item)> {
    let dirs = crate::apps::data_dirs();
    crate::apps::installed(&dirs)
        .into_iter()
        .filter(|app| !CURATED_IDS.contains(&app.id.as_str()))
        .map(|app| {
            let (from, to) = colours_for(&app.name);
            let item = Item {
                title: app.name.clone(),
                line: if app.about.is_empty() { "An app on this machine".into() } else { app.about.clone() },
                tile: None,
                hero: None,
                command: app.command.clone(),
                window: Some(Match::app(&app.app_id)),
                is_running_game: false,
                brand: Some(Brand { icon: app.icon.as_deref().and_then(|icon| crate::apps::icon(icon, &dirs)), from, to }),
                media: None,
                connects_jellyfin: false,
                opens_search: false,
                opens_apps: false,
                opens_settings: false,
        opens_requests: false,
        opens_add: false,
        request: None,
                game: None,
            };
            (app, item)
        })
        .collect()
}

/// The desktop files of the apps with tiles of their own in `apps`, and of
/// the home screen itself.
const CURATED_IDS: &[&str] = &["steam", "org.jellyfin.JellyfinDesktop", "google-chrome", "com.google.Chrome", "molcajete"];

/// Two dark colours for an app's banner, the same every time for one name,
/// so apps without colours of their own still look apart.
fn colours_for(name: &str) -> (u32, u32) {
    let hash = name.bytes().fold(2166136261u32, |hash, byte| (hash ^ byte as u32).wrapping_mul(16777619));
    let hue = (hash % 360) as f32;
    (hsl(hue, 0.35, 0.09), hsl((hue + 40.) % 360., 0.35, 0.12))
}

/// An HSL colour (hue in degrees, the rest 0 to 1) as 0xRRGGBB.
fn hsl(hue: f32, saturation: f32, lightness: f32) -> u32 {
    let chroma = (1. - (2. * lightness - 1.).abs()) * saturation;
    let x = chroma * (1. - ((hue / 60.) % 2. - 1.).abs());
    let (r, g, b) = match hue as u32 / 60 {
        0 => (chroma, x, 0.),
        1 => (x, chroma, 0.),
        2 => (0., chroma, x),
        3 => (0., x, chroma),
        4 => (x, 0., chroma),
        _ => (chroma, 0., x),
    };
    let m = lightness - chroma / 2.;
    let byte = |value: f32| ((value + m).clamp(0., 1.) * 255.).round() as u32;
    byte(r) << 16 | byte(g) << 8 | byte(b)
}

/// Adds a tile to the Home shelf, before the Requests and Settings tiles,
/// which stay last.
pub fn add_to_home(items: &mut Vec<Item>, item: Item) {
    let at = items.iter().position(|item| item.opens_requests || item.opens_settings).unwrap_or(items.len());
    items.insert(at, item);
}

/// How many games Jump back in shows, as on a console's home screen: the
/// rest are in the Games shelf.
const RECENT_GAMES: usize = 10;

/// The shelves made from Steam's files, as of `now` (seconds since 1970):
/// - Jump back in: installed games that have been played, newest first.
/// - Downloads: games Steam is downloading or updating, or has an update
///   waiting for; ones that are moving first. Only while there are any.
/// - Games: every installed game, A to Z.
///
/// Games added to Steam from outside its store (`shortcuts`) are in Jump
/// back in and Games too, started through Steam like the rest.
pub fn game_shelves(games: &[steam::Game], shortcuts: &[steam::Shortcut], now: u64) -> Vec<Shelf> {
    let today = steam::local_day(now);
    let days_ago = |game: &steam::Game| today - steam::local_day(game.last_played);
    // The download comes first in the line while there is one.
    let line = |game: &steam::Game| match (game.download_line(), game.last_played) {
        (Some(download), _) if game.download.running() => download,
        (Some(download), 0) => download,
        (Some(download), _) => format!("{download}  ·  {}", game.played_line(days_ago(game))),
        (None, _) => game.played_line(days_ago(game)),
    };

    let tile = |game: &steam::Game, line: String| match shortcuts.iter().find(|shortcut| shortcut.game.id == game.id) {
        Some(shortcut) => shortcut_item(shortcut, line),
        None => game_item(game, line),
    };
    let all: Vec<&steam::Game> = games.iter().chain(shortcuts.iter().map(|shortcut| &shortcut.game)).collect();

    let mut recent: Vec<&steam::Game> = all.iter().copied().filter(|game| game.installed && game.last_played > 0).collect();
    recent.sort_by_key(|game| std::cmp::Reverse(game.last_played));
    recent.truncate(RECENT_GAMES);

    let mut downloads: Vec<&steam::Game> = games.iter().filter(|game| game.download != steam::Download::None).collect();
    downloads.sort_by_key(|game| match game.download {
        steam::Download::Running(_) => 0,
        steam::Download::Paused(_) => 1,
        _ => 2,
    });

    let mut installed: Vec<&steam::Game> = all.iter().copied().filter(|game| game.installed).collect();
    installed.sort_by_key(|game| game.name.to_lowercase());

    let mut shelves = Vec::new();
    let mut add = |name: &str, kind: Kind, items: Vec<Item>| {
        if !items.is_empty() {
            shelves.push(Shelf { name: name.into(), items, kind, library: None });
        }
    };
    add("Jump back in", Kind::Games, recent.iter().map(|game| tile(game, line(game))).collect());
    add(
        "Downloads",
        Kind::Games,
        downloads
            .iter()
            .map(|game| {
                let mut item = game_item(game, game.download_line().unwrap_or_default());
                // Steam's downloads page is where a download is paused,
                // started or put first.
                item.command = steam_command("steam://open/downloads");
                item.window = None;
                item
            })
            .collect(),
    );
    if !installed.is_empty() {
        let items = std::iter::once(search_tile("Games")).chain(installed.iter().map(|game| tile(game, line(game)))).collect();
        add("Games", Kind::GameLibrary, items);
    }
    shelves
}

fn apps() -> Vec<Item> {
    let app = |title: &str, line: &str, command: &str, window: Match, icon: Option<PathBuf>, from: u32, to: u32| Item {
        title: title.into(),
        line: line.into(),
        tile: None,
        hero: None,
        command: command.into(),
        window: Some(window),
        is_running_game: false,
        brand: Some(Brand { icon, from, to }),
        media: None,
        connects_jellyfin: false,
        opens_search: false,
        opens_apps: false,
        opens_settings: false,
        opens_requests: false,
        opens_add: false,
        request: None,
        game: None,
    };
    vec![
        app(
            "Steam",
            "Games, store and friends, in Big Picture",
            &steam_command("steam://open/bigpicture"),
            big_picture(),
            icon_path("steam"),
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
            icon_path("org.jellyfin.JellyfinDesktop"),
            0x1d0f2a,
            0x062636,
        ),
        app(
            "YouTube",
            "Recommended, subscriptions and casting, in YouTube's TV app",
            &crate::youtube::command(crate::youtube::TV_URL),
            Match::app(crate::youtube::APP_ID),
            play_icon(),
            0x2a0d12,
            0x170b16,
        ),
        app(
            "Browser",
            "Chrome, for anything with a web page",
            &browser_command(),
            Match::app(crate::windows::BROWSER_APP_ID),
            icon_path("google-chrome"),
            0x111a2e,
            0x0f1f17,
        ),
        app(
            "Discord",
            "Voice chat and messages, in Discord's web app",
            &crate::discord::command(),
            Match::app(crate::discord::APP_ID),
            headset_icon(),
            0x161634,
            0x10122a,
        ),
    ]
}

/// How much bigger than the rest of the session the browser draws its pages
/// and its own buttons. Chrome on Wayland multiplies this by the screen's
/// scale (Settings > Picture > Scale), so it follows that setting: at 4K with
/// scale 2, pages are laid out 1280 pixels wide, the size TV browsers use for
/// reading from the sofa, and still drawn sharp at the screen's resolution.
pub const BROWSER_ZOOM: f32 = 1.5;

/// The browser, a comfortable size on a TV. It starts filling the screen and
/// is put in full screen by the compositor (windows.rs keeps it there):
/// started in full screen itself, Chrome now and then keeps laying pages out
/// at its default window width, with black bars either side. After a power
/// cut it opens without its "Restore pages?" bubble, which only a pointer can
/// dismiss.
fn browser_command() -> String {
    format!(
        "google-chrome-stable --start-maximized --ozone-platform=wayland --force-device-scale-factor={BROWSER_ZOOM} \
         --hide-crash-restore-bubble"
    )
}

/// Big Picture's window.
fn big_picture() -> Match {
    Match::titled(steam::WINDOWS[0], "Steam Big Picture Mode")
}

/// A shell command that opens a `steam://` link in Big Picture.
///
/// Steam started at login (`-silent`) or by a link runs in its desktop mode,
/// and a game started from there gets the desktop overlay on the home button:
/// small, and made for a mouse. So a stopped Steam is started straight into
/// Big Picture with the link, and a running one is switched to Big Picture
/// before the link is passed on.
///
/// Steam can believe Big Picture is open while its window never reached the
/// screen (XWayland made it, the compositor never showed it), and then
/// ignores every request for it until it restarts. So if the window has not
/// come within 20 seconds of asking, Steam is shut down and started again
/// in Big Picture with the link, unless a game is running.
fn steam_command(url: &str) -> String {
    let big_picture = format!("{{ {}; }}", big_picture().wlrctl("find"));
    // The brackets keep pgrep from finding this command's own shell.
    let game_running = "pgrep -f '[r]eaper SteamLaunch' > /dev/null";
    format!(
        "if ! pgrep -x steam > /dev/null; then exec steam -gamepadui {url}; fi; \
         if ! {big_picture}; then \
           steam steam://open/bigpicture; \
           for i in $(seq 40); do {big_picture} && break; sleep 0.5; done; \
           if ! {big_picture} && ! {game_running}; then \
             steam -shutdown; \
             for i in $(seq 60); do pgrep -x steam > /dev/null || break; sleep 0.5; done; \
             exec steam -gamepadui {url}; \
           fi; \
         fi; \
         exec steam {url}"
    )
}

/// A shell command that starts a Steam game, or opens its page in Big Picture
/// when it needs an update first.
///
/// Steam will not start a game that needs an update from a link: it says
/// "Update required" and stops. The game's page shows the update's progress
/// and a button that starts it, then Play. Whether an update is needed is
/// read when the tile is pressed, since one can finish while the home screen
/// is up.
fn game_command(id: &str) -> String {
    game_command_with(id, manifest(id).as_deref())
}

/// Whether game `id`'s install record says it is ready to play: the same
/// `StateFlags` 4 that `game_command` starts it on. Without a record, no.
pub fn ready_to_play(id: &str) -> bool {
    ready_with(manifest(id).as_deref())
}

fn ready_with(manifest: Option<&Path>) -> bool {
    manifest.is_some_and(|path| {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        steam::Vdf::parse(&text).block("AppState").is_some_and(|app| app.text("StateFlags") == Some("4"))
    })
}

fn game_command_with(id: &str, manifest: Option<&Path>) -> String {
    let ready = match manifest {
        // StateFlags 4 is "fully installed" and nothing else.
        Some(path) => format!(
            "grep -q '\"StateFlags\"[[:space:]]*\"4\"' '{}'",
            path.to_string_lossy().replace('\'', r"'\''")
        ),
        None => "true".into(),
    };
    format!(
        "if {ready}; then url=steam://rungameid/{id}; else url=steam://nav/games/details/{id}; fi; {}",
        steam_command("$url")
    )
}

/// Steam's install record for game `id`, from whichever library folder has it.
fn manifest(id: &str) -> Option<PathBuf> {
    let root = steam::root()?;
    let folders = steam::Vdf::parse(&steam::read_text(&root.join("steamapps/libraryfolders.vdf")).unwrap_or_default());
    let listed = folders.block("libraryfolders").into_iter().flat_map(|list| list.blocks()).filter_map(|(_, folder)| folder.text("path"));
    std::iter::once(root.clone())
        .chain(listed.map(PathBuf::from))
        .map(|folder| folder.join(format!("steamapps/appmanifest_{id}.acf")))
        .find(|path| path.exists())
}

/// A tile for a Steam game, started through Steam. Its pictures are
/// Steam's own (see `game_tile`), and the big hero picture goes behind the
/// screen.
fn game_item(game: &steam::Game, line: String) -> Item {
    let id = &game.id;
    Item {
        title: game.name.clone(),
        line,
        tile: game_tile(id).or_else(|| {
            ["header.jpg", "library_header.jpg", "library_hero.jpg"]
                .iter()
                .find_map(|name| steam::art(id, name))
                .and_then(|path| tile_picture(&path))
        }),
        hero: steam::art(id, "library_hero.jpg"),
        command: game_command(id),
        window: Some(Match::app(&format!("steam_app_{id}"))),
        is_running_game: false,
        brand: None,
        media: None,
        connects_jellyfin: false,
        opens_search: false,
        opens_apps: false,
        opens_settings: false,
        opens_requests: false,
        opens_add: false,
        request: None,
        game: Some(game.clone()),
    }
}

/// A tile for a game added to Steam from outside its store: a Steam game's
/// tile (its window is found through Steam's id, windows.rs), made from the
/// pictures found for it (steam/shortcuts.rs). Without a picture and a logo
/// to make one from, it is a banner with its icon.
fn shortcut_item(shortcut: &steam::Shortcut, line: String) -> Item {
    let tile = shortcut.hero.as_deref().zip(shortcut.logo.as_deref()).and_then(|(hero, logo)| made_tile(&shortcut.game.id, hero, logo));
    let (from, to) = colours_for(&shortcut.game.name);
    let brand = tile.is_none().then(|| Brand { icon: shortcut.icon.clone(), from, to });
    let item = Item { tile, hero: shortcut.hero.clone(), brand, ..game_item(&shortcut.game, line) };
    // Prism Launcher's own, which Steam does not know (windows.rs finds it).
    match &shortcut.command {
        Some(command) => Item { command: command.clone(), window: Some(Match::app(&shortcut.game.id)), ..item },
        None => item,
    }
}

/// A tile for a Steam game that has a window open, so it can be returned to
/// or closed from the home screen. `None` for windows that are not Steam games.
/// `name` gives Steam's name for a game id when it is known; a window title
/// is the fallback (some games put a changing line of text there).
pub fn running_game(window: &crate::windows::Window, name: impl Fn(&str) -> Option<String>) -> Option<Item> {
    let id = window.steam_game()?.strip_prefix("steam_app_")?;
    let title = name(id).unwrap_or_else(|| if window.title.is_empty() { "Game".to_string() } else { window.title.clone() });
    let game = steam::Game {
        id: id.to_string(),
        name: title,
        installed: true,
        last_played: 0,
        minutes: 0,
        download: steam::Download::None,
    };
    let mut item = game_item(&game, String::new());
    item.game = None;
    Some(item)
}

/// A tile for an open window that none on the row stands for: its app's, as
/// under All apps, or one named after the window. Reads the installed apps.
pub fn open_window(window: &crate::windows::Window) -> Item {
    if crate::windows::is_minecraft(window) {
        return minecraft_window(window, crate::prism::playing());
    }
    let its = |item: &Item| item.window.as_ref().is_some_and(|find| find.finds(window) || find.app_id.eq_ignore_ascii_case(&window.app_id));
    let find = Some(Match::app(&window.app_id));
    match apps().into_iter().find(its).or_else(|| installed_apps().into_iter().map(|(_, item)| item).find(its)) {
        // Steam's other windows are not Big Picture.
        Some(item) if item.window.as_ref().is_some_and(|find| find.title.is_some()) => item,
        Some(item) => Item { window: find, ..item },
        None => unknown_window(window, icon_path(&window.app_id.to_lowercase())),
    }
}

/// Whether an app is one of the ones in `apps`.
pub fn own(app_id: &str) -> bool {
    let own = [steam::WINDOWS[0], "org.jellyfin.JellyfinDesktop", crate::youtube::APP_ID, crate::windows::BROWSER_APP_ID, crate::discord::APP_ID];
    own.contains(&app_id)
}

/// Whether `window` is one of the home screen's own apps that the row always
/// has a tile for, unless that was taken off (home/on_row.rs): the browser
/// and the like are found as anyone's app.
pub fn taken_off(window: &crate::windows::Window) -> bool {
    [crate::youtube::APP_ID, crate::discord::APP_ID].contains(&window.app_id.as_str()) || big_picture().finds(window)
}

/// Minecraft's tile while it runs: the modpack Prism Launcher started, with
/// its pictures, or the window by its title without what is not its name:
/// "Minecraft: NeoForge Loading...", "Minecraft* 1.21.1 - Singleplayer" (the
/// star is for mods).
fn minecraft_window(window: &crate::windows::Window, playing: Option<(String, crate::prism::Instance)>) -> Item {
    let title = window.title.split([':', '-']).next().unwrap_or_default().replace('*', "").trim().to_string();
    let title = if title.starts_with("Minecraft") { title } else { "Minecraft".into() };
    let item = unknown_window(&crate::windows::Window { title, ..window.clone() }, None);
    let Some((folder, instance)) = playing else { return item };
    let tile = instance.hero.as_deref().zip(instance.logo.as_deref()).and_then(|(hero, logo)| made_tile(&crate::prism::id(&folder), hero, logo));
    let (from, to) = colours_for(&instance.name);
    let brand = tile.is_none().then_some(Brand { icon: instance.icon, from, to });
    Item { title: instance.name, line: item.title.clone(), tile, hero: instance.hero, brand, ..item }
}

/// A tile for a window whose app no desktop file names, by its title.
fn unknown_window(window: &crate::windows::Window, icon: Option<PathBuf>) -> Item {
    let title = if window.title.trim().is_empty() { &window.app_id } else { &window.title };
    let title = title.replace('*', "");
    let (from, to) = colours_for(&title);
    Item {
        title,
        line: "An app on this machine".into(),
        // Nothing to start it with: it is only gone back to, or closed.
        command: String::new(),
        window: Some(Match::app(&window.app_id)),
        brand: Some(Brand { icon, from, to }),
        opens_apps: false,
        ..all_apps_tile()
    }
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
        opens_apps: false,
        opens_settings: false,
        opens_requests: false,
        opens_add: false,
        request: None,
        game: None,
    }
}

/// The tile at the front of a whole-library shelf that searches it:
/// "Search Games", "Search Shows".
pub fn search_tile(shelf: &str) -> Item {
    Item {
        title: format!("Search {shelf}"),
        line: format!("Find something in {shelf}  ·  or press Start anywhere on this shelf"),
        tile: None,
        hero: None,
        command: String::new(),
        window: None,
        is_running_game: false,
        brand: Some(Brand { icon: magnifier(), from: 0x1e1b2e, to: 0x14202e }),
        media: None,
        connects_jellyfin: false,
        opens_search: true,
        opens_apps: false,
        opens_settings: false,
        opens_requests: false,
        opens_add: false,
        request: None,
        game: None,
    }
}

/// The tile that switches to the desktop (home/desktop.rs).
fn desktop_tile() -> Item {
    Item {
        title: "Desktop".into(),
        line: "Windows, a mouse pointer and every app; Select + Start comes back".into(),
        command: crate::home::desktop::COMMAND.into(),
        brand: Some(Brand { icon: screen(), from: 0x14202e, to: 0x1c1a30 }),
        opens_apps: false,
        ..all_apps_tile()
    }
}

/// The tile near the end of the Home row that opens every app.
pub fn all_apps_tile() -> Item {
    Item {
        title: "All apps".into(),
        line: "Everything installed on this machine".into(),
        tile: None,
        hero: None,
        command: String::new(),
        window: None,
        is_running_game: false,
        brand: Some(Brand { icon: grid(), from: 0x1b1d2e, to: 0x111a22 }),
        media: None,
        connects_jellyfin: false,
        opens_search: false,
        opens_apps: true,
        opens_settings: false,
        opens_requests: false,
        opens_add: false,
        request: None,
        game: None,
    }
}

/// The tile after All apps that opens the Add page: search and browse
/// shows and movies, with filters, to stream or download them.
pub fn add_tile() -> Item {
    Item {
        title: "Add".into(),
        line: "Find shows and movies to stream or download".into(),
        brand: Some(Brand { icon: plus(), from: 0x1d1b2e, to: 0x12201c }),
        opens_apps: false,
        opens_add: true,
        ..all_apps_tile()
    }
}

/// A plus in a circle for the Add tile, in the thin lavender lines of the
/// others.
fn plus() -> Option<PathBuf> {
    drawn_icon(
        "add.svg",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><g fill="none" stroke="#b4befe" stroke-width="4.5" stroke-linecap="round"><circle cx="32" cy="32" r="23"/><path d="M32 21 L32 43"/><path d="M21 32 L43 32"/></g></svg>"##,
    )
}

/// The tile that opens the Downloads page (src/requests): what is
/// downloading, what was asked for, the trash and the servers. Finding
/// something new and asking for it are on the Add page and the search
/// page. Just before Settings.
pub fn requests_tile() -> Item {
    Item {
        title: "Downloads".into(),
        line: "What is on its way, what was asked for, and the trash".into(),
        tile: None,
        hero: None,
        command: String::new(),
        window: None,
        is_running_game: false,
        brand: Some(Brand { icon: download_arrow(), from: 0x1b1f2e, to: 0x102018 }),
        media: None,
        connects_jellyfin: false,
        opens_search: false,
        opens_apps: false,
        opens_settings: false,
        opens_requests: true,
        opens_add: false,
        request: None,
        game: None,
    }
}

/// An arrow into a tray for the Requests tile, in the same thin lavender
/// lines as the gear and the magnifier.
fn download_arrow() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("HOME")?).join(".cache/molcajete/requests.svg");
    if !path.exists() {
        fs::create_dir_all(path.parent()?).ok()?;
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><g fill="none" stroke="#b4befe" stroke-width="5" stroke-linecap="round" stroke-linejoin="round"><path d="M32 10 L32 40"/><path d="M20 29 L32 41 L44 29"/><path d="M12 42 L12 52 L52 52 L52 42"/></g></svg>"##;
        write_cache(&path, |temp| fs::write(temp, svg)).ok()?;
    }
    Some(path)
}

/// The tile that opens Settings, at the end of the Home shelf.
pub fn settings_tile() -> Item {
    Item {
        title: "Settings".into(),
        line: "Network, Bluetooth, sound, picture and power".into(),
        tile: None,
        hero: None,
        command: String::new(),
        window: None,
        is_running_game: false,
        brand: Some(Brand { icon: gear(), from: 0x1a1d2b, to: 0x10161f }),
        media: None,
        connects_jellyfin: false,
        opens_search: false,
        opens_apps: false,
        opens_settings: true,
        opens_requests: false,
        opens_add: false,
        request: None,
        game: None,
    }
}

/// A gear for the Settings tile: Lucide's (see src/icons.rs) in thin
/// lavender lines like the magnifier's, written to the cache as an SVG so it
/// is drawn like the app icons. Written again whenever the drawing changes.
fn gear() -> Option<PathBuf> {
    let svg = String::from_utf8_lossy(crate::icons::Icon::Gear.svg())
        .replace("currentColor", "#b4befe")
        .replace(r#"stroke-width="2""#, r#"stroke-width="1.9""#);
    drawn_icon("settings-gear.svg", &svg)
}

/// A drawn icon as a file, so it is drawn like the app icons: in
/// `~/.cache/molcajete`, written again whenever it changes. Where that
/// cannot be written (a full disk, a read-only cache) it goes in the
/// runtime folder, kept in memory, rather than the tile losing its icon.
fn drawn_icon(name: &str, svg: &str) -> Option<PathBuf> {
    let cache = std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache/molcajete"));
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(|dir| PathBuf::from(dir).join("molcajete-icons"));
    cache.into_iter().chain(runtime).find_map(|dir| {
        let path = dir.join(name);
        if fs::read_to_string(&path).ok().as_deref() != Some(svg) {
            fs::create_dir_all(&dir).ok()?;
            write_cache(&path, |temp| fs::write(temp, svg)).ok()?;
        }
        Some(path)
    })
}

/// A screen on its stand, for the Desktop tile.
fn screen() -> Option<PathBuf> {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><g fill="none" stroke="#b4befe" stroke-width="4" stroke-linecap="round" stroke-linejoin="round"><rect x="7" y="10" width="50" height="34" rx="5"/><path d="M32 44v10M21 55h22"/></g></svg>"##;
    drawn_icon("desktop.svg", svg)
}

/// Nine small rounded squares for the All apps tile, drawn like the gear.
fn grid() -> Option<PathBuf> {
    let squares: String = (0..9)
        .map(|at| format!(r#"<rect x="{}" y="{}" width="12" height="12" rx="3"/>"#, 8 + at % 3 * 18, 8 + at / 3 * 18))
        .collect();
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><g fill="none" stroke="#b4befe" stroke-width="4">{squares}</g></svg>"##
    );
    drawn_icon("apps.svg", &svg)
}

/// A play button for the YouTube tile, in the thin lines of the Search and
/// Settings tiles' icons (rose, for YouTube), written to the cache as an SVG
/// so it is drawn like the app icons. Written again whenever it changes.
pub fn play_icon() -> Option<PathBuf> {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><g fill="none" stroke="#f38ba8" stroke-width="3.5" stroke-linejoin="round"><rect x="5" y="13" width="54" height="38" rx="11"/><path d="M27 23 L41 32 L27 41 Z"/></g></svg>"##;
    drawn_icon("youtube-play.svg", svg)
}

/// A headset for the Discord tile, which is there for voice chat, drawn
/// like YouTube's play button (blue, for Discord).
pub fn headset_icon() -> Option<PathBuf> {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><g fill="none" stroke="#89b4fa" stroke-width="3.5" stroke-linecap="round" stroke-linejoin="round"><path d="M12 38 V30 A20 20 0 0 1 52 30 V38"/><rect x="8" y="34" width="11" height="17" rx="4"/><rect x="45" y="34" width="11" height="17" rx="4"/><path d="M13 51 Q13 57 22 57 H29"/><circle cx="32" cy="57" r="2.5"/></g></svg>"##;
    drawn_icon("discord-headset.svg", svg)
}

/// A magnifying glass for the search tiles and the search field, written once to the cache as an
/// SVG so it is drawn like the app icons. Thin lavender lines only.
pub fn magnifier() -> Option<PathBuf> {
    drawn_icon(
        "search.svg",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><g fill="none" stroke="#b4befe" stroke-width="5" stroke-linecap="round"><circle cx="27" cy="27" r="16"/><path d="M39 39 L54 54"/></g></svg>"##,
    )
}

/// A shelf of things from Jellyfin. A whole library's shelf starts with
/// its search tile.
pub fn media_shelf(shelf: crate::jellyfin::MediaShelf, kind: Kind) -> Shelf {
    let search = (kind == Kind::Library && shelf.library.is_some()).then(|| search_tile(&shelf.name));
    Shelf {
        kind,
        items: search.into_iter().chain(shelf.items.into_iter().map(media_item)).collect(),
        name: shelf.name,
        library: shelf.library,
    }
}

/// A show or movie found on Jellyseerr that is not in the library, as a
/// search result: its wide picture when it is downloaded already.
pub fn request_item(found: crate::requests::api::Found, tile: Option<PathBuf>) -> Item {
    let mut line = vec![found.kind.word().to_string()];
    line.extend(found.year.clone());
    line.push(request_words(found.state).to_string());
    Item {
        title: found.title.clone(),
        line: line.join("  ·  "),
        tile: tile.clone(),
        hero: tile,
        command: String::new(),
        window: None,
        is_running_game: false,
        brand: None,
        media: None,
        connects_jellyfin: false,
        opens_search: false,
        opens_apps: false,
        opens_settings: false,
        opens_requests: false,
        opens_add: false,
        request: Some(Box::new(found)),
        game: None,
    }
}

/// Where something not in the library stands, under its search tile.
fn request_words(state: crate::requests::api::State) -> &'static str {
    use crate::requests::api::State;
    match state {
        State::New | State::Declined | State::Failed | State::Gone => "Stream or ask for it",
        State::Pending => "Asked for, waiting for approval",
        State::Processing => "On its way",
        State::Partial => "Partly here",
        State::Available => "Here",
        State::Blocked => "Can't be asked for",
    }
}

/// A tile for something from Jellyfin.
pub fn media_item(media: crate::jellyfin::Media) -> Item {
    Item {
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
        opens_apps: false,
        opens_settings: false,
        opens_requests: false,
        opens_add: false,
        request: None,
        game: None,
    }
}

/// Writes a file that must survive: it appears whole or not at all, and once
/// this returns it is on the disk, so a power cut a moment later leaves the
/// new file or the old one, never an empty one (as a fresh rename can leave
/// before the data reaches the disk). `write` fills a temporary file in the
/// same folder, which is synced, renamed over `path`, and the folder synced.
/// For state that cannot be made again: the Jellyfin sign-in, settings.
pub fn write_atomic(path: &Path, write: impl FnOnce(&Path) -> std::io::Result<()>) -> std::io::Result<()> {
    replace(path, write, Some(&DISK))
}

/// Writes a cache file so that it appears whole or not at all: other threads
/// take a file that exists as finished. Not forced to the disk, as pictures
/// come by the dozen: a power cut just after can leave a new one empty
/// under its name, which a tile shows as its name (ribbon.rs) until the
/// cache is pruned.
pub fn write_cache(path: &Path, write: impl FnOnce(&Path) -> std::io::Result<()>) -> std::io::Result<()> {
    replace(path, write, None)
}

/// How `write_atomic` reaches the disk: a seam for its test.
struct Disk {
    sync_file: fn(&Path) -> std::io::Result<()>,
    rename: fn(&Path, &Path) -> std::io::Result<()>,
    sync_dir: fn(&Path) -> std::io::Result<()>,
}

const DISK: Disk = Disk {
    sync_file: |path| fs::File::open(path)?.sync_all(),
    rename: |from, to| fs::rename(from, to),
    sync_dir: |dir| fs::File::open(dir)?.sync_all(),
};

const NO_SYNC: Disk = Disk { sync_file: |_| Ok(()), rename: |from, to| fs::rename(from, to), sync_dir: |_| Ok(()) };

fn replace(path: &Path, write: impl FnOnce(&Path) -> std::io::Result<()>, durable: Option<&Disk>) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let disk = durable.unwrap_or(&NO_SYNC);
    let name = path.file_name().ok_or(std::io::ErrorKind::InvalidInput)?.to_string_lossy();
    let temp = path.with_file_name(format!(
        ".{name}.{}-{}.part",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let written = write(&temp).and_then(|()| (disk.sync_file)(&temp)).and_then(|()| (disk.rename)(&temp, path));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
        return written;
    }
    // The rename itself reaches the disk with the folder. It has happened
    // either way, so a folder that cannot be synced is no failure to report.
    let dir = path.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
    if let Err(error) = (disk.sync_dir)(dir) {
        eprintln!("molcajete: could not sync {}: {error}", dir.display());
    }
    Ok(())
}

/// Saves a picture as a JPEG with `write_cache`.
pub fn save_jpeg(picture: &image::RgbImage, path: &Path) -> std::io::Result<()> {
    write_cache(path, |temp| picture.save_with_format(temp, image::ImageFormat::Jpeg).map_err(std::io::Error::other))
}

/// A game's tile picture, laid out the way Steam's own library shows a
/// game: its big hero picture cut to 16:9, with its logo in the middle.
/// Steam's wide header has the name in it too, but it is wider than 16:9
/// and cutting it to fit cuts into the name. Made once and kept with the
/// other tiles; named after the pictures' ages, so new art from Steam makes
/// a new tile.
fn game_tile(id: &str) -> Option<PathBuf> {
    made_tile(id, &steam::art(id, "library_hero.jpg")?, &steam::logo(id)?)
}

/// `game_tile`, from these pictures.
fn made_tile(id: &str, hero_path: &Path, logo_path: &Path) -> Option<PathBuf> {
    let age = |path: &Path| {
        fs::metadata(path).ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok().map(|age| age.as_secs())
    };
    let dir = PathBuf::from(std::env::var_os("HOME")?).join(".cache/molcajete/tiles");
    // The number after "steam" changes with the layout, so old tiles are not reused.
    let out = dir.join(format!("steam2-{id}-{}-{}.jpg", age(hero_path)?, age(logo_path)?));
    if out.exists() {
        return Some(out);
    }
    use image::imageops::{self, FilterType};
    // The tile is at most about 740 pixels wide on a 4K screen.
    const W: u32 = 960;
    const H: u32 = 540;
    let hero = image::open(hero_path).ok()?;
    let (width, height) = (hero.width(), hero.height());
    let (crop_w, crop_h) = if width * 9 > height * 16 { (height * 16 / 9, height) } else { (width, width * 9 / 16) };
    let hero = hero.crop_imm((width - crop_w) / 2, (height - crop_h) / 2, crop_w, crop_h);
    let mut tile = hero.resize_exact(W, H, FilterType::Triangle).to_rgba8();
    // The logo as large as fits in the middle, clear of the rounded corners.
    let logo = image::open(logo_path).ok()?;
    let scale = (W as f32 * 0.84 / logo.width() as f32).min(H as f32 * 0.6 / logo.height() as f32);
    let (logo_w, logo_h) = ((logo.width() as f32 * scale) as u32, (logo.height() as f32 * scale) as u32);
    if logo_w == 0 || logo_h == 0 {
        return None;
    }
    let logo = logo.resize_exact(logo_w, logo_h, FilterType::Lanczos3).to_rgba8();
    imageops::overlay(&mut tile, &logo, ((W - logo_w) / 2) as i64, ((H - logo_h) / 2) as i64);
    fs::create_dir_all(&dir).ok()?;
    save_jpeg(&image::DynamicImage::ImageRgba8(tile).to_rgb8(), &out).ok()?;
    Some(out)
}

/// Returns a copy of a tile picture cropped to exactly 16:9 (from the middle),
/// made once and kept in `~/.cache/molcajete/tiles`. Tiles are 16:9 inside,
/// so the picture fills them exactly and all four corners round.
pub fn tile_picture(path: &Path) -> Option<PathBuf> {
    tile_picture_in(&PathBuf::from(std::env::var_os("HOME")?).join(".cache/molcajete/tiles"), path)
}

/// Removes the 16:9 copy `tile_picture` made of `path`, if it made one.
pub fn forget_tile_picture(path: &Path) {
    if let Some(home) = std::env::var_os("HOME") {
        let name = path.to_string_lossy().replace('/', "_");
        let _ = fs::remove_file(PathBuf::from(home).join(".cache/molcajete/tiles").join(format!("{name}.jpg")));
    }
}

/// `tile_picture`, keeping the cut copies in `dir`.
fn tile_picture_in(dir: &Path, path: &Path) -> Option<PathBuf> {
    use std::{
        collections::HashMap,
        sync::{Mutex, OnceLock},
        time::SystemTime,
    };
    // Pictures already 16:9 are used as they are, so there is no copy to
    // find next time. They are remembered instead (by when they were
    // written, in case one is replaced), since this is asked for every tile
    // of every list each time it is shown. One entry per picture: a newer
    // time (written again, or marked used) replaces the older.
    static WIDE: OnceLock<Mutex<HashMap<PathBuf, SystemTime>>> = OnceLock::new();
    let wide = || WIDE.get_or_init(Mutex::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner());

    let name = path.to_string_lossy().replace('/', "_");
    let out = dir.join(format!("{name}.jpg"));
    if out.exists() {
        return Some(out);
    }
    let seen = fs::metadata(path).and_then(|meta| meta.modified()).ok().map(|modified| (path.to_path_buf(), modified));
    if seen.as_ref().is_some_and(|(path, modified)| wide().get(path) == Some(modified)) {
        return Some(path.to_path_buf());
    }
    // Pictures are all saved as .jpg, whatever they are: the format is read
    // from the bytes. The size alone is in the header, so a picture that
    // needs no cutting is never decoded.
    let open = || image::ImageReader::open(path).ok()?.with_guessed_format().ok();
    let (width, height) = open()?.into_dimensions().ok()?;
    let (crop_w, crop_h) = if width * 9 > height * 16 { (height * 16 / 9, height) } else { (width, width * 9 / 16) };
    if (crop_w, crop_h) == (width, height) {
        if let Some((path, modified)) = seen {
            wide().insert(path, modified);
        }
        return Some(path.to_path_buf());
    }
    let picture = open()?.decode().ok()?;
    let cropped = picture.crop_imm((width - crop_w) / 2, (height - crop_h) / 2, crop_w, crop_h).to_rgb8();
    fs::create_dir_all(dir).ok()?;
    save_jpeg(&cropped, &out).ok()?;
    Some(out)
}

/// Finds an installed app's icon in its icon theme (apps.rs). Nothing is
/// bundled: the icon comes with the app.
fn icon_path(name: &str) -> Option<PathBuf> {
    crate::apps::icon(name, &crate::apps::data_dirs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_app_with_a_tile_of_its_own_is_known() {
        assert!(apps().iter().all(|item| item.window.as_ref().is_some_and(|find| own(&find.app_id))));
        assert!(!own("thunar"));
    }

    #[test]
    fn a_running_minecraft_goes_by_its_modpack() {
        let window = |title: &str| crate::windows::Window { app_id: "Minecraft: NeoForge Loading...".into(), title: title.into(), game: None };
        let named = |title: &str| minecraft_window(&window(title), None).title;
        assert_eq!(named("Minecraft: NeoForge Loading..."), "Minecraft");
        assert_eq!(named("Minecraft* 1.21.1 - Singleplayer"), "Minecraft 1.21.1");
        assert_eq!(named("Minecraft 1.8.9"), "Minecraft 1.8.9");
        assert_eq!(named(""), "Minecraft");
        let pack = crate::prism::Instance { name: "Better Create".into(), hero: Some("/none/hero.png".into()), ..Default::default() };
        let tile = minecraft_window(&window("Minecraft* 1.21.1"), Some(("Better Create/1".into(), pack)));
        assert_eq!((tile.title.as_str(), tile.window), ("Better Create", Some(Match::app("Minecraft: NeoForge Loading..."))));
        assert!(tile.hero.is_some() && tile.tile.is_none() && tile.brand.is_some());
    }

    /// Runs a launch command with `steam`, `pgrep` and `wlrctl` replaced by
    /// stubs, and returns what `steam` was asked to do.
    fn run_launch(command: &str, steam_running: bool, big_picture_open: bool) -> Vec<String> {
        run_launch_with(command, steam_running, big_picture_open, false, false)
    }

    /// As `run_launch`; with `stuck`, Steam ignores requests for Big Picture
    /// until it restarts, and with `game`, a game is running.
    fn run_launch_with(command: &str, steam_running: bool, big_picture_open: bool, stuck: bool, game: bool) -> Vec<String> {
        // Whichever of its names Steam's window has, it is found the same.
        let [now, before] = steam::WINDOWS.map(|named| run_launch_named(command, steam_running, big_picture_open, stuck, game, named));
        assert_eq!(now, before);
        now
    }

    fn run_launch_named(command: &str, steam_running: bool, big_picture_open: bool, stuck: bool, game: bool, named: &str) -> Vec<String> {
        use std::os::unix::fs::PermissionsExt;
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "molcajete-launch-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        let log = dir.join("steam.log");
        let stub = |name: &str, body: &str| {
            let path = dir.join(name);
            fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        };
        // Big Picture's window shows up once Steam has been asked for it,
        // unless Steam is stuck; a stuck Steam is fine once restarted.
        let open = if stuck { "true" } else { "[ \"$1\" = steam://open/bigpicture ] && touch \"$log.bp\"" };
        stub(
            "steam",
            &format!(
                "log='{}'; echo \"$*\" >> \"$log\"; {open}; [ \"$1\" = -shutdown ] && rm -f \"$log.running\"; true",
                log.display()
            ),
        );
        stub("pgrep", &format!("[ \"$1\" = -f ] && exit {}; [ -e '{}.running' ]", if game { 0 } else { 1 }, log.display()));
        stub("wlrctl", &format!("[ -e '{}.bp' ] && [ \"$3\" = 'app_id:{named}' ]", log.display()));
        stub("sleep", "true");
        if steam_running {
            fs::write(dir.join("steam.log.running"), "").unwrap();
        }
        if big_picture_open {
            fs::write(dir.join("steam.log.bp"), "").unwrap();
        }
        let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap_or_default());
        std::process::Command::new("sh").arg("-c").arg(command).env("PATH", path).status().unwrap();
        let said = fs::read_to_string(&log).unwrap_or_default().lines().map(String::from).collect();
        fs::remove_dir_all(&dir).unwrap();
        said
    }

    #[test]
    fn stopped_steam_starts_in_big_picture_with_the_game() {
        let said = run_launch(&game_command_with("504230", None), false, false);
        assert_eq!(said, ["-gamepadui steam://rungameid/504230"]);
    }

    #[test]
    fn steam_in_desktop_mode_switches_to_big_picture_first() {
        let said = run_launch(&game_command_with("504230", None), true, false);
        assert_eq!(said, ["steam://open/bigpicture", "steam://rungameid/504230"]);
        let said = run_launch(&game_command_with("504230", None), true, true);
        assert_eq!(said, ["steam://rungameid/504230"]);
    }

    #[test]
    fn steam_that_will_not_show_big_picture_is_restarted_into_it() {
        let said = run_launch_with(&game_command_with("504230", None), true, false, true, false);
        assert_eq!(said, ["steam://open/bigpicture", "-shutdown", "-gamepadui steam://rungameid/504230"]);
        // Never with a game running: that would end it.
        let said = run_launch_with(&game_command_with("504230", None), true, false, true, true);
        assert_eq!(said, ["steam://open/bigpicture", "steam://rungameid/504230"]);
    }

    #[test]
    fn a_game_that_needs_an_update_opens_its_page() {
        let dir = std::env::temp_dir().join(format!("molcajete-manifest-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let manifest = dir.join("appmanifest_287980.acf");
        fs::write(&manifest, "\"AppState\"\n{\n\t\"appid\"\t\t\"287980\"\n\t\"StateFlags\"\t\t\"6\"\n}\n").unwrap();
        let said = run_launch(&game_command_with("287980", Some(&manifest)), true, true);
        assert_eq!(said, ["steam://nav/games/details/287980"]);
        assert!(!ready_with(Some(&manifest)));
        fs::write(&manifest, "\"AppState\"\n{\n\t\"StateFlags\"\t\t\"4\"\n}\n").unwrap();
        let said = run_launch(&game_command_with("287980", Some(&manifest)), true, true);
        assert_eq!(said, ["steam://rungameid/287980"]);
        assert!(ready_with(Some(&manifest)) && !ready_with(None));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_that_must_survive_reaches_the_disk_before_it_replaces_the_old_one() {
        use std::cell::RefCell;
        thread_local!(static DONE: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) });
        let disk = Disk {
            sync_file: |path| {
                DONE.with(|done| done.borrow_mut().push(format!("sync {}", path.file_name().unwrap().to_string_lossy().split('.').nth(1).unwrap())));
                Ok(())
            },
            rename: |from, to| {
                DONE.with(|done| done.borrow_mut().push(format!("rename to {}", to.file_name().unwrap().to_string_lossy())));
                fs::rename(from, to)
            },
            sync_dir: |dir| {
                DONE.with(|done| done.borrow_mut().push(format!("sync folder {}", dir.file_name().unwrap().to_string_lossy())));
                Ok(())
            },
        };
        let dir = std::env::temp_dir().join(format!("molcajete-durable-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("jellyfin.json");
        fs::write(&path, b"old").unwrap();
        replace(&path, |temp| {
            DONE.with(|done| done.borrow_mut().push("write".into()));
            fs::write(temp, b"new")
        }, Some(&disk))
        .unwrap();
        let folder = dir.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(DONE.with(|done| done.take()), ["write", "sync jellyfin", "rename to jellyfin.json", &format!("sync folder {folder}")]);
        assert_eq!(fs::read(&path).unwrap(), b"new");

        // A temporary file that cannot be synced never replaces the old one.
        let failing = Disk { sync_file: |_| Err(std::io::Error::other("disk gone")), ..disk };
        assert!(replace(&path, |temp| fs::write(temp, b"newer"), Some(&failing)).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "no part left behind");
        // A folder that cannot be synced: the file is in place all the same.
        let no_folder = Disk { sync_dir: |_| Err(std::io::Error::other("not supported")), ..disk };
        replace(&path, |temp| fs::write(temp, b"newest"), Some(&no_folder)).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"newest");
        // And for real.
        write_atomic(&path, |temp| fs::write(temp, b"real")).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"real");
        fs::remove_dir_all(&dir).unwrap();
    }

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

    #[test]
    fn tile_pictures_are_cut_once_and_wide_ones_read_once() {
        let dir = std::env::temp_dir().join(format!("molcajete-tiles-{}", std::process::id()));
        let tiles = dir.join("tiles");
        fs::create_dir_all(&dir).unwrap();

        // Already 16:9: used as it is, and nothing is written.
        let wide = dir.join("wide.jpg");
        save_jpeg(&image::RgbImage::new(160, 90), &wide).unwrap();
        assert_eq!(tile_picture_in(&tiles, &wide), Some(wide.clone()));
        assert!(!tiles.exists());
        // Asked again, it is not read again: spoil it but keep its time.
        let written = fs::metadata(&wide).unwrap().modified().unwrap();
        fs::write(&wide, b"not a picture").unwrap();
        fs::File::options().write(true).open(&wide).unwrap().set_modified(written).unwrap();
        assert_eq!(tile_picture_in(&tiles, &wide), Some(wide.clone()));

        // A 4:3 PNG saved under .jpg, as Jellyfin's posters can be: cut from
        // the middle to 16:9 and kept.
        let poster = dir.join("poster.jpg");
        image::RgbImage::new(160, 120).save_with_format(&poster, image::ImageFormat::Png).unwrap();
        let cut = tile_picture_in(&tiles, &poster).unwrap();
        assert!(cut.starts_with(&tiles));
        assert_eq!(image::image_dimensions(&cut).unwrap(), (160, 90));
        assert_eq!(tile_picture_in(&tiles, &poster), Some(cut));
        fs::remove_dir_all(&dir).unwrap();
    }
}
