//! Discord, as its web app (discord.com/app): signed in once, then used for
//! voice chat with a headset from the sofa.
//!
//! It runs in Chrome, in a profile of its own
//! (`~/.local/share/molcajete/discord`), so it stays signed in and never
//! mixes with the Browser tile's tabs, and in a window of its own
//! (`molcajete-discord`, from `--class`), which the home screen finds again
//! after it restarts, as it does YouTube's. Not as a Chrome app window
//! (`--app`): on Wayland those ignore `--class` and are named after the site
//! (`chrome-discord.com__app-Default`), which the home screen could not tell
//! from another profile's.
//!
//! It is sized and kept full screen as the Browser tile is: drawn half again
//! as big (`BROWSER_ZOOM`), started maximized, and put in full screen by the
//! compositor (`KEEP_FULLSCREEN` in windows.rs). Not `--kiosk`, which starts
//! Chrome in full screen itself: with the zoom, the browser started that way
//! now and then laid its pages out at the default window width, with black
//! bars either side.
//!
//! Unlike YouTube's TV app it is a desktop page, made for a mouse, so while it
//! is in front the controller is the browser's pointer (home/browser.rs):
//! the left stick moves, A clicks, the right stick scrolls, and Select + Y
//! opens the on-screen keyboard to type.
//!
//! The home button only brings the home screen forward: Discord goes on
//! running behind it, so a call stays connected through a game. Chrome
//! slows down pages that cannot be seen; Discord's own desktop app turns
//! that off for itself, and so does this (`chrome_args`).
//!
//! Started as `molcajete --discord` (`helper`, from main.rs), which gives
//! the profile the microphone and leave to notify (`grant`), starts Chrome and stays with it
//! until it exits, telling the home screen who is talking (voice.rs). It is
//! a process of its own, as YouTube's helper is, so a call goes on when the
//! home screen restarts.

pub mod voice;

use std::{
    io,
    path::{Path, PathBuf},
};

use serde_json::{Map, Value};

use crate::devtools;

/// The window's app id, from Chrome's `--class`.
pub const APP_ID: &str = "molcajete-discord";

/// Discord's web app: the signed-in app, or its sign-in page.
pub const URL: &str = "https://discord.com/app";

/// The site the microphone is granted to, as Chrome writes a site in its
/// settings: scheme, host and port.
const ORIGIN: &str = "https://discord.com:443";

/// The flag that starts the helper (`helper`).
const HELPER_FLAG: &str = "--discord";

/// Where this Chrome keeps its profile: the Discord sign-in lives here.
fn profile() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"));
    home.join(".local/share/molcajete/discord")
}

/// A shell command that opens Discord: this program, as its helper.
pub fn command() -> String {
    let program = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("molcajete"));
    format!("exec {} {HELPER_FLAG}", quote(&program.to_string_lossy()))
}

/// Whether this copy was started as Discord's helper (`molcajete --discord`).
pub fn helper(args: &[String]) -> bool {
    matches!(args, [_, flag, ..] if flag == HELPER_FLAG)
}

/// Discord's helper: gives the profile the microphone, starts its Chrome,
/// and returns its exit code once it has gone.
pub fn run_helper() -> i32 {
    let profile = profile();
    if let Err(error) = grant(&profile) {
        eprintln!("molcajete: discord: could not grant the microphone: {error}");
    }
    let mut chrome = std::process::Command::new("google-chrome-stable");
    chrome.args(chrome_args(&profile));
    devtools::exit_code("discord", devtools::run(chrome, &mut voice::Reader::new(), |_| ()))
}

/// Where people's pictures are kept, for the list of who is talking.
fn pictures() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache/molcajete/discord"))
}

/// The picture kept as `file` (`Person::picture`), if it is here.
pub fn picture_here(file: &str) -> Option<PathBuf> {
    pictures().map(|dir| dir.join(file)).filter(|path| path.is_file())
}

/// Downloads a picture and keeps it as `file`, in place of any other of the
/// same person's. Waits for it: not for the interface thread.
pub fn fetch_picture(file: &str, from: &str) -> Option<PathBuf> {
    let dir = pictures()?;
    std::fs::create_dir_all(&dir).ok()?;
    let mut response = crate::requests::api::agent().get(from).call().ok()?;
    if response.status().as_u16() != 200 {
        return None;
    }
    let bytes = response.body_mut().with_config().limit(2 << 20).read_to_vec().ok()?;
    if !crate::jellyfin::whole_picture(&bytes) {
        return None;
    }
    let path = dir.join(file);
    crate::library::write_cache(&path, |temp| std::fs::write(temp, &bytes)).ok()?;
    // The one they had before.
    let person = file.split_inclusive('-').next()?;
    for old in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        if old.file_name().to_str().is_some_and(|name| name != file && name.starts_with(person)) {
            let _ = std::fs::remove_file(old.path());
        }
    }
    Some(path)
}

