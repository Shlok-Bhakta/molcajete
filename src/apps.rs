//! The graphical apps installed on the machine, read from their `.desktop`
//! files the way a desktop's app launcher reads them, for the Home row and
//! the All apps page. Only apps worth opening from a sofa with a controller
//! are kept: hidden entries, terminals and terminal programs, settings
//! panels, system tools, Steam's own game shortcuts (the games are on the
//! Games shelf already) and mpv, which only plays a file it is given, are
//! left out.

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

/// One app from a `.desktop` file.
#[derive(Clone, Debug, PartialEq)]
pub struct App {
    /// The desktop file's id: its path under `applications/`, with `/` as `-`
    /// and without `.desktop` ("org.gnome.Maps").
    pub id: String,
    pub name: String,
    /// One line about it, from its comment or generic name.
    pub about: String,
    /// The command that starts it, with the field codes (`%U` and the like)
    /// taken out.
    pub command: String,
    /// The icon's name or path as the file gives it.
    pub icon: Option<String>,
    /// The window's app id once it is open, as far as the file says.
    pub app_id: String,
    pub categories: Vec<String>,
}

/// Categories that mark something that is not an app to open on a TV:
/// settings panels, system tools and monitors, terminals and programs that
/// only run in one, text editors and archive tools. A game is never left out: Prism Launcher says it is a
/// package manager as well, for its mods.
const LEFT_OUT: &[&str] = &["Settings", "System", "TerminalEmulator", "Monitor", "ConsoleOnly", "PackageManager", "TextEditor", "Archiving"];

/// Players that do nothing until handed a file, by desktop file id.
const FILE_ONLY: &[&str] = &["mpv", "umpv", "io.mpv.Mpv"];

/// Where the data folders are, most important first: the user's own
/// (`XDG_DATA_HOME`), then `XDG_DATA_DIRS`.
pub fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("XDG_DATA_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")));
    let system = std::env::var("XDG_DATA_DIRS").ok().filter(|dirs| !dirs.is_empty());
    let system = system.as_deref().unwrap_or("/run/current-system/sw/share:/usr/local/share:/usr/share");
    let mut dirs: Vec<PathBuf> = home.into_iter().collect();
    for dir in system.split(':').filter(|dir| !dir.is_empty()).map(PathBuf::from) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// Every app worth showing, A to Z, from the desktop files in `dirs`. An id
/// found in more than one folder is taken from the first, so a copy in the
/// user's folder with `NoDisplay=true` hides an app; two apps with the same
/// name are shown once.
pub fn installed(dirs: &[PathBuf]) -> Vec<App> {
    installed_with(dirs, false)
}

/// `installed`, or (`desktop`) with what is only any use on a desktop too:
/// terminals, system tools and settings (desktop.rs).
pub fn installed_with(dirs: &[PathBuf], desktop: bool) -> Vec<App> {
    let desktops = current_desktops();
    let mut seen_ids = HashSet::new();
    let mut seen_names = HashSet::new();
    let mut apps = Vec::new();
    for dir in dirs {
        let mut files = Vec::new();
        collect(&dir.join("applications"), &dir.join("applications"), &mut files);
        files.sort();
        for (id, path) in files {
            if !seen_ids.insert(id.clone()) {
                continue;
            }
            if fs::metadata(&path).is_ok_and(|meta| meta.len() > MOST_DESKTOP_FILE) {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else { continue };
            if let Some(app) = parse_with(&id, &text, &desktops, on_path, desktop)
                && seen_names.insert(app.name.to_lowercase())
            {
                apps.push(app);
            }
        }
    }
    apps.sort_by_key(|app| app.name.to_lowercase());
    apps
}

/// Whether the app whose windows are `app_id`'s is an ordinary one, made for
/// a mouse: its desktop file is here, says what kind of app it is, and does
/// not call it a game, which may read the controller itself. (Wine's files,
/// for its games too, say nothing.)
pub fn for_a_mouse(app_id: &str) -> bool {
    ordinary(&installed_with(&data_dirs(), true), app_id)
}

fn ordinary(apps: &[App], app_id: &str) -> bool {
    let mut its = apps.iter().filter(|app| app.app_id.eq_ignore_ascii_case(app_id) || app.id.eq_ignore_ascii_case(app_id)).peekable();
    its.peek().is_some() && its.all(|app| !app.categories.is_empty() && !app.categories.iter().any(|category| category == "Game"))
}

/// The desktop files under `root`, with their ids.
fn collect(root: &Path, dir: &Path, files: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(root, &path, files);
        } else if path.extension().is_some_and(|ext| ext == "desktop") {
            let Ok(relative) = path.strip_prefix(root) else { continue };
            let id = relative.to_string_lossy().trim_end_matches(".desktop").replace('/', "-");
            files.push((id, path));
        }
    }
}

