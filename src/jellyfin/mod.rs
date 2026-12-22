//! Jellyfin: sign in by Quick Connect code, read what to show on the home
//! screen, and play it in mpv while reporting progress back, so "continue
//! watching" stays the same on every device.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    process::Command,
    sync::{Mutex, OnceLock, mpsc},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

mod details;
mod dubs;
mod files;
mod library;
mod playback;
mod watched;

pub use details::*;
pub use files::*;
pub use library::*;
pub use playback::*;
pub use watched::*;

const CLIENT: &str = "molcajete";
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The server, `http://localhost:8096` unless `MOLCAJETE_JELLYFIN` says otherwise.
pub fn server() -> String {
    std::env::var("MOLCAJETE_JELLYFIN").unwrap_or_else(|_| "http://localhost:8096".into())
}

fn host() -> String {
    std::fs::read_to_string("/etc/hostname").map(|name| name.trim().to_string()).unwrap_or_else(|_| "tv".into())
}

fn authorization(token: Option<&str>) -> String {
    let host = host();
    let mut value = format!(r#"MediaBrowser Client="{CLIENT}", Device="{host}", DeviceId="molcajete-{host}", Version="{VERSION}""#);
    if let Some(token) = token {
        value.push_str(&format!(r#", Token="{token}""#));
    }
    value
}

type Result<T> = std::result::Result<T, String>;

/// One connection pool for every request, so the server is not dialled
/// again for each list and picture. Every request gives up rather than
/// hang: a server that does not pick up within `CONNECT` is down, and no
/// answer may take longer than `ANSWER` (pictures get `PICTURE`, since
/// Jellyfin may resize a big one the first time it is asked for). Nothing
/// waits on these on the interface thread, so the limits are generous: a
/// server that has been swapped out can take over ten seconds to answer
/// its first request.
fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .timeout_connect(Some(CONNECT))
            .timeout_global(Some(ANSWER))
            // The details page and the picture fetchers ask several things at once.
            .max_idle_connections_per_host(8)
            .build()
            .into()
    })
}

const CONNECT: Duration = Duration::from_secs(2);
const ANSWER: Duration = Duration::from_secs(30);
const PICTURE: Duration = Duration::from_secs(30);
/// A whole library in one answer can be long.
const LIBRARY: Duration = Duration::from_secs(30);

/// What a request that got no answer says.
const NOT_ANSWERING: &str = "Jellyfin is not answering";
/// What a request says once the server no longer accepts this sign-in.
pub const SIGNED_OUT: &str = "Jellyfin sign-in expired";
/// What a request says when the server does not have what was asked for:
/// an item deleted since it was listed, a Quick Connect code it forgot (or a
/// proxy in front of a server that went away, which says the same).
const NOT_FOUND: &str = "Jellyfin could not find it";

/// Whether `id`, from the server, is fit to go into a file name or a link:
/// Jellyfin's ids are hex GUIDs. One holding `/`, `..` or `?` would reach
/// outside the picture cache or change the request.
pub(crate) fn safe_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// Whether a failed request says the sign-in was revoked, so the home screen
/// signs out now rather than at the next start.
pub fn signed_out(error: &str) -> bool {
    error == SIGNED_OUT
}

/// A failed request in words for the TV: a server that is stopped, still
/// starting or out of reach is "not answering", not an OS error number.
fn words(error: ureq::Error) -> String {
    match error {
        ureq::Error::Io(_) | ureq::Error::ConnectionFailed | ureq::Error::Timeout(_) | ureq::Error::HostNotFound => NOT_ANSWERING.into(),
        // A proxy in front of a server that is down or starting says so.
        ureq::Error::StatusCode(502..=504) => NOT_ANSWERING.into(),
        // The server refused the token: revoked, or the user removed.
        ureq::Error::StatusCode(401) => SIGNED_OUT.into(),
        ureq::Error::StatusCode(404) => NOT_FOUND.into(),
        // Not "http status: 500" on the screen.
        ureq::Error::StatusCode(code @ 500..=599) => format!("Jellyfin had a problem ({code})"),
        // The connection lost while the answer was being read as JSON (not
        // an answer too big, which reaches serde as an I/O error too).
        ureq::Error::Json(error) if error.io_error_kind().is_some_and(connection_lost) => NOT_ANSWERING.into(),
        other => other.to_string(),
    }
}