/// Chrome's arguments, for the profile in `profile`. Maximized, then put in
/// full screen by the compositor (windows.rs), as the Browser tile is. The
/// three `--disable-` flags keep Chrome from slowing the page down while a
/// game or the home screen covers it, as Discord's desktop app does for
/// itself; Chrome takes them without a warning bar.
fn chrome_args(profile: &Path) -> Vec<String> {
    [
        &format!("--user-data-dir={}", profile.display()),
        &format!("--class={APP_ID}"),
        "--ozone-platform=wayland",
        "--start-maximized",
        &format!("--force-device-scale-factor={}", crate::library::BROWSER_ZOOM),
        "--no-first-run",
        "--no-default-browser-check",
        "--hide-crash-restore-bubble",
        "--disable-background-timer-throttling",
        "--disable-backgrounding-occluded-windows",
        "--disable-renderer-backgrounding",
        "--remote-debugging-pipe",
        URL,
    ]
    .map(String::from)
    .into()
}

/// Lets discord.com use the microphone in this profile without asking, and
/// say when there is a message (shown over a game by home/told.rs).
/// Discord's voice needs the first, and Chrome would ask with a small bubble
/// in a corner of the screen, fiddly to hit with the controller's pointer.
///
/// It is written into the profile's preferences before Chrome starts, as
/// the site setting Chrome itself saves when Allow is chosen in that bubble
/// (`media_stream_mic`, for `https://discord.com:443`). The other ways
/// were worse:
///
/// - `--use-fake-ui-for-media-stream` says yes for every site, and Chrome
///   puts up a bar across the top of the page ("You are using an unsupported
///   command-line flag") that stays until its X is clicked.
/// - Chrome's `AudioCaptureAllowedUrls` policy is set for the whole machine,
///   in every profile, and needs root.
///
/// The shape is the one Chrome 158 writes for other sites' settings in the
/// YouTube profile (`"https://www.youtube.com:443,*": {"setting": ...}`).
/// Discord's call has not been tried with it yet.
///
/// Written each time Discord starts, so a microphone blocked from Discord's
/// own page is allowed again; left alone when already allowed. Notifications
/// blocked there stay so. Preferences that are not JSON (damaged) are left for Chrome, which starts them again.
fn grant(profile: &Path) -> io::Result<()> {
    let path = profile.join("Default/Preferences");
    let old = match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let Some(new) = granted(old.as_deref())? else { return Ok(()) };
    std::fs::create_dir_all(profile.join("Default"))?;
    // Written whole and then put in place, so Chrome never reads half a file.
    let temp = path.with_extension("molcajete");
    std::fs::write(&temp, new)?;
    std::fs::rename(&temp, &path)
}

/// What Discord is allowed, by Chrome's names, and whether to allow it again
/// once it has been blocked.
const ALLOWED: [(&str, bool); 2] = [("media_stream_mic", true), ("notifications", false)];

