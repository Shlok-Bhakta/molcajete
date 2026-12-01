//! YouTube, in YouTube's own TV interface (youtube.com/tv): the one smart
//! TVs and consoles run. It is made for a remote: it moves with the arrow
//! keys, Enter and Escape, and signs in with a code on the phone
//! (yt.be/activate), so a Premium account is signed in the usual way and
//! plays without ads.
//!
//! It runs in Chrome, in a profile of its own (so it stays signed in and
//! never mixes with the Browser tile's tabs), in kiosk mode, and with a TV's
//! user agent: given a desktop one, youtube.com/tv sends the browser to the
//! desktop site instead.
//!
//! While it is in front the home screen keeps the controllers and presses
//! the keys a TV remote would (see `remote_key`), so the controller works
//! like the remote YouTube expects, and Chrome never also reads the pad
//! itself. A remote that is a keyboard underneath (most PC and Bluetooth
//! TV remotes) types straight into it.
//!
//! Phones cast to it through dial.rs, or by pairing in YouTube's own
//! Settings > Link with TV code.

use std::path::PathBuf;

use evdev::KeyCode;

use crate::input::Nav;

/// The window's app id, from Chrome's `--class`.
pub const APP_ID: &str = "molcajete-youtube";

/// YouTube's TV interface.
pub const TV_URL: &str = "https://www.youtube.com/tv";

/// Where this Chrome keeps its profile: the YouTube sign-in lives here.
fn profile() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"));
    home.join(".local/share/molcajete/youtube")
}

/// The flag that names this Chrome's profile, which also tells its
/// processes apart from the Browser tile's.
fn profile_flag() -> String {
    format!("--user-data-dir={}", profile().display())
}

/// A shell command that opens `url` (YouTube's TV interface, perhaps with a
/// phone's pairing code) in YouTube's own Chrome.
///
/// The user agent is a TV's (Samsung's Tizen) on top of the Chrome that is
/// really running, read at launch, so YouTube offers the video formats this
/// Chrome can play. Without a TV in it youtube.com/tv sends Chrome to the
/// desktop site.
pub fn command(url: &str) -> String {
    format!(
        "v=$(google-chrome-stable --version 2>/dev/null | grep -o '[0-9][0-9]*' | head -1); \
         exec google-chrome-stable {profile} --class={APP_ID} --ozone-platform=wayland --kiosk \
         --no-first-run --no-default-browser-check --hide-crash-restore-bubble \
         --autoplay-policy=no-user-gesture-required \
         --user-agent=\"Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/${{v:-150}}.0.0.0 Safari/537.36 SMART-TV; Tizen 6.0\" \
         {url}",
        profile = quote(&profile_flag()),
        url = quote(url),
    )
}

/// The page a phone's cast opens: YouTube's TV interface given what the
/// phone sent (its pairing code, and the video to start). Anything but
/// plain form-encoded text is refused, since it ends up on a command line.
pub fn cast_url(query: &str) -> Option<String> {
    let query = query.trim();
    let plain = |c: char| c.is_ascii_alphanumeric() || "-._~%&=+".contains(c);
    if query.is_empty() {
        return Some(TV_URL.to_string());
    }
    query.chars().all(plain).then(|| format!("{TV_URL}?{query}"))
}

/// Ends YouTube's Chrome, if it is running, and waits until it has gone, so
/// a new one can start in the same profile. Only its own processes: they are
/// the ones started with its profile.
pub fn stop_and_wait() {
    let flag = profile_flag();
    // Casts wait on this one at a time (home/browser.rs): each tool gets a
    // time limit, so one that hangs cannot hold up every cast after it.
    let run = |program: &str, args: &[&str]| crate::tools::output_within(std::process::Command::new(program).args(args), std::time::Duration::from_secs(3));
    let running = || run("pgrep", &["-f", "--", &flag]).is_some_and(|out| out.status.success());
    if !running() {
        return;
    }
    let _ = run("pkill", &["-f", "--", &flag]);
    for _ in 0..40 {
        if !running() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    let _ = run("pkill", &["-KILL", "-f", "--", &flag]);
}

/// The key a TV remote would press for a controller move, while YouTube is
/// in front. Escape is the remote's Back. X plays and pauses. The home
/// button, Select + Start and Select + Y keep their meaning everywhere, so
/// they are not here.
pub fn remote_key(nav: Nav) -> Option<KeyCode> {
    Some(match nav {
        Nav::Left => KeyCode::KEY_LEFT,
        Nav::Right => KeyCode::KEY_RIGHT,
        Nav::Up => KeyCode::KEY_UP,
        Nav::Down => KeyCode::KEY_DOWN,
        Nav::Select => KeyCode::KEY_ENTER,
        Nav::Back => KeyCode::KEY_ESC,
        Nav::Secondary => KeyCode::KEY_PLAYPAUSE,
        Nav::Details | Nav::Search | Nav::Home | Nav::HomeButton | Nav::Keyboard => return None,
    })
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cast_opens_the_tv_page_with_what_the_phone_sent() {
        assert_eq!(
            cast_url("pairingCode=1f2e-3d4c&v=dQw4w9WgXcQ&t=0").as_deref(),
            Some("https://www.youtube.com/tv?pairingCode=1f2e-3d4c&v=dQw4w9WgXcQ&t=0")
        );
        assert_eq!(cast_url("").as_deref(), Some(TV_URL));
        assert_eq!(cast_url("a=b%20c+d\r\n").as_deref(), Some("https://www.youtube.com/tv?a=b%20c+d"));
    }

    #[test]
    fn a_cast_never_reaches_the_shell() {
        for bad in ["v=1'; rm -rf ~", "v=$(id)", "v=1`id`", "v=1 2", "v=\"x\"", "v=1;id", "v=1|id"] {
            assert_eq!(cast_url(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_command_names_its_own_profile_and_window() {
        let command = command("https://www.youtube.com/tv?v=abc");
        assert!(command.contains("--class=molcajete-youtube"));
        assert!(command.contains("--kiosk"));
        assert!(command.contains("/.local/share/molcajete/youtube'"));
        assert!(command.contains("SMART-TV"));
        assert!(command.ends_with("'https://www.youtube.com/tv?v=abc'"));
    }

    #[test]
    fn the_controller_is_a_remote() {
        assert_eq!(remote_key(Nav::Up), Some(KeyCode::KEY_UP));
        assert_eq!(remote_key(Nav::Select), Some(KeyCode::KEY_ENTER));
        assert_eq!(remote_key(Nav::Back), Some(KeyCode::KEY_ESC));
        assert_eq!(remote_key(Nav::Secondary), Some(KeyCode::KEY_PLAYPAUSE));
        // These go home, open the keyboard or quick settings, as everywhere.
        for nav in [Nav::Home, Nav::HomeButton, Nav::Keyboard] {
            assert_eq!(remote_key(nav), None);
        }
    }
}