fn connection_lost(kind: std::io::ErrorKind) -> bool {
    use std::io::ErrorKind::*;
    matches!(kind, ConnectionReset | ConnectionAborted | BrokenPipe | UnexpectedEof | TimedOut | NotConnected)
}

fn get(path: &str, token: Option<&str>) -> Result<Value> {
    get_within(path, token, ANSWER)
}

fn get_within(path: &str, token: Option<&str>, limit: Duration) -> Result<Value> {
    let asked = Instant::now();
    let answer = agent()
        .get(format!("{}{path}", server()))
        .config()
        .timeout_global(Some(limit))
        .build()
        .header("Authorization", authorization(token))
        .call()
        .map_err(words)
        // A connection lost while the answer comes in is no answer either.
        .and_then(|mut response| response.body_mut().read_json().map_err(words));
    crate::timing::note(|| format!("GET {:.0} ms {}{path}", crate::timing::ms(asked), if answer.is_ok() { "" } else { "FAILED " }));
    answer
}

/// Starts `get` on its own thread, so several requests can be out at once.
/// The answer is read with `answer` when it is wanted, and is simply
/// dropped if it never is.
fn ask(path: String, token: &str) -> mpsc::Receiver<Result<Value>> {
    let (send, reply) = mpsc::channel();
    let token = token.to_string();
    std::thread::spawn(move || {
        let _ = send.send(get(&path, Some(&token)));
    });
    reply
}

fn answer(asked: mpsc::Receiver<Result<Value>>) -> Result<Value> {
    asked.recv().unwrap_or_else(|_| Err("the request was lost".into()))
}

fn post(path: &str, token: Option<&str>, body: Value) -> Result<Value> {
    post_within(path, token, body, Duration::from_secs(5))
}

fn post_within(path: &str, token: Option<&str>, body: Value, limit: Duration) -> Result<Value> {
    let mut response = agent()
        .post(format!("{}{path}", server()))
        .config()
        .timeout_global(Some(limit))
        .build()
        .header("Authorization", authorization(token))
        .send_json(body)
        .map_err(words)?;
    // Reports answer with an empty body; a connection lost while the
    // answer comes in is no answer.
    match response.body_mut().read_json() {
        Ok(reply) => Ok(reply),
        Err(error) => match words(error) {
            not_answering if not_answering == NOT_ANSWERING => Err(not_answering),
            _ => Ok(Value::Null),
        },
    }
}

/// The address a phone should use for this server: the machine's Tailscale
/// name when it has one (works from anywhere on the tailnet), else the
/// configured address.
pub fn phone_address() -> String {
    let tailscale = crate::tools::output_within(Command::new("tailscale").args(["status", "--json"]), Duration::from_secs(5))
        .and_then(|output| serde_json::from_slice::<Value>(&output.stdout).ok())
        .and_then(|status| status["Self"]["DNSName"].as_str().map(|name| name.trim_end_matches('.').to_string()))
        .filter(|name| !name.is_empty());
    match tailscale {
        Some(name) => format!("http://{name}:8096"),
        None => server(),
    }
}

// ------------------------------------------------------------- signing in --

#[derive(Clone, Serialize, Deserialize)]
pub struct Session {
    pub token: String,
    pub user_id: String,
}

fn session_file() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state/molcajete/jellyfin.json"))
}

impl Session {
    pub fn load() -> Option<Session> {
        serde_json::from_str(&std::fs::read_to_string(session_file()?).ok()?).ok()
    }

