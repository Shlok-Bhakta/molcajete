//! YouTube, in YouTube's own TV interface (youtube.com/tv): the one smart
//! TVs and consoles run. It is made for a remote: it moves with the arrow
//! keys, Enter and Escape, and signs in with a code on the phone
//! (yt.be/activate), so a Premium account is signed in the usual way and
//! plays without ads.
//!
//! It runs in Chrome, in a profile of its own (so it stays signed in and
//! never mixes with the Browser tile's tabs), in kiosk mode, and as a TV,
//! which takes three things, or YouTube sends the desktop site, or the TV
//! site with blurry pictures and video capped at 720p:
//!
//! - A real TV's user agent (Cobalt, YouTube's own TV browser, on a Sony
//!   BRAVIA). With a made-up one YouTube takes it for a generic smart TV and
//!   sends 320x180 thumbnails, stretched across the screen.
//! - Video decoded on the Intel GPU, through VA-API, when there is one
//!   (`intel_render_node`) and the compositor never scans out a client's
//!   buffer directly (`intel_is_safe`). On the NVIDIA card, which drives the
//!   screen, Chrome cannot decode in hardware, says so when the player asks,
//!   and the player caps itself (AV1 at 1080p, among others).
//! - `youtube/shim.js` in every page: the player asks whether 60 fps (or
//!   4K, or HDR) plays by adding `framerate=`, `width=` and so on to
//!   MediaSource.isTypeSupported, and a desktop Chrome says yes to anything
//!   (even 9999 fps), so the player trusts none of it and keeps to 30 fps,
//!   which for most 4K videos means 720p. The shim answers as a 4K SDR TV.
//!
//! Chrome 158 ignores --load-extension, so the shim goes in over Chrome's
//! DevTools protocol, on a pipe (devtools.rs). A script added that way lasts
//! as long as the connection, and Chrome quits when the pipe closes, so a
//! small process holds the pipe for Chrome's whole life: this same program,
//! run as `molcajete --youtube <url>` (`helper`, from main.rs), which starts
//! Chrome and exits with it. It is a process of its own, not a thread of the
//! home screen's, so YouTube survives the home screen restarting (after an
//! update, say) and keeps playing in 4K, as it always has; a thread would
//! have taken it down with every restart. Unlike an mpv left behind (which
//! once sat black in front of the next home screen), a YouTube left behind
//! is found again by its window, and the home screen goes on as its remote.
//!
//! While it is in front the home screen keeps the controllers and presses
//! the keys a TV remote would (see `remote_key`), so the controller works
//! like the remote YouTube expects, and Chrome never also reads the pad
//! itself. A remote that is a keyboard underneath (most PC and Bluetooth
//! TV remotes) types straight into it.
//!
//! Phones cast to it through dial.rs, or by pairing in YouTube's own
//! Settings > Link with TV code.

mod devtools;

use std::path::{Path, PathBuf};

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

/// The user agent of a real TV: Cobalt (YouTube's own TV browser) on a Sony
/// BRAVIA 4K. YouTube sends it 720p thumbnails and every video format.
const USER_AGENT: &str = "Mozilla/5.0 (Linux armeabi-v7a; Android 9) Cobalt/22.lts.3.306369-gold (unlike Gecko) \
     v8/8.8.278.17-jit gles Starboard/13, Sony_ATV_armeabi-v7a_2020/PTT1.190515.001.S70 (Sony, BRAVIA 4K VH2, Wired)";

/// The flag that starts YouTube's helper (`helper`).
const HELPER_FLAG: &str = "--youtube";

/// A shell command that opens `url` (YouTube's TV interface, perhaps with a
/// phone's pairing code) in YouTube's own Chrome: this program, as its
/// helper, which starts Chrome and holds its DevTools pipe. The profile flag
/// rides along unused, so `stop_and_wait` finds a YouTube that is still
/// starting, before its Chrome is there.
pub fn command(url: &str) -> String {
    let program = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("molcajete"));
    format!("exec {} {HELPER_FLAG} {} {}", quote(&program.to_string_lossy()), quote(url), quote(&profile_flag()))
}

