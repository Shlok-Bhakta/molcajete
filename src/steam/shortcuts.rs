//! Games added to Steam from outside its store (Steam's "Add a Non-Steam
//! Game", Prism Launcher on guac), from the signed-in user's
//! `shortcuts.vdf`. Started through Steam like the rest, so Steam's
//! controller settings apply to them too.
//!
//! Steam keeps little about these: no play time, and no pictures but what
//! was put in by hand ("Set custom artwork"). A Minecraft from Prism
//! Launcher has both from there (prism.rs).

use std::{
    fs,
    path::{Path, PathBuf},
};

use super::{Download, Game, MOST_STEAM_FILE, newest_local_config, root};

/// One game added to Steam. `game.id` is the id Steam starts it by
/// (`steam://rungameid/<id>`).
#[derive(Debug, Clone, PartialEq)]
pub struct Shortcut {
    pub game: Game,
    /// The icon Steam was given for it.
    pub icon: Option<PathBuf>,
    /// The picture for behind the screen, and its title's logo.
    pub hero: Option<PathBuf>,
    pub logo: Option<PathBuf>,
    /// The Prism Launcher instance it starts, by its folder.
    minecraft: Option<String>,
    /// What starts it, for one that is not Steam's at all: a Prism Launcher
    /// instance nobody added.
    pub command: Option<String>,
}

impl Shortcut {
    /// The pictures put in by hand in Steam, which keeps them in `grid`
    /// under the shortcut's own number.
    fn own_art(&mut self, grid: &Path) {
        let Some(appid) = self.game.id.parse::<u64>().ok().map(|id| id >> 32) else { return };
        let art = |kind: &str| ["png", "jpg"].iter().map(|end| grid.join(format!("{appid}_{kind}.{end}"))).find(|path| path.is_file());
        self.hero = art("hero");
        self.logo = art("logo");
    }

    /// What Prism Launcher knows of the Minecraft it starts. Pictures put
    /// in by hand stay.
    fn add_prism(&mut self, instance: crate::prism::Instance) {
        self.game.last_played = self.game.last_played.max(instance.last_played);
        self.game.minutes = instance.minutes;
        self.icon = instance.icon.or(self.icon.take());
        if self.hero.is_none() {
            self.hero = instance.hero;
            self.logo = self.logo.take().or(instance.logo);
        }
    }
}

/// The games that are not from Steam's store: those added to Steam, and
/// Prism Launcher's instances that were not.
pub fn shortcuts() -> Vec<Shortcut> {
    let mut found = added();
    let not_added = instances(&found, crate::prism::all());
    found.extend(not_added);
    found
}

/// The `known` instances of Prism Launcher's that none of `added` starts.
fn instances(added: &[Shortcut], known: Vec<(String, crate::prism::Instance)>) -> Vec<Shortcut> {
    let new = known.into_iter().filter(|(folder, _)| !added.iter().any(|shortcut| shortcut.minecraft.as_ref() == Some(folder)));
    new.map(|(folder, instance)| {
        let game = Game { id: crate::prism::id(&folder), name: instance.name.clone(), installed: true, last_played: 0, minutes: 0, download: Download::None };
        let command = Some(crate::prism::command(&folder));
        let mut shortcut = Shortcut { game, icon: None, hero: None, logo: None, minecraft: Some(folder), command };
        shortcut.add_prism(instance);
        shortcut
    })
    .collect()
}

/// The games the signed-in user added to Steam, hidden ones left out.
fn added() -> Vec<Shortcut> {
    let Some(path) = root().as_deref().and_then(newest_local_config).map(|path| path.with_file_name("shortcuts.vdf")) else {
        return Vec::new();
    };
    let mut found = match fs::metadata(&path) {
        Ok(meta) if meta.len() <= MOST_STEAM_FILE => parse(&fs::read(&path).unwrap_or_default()),
        _ => Vec::new(),
    };
    for shortcut in &mut found {
        shortcut.own_art(&path.with_file_name("grid"));
        if let Some(instance) = shortcut.minecraft.as_deref().and_then(crate::prism::instance) {
            shortcut.add_prism(instance);
        }
    }
    found
}

/// A value in Steam's binary VDF.
enum Value {
    Map(Vec<(String, Value)>),
    Text(String),
    Number(u32),
}