/// Chrome's preferences (`old`, or none yet) with both allowed for Discord,
/// or None when there is nothing to add.
fn granted(old: Option<&str>) -> io::Result<Option<String>> {
    let bad = |what: &str| io::Error::new(io::ErrorKind::InvalidData, format!("Preferences: {what}"));
    let mut prefs: Value = match old {
        Some(text) => serde_json::from_str(text).map_err(|error| bad(&error.to_string()))?,
        None => Value::Object(Map::new()),
    };
    let mut changed = false;
    for (what, again) in ALLOWED {
        let mut at = prefs.as_object_mut().ok_or_else(|| bad("not an object"))?;
        for key in ["profile", "content_settings", "exceptions", what, &format!("{ORIGIN},*")] {
            at = at
                .entry(key)
                .or_insert_with(|| Value::Object(Map::new()))
                .as_object_mut()
                .ok_or_else(|| bad(&format!("{key} is not an object")))?;
        }
        // 1 is Allow (2 Block, 3 Ask).
        let now = at.get("setting").and_then(Value::as_u64);
        if now != Some(1) && (again || now != Some(2)) {
            at.insert("setting".into(), Value::from(1));
            changed = true;
        }
    }
    Ok(changed.then(|| prefs.to_string()))
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mic(prefs: &str) -> Option<i64> {
        let prefs: Value = serde_json::from_str(prefs).unwrap();
        prefs["profile"]["content_settings"]["exceptions"]["media_stream_mic"]["https://discord.com:443,*"]["setting"].as_i64()
    }

    #[test]
    fn the_command_starts_the_helper() {
        let command = command();
        assert!(command.starts_with("exec '/"), "{command}");
        assert!(command.ends_with("' --discord"), "{command}");
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert!(helper(&args(&["molcajete", "--discord"])));
        assert!(!helper(&args(&["molcajete"])));
        assert!(!helper(&args(&["molcajete", "--windowed"])));
        assert!(!helper(&args(&["molcajete", "--youtube", "--discord"])));
    }

    #[test]
    fn chrome_is_discord_in_its_own_profile_and_window() {
        let args = chrome_args(Path::new("/home/tv/.local/share/molcajete/discord"));
        assert!(args.contains(&"--user-data-dir=/home/tv/.local/share/molcajete/discord".to_string()));
        assert!(args.contains(&"--class=molcajete-discord".to_string()));
        // Sized and kept full screen as the browser is: started in full
        // screen (kiosk), Chrome can keep its default width.
        assert!(args.contains(&"--start-maximized".to_string()));
        assert!(!args.iter().any(|arg| arg == "--kiosk" || arg == "--start-fullscreen"));
        assert!(args.contains(&format!("--force-device-scale-factor={}", crate::library::BROWSER_ZOOM)));
        assert!(args.contains(&"--disable-backgrounding-occluded-windows".to_string()));
        assert_eq!(args.last().map(String::as_str), Some("https://discord.com/app"));
        // Not an app window, which would lose the class; and no flag that
        // puts up Chrome's warning bar.
        assert!(!args.iter().any(|arg| arg.starts_with("--app") || arg.contains("fake-ui")));
        assert!(profile().ends_with(".local/share/molcajete/discord"));
    }

    #[test]
    fn the_microphone_is_allowed_for_discord_alone() {
        // A new profile.
        let new = granted(None).unwrap().unwrap();
        assert_eq!(mic(&new), Some(1));
        // Chrome's own preferences keep everything else.
        let chrome = r#"{"browser":{"window_placement":{"maximized":true}},"profile":{"name":"Person 1","content_settings":{"exceptions":{"media_stream_mic":{"https://example.com:443,*":{"setting":2}},"notifications":{}}}}}"#;
        let prefs = granted(Some(chrome)).unwrap().unwrap();
        assert_eq!(mic(&prefs), Some(1));
        let granted: Value = serde_json::from_str(&prefs).unwrap();
        assert_eq!(granted["profile"]["name"], "Person 1");
        assert_eq!(granted["browser"]["window_placement"]["maximized"], true);
        assert_eq!(granted["profile"]["content_settings"]["exceptions"]["media_stream_mic"]["https://example.com:443,*"]["setting"], 2);
        assert_eq!(granted["profile"]["content_settings"]["exceptions"]["notifications"]["https://discord.com:443,*"]["setting"], 1);
    }

    #[test]
    fn a_blocked_microphone_is_allowed_again_and_an_allowed_one_left_alone() {
        let blocked = r#"{"profile":{"content_settings":{"exceptions":{"media_stream_mic":{"https://discord.com:443,*":{"last_modified":"13400000000000000","setting":2}}}}}}"#;
        let allowed = granted(Some(blocked)).unwrap().unwrap();
        assert_eq!(mic(&allowed), Some(1));
        assert!(allowed.contains("\"last_modified\":\"13400000000000000\""));
        assert_eq!(granted(Some(&allowed)).unwrap(), None);
        // Notifications blocked by hand stay blocked.
        let quiet = r#"{"profile":{"content_settings":{"exceptions":{"media_stream_mic":{"https://discord.com:443,*":{"setting":1}},"notifications":{"https://discord.com:443,*":{"setting":2}}}}}}"#;
        assert_eq!(granted(Some(quiet)).unwrap(), None);
    }

    #[test]
    fn damaged_preferences_are_left_for_chrome() {
        assert!(granted(Some("{\"profile\": ")).is_err());
        assert!(granted(Some("[]")).is_err());
        assert!(granted(Some(r#"{"profile":{"content_settings":7}}"#)).is_err());
        for text in crate::fuzz::texts(r#"{"profile":{"content_settings":{"exceptions":{"media_stream_mic":{}}}}}"#) {
            let _ = granted(Some(&text));
        }
    }

    #[test]
    fn the_grant_is_written_into_the_profile() {
        let profile = std::env::temp_dir().join(format!("molcajete-discord-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&profile);
        let prefs = profile.join("Default/Preferences");
        grant(&profile).unwrap();
        assert_eq!(mic(&std::fs::read_to_string(&prefs).unwrap()), Some(1));
        assert!(!profile.join("Default/Preferences.molcajete").exists());
        // Damaged: left as it was.
        std::fs::write(&prefs, "{oops").unwrap();
        assert!(grant(&profile).is_err());
        assert_eq!(std::fs::read_to_string(&prefs).unwrap(), "{oops");
        std::fs::remove_dir_all(&profile).unwrap();
    }
}