/// The page to open, when this copy was started as YouTube's helper
/// (`molcajete --youtube <url>`).
pub fn helper(args: &[String]) -> Option<&str> {
    match args {
        [_, flag, url, ..] if flag == HELPER_FLAG => Some(url),
        _ => None,
    }
}

/// YouTube's helper: starts its Chrome on `url`, gives every page the shim,
/// and returns Chrome's exit code once it has gone (127 if Chrome is not
/// installed and 126 if it cannot run, as from a shell, so the tile says so).
pub fn run_helper(url: &str) -> i32 {
    // Which way it went, said every time, for the session log.
    let intel = match intel_render_node(Path::new("/sys/class/drm")) {
        None => {
            eprintln!("molcajete: youtube: no Intel GPU, so Chrome draws on the NVIDIA card, without hardware decode");
            None
        }
        Some(_) if !intel_is_safe() => {
            eprintln!(
                "molcajete: youtube: the compositor may scan out Chrome's buffers directly (no WLR_SCENE_DISABLE_DIRECT_SCANOUT=1), so Chrome draws on the NVIDIA card, without hardware decode"
            );
            None
        }
        Some(node) => {
            eprintln!("molcajete: youtube: Chrome draws and decodes on the Intel GPU ({})", node.display());
            Some(node)
        }
    };
    let mut chrome = std::process::Command::new("google-chrome-stable");
    chrome.args(chrome_args(intel.as_deref()));
    if intel.is_some() {
        chrome.env("LIBVA_DRIVER_NAME", "iHD");
    }
    match devtools::run(chrome, url) {
        Ok(status) => exit_code(status),
        Err(error) => {
            eprintln!("molcajete: youtube: could not start Chrome: {error}");
            match error.kind() {
                std::io::ErrorKind::NotFound => 127,
                std::io::ErrorKind::PermissionDenied => 126,
                _ => 1,
            }
        }
    }
}

/// The helper's exit code for how Chrome ended: its own code, or 128 plus
/// the signal that ended it, as a shell says it. A Chrome that crashed (or
/// was killed) as it started then reads as a failure to the tile
/// (home/apps.rs `launch_app`), not as a clean exit.
fn exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status.code().or_else(|| status.signal().map(|signal| 128 + signal)).unwrap_or(1)
}

/// Chrome's arguments. It opens about:blank, and devtools.rs sends it on to
/// YouTube once the page has the shim. `intel`: the Intel GPU's render
/// node, which then decodes video.
fn chrome_args(intel: Option<&Path>) -> Vec<String> {
    let mut args: Vec<String> = [
        &profile_flag(),
        &format!("--class={APP_ID}"),
        "--ozone-platform=wayland",
        "--kiosk",
        "--no-first-run",
        "--no-default-browser-check",
        "--hide-crash-restore-bubble",
        "--autoplay-policy=no-user-gesture-required",
        &format!("--user-agent={USER_AGENT}"),
        "--remote-debugging-pipe",
    ]
    .map(String::from)
    .into();
    if let Some(node) = intel {
        // VA-API on the Intel GPU (its iHD driver decodes VP9, AV1, HEVC and
        // H.264), while the NVIDIA card goes on drawing. Its checks are
        // skipped since they turn down this pairing; it was tried on the TV.
        args.push(
            "--enable-features=AcceleratedVideoDecodeLinuxGL,AcceleratedVideoDecodeLinuxZeroCopyGL,VaapiVideoDecoder,VaapiIgnoreDriverChecks"
                .into(),
        );
        args.push(format!("--render-node-override={}", node.display()));
    }
    args.push("about:blank".into());
    args
}

/// The Intel GPU's render node (`/dev/dri/renderD128`, say), from the
/// kernel's list under `drm` (`/sys/class/drm`): the first whose driver is
/// i915 or xe. None on a machine without one.
fn intel_render_node(drm: &Path) -> Option<PathBuf> {
    let mut nodes: Vec<String> = std::fs::read_dir(drm)
        .ok()?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("renderD"))
        .collect();
    nodes.sort();
    nodes.into_iter().find_map(|name| {
        let driver = std::fs::read_link(drm.join(&name).join("device/driver")).ok()?;
        let driver = driver.file_name()?.to_str()?;
        ["i915", "xe"].contains(&driver).then(|| PathBuf::from("/dev/dri").join(&name))
    })
}

