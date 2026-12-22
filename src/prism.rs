//! What Prism Launcher knows of its Minecraft instances, for those added to
//! Steam (steam/shortcuts.rs), which knows none of it, and for the one being
//! played: its name, when each was last played and for how long, its icon,
//! and pictures for its tile. A modpack
//! made with FancyMenu brings a title screen of its own, whose background
//! and logo stand in for the ones Steam has of its games; any other has its
//! newest screenshot behind it.
//!
//! Only ever read, never written.

use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::steam::read_text;

/// One Minecraft, with its own mods, worlds and settings.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Instance {
    pub name: String,
    /// Seconds since 1970 it was last started, 0 if never.
    pub last_played: u64,
    pub minutes: u64,
    pub icon: Option<PathBuf>,
    /// The picture for behind the screen, and its title's logo.
    pub hero: Option<PathBuf>,
    pub logo: Option<PathBuf>,
}

/// The instance in the folder called `folder`, if Prism Launcher has it.
pub fn instance(folder: &str) -> Option<Instance> {
    let root = root()?;
    read(&instances(&root), &root.join("icons"), folder)
}

/// The instance being played, and its folder: Minecraft's Java is at work in
/// it. The newest, should there be two.
pub fn playing() -> Option<(String, Instance)> {
    let root = root()?;
    let instances = instances(&root);
    let folders = fs::read_dir("/proc").ok()?.flatten().filter_map(|entry| {
        let process = entry.path();
        // Only this user's can be read.
        let java = fs::read_to_string(process.join("comm")).is_ok_and(|name| name.trim() == "java");
        folder(&instances, &fs::read_link(process.join("cwd")).ok().filter(|_| java)?)
    });
    folders.filter_map(|folder| Some((folder.clone(), read(&instances, &root.join("icons"), &folder)?))).max_by_key(|(_, instance)| instance.last_played)
}

/// The folder, of those in `instances`, that `dir` is in.
fn folder(instances: &Path, dir: &Path) -> Option<String> {
    Some(dir.strip_prefix(instances).ok()?.components().next()?.as_os_str().to_str()?.to_string())
}

/// Where Prism Launcher keeps its instances.
fn instances(root: &Path) -> PathBuf {
    let settings = read_text(&root.join("prismlauncher.cfg")).unwrap_or_default();
    let dir = value(&settings, "InstanceDir").filter(|dir| !dir.is_empty()).unwrap_or("instances");
    // An absolute one stands as it is.
    root.join(dir)
}

/// The instance a command line's options start: `--launch <folder>`, or `-l`.
pub fn launched(options: &str) -> Option<String> {
    let mut words = words(options).into_iter();
    while let Some(word) = words.next() {
        if word == "--launch" || word == "-l" {
            return words.next();
        }
        if let Some(folder) = word.strip_prefix("--launch=") {
            return Some(folder.to_string());
        }
    }
    None
}

/// Prism Launcher's own folder.
fn root() -> Option<PathBuf> {
    let data = crate::apps::data_dirs().into_iter().next().map(|dir| dir.join("PrismLauncher"));
    let flatpak = std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join(".var/app/org.prismlauncher.PrismLauncher/data/PrismLauncher"));
    [data, flatpak].into_iter().flatten().find(|dir| dir.is_dir())
}

fn read(instances: &Path, icons: &Path, folder: &str) -> Option<Instance> {
    // One folder's name, nothing that leads elsewhere.
    if folder.is_empty() || folder.starts_with('.') || folder.contains('/') {
        return None;
    }
    let dir = instances.join(folder);
    let settings = read_text(&dir.join("instance.cfg"))?;
    let number = |key| value(&settings, key).and_then(|text| text.parse::<u64>().ok()).unwrap_or(0);
    let game = [dir.join("minecraft"), dir.join(".minecraft")].into_iter().find(|dir| dir.is_dir());
    let art = game.as_deref().and_then(title_screen);
    let (hero, logo) = match art {
        Some((hero, logo)) => (Some(hero), logo),
        None => (game.as_deref().and_then(newest_screenshot), None),
    };
    // One chosen in Prism Launcher, or else the modpack's own.
    let chosen = value(&settings, "iconKey").filter(|key| !key.is_empty() && *key != "default" && !key.contains('/')).and_then(|key| {
        let named = [String::new(), ".png".into(), ".svg".into(), ".jpg".into()].map(|end| icons.join(format!("{key}{end}")));
        named.into_iter().find(|path| path.is_file())
    });
    Some(Instance {
        name: value(&settings, "name").filter(|name| !name.is_empty()).unwrap_or(folder).to_string(),
        last_played: number("lastLaunchTime") / 1000,
        minutes: number("totalTimePlayed") / 60,
        icon: chosen.or_else(|| game.map(|game| game.join("icon.png")).filter(|path| path.is_file())),
        hero,
        logo,
    })
}

