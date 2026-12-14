//! Games added to Steam from outside its store (Steam's "Add a Non-Steam
//! Game", Prism Launcher on guac), from the signed-in user's
//! `shortcuts.vdf`. Started through Steam like the rest, so Steam's
//! controller settings apply to them too.

use std::{fs, path::PathBuf};

use super::{Download, Game, MOST_STEAM_FILE, newest_local_config, root};

/// One game added to Steam. `game.id` is the id Steam starts it by
/// (`steam://rungameid/<id>`).
#[derive(Debug, Clone, PartialEq)]
pub struct Shortcut {
    pub game: Game,
    /// The program's file name ("prismlauncher"), to find its window by.
    pub program: String,
    /// The icon Steam was given for it.
    pub icon: Option<PathBuf>,
}

/// The games the signed-in user added to Steam, hidden ones left out.
pub fn shortcuts() -> Vec<Shortcut> {
    let Some(path) = root().as_deref().and_then(newest_local_config).map(|path| path.with_file_name("shortcuts.vdf")) else {
        return Vec::new();
    };
    match fs::metadata(&path) {
        Ok(meta) if meta.len() <= MOST_STEAM_FILE => parse(&fs::read(&path).unwrap_or_default()),
        _ => Vec::new(),
    }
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
    let exe = text("Exe").unwrap_or("").trim().trim_matches('"');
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
        program: exe.rsplit('/').next().unwrap_or("").to_string(),
        icon,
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
        assert_eq!(found[0].program, "prismlauncher");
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