    /// Saves the sign-in whole or not at all: a file cut short (a full disk,
    /// the power going) would sign the next start out.
    fn save(&self) -> Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let path = session_file().ok_or("no home folder")?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
        }
        let text = serde_json::to_string(self).map_err(|error| error.to_string())?;
        // The token is a password: readable by this user only.
        crate::library::write_atomic(&path, |temp| {
            std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(temp)?.write_all(text.as_bytes())
        })
        .map_err(|error| error.to_string())
    }

    /// Whether the server still accepts this sign-in, or could not be
    /// asked (not started yet, or too slow to answer).
    pub fn check(&self) -> SignIn {
        let answer = agent()
            .get(format!("{}/Users/{}", server(), self.user_id))
            .header("Authorization", authorization(Some(&self.token)))
            .call()
            .map_err(|error| match error {
                ureq::Error::StatusCode(code) => Some(code),
                _ => None,
            })
            // Only Jellyfin's own answer about this user counts: a proxy's
            // page in front of a stopped server says nothing.
            .and_then(|mut response| response.body_mut().read_json::<Value>().map_err(|_| None))
            .and_then(|user| if user["Id"].as_str().is_some_and(|id| !id.is_empty()) { Ok(()) } else { Err(None) });
        sign_in(answer)
    }
}

/// What the server said about a saved sign-in.
#[derive(Debug, PartialEq)]
pub enum SignIn {
    Valid,
    /// It answered no: the sign-in was revoked.
    Expired,
    /// It did not answer, or answered with an error of its own.
    Unreachable,
}

/// `Err(Some(status))` for an HTTP error, `Err(None)` for no answer at all.
fn sign_in(answer: std::result::Result<(), Option<u16>>) -> SignIn {
    match answer {
        Ok(()) => SignIn::Valid,
        // Not 404: a proxy says that while the server behind it is down.
        Err(Some(401 | 403)) => SignIn::Expired,
        Err(_) => SignIn::Unreachable,
    }
}

/// What Quick Connect's refusals mean, for `error` from asking for a code
/// or (`waiting`) from waiting on one. A server set not to allow Quick
/// Connect refuses with 401, which would otherwise read as a sign-in that
/// expired; one that has forgotten the code (restarted) says 404, as does
/// a proxy in front of a server that went away.
fn quick_connect_words(error: String, waiting: bool) -> String {
    if error == SIGNED_OUT {
        "Quick Connect is turned off".into()
    } else if waiting && error == NOT_FOUND {
        "That code stopped working; try again".into()
    } else {
        error
    }
}

/// Asks the server for a Quick Connect code. Returns the code to show and
/// the secret to wait on.
pub fn quick_connect_start() -> Result<(String, String)> {
    let reply = post("/QuickConnect/Initiate", None, Value::Null).map_err(|error| quick_connect_words(error, false))?;
    let code = reply["Code"].as_str().ok_or("no code in reply")?.to_string();
    let secret = reply["Secret"].as_str().ok_or("no secret in reply")?.to_string();
    Ok((code, secret))
}

/// Waits up to five minutes for the code to be approved, then signs in.
pub fn quick_connect_finish(secret: &str) -> Result<Session> {
    let deadline = Instant::now() + Duration::from_secs(300);
    // A server out of reach for a moment (the network dropping, a proxy in
    // front of it hiccuping) is asked again: it still has the code, which
    // may be on its way to being approved on a phone. (A restarted server
    // has forgotten it, and says so.)
    let or_not_yet = |answer: Result<Value>| match answer {
        Err(error) if error == NOT_ANSWERING => Ok(None),
        answer => answer.map(Some),
    };
    // Every wait and request within what is left of the five minutes.
    let left = || Some(deadline.saturating_duration_since(Instant::now())).filter(|left| !left.is_zero());
    while let Some(wait) = left() {
        std::thread::sleep(wait.min(Duration::from_secs(2)));
        let Some(limit) = left() else { break };
        let state = get_within(&format!("/QuickConnect/Connect?secret={secret}"), None, limit.min(ANSWER)).map_err(|error| quick_connect_words(error, true));
        let Some(state) = or_not_yet(state)? else { continue };
        if state["Authenticated"].as_bool() == Some(true) {
            let Some(limit) = left() else { break };
            let reply = post_within("/Users/AuthenticateWithQuickConnect", None, json!({ "Secret": secret }), limit.min(Duration::from_secs(5)));
            let Some(reply) = or_not_yet(reply)? else { continue };
            let session = Session {
                token: reply["AccessToken"].as_str().ok_or("no token in reply")?.to_string(),
                user_id: reply["User"]["Id"].as_str().ok_or("no user in reply")?.to_string(),
            };
            // Signed in all the same: only the next start would ask again.
            if let Err(error) = session.save() {
                eprintln!("molcajete: could not keep the Jellyfin sign-in: {error}");
            }
            return Ok(session);
        }
    }
    Err("The code was not approved in time".into())
}