/// A line's value in one of Prism Launcher's settings files.
fn value<'a>(settings: &'a str, key: &str) -> Option<&'a str> {
    settings.lines().find_map(|line| Some(line.trim().strip_prefix(key)?.strip_prefix('=')?.trim().trim_matches('"')))
}

/// The background picture and logo of the title screen a modpack made with
/// FancyMenu: from its layouts, the picture shown behind the screen, and the
/// first picture put on it.
fn title_screen(game: &Path) -> Option<(PathBuf, Option<PathBuf>)> {
    let layouts = fs::read_dir(game.join("config/fancymenu/customization")).ok()?;
    let mut layouts: Vec<PathBuf> = layouts.flatten().map(|entry| entry.path()).filter(|path| path.extension().is_some_and(|end| end == "txt")).collect();
    layouts.sort();
    layouts.iter().find_map(|path| {
        let (hero, logo) = layout(&read_text(path)?)?;
        let file = |name: &str| {
            // Of the modpack's own files, and nothing outside them.
            let name = name.trim_start_matches('/');
            let safe = !name.split('/').any(|part| part == "..");
            let picture = [".png", ".jpg", ".jpeg"].iter().any(|end| name.to_lowercase().ends_with(end));
            Some(game.join(name)).filter(|path| safe && picture && path.is_file())
        };
        Some((file(&hero)?, logo.and_then(|logo| file(&logo))))
    })
}

/// The background and the first picture of a FancyMenu layout of the title
/// screen, as it names them.
fn layout(text: &str) -> Option<(String, Option<String>)> {
    let (mut title, mut hero, mut logo) = (false, None, None);
    // Each `name { … }` block's lines.
    for block in text.split('}') {
        let Some((name, body)) = block.split_once('{') else { continue };
        let field = |key: &str| {
            body.lines().find_map(|line| line.split_once('=').filter(|(name, _)| name.trim() == key).map(|(_, value)| value.trim()))
        };
        let local = |key| field(key)?.strip_prefix("[source:local]").map(str::to_string);
        match name.trim().rsplit('\n').next().unwrap_or_default().trim() {
            "layout-meta" => title = field("identifier") == Some("title_screen") && field("is_enabled") != Some("false"),
            "menu_background" if hero.is_none() && field("background_type") == Some("image") && field("show_background") != Some("false") => {
                hero = local("image_path");
            }
            "element" if logo.is_none() && field("element_type") == Some("image") => logo = local("source"),
            _ => {}
        }
    }
    hero.filter(|_| title).map(|hero| (hero, logo))
}

/// The newest of its screenshots (F2 in the game), whose names are when
/// each was taken.
fn newest_screenshot(game: &Path) -> Option<PathBuf> {
    let shots = fs::read_dir(game.join("screenshots")).ok()?;
    shots.flatten().map(|entry| entry.path()).filter(|path| path.extension().is_some_and(|end| end == "png")).max()
}