/// How deep maps may nest. A real file has three levels.
const MOST_DEPTH: usize = 8;

fn parse(bytes: &[u8]) -> Vec<Shortcut> {
    let mut rest = bytes;
    let Some(top) = map(&mut rest, 0) else { return Vec::new() };
    let Some(Value::Map(entries)) = find(&top, "shortcuts") else { return Vec::new() };
    entries.iter().filter_map(|(_, entry)| if let Value::Map(entry) = entry { shortcut(entry) } else { None }).collect()
}

fn shortcut(entry: &[(String, Value)]) -> Option<Shortcut> {
    let text = |key| match find(entry, key) {
        Some(Value::Text(text)) => Some(text.as_str()),
        _ => None,
    };
    let number = |key| match find(entry, key) {
        Some(Value::Number(number)) => *number,
        _ => 0,
    };
    let appid = number("appid");
    let name = text("AppName").filter(|name| !name.trim().is_empty())?;
    if appid == 0 || number("IsHidden") != 0 {
        return None;
    }
    let icon = text("icon").filter(|icon| !icon.is_empty()).map(PathBuf::from).filter(|icon| icon.is_file());
    Some(Shortcut {
        game: Game {
            // How Steam turns a shortcut's appid into the id it is started by.
            id: ((appid as u64) << 32 | 0x0200_0000).to_string(),
            name: name.to_string(),
            installed: true,
            last_played: number("LastPlayTime") as u64,
            minutes: 0,
            download: Download::None,
        },
        icon,
        hero: None,
        logo: None,
        command: None,
        minecraft: text("Exe").filter(|exe| exe.to_lowercase().contains("prismlauncher")).and(text("LaunchOptions")).and_then(crate::prism::launched),
    })
}

/// A key's value; Steam has written some keys in lower case over the years.
fn find<'a>(map: &'a [(String, Value)], key: &str) -> Option<&'a Value> {
    map.iter().find(|(name, _)| name.eq_ignore_ascii_case(key)).map(|(_, value)| value)
}

/// The entries of a map up to its end byte. `None` for anything damaged.
fn map(bytes: &mut &[u8], depth: usize) -> Option<Vec<(String, Value)>> {
    if depth > MOST_DEPTH {
        return None;
    }
    let mut entries = Vec::new();
    loop {
        let (&kind, rest) = bytes.split_first()?;
        *bytes = rest;
        if kind == 8 {
            return Some(entries);
        }
        let key = text(bytes)?;
        let value = match kind {
            0 => Value::Map(map(bytes, depth + 1)?),
            1 => Value::Text(text(bytes)?),
            2 => {
                let (number, rest) = bytes.split_first_chunk::<4>()?;
                *bytes = rest;
                Value::Number(u32::from_le_bytes(*number))
            }
            _ => return None,
        };
        entries.push((key, value));
    }
}