#[cfg(test)]
mod sign_in_tests {
    use super::{SIGNED_OUT, SignIn, Value, quick_connect_words, sign_in, signed_out, words};

    #[test]
    fn quick_connect_refusals_say_what_they_mean() {
        let refused = || words(ureq::Error::StatusCode(401));
        let forgotten = || words(ureq::Error::StatusCode(404));
        assert_eq!(refused(), SIGNED_OUT);
        assert_eq!(quick_connect_words(refused(), false), "Quick Connect is turned off");
        assert_eq!(quick_connect_words(refused(), true), "Quick Connect is turned off");
        assert_eq!(quick_connect_words(forgotten(), true), "That code stopped working; try again");
        // Asking for a code, 404 is a server without Quick Connect at all.
        assert_eq!(quick_connect_words(forgotten(), false), forgotten());
        assert_eq!(quick_connect_words("Jellyfin is not answering".into(), true), "Jellyfin is not answering");
    }

    /// An answer over the size limit, as ureq passes it to serde.
    struct TooBig;

    impl std::io::Read for TooBig {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("body exceeds limit"))
        }
    }

    /// A connection that drops.
    struct FailingReader;

    impl std::io::Read for FailingReader {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::ConnectionReset.into())
        }
    }

    #[test]
    fn a_server_that_is_away_is_said_plainly() {
        let refused = ureq::Error::Io(std::io::Error::from(std::io::ErrorKind::ConnectionRefused));
        assert_eq!(words(refused), "Jellyfin is not answering");
        assert_eq!(words(ureq::Error::ConnectionFailed), "Jellyfin is not answering");
        assert_eq!(words(ureq::Error::StatusCode(503)), "Jellyfin is not answering");
        // Said in words, not as a status line.
        assert_eq!(words(ureq::Error::StatusCode(404)), "Jellyfin could not find it");
        assert_eq!(words(ureq::Error::StatusCode(500)), "Jellyfin had a problem (500)");
        // A refused sign-in, mid-session, is told apart from everything else.
        assert!(signed_out(&words(ureq::Error::StatusCode(401))));
        for other in [ureq::Error::StatusCode(403), ureq::Error::StatusCode(500), ureq::Error::ConnectionFailed] {
            assert!(!signed_out(&words(other)));
        }
        // Cut off while reading the answer, as against an answer that is not JSON.
        let cut = serde_json::from_reader::<_, Value>(std::io::Read::chain(&b"{\"a\":"[..], FailingReader)).unwrap_err();
        assert_eq!(words(ureq::Error::Json(cut)), "Jellyfin is not answering");
        let bad = serde_json::from_str::<Value>("{oops").unwrap_err();
        assert_ne!(words(ureq::Error::Json(bad)), "Jellyfin is not answering");
        let big = serde_json::from_reader::<_, Value>(TooBig).unwrap_err();
        assert_ne!(words(ureq::Error::Json(big)), "Jellyfin is not answering");
    }

    #[test]
    fn a_server_that_does_not_answer_is_not_an_expired_sign_in() {
        assert_eq!(sign_in(Ok(())), SignIn::Valid);
        assert_eq!(sign_in(Err(Some(401))), SignIn::Expired);
        assert_eq!(sign_in(Err(Some(403))), SignIn::Expired);
        assert_eq!(sign_in(Err(Some(503))), SignIn::Unreachable);
        assert_eq!(sign_in(Err(Some(404))), SignIn::Unreachable);
        assert_eq!(sign_in(Err(None)), SignIn::Unreachable);
    }
}