/// Whether Chrome may draw on the Intel GPU. Its render node also makes
/// Chrome allocate its window's buffers there, and the compositor (labwc,
/// drawing on the NVIDIA card) is handed them. Composited, that is fine. But
/// wlroots puts a full-screen window's buffer straight on the screen when it
/// can (direct scanout), and given an Intel buffer the NVIDIA driver crashed
/// in the kernel (a NULL dereference in nv_drm_framebuffer_create, from
/// labwc's addfb2, two seconds after YouTube started), freezing the TV. So
/// only when the compositor itself runs with direct scanout off: it is asked
/// for its own environment, not this one's, since that is what it obeys.
fn intel_is_safe() -> bool {
    compositor_pid().and_then(|pid| std::fs::read(format!("/proc/{pid}/environ")).ok()).is_some_and(|environ| direct_scanout_off(&environ))
}

/// Whether an environment (`/proc/<pid>/environ`: NUL-separated) turns off
/// wlroots' direct scanout. wlroots takes only "1" as yes, and getenv the
/// first of a name given twice.
fn direct_scanout_off(environ: &[u8]) -> bool {
    const NAME: &[u8] = b"WLR_SCENE_DISABLE_DIRECT_SCANOUT=";
    environ.split(|&byte| byte == 0).find_map(|entry| entry.strip_prefix(NAME)).is_some_and(|value| value == b"1")
}

/// The compositor's process: the one at the other end of the Wayland socket.
fn compositor_pid() -> Option<u32> {
    // A socket handed down is what Chrome would use, and cannot be looked
    // at from here: not known, so not safe.
    if std::env::var_os("WAYLAND_SOCKET").is_some() {
        return None;
    }
    let display = std::env::var_os("WAYLAND_DISPLAY").unwrap_or_else(|| "wayland-0".into());
    let socket = match Path::new(&display) {
        path if path.is_absolute() => path.to_path_buf(),
        name => PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join(name),
    };
    peer_pid(&socket)
}