/// The desktops this session counts as, for `OnlyShowIn` and `NotShowIn`.
fn current_desktops() -> Vec<String> {
    std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .filter(|name| !name.is_empty())
        .map(|name| name.to_lowercase())
        .collect()
}

/// Whether a program can be found: an absolute path that exists, or a name
/// on `PATH`.
pub fn on_path(program: &str) -> bool {
    if program.contains('/') {
        return Path::new(program).exists();
    }
    std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

/// Reads one desktop file. `None` when it is not an app to show: see the
/// module's comment for what is left out. `desktops` are the session's
/// desktop names in lower case; `exists` says whether a `TryExec` program
/// is installed.
#[cfg(test)]
pub fn parse(id: &str, text: &str, desktops: &[String], exists: impl Fn(&str) -> bool) -> Option<App> {
    parse_with(id, text, desktops, exists, false)
}

/// `parse`, or (`desktop`) also for one `LEFT_OUT` on the TV.
fn parse_with(id: &str, text: &str, desktops: &[String], exists: impl Fn(&str) -> bool, desktop: bool) -> Option<App> {
    let mut in_entry = false;
    let mut keys: Vec<(&str, String)> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            // Only the main group; actions and the rest come after it.
            if in_entry {
                break;
            }
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry || line.starts_with('#') {
            continue;
        }
        // Translations (`Name[de]=`) are left for the plain key.
        if let Some((key, value)) = line.split_once('=')
            && !key.contains('[')
        {
            keys.push((key.trim(), unescape(value.trim())));
        }
    }
    let get = |key: &str| keys.iter().find(|(name, _)| *name == key).map(|(_, value)| value.as_str());
    let yes = |key: &str| get(key).is_some_and(|value| value.eq_ignore_ascii_case("true"));
    let list = |key: &str| -> Vec<String> {
        get(key).unwrap_or("").split(';').map(str::trim).filter(|part| !part.is_empty()).map(String::from).collect()
    };

    if get("Type") != Some("Application") || yes("NoDisplay") || yes("Hidden") || yes("Terminal") {
        return None;
    }
    let categories = list("Categories");
    let game = categories.iter().any(|category| category == "Game");
    if !desktop && !game && categories.iter().any(|category| LEFT_OUT.contains(&category.as_str())) {
        return None;
    }
    let only = list("OnlyShowIn");
    if !only.is_empty() && !only.iter().any(|name| desktops.contains(&name.to_lowercase())) {
        return None;
    }
    if list("NotShowIn").iter().any(|name| desktops.contains(&name.to_lowercase())) {
        return None;
    }
    if let Some(program) = get("TryExec").filter(|program| !program.is_empty())
        && !exists(program)
    {
        return None;
    }
    let exec = get("Exec").filter(|exec| !exec.trim().is_empty())?;
    // Steam's shortcuts for its games: the games are on the Games shelf.
    if exec.contains("steam://rungameid/") {
        return None;
    }
    // mpv only plays what it is given: alone it opens to an empty window
    // that wants a file dropped on it.
    if FILE_ONLY.contains(&id) {
        return None;
    }
    let name = get("Name").filter(|name| !name.is_empty())?.to_string();
    let icon = get("Icon").filter(|icon| !icon.is_empty()).map(String::from);
    let about = get("Comment").or(get("GenericName")).unwrap_or("").to_string();
    let command = command(exec, &name, icon.as_deref())?;
    Some(App {
        id: id.to_string(),
        name,
        about,
        command,
        icon,
        app_id: get("StartupWMClass").filter(|class| !class.is_empty()).unwrap_or(id).to_string(),
        categories,
    })
}

/// The desktop file escapes in a value: `\s`, `\n`, `\t`, `\r` and `\\`.
/// Others are left for the `Exec` quoting, which the shell reads the same way.
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// The longest command a desktop file may come to. A real one is a line;
/// a damaged one repeating `%c` after a long name could ask for gigabytes,
/// at every start.
const MOST_COMMAND: usize = 64 * 1024;

