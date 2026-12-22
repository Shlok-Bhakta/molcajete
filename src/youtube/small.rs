//! YouTube's video small, in the corner: the browser's own picture in
//! picture, which plays on over everything while the TV app behind it is
//! left as it was. Only a script in the page can start it, as if a button had
//! been pressed there, so the home screen asks YouTube's helper (a word in a
//! datagram, to a socket beside the display's) and the helper, which holds
//! Chrome's DevTools pipe, runs it.
//!
//! The picture is a window of Chrome's, seen in the compositor's list
//! (`windows::Snapshot::small`); the session's window rules place it.

use std::{
    io::{self, Write},
    os::unix::net::UnixDatagram,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use serde_json::{Value, json};

/// What the home screen asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    /// The video in the corner.
    Small,
    /// Back in YouTube's own window.
    Back,
}

impl Ask {
    fn word(self) -> &'static str {
        match self {
            Ask::Small => "small",
            Ask::Back => "back",
        }
    }

    fn read(word: &[u8]) -> Option<Ask> {
        [Ask::Small, Ask::Back].into_iter().find(|ask| ask.word().as_bytes() == word)
    }

    /// What does it, in YouTube's page. The video playing, or a paused one;
    /// not the empty one the app keeps between videos.
    fn script(self) -> &'static str {
        match self {
            Ask::Small => {
                "(() => { \
                 const all = [...document.querySelectorAll('video')].filter((video) => video.videoWidth); \
                 const video = all.find((video) => !video.paused) || all[0]; \
                 if (!video || document.pictureInPictureElement) return; \
                 video.disablePictureInPicture = false; \
                 return video.requestPictureInPicture().then(() => undefined); })()"
            }
            Ask::Back => "document.pictureInPictureElement && document.exitPictureInPicture()",
        }
    }
}

/// The page YouTube is in: its session on the pipe, once there is one.
pub type Page = Arc<Mutex<Option<String>>>;

fn socket() -> Option<PathBuf> {
    crate::instance::beside_display(".molcajete.youtube")
}

/// Asks YouTube's helper; an error when none is listening (YouTube is not
/// open, or was opened by a version that did not).
pub fn ask(what: Ask) -> io::Result<()> {
    let path = socket().ok_or(io::ErrorKind::NotFound)?;
    UnixDatagram::unbound()?.send_to(what.word().as_bytes(), path)?;
    Ok(())
}

/// Does what the home screen asks, for as long as the helper lives, on a
/// thread of its own: writes to Chrome through `chrome`.
pub fn listen(page: Page, chrome: impl Write + Send + 'static) {
    let Some(path) = socket() else { return };
    std::thread::spawn(move || {
        if let Err(error) = hear(&path, &page, chrome) {
            eprintln!("molcajete: youtube: cannot be asked for its video in the corner: {error}");
        }
    });
}

/// Far from the numbers the driver gives its commands (`Commands`), and still
/// one Chrome takes: it passes over a command whose number is not an i32.
const FIRST_ID: u64 = 1 << 30;

/// An answer from Chrome to one of the scripts, with what went wrong in it
/// said in the session log. False for an answer to anything else.
pub fn answered(message: &Value) -> bool {
    if message["id"].as_u64().is_none_or(|id| id < FIRST_ID) {
        return false;
    }
    let thrown = &message["result"]["exceptionDetails"];
    let wrong = message.get("error").or_else(|| thrown.get("exception").and_then(|thrown| thrown.get("description")));
    if let Some(wrong) = wrong.or((!thrown.is_null()).then_some(thrown)) {
        eprintln!("molcajete: youtube: its video in the corner: {wrong}");
    }
    true
}

fn hear(path: &Path, page: &Page, mut chrome: impl Write) -> io::Result<()> {
    // Left by the YouTube before this one.
    let _ = std::fs::remove_file(path);
    let socket = UnixDatagram::bind(path)?;
    let mut buffer = [0; 16];
    for id in FIRST_ID..i32::MAX as u64 {
        let length = match socket.recv(&mut buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            read => read?,
        };
        let Some(ask) = Ask::read(&buffer[..length]) else { continue };
        let Some(session) = page.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone() else { continue };
        let message = json!({
            "id": id,
            "sessionId": session,
            "method": "Runtime.evaluate",
            // As if someone had pressed a button in the page.
            "params": { "expression": ask.script(), "userGesture": true, "awaitPromise": true },
        });
        let mut bytes = message.to_string().into_bytes();
        bytes.push(0);
        chrome.write_all(&bytes)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    struct Told(mpsc::Sender<Vec<u8>>);

    impl Write for Told {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.send(bytes.to_vec()).map_err(io::Error::other)?;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn asking_runs_the_script_in_youtubes_page() {
        let dir = std::env::temp_dir().join(format!("molcajete-small-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("youtube");
        let page: Page = Arc::default();
        let (told, tell) = mpsc::channel();
        {
            let (path, page) = (path.clone(), page.clone());
            std::thread::spawn(move || hear(&path, &page, Told(told)));
        }
        let from = UnixDatagram::unbound().unwrap();
        let say = |word: &str| {
            for _ in 0..200 {
                if from.send_to(word.as_bytes(), &path).is_ok() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("nobody listens");
        };
        // Before there is a page, and words it does not know: nothing.
        say("small");
        say("nonsense");
        std::thread::sleep(Duration::from_millis(50));
        *page.lock().unwrap() = Some("S".into());
        say("back");
        let message = tell.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(message.last(), Some(&0));
        let message: serde_json::Value = serde_json::from_slice(&message[..message.len() - 1]).unwrap();
        assert_eq!((message["sessionId"].as_str(), message["method"].as_str()), (Some("S"), Some("Runtime.evaluate")));
        assert_eq!(message["params"]["userGesture"], true);
        assert!(message["params"]["expression"].as_str().unwrap().contains("exitPictureInPicture"));
        assert!(message["id"].as_u64().unwrap() > FIRST_ID);
        let _ = std::fs::remove_dir_all(dir);
    }
}