/// A string up to its zero byte.
fn text(bytes: &mut &[u8]) -> Option<String> {
    let end = bytes.iter().position(|&byte| byte == 0)?;
    let text = String::from_utf8_lossy(&bytes[..end]).into_owned();
    *bytes = &bytes[end + 1..];
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(index: &str, fields: &[(&str, Result<u32, &str>)]) -> Vec<u8> {
        let mut out = vec![0];
        out.extend(index.as_bytes());
        out.push(0);
        for (key, value) in fields {
            match value {
                Ok(number) => {
                    out.push(2);
                    out.extend(key.as_bytes());
                    out.push(0);
                    out.extend(number.to_le_bytes());
                }
                Err(text) => {
                    out.push(1);
                    out.extend(key.as_bytes());
                    out.push(0);
                    out.extend(text.as_bytes());
                    out.push(0);
                }
            }
        }
        // An empty tags map, as Steam writes it.
        out.extend(b"\0tags\0\x08");
        out.push(8);
        out
    }

    fn file(entries: &[Vec<u8>]) -> Vec<u8> {
        let mut out = b"\0shortcuts\0".to_vec();
        for entry in entries {
            out.extend(entry);
        }
        out.extend([8, 8]);
        out
    }

    #[test]
    fn reads_the_games_added_to_steam() {
        let prism = entry(
            "0",
            &[
                ("appid", Ok(3706030524)),
                ("AppName", Err("Prism Launcher")),
                ("Exe", Err("\"/run/current-system/sw/bin/prismlauncher\"")),
                ("IsHidden", Ok(0)),
                ("LastPlayTime", Ok(1765600000)),
            ],
        );
        let hidden = entry("1", &[("appid", Ok(2147483649)), ("AppName", Err("Hidden")), ("IsHidden", Ok(1))]);
        let unnamed = entry("2", &[("appid", Ok(2147483650)), ("AppName", Err(""))]);
        let found = parse(&file(&[prism, hidden, unnamed]));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].game.id, "15917279898591297536");
        assert_eq!(found[0].game.name, "Prism Launcher");
        assert_eq!(found[0].game.last_played, 1765600000);
        assert_eq!(found[0].minecraft, None);
    }

    #[test]
    fn a_minecraft_has_what_prism_launcher_knows() {
        let entry = entry(
            "0",
            &[
                ("appid", Ok(3706030524)),
                ("AppName", Err("My Pack")),
                ("Exe", Err("\"/run/current-system/sw/bin/prismlauncher\"")),
                ("LaunchOptions", Err("--launch MyPack")),
            ],
        );
        let mut found = parse(&file(&[entry])).remove(0);
        assert_eq!(found.minecraft.as_deref(), Some("MyPack"));
        assert_eq!((found.game.last_played, found.game.minutes), (0, 0));
        let known = crate::prism::Instance {
            name: "Better Create Aeronautics".into(),
            last_played: 1797649964,
            minutes: 384,
            icon: Some("pack.png".into()),
            hero: Some("bg.png".into()),
            logo: Some("title.png".into()),
        };
        let mut by_hand = found.clone();
        found.add_prism(known.clone());
        assert_eq!((found.game.last_played, found.game.minutes), (1797649964, 384));
        assert_eq!((found.icon, found.hero, found.logo), (known.icon.clone(), known.hero.clone(), known.logo.clone()));
        // Pictures put in by hand stay, and are not mixed with others.
        by_hand.hero = Some("mine.png".into());
        by_hand.add_prism(known);
        assert_eq!((by_hand.hero, by_hand.logo), (Some("mine.png".into()), None));
    }

    #[test]
    fn an_instance_nobody_added_is_started_by_prism_launcher() {
        let options = [("appid", Ok(3706030524)), ("AppName", Err("My Pack")), ("Exe", Err("prismlauncher")), ("LaunchOptions", Err("--launch MyPack"))];
        let added = parse(&file(&[entry("0", &options)]));
        let known = |name: &str| crate::prism::Instance { name: name.into(), last_played: 5, ..Default::default() };
        let new = instances(&added, vec![("MyPack".into(), known("My Pack")), ("Other".into(), known("Another"))]);
        assert_eq!(new.len(), 1);
        assert_eq!((new[0].game.id.as_str(), new[0].game.name.as_str(), new[0].game.last_played), ("prism-Other", "Another", 5));
        assert!(new[0].command.as_ref().is_some_and(|command| command.ends_with("--launch 'Other'")));
    }

    #[test]
    fn finds_the_pictures_put_in_by_hand() {
        let grid = std::env::temp_dir().join(format!("molcajete-grid-{}", std::process::id()));
        fs::create_dir_all(&grid).unwrap();
        let mut found = parse(&file(&[entry("0", &[("appid", Ok(3706030524)), ("AppName", Err("Prism Launcher"))])])).remove(0);
        found.own_art(&grid);
        assert_eq!((&found.hero, &found.logo), (&None, &None));
        fs::write(grid.join("3706030524_hero.jpg"), "").unwrap();
        fs::write(grid.join("3706030524_logo.png"), "").unwrap();
        found.own_art(&grid);
        assert_eq!(found.hero, Some(grid.join("3706030524_hero.jpg")));
        assert_eq!(found.logo, Some(grid.join("3706030524_logo.png")));
        fs::remove_dir_all(&grid).unwrap();
    }

    #[test]
    fn damaged_files_give_nothing() {
        let whole = file(&[entry("0", &[("appid", Ok(3706030524)), ("AppName", Err("Prism Launcher"))])]);
        for end in 0..whole.len() {
            assert!(parse(&whole[..end]).is_empty(), "cut at {end}");
        }
        let deep: Vec<u8> = std::iter::repeat_n(*b"\0a\0", 100).flatten().collect();
        assert!(parse(&deep).is_empty());
    }
}