/// A command line's words, with quotes taken off.
fn words(line: &str) -> Vec<String> {
    let (mut words, mut word, mut quote) = (Vec::new(), None::<String>, None);
    for c in line.chars() {
        match quote {
            Some(open) if c == open => quote = None,
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            None if c.is_whitespace() => words.extend(word.take()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_instance_a_shortcut_starts() {
        assert_eq!(launched("--launch BetterCreate").as_deref(), Some("BetterCreate"));
        assert_eq!(launched("-a me -l \"All the Mods 10\" --offline x").as_deref(), Some("All the Mods 10"));
        assert_eq!(launched("--launch=Vanilla").as_deref(), Some("Vanilla"));
        assert_eq!(launched("--show Vanilla"), None);
        assert_eq!(launched("--launch"), None);
        assert_eq!(launched(""), None);
    }

    const LAYOUT: &str = "type = fancymenu_layout\n\nlayout-meta {\n  identifier = title_screen\n  is_enabled = true\n}\n\n\
        menu_background {\n  background_type = color_fancymenu\n  show_background = false\n}\n\n\
        menu_background {\n  background_type = image\n  show_background = true\n  image_path = [source:local]/config/fancymenu/assets/bg.png\n}\n\n\
        element {\n  source = [source:local]/config/fancymenu/assets/title.png\n  element_type = image\n}\n";

    #[test]
    fn reads_a_title_screen() {
        let art = |hero: &str, logo: Option<&str>| Some((hero.to_string(), logo.map(str::to_string)));
        assert_eq!(layout(LAYOUT), art("/config/fancymenu/assets/bg.png", Some("/config/fancymenu/assets/title.png")));
        // Another screen's, one switched off, a colour, a web address: none.
        assert_eq!(layout(&LAYOUT.replace("title_screen", "pause_screen")), None);
        assert_eq!(layout(&LAYOUT.replace("is_enabled = true", "is_enabled = false")), None);
        assert_eq!(layout(&LAYOUT.replace("show_background = true", "show_background = false")), None);
        assert_eq!(layout(&LAYOUT.replace("[source:local]/config/fancymenu/assets/bg", "[source:web]https://x/bg")), None);
        assert_eq!(layout("}{}}{ element {"), None);
    }

    #[test]
    fn reads_an_instance() {
        let dir = std::env::temp_dir().join(format!("molcajete-prism-{}", std::process::id()));
        let game = dir.join("instances/Pack/minecraft");
        for folder in ["config/fancymenu/customization", "config/fancymenu/assets", "screenshots"] {
            fs::create_dir_all(game.join(folder)).unwrap();
        }
        let look = |folder: &str| read(&dir.join("instances"), &dir.join("icons"), folder);
        assert_eq!(look("Pack"), None);
        fs::write(dir.join("instances/Pack/instance.cfg"), "[General]\nname=My Pack\niconKey=default\nlastLaunchTime=1797649964705\nlastTimePlayed=18807\ntotalTimePlayed=23067\n").unwrap();
        let bare = look("Pack").unwrap();
        assert_eq!((bare.name.as_str(), bare.last_played, bare.minutes), ("My Pack", 1797649964, 384));
        // The one a running Java belongs to.
        assert_eq!(folder(&dir.join("instances"), &game).as_deref(), Some("Pack"));
        assert_eq!(folder(&dir.join("instances"), &dir), None);
        assert_eq!((bare.icon, bare.hero, bare.logo), (None, None, None));
        // Its own icon, and its newest screenshot.
        for file in ["icon.png", "screenshots/2026-12-01_20.00.00.png", "screenshots/2026-12-13_23.48.01.png"] {
            fs::write(game.join(file), "").unwrap();
        }
        let shot = look("Pack").unwrap();
        assert_eq!(shot.icon, Some(game.join("icon.png")));
        assert_eq!(shot.hero, Some(game.join("screenshots/2026-12-13_23.48.01.png")));
        // A title screen of its own comes first, with a logo if that is there.
        fs::write(game.join("config/fancymenu/customization/title.txt"), LAYOUT).unwrap();
        assert_eq!(look("Pack").unwrap().hero, shot.hero);
        fs::write(game.join("config/fancymenu/assets/bg.png"), "").unwrap();
        let art = look("Pack").unwrap();
        assert_eq!((art.hero, art.logo), (Some(game.join("config/fancymenu/assets/bg.png")), None));
        fs::write(game.join("config/fancymenu/assets/title.png"), "").unwrap();
        assert_eq!(look("Pack").unwrap().logo, Some(game.join("config/fancymenu/assets/title.png")));
        // Never anywhere else.
        assert_eq!(look("../instances/Pack"), None);
        assert_eq!(look(""), None);
        fs::remove_dir_all(&dir).unwrap();
    }
}