/// The biggest desktop file read (a real one is a few kilobytes).
const MOST_DESKTOP_FILE: u64 = 1024 * 1024;

/// An `Exec` line as a shell command. The codes for files and URLs are
/// taken out (nothing is being opened with the app), `%c` is the app's
/// name, `%i` its icon, and `%%` a plain `%`. None past `MOST_COMMAND`.
fn command(exec: &str, name: &str, icon: Option<&str>) -> Option<String> {
    let quote = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
    let mut out = String::with_capacity(exec.len());
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        if out.len() > MOST_COMMAND {
            return None;
        }
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('%') => out.push('%'),
            Some('c') => out.push_str(&quote(name)),
            Some('i') => {
                if let Some(icon) = icon {
                    out.push_str(&format!("--icon {}", quote(icon)));
                }
            }
            // Files, URLs, and the desktop file's own place, which is not kept.
            Some(_) | None => {}
        }
    }
    (out.len() <= MOST_COMMAND).then(|| out.trim().to_string())
}

/// Finds an icon by the name a desktop file gives it (or a path), in the
/// icon themes under `dirs`: the hicolor theme apps install into first,
/// then the common full themes, then `pixmaps`. Biggest first.
pub fn icon(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    if name.starts_with('/') {
        return Path::new(name).exists().then(|| PathBuf::from(name));
    }
    // "foo.png" is sometimes given for "foo".
    let name = name.strip_suffix(".png").or_else(|| name.strip_suffix(".svg")).unwrap_or(name);
    const THEMES: &[&str] = &["hicolor", "Papirus", "breeze", "Adwaita"];
    const SIZES: &[&str] = &["scalable", "512x512", "256x256", "192x192", "128x128", "96x96", "64x64", "48x48"];
    for theme in THEMES {
        for dir in dirs {
            let theme_dir = dir.join("icons").join(theme);
            if !theme_dir.is_dir() {
                continue;
            }
            for size in SIZES {
                for ext in ["svg", "png"] {
                    let path = theme_dir.join(format!("{size}/apps/{name}.{ext}"));
                    if path.exists() {
                        return Some(path);
                    }
                }
            }
        }
    }
    dirs.iter()
        .flat_map(|dir| ["svg", "png"].map(|ext| dir.join(format!("pixmaps/{name}.{ext}"))))
        .find(|path| path.exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Option<App> {
        parse("test", text, &["labwc".to_string()], |program| program == "kodi")
    }

    fn entry(lines: &str) -> String {
        format!("[Desktop Entry]\nType=Application\nName=Test\nExec=test\n{lines}\n")
    }

    #[test]
    fn an_ordinary_app_is_read() {
        let app = read(
            "[Desktop Entry]\nType=Application\nName=Kodi\nName[de]=Kodi DE\nGenericName=Media Center\n\
             Comment=Watch and listen\nExec=kodi --standalone %F\nTryExec=kodi\nIcon=kodi\n\
             Categories=AudioVideo;Video;TV;\nStartupWMClass=Kodi\n\
             [Desktop Action Fullscreen]\nName=Nope\nExec=other\n",
        )
        .expect("kept");
        assert_eq!(app.name, "Kodi");
        assert_eq!(app.about, "Watch and listen");
        assert_eq!(app.command, "kodi --standalone");
        assert_eq!(app.icon.as_deref(), Some("kodi"));
        assert_eq!(app.app_id, "Kodi");
        assert_eq!(app.categories, ["AudioVideo", "Video", "TV"]);
    }

    #[test]
    fn an_ordinary_app_is_made_for_a_mouse() {
        let app = |id: &str, app_id: &str, categories: &[&str]| App {
            id: id.into(),
            app_id: app_id.into(),
            categories: categories.iter().map(|name| name.to_string()).collect(),
            ..read(&entry("")).unwrap()
        };
        let apps = [app("thunar", "thunar", &["Utility", "FileManager"]), app("org.libretro.RetroArch", "retroarch", &["Game", "Emulator"])];
        assert!(ordinary(&apps, "Thunar"));
        assert!(!ordinary(&apps, "retroarch") && !ordinary(&apps, "org.libretro.RetroArch"));
        assert!(!ordinary(&[app("wine-Programs-Game", "game.exe", &[])], "game.exe"));
        // A window no desktop file is known for may be a game.
        assert!(!ordinary(&apps, "celeste.bin.x86_64"));
    }

    #[test]
    fn hidden_entries_are_left_out() {
        assert!(read(&entry("")).is_some());
        assert!(read(&entry("NoDisplay=true")).is_none());
        assert!(read(&entry("Hidden=true")).is_none());
        assert!(read(&entry("NoDisplay=false")).is_some());
        assert!(read("[Desktop Entry]\nType=Link\nName=Site\nURL=https://example.com\n").is_none());
        assert!(read("[Desktop Entry]\nType=Application\nExec=nameless\n").is_none(), "no name");
        assert!(read("[Desktop Entry]\nType=Application\nName=Nothing\n").is_none(), "no command");
    }

    #[test]
    fn terminals_settings_and_system_tools_are_left_out() {
        // As found on guac: foot, btop, blueman, the NixOS manual.
        assert!(read(&entry("Categories=System;TerminalEmulator;")).is_none());
        assert!(read(&entry("Terminal=true\nCategories=Utility;")).is_none());
        assert!(read(&entry("Categories=GTK;GNOME;Settings;HardwareSettings;")).is_none());
        assert!(read(&entry("Categories=System")).is_none());
        assert!(read(&entry("Categories=Monitor;")).is_none());
        assert!(read(&entry("Categories=PackageManager;")).is_none());
        // The desktop's own: Mousepad and Xarchiver.
        assert!(read(&entry("Categories=Utility;TextEditor;GTK;")).is_none());
        assert!(read(&entry("Categories=GTK;Utility;Archiving;Compression;")).is_none());
        assert!(read(&entry("Categories=Game;")).is_some());
        // Prism Launcher's.
        assert!(read(&entry("Categories=Game;ActionGame;AdventureGame;Simulation;PackageManager;")).is_some());
    }

    #[test]
    fn other_desktops_entries_are_left_out() {
        assert!(read(&entry("OnlyShowIn=XFCE;MATE;")).is_none());
        assert!(read(&entry("OnlyShowIn=labwc;")).is_some());
        assert!(read(&entry("NotShowIn=labwc;")).is_none());
        assert!(read(&entry("NotShowIn=GNOME;")).is_some());
    }

    #[test]
    fn missing_programs_and_steam_shortcuts_are_left_out() {
        assert!(read(&entry("TryExec=not-installed")).is_none());
        assert!(read(&entry("TryExec=kodi")).is_some());
        let shortcut = "[Desktop Entry]\nType=Application\nName=Celeste\nExec=steam steam://rungameid/504230\nCategories=Game;\n";
        assert!(read(shortcut).is_none());
    }

    #[test]
    fn mpv_is_left_out_but_other_players_stay() {
        let mpv = "[Desktop Entry]\nType=Application\nName=mpv\nExec=mpv --player-operation-mode=pseudo-gui -- %U\n\
                   Categories=AudioVideo;Audio;Video;Player;TV;\n";
        assert!(parse("mpv", mpv, &[], |_| true).is_none());
        // VLC opens to its own window with no file too.
        let vlc = "[Desktop Entry]\nType=Application\nName=VLC media player\nExec=/usr/bin/vlc --started-from-file %U\n\
                   Categories=AudioVideo;Player;Recorder;\n";
        assert_eq!(parse("vlc", vlc, &[], |_| true).unwrap().command, "/usr/bin/vlc --started-from-file");
        // Jellyfin's own client is a player too, but opens to its library.
        let jellyfin = "[Desktop Entry]\nType=Application\nName=Jellyfin\nExec=jellyfin-desktop\n\
                        Categories=AudioVideo;Video;Player;TV;\n";
        assert!(read(jellyfin).is_some());
        // A browser takes a URL but opens fine without one.
        let chrome = "[Desktop Entry]\nType=Application\nName=Chrome\nExec=/nix/store/x/bin/google-chrome-stable %U\n\
                      Categories=Network;WebBrowser;\n";
        assert_eq!(read(chrome).unwrap().command, "/nix/store/x/bin/google-chrome-stable");
    }

    #[test]
    fn field_codes_and_escapes() {
        assert_eq!(command("app --name %c %i %k %%done", "It's", Some("app")).unwrap(), r"app --name 'It'\''s' --icon 'app'  %done");
        assert_eq!(command("app %i", "App", None).unwrap(), "app");
        assert_eq!(command(r#"run "two  spaces" %U"#, "App", None).unwrap(), r#"run "two  spaces""#);
        assert_eq!(
            command(r#"env WINEPREFIX="/home/a/.wine" wine start %f"#, "App", None).unwrap(),
            r#"env WINEPREFIX="/home/a/.wine" wine start"#
        );
        // A damaged file asking for gigabytes is left out, not built.
        let name = "n".repeat(64 * 1024);
        assert_eq!(command(&"%c".repeat(65_536), &name, None), None);
        assert_eq!(command(&format!("app {}", "a".repeat(70 * 1024)), "App", None), None);
        assert_eq!(unescape(r"two\swords\\x\q"), r"two words\x\q");
        // As a Wine shortcut has it: the shell then reads `\\` as one backslash.
        let wine = r#"env WINEPREFIX="/p" wine C:\\\\ProgramData\\\\Start\\ Menu\\\\GG.lnk"#;
        assert_eq!(command(&unescape(wine), "GG", None).unwrap(), r#"env WINEPREFIX="/p" wine C:\\ProgramData\\Start\ Menu\\GG.lnk"#);
    }

    #[test]
    fn the_first_folder_wins_and_names_show_once() {
        let root = std::env::temp_dir().join(format!("molcajete-apps-{}", std::process::id()));
        let user = root.join("user");
        let system = root.join("system");
        for dir in [&user, &system] {
            fs::create_dir_all(dir.join("applications/sub")).unwrap();
        }
        let write = |dir: &Path, name: &str, text: &str| fs::write(dir.join("applications").join(name), text).unwrap();
        // The user's copy hides the system's.
        write(&user, "hidden.desktop", "[Desktop Entry]\nType=Application\nName=Hidden\nExec=x\nNoDisplay=true\n");
        write(&system, "hidden.desktop", "[Desktop Entry]\nType=Application\nName=Hidden\nExec=x\n");
        write(&system, "zebra.desktop", "[Desktop Entry]\nType=Application\nName=Zebra\nExec=zebra\n");
        write(&system, "sub/apple.desktop", "[Desktop Entry]\nType=Application\nName=apple\nExec=apple\n");
        // The same app under two ids, as Chrome is.
        write(&system, "com.example.Zebra.desktop", "[Desktop Entry]\nType=Application\nName=Zebra\nExec=zebra\n");
        let apps = installed(&[user.clone(), system.clone()]);
        let names: Vec<(&str, &str)> = apps.iter().map(|app| (app.name.as_str(), app.id.as_str())).collect();
        assert_eq!(names, [("apple", "sub-apple"), ("Zebra", "com.example.Zebra")]);

        // Icons: the hicolor theme first, biggest first, then pixmaps.
        fs::create_dir_all(system.join("icons/hicolor/48x48/apps")).unwrap();
        fs::create_dir_all(system.join("icons/hicolor/256x256/apps")).unwrap();
        fs::create_dir_all(user.join("pixmaps")).unwrap();
        fs::write(system.join("icons/hicolor/48x48/apps/zebra.png"), "").unwrap();
        fs::write(system.join("icons/hicolor/256x256/apps/zebra.png"), "").unwrap();
        fs::write(user.join("pixmaps/apple.svg"), "").unwrap();
        let dirs = [user.clone(), system.clone()];
        assert_eq!(icon("zebra", &dirs), Some(system.join("icons/hicolor/256x256/apps/zebra.png")));
        assert_eq!(icon("zebra.png", &dirs), Some(system.join("icons/hicolor/256x256/apps/zebra.png")));
        assert_eq!(icon("apple", &dirs), Some(user.join("pixmaps/apple.svg")));
        assert_eq!(icon("nothing", &dirs), None);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn bad_desktop_files_never_panic() {
        let sample = "[Desktop Entry]\nType=Application\nName=Kodi\nName[de]=Kodi DE\nGenericName=Media Center\n\
             Comment=Watch and listen\nExec=kodi --standalone %F \"%c\" %% \\\\s\nTryExec=kodi\nIcon=kodi\n\
             Categories=AudioVideo;Video;TV;\nStartupWMClass=Kodi\nOnlyShowIn=labwc;\nNotShowIn=GNOME;\n\
             [Desktop Action Fullscreen]\nName=Nope\nExec=other\n";
        for text in crate::fuzz::texts(sample) {
            read(&text);
            parse(&text, &text, std::slice::from_ref(&text), |_| true);
        }
    }
}