/// The process listening on a Unix socket, from the kernel (SO_PEERCRED).
/// The connection closes at once; a Wayland compositor takes that as a
/// client that came and went.
fn peer_pid(socket: &Path) -> Option<u32> {
    use std::os::fd::AsRawFd;
    let stream = std::os::unix::net::UnixStream::connect(socket).ok()?;
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the fd is open for this call, and cred and len are the size
    // SO_PEERCRED writes.
    let ok = unsafe { libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut cred).cast(), &mut len) } == 0;
    (ok && cred.pid > 0).then_some(cred.pid as u32)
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
        Nav::Details | Nav::Search | Nav::Home | Nav::HomeButton | Nav::Keyboard | Nav::Mouse | Nav::MouseOff | Nav::Quick | Nav::Volume { .. } => return None,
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
    fn the_command_starts_the_helper_on_the_page() {
        let command = command("https://www.youtube.com/tv?v=abc");
        assert!(command.starts_with("exec '/"), "{command}");
        assert!(command.contains(" --youtube 'https://www.youtube.com/tv?v=abc' '--user-data-dir="), "{command}");
        assert!(command.ends_with("/.local/share/molcajete/youtube'"), "{command}");
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert_eq!(helper(&args(&["molcajete", "--youtube", "https://www.youtube.com/tv"])), Some("https://www.youtube.com/tv"));
        assert_eq!(helper(&args(&["molcajete", "--youtube", "https://www.youtube.com/tv", "--user-data-dir=x"])), Some("https://www.youtube.com/tv"));
        assert_eq!(helper(&args(&["molcajete"])), None);
        assert_eq!(helper(&args(&["molcajete", "--windowed"])), None);
    }

    #[test]
    fn a_chrome_that_crashed_is_not_a_clean_exit() {
        use std::os::unix::process::ExitStatusExt;
        let status = std::process::ExitStatus::from_raw;
        assert_eq!(exit_code(status(0)), 0);
        assert_eq!(exit_code(status(21 << 8)), 21);
        // Ended by SIGSEGV, SIGTRAP (a failed CHECK) or SIGKILL.
        assert_eq!(exit_code(status(11)), 139);
        assert_eq!(exit_code(status(5)), 133);
        assert_eq!(exit_code(status(9)), 137);
    }

    #[test]
    fn chrome_is_a_tv_in_its_own_profile_and_window() {
        let args = chrome_args(None);
        assert!(args.contains(&"--class=molcajete-youtube".to_string()));
        assert!(args.contains(&"--kiosk".to_string()));
        assert!(args.contains(&"--remote-debugging-pipe".to_string()));
        assert!(args.iter().any(|arg| arg.starts_with("--user-data-dir=") && arg.ends_with("/.local/share/molcajete/youtube")));
        assert!(args.contains(&format!("--user-agent={USER_AGENT}")));
        assert!(USER_AGENT.contains("Cobalt/22.lts.3.306369-gold (unlike Gecko) v8/8.8.278.17-jit gles Starboard/13, Sony"));
        assert_eq!(args.last().map(String::as_str), Some("about:blank"));
        // No GPU of Intel's, no hardware decode flags: as before.
        assert!(!args.iter().any(|arg| arg.contains("enable-features") || arg.contains("render-node")));

        let args = chrome_args(Some(Path::new("/dev/dri/renderD128")));
        assert!(args.contains(&"--render-node-override=/dev/dri/renderD128".to_string()));
        assert!(args.iter().any(|arg| arg.starts_with("--enable-features=") && arg.contains("VaapiVideoDecoder")));
        assert_eq!(args.last().map(String::as_str), Some("about:blank"));
    }

    #[test]
    fn video_is_decoded_on_the_intel_gpu() {
        let drm = std::env::temp_dir().join(format!("molcajete-drm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&drm);
        let node = |name: &str, driver: &str| {
            std::fs::create_dir_all(drm.join(name).join("device")).unwrap();
            std::os::unix::fs::symlink(format!("../../../bus/pci/drivers/{driver}"), drm.join(name).join("device/driver")).unwrap();
        };
        node("renderD128", "nvidia");
        node("card0", "i915");
        assert_eq!(intel_render_node(&drm), None);
        node("renderD129", "i915");
        assert_eq!(intel_render_node(&drm), Some(PathBuf::from("/dev/dri/renderD129")));
        node("renderD130", "xe");
        assert_eq!(intel_render_node(&drm), Some(PathBuf::from("/dev/dri/renderD129")));
        std::fs::remove_dir_all(&drm).unwrap();
        assert_eq!(intel_render_node(&drm), None);
    }

    #[test]
    fn intel_only_with_direct_scanout_off() {
        assert!(direct_scanout_off(b"HOME=/home/x\0WLR_SCENE_DISABLE_DIRECT_SCANOUT=1\0PATH=/bin\0"));
        assert!(direct_scanout_off(b"WLR_SCENE_DISABLE_DIRECT_SCANOUT=1"));
        for environ in [&b""[..], b"HOME=/home/x\0", b"WLR_SCENE_DISABLE_DIRECT_SCANOUT=0\0", b"WLR_SCENE_DISABLE_DIRECT_SCANOUT=\0", b"X_WLR_SCENE_DISABLE_DIRECT_SCANOUT=1\0", b"WLR_SCENE_DISABLE_DIRECT_SCANOUT=10\0", b"WLR_SCENE_DISABLE_DIRECT_SCANOUT=0\0WLR_SCENE_DISABLE_DIRECT_SCANOUT=1\0"] {
            assert!(!direct_scanout_off(environ), "{}", String::from_utf8_lossy(environ));
        }
    }

    #[test]
    fn the_compositor_is_whoever_listens_on_the_socket() {
        let socket = std::env::temp_dir().join(format!("molcajete-wayland-{}", std::process::id()));
        let _ = std::fs::remove_file(&socket);
        assert_eq!(peer_pid(&socket), None);
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        assert_eq!(peer_pid(&socket), Some(std::process::id()));
        std::fs::remove_file(&socket).unwrap();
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
