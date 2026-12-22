//! Who is in the Discord call and who is talking, for the home screen to
//! show over a game (home/talking.rs).
//!
//! Discord offers this to games only through its desktop app's overlay, so
//! it is read from the web app itself: Discord's helper holds its Chrome's
//! DevTools pipe (devtools.rs) and puts `voice.js` in the page, which looks
//! at the app's own state and tells the helper when it changes. The helper
//! passes it on, a datagram each, to a socket beside the display's
//! (`listen`), so it reaches whichever home screen is running: the call and
//! the helper outlive a home screen that restarts. It is told again every few
//! seconds with nothing new; when it stops, the call has gone with Discord.
//!
//! Nothing is sent anywhere else, and nothing is asked of Discord.

use std::{
    collections::HashMap,
    io,
    os::unix::net::UnixDatagram,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::devtools::{self, Commands};

/// Runs in every page of Discord's Chrome, once loaded (see the file).
const SCRIPT: &str = include_str!("voice.js");
/// What the page calls to tell the helper.
const BINDING: &str = "molcajeteVoice";
/// No word from Discord for this long: it has gone (voice.js says it again
/// every 5 seconds).
const SILENT: Duration = Duration::from_secs(16);
/// The longest news worth passing on, and the most people kept from it.
const LONGEST: usize = 64 << 10;
const MOST: usize = 99;

/// Someone in the call.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Person {
    pub id: String,
    pub name: String,
    /// Their picture's name on Discord's servers, if they set one.
    pub avatar: Option<String>,
    pub talking: bool,
    pub muted: bool,
    /// Hears nobody (and is heard by nobody).
    pub deaf: bool,
}

/// The call Discord is in.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Call {
    /// The voice channel's name; empty in a direct call.
    pub channel: String,
    /// Always in the same order: by name.
    pub people: Vec<Person>,
}

impl Person {
    /// Where their picture is: only ever Discord's own server, as the id and
    /// the name are checked to be what Discord's are.
    pub fn picture(&self) -> Option<(String, String)> {
        let hash = self.avatar.as_deref()?;
        let number = !self.id.is_empty() && self.id.len() <= 24 && self.id.bytes().all(|byte| byte.is_ascii_digit());
        let plain = !hash.is_empty() && hash.len() <= 64 && hash.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
        (number && plain).then(|| (format!("{}-{hash}.png", self.id), format!("https://cdn.discordapp.com/avatars/{}/{hash}.png?size=128", self.id)))
    }
}

/// What the page said: the call, or none.
fn parse(said: &str) -> Option<Call> {
    let mut call: Call = serde_json::from_str(said).ok()?;
    call.people.retain(|person| !person.id.is_empty());
    call.people.sort_by_cached_key(|person| (person.name.to_lowercase(), person.id.clone()));
    call.people.dedup_by(|a, b| a.id == b.id);
    call.people.truncate(MOST);
    for person in &mut call.people {
        if person.name.is_empty() {
            person.name = "Someone".into();
        }
        // Discord's own names are at most 32.
        if let Some((end, _)) = person.name.char_indices().nth(40) {
            person.name.truncate(end);
        }
    }
    Some(call)
}

/// The socket the helper tells the home screen on: beside the display's
/// own, so a test copy on another display is told only of its own Discord.
fn socket() -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()).map(PathBuf::from);
    let display = crate::instance::socket_path(std::env::var("WAYLAND_DISPLAY").ok().as_deref(), runtime.as_deref())?;
    let mut name = crate::instance::real_socket(&display)?.into_os_string();
    name.push(".molcajete.voice");
    Some(name.into())
}

/// Hears from Discord's helper for as long as `tell` returns true: the call
/// as it changes, and None once it is over or Discord has gone.
pub fn listen(tell: impl Fn(Option<Call>) -> bool + Send + 'static) {
    let Some(path) = socket() else { return };
    std::thread::spawn(move || {
        if let Err(error) = hear(&path, SILENT, tell) {
            eprintln!("molcajete: cannot hear who is talking on Discord: {error}");
        }
    });
}

fn hear(path: &Path, silent: Duration, tell: impl Fn(Option<Call>) -> bool) -> io::Result<()> {
    // Left by the home screen before this one.
    let _ = std::fs::remove_file(path);
    let socket = UnixDatagram::bind(path)?;
    let mut buffer = vec![0; LONGEST + 1];
    let mut last = None;
    loop {
        // Only a call can go quiet; otherwise it sleeps until there is news.
        socket.set_read_timeout(last.is_some().then_some(silent))?;
        let call = match socket.recv(&mut buffer) {
            Ok(length) => std::str::from_utf8(&buffer[..length]).ok().and_then(parse),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => None,
            Err(error) => return Err(error),
        };
        if call != last {
            last = call.clone();
            if !tell(call) {
                return Ok(());
            }
        }
    }
}

/// What Discord's helper tells its Chrome: to run `voice.js` in its pages.
pub struct Reader {
    commands: Commands,
    /// What each page (tab) running the script last said, if anything yet:
    /// the one in a call is passed on.
    said: HashMap<String, String>,
    tell: Box<dyn FnMut(&str)>,
}

impl Reader {
    /// One that tells the home screen on this display, if one is up.
    pub fn new() -> Self {
        let to = UnixDatagram::unbound().ok().zip(socket());
        Reader::telling(move |said| {
            if let Some((from, path)) = &to {
                // No home screen up, or one that is restarting: it hears the
                // next.
                let _ = from.send_to(said.as_bytes(), path);
            }
        })
    }

    fn telling(tell: impl FnMut(&str) + 'static) -> Self {
        Reader { commands: Commands::default(), said: HashMap::new(), tell: Box::new(tell) }
    }

    /// Runs the script in what `page` shows now, with the binding it calls.
    /// Once a page has loaded, each time: one given to every page as it
    /// opens would find no binding, which Chrome puts in new pages by itself
    /// only while it also passes on (and keeps) all they log.
    fn run_script(&mut self, page: &str) -> Vec<Value> {
        self.said.entry(page.to_string()).or_default();
        [("Runtime.addBinding", json!({ "name": BINDING })), ("Runtime.evaluate", json!({ "expression": SCRIPT }))]
            .map(|(method, params)| self.commands.command(Some(page.to_string()), method, params))
            .into()
    }

    fn pass_on(&mut self) {
        let said = self.said.values().find(|said| !said.is_empty()).map_or("", String::as_str);
        (self.tell)(said);
    }
}

impl devtools::Driver for Reader {
    const APP: &'static str = "discord";

    /// The page Chrome starts on is already loading, and none is held up.
    fn start(&mut self) -> Vec<Value> {
        vec![self.commands.follow_pages(false)]
    }

    fn on_message(&mut self, message: &Value) -> Vec<Value> {
        if message["id"].is_u64() {
            // A page that had loaded before it was followed.
            return match self.commands.answered(Self::APP, message) {
                Some((Some(page), "Runtime.evaluate"))
                    if message["result"]["result"]["value"] == "complete" && !self.said.contains_key(&page) =>
                {
                    self.run_script(&page)
                }
                _ => Vec::new(),
            };
        }
        let params = &message["params"];
        match message["method"].as_str() {
            Some("Target.attachedToTarget") => {
                let Some(page) = params["sessionId"].as_str().map(str::to_owned) else { return Vec::new() };
                // Told of each load from now on. Asked after that, so a page
                // is either loaded already or will say when it has.
                [("Page.enable", json!({})), ("Runtime.evaluate", json!({ "expression": "document.readyState" }))].map(|(method, params)| self.commands.command(Some(page.clone()), method, params))
                .into()
            }
            Some("Page.loadEventFired") => message["sessionId"].as_str().map(|page| self.run_script(page)).unwrap_or_default(),
            Some("Target.detachedFromTarget") => {
                if params["sessionId"].as_str().and_then(|page| self.said.remove(page)).is_some() {
                    self.pass_on();
                }
                Vec::new()
            }
            Some("Runtime.bindingCalled") if params["name"] == BINDING => {
                if let (Some(page), Some(said)) = (message["sessionId"].as_str(), params["payload"].as_str())
                    && said.len() <= LONGEST
                {
                    self.said.insert(page.to_string(), said.to_string());
                    self.pass_on();
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devtools::{
        Driver as _,
        tests::{attached, conversed, methods, nul_joined},
    };
    use std::{
        cell::RefCell,
        rc::Rc,
        sync::mpsc::{Receiver, channel},
    };

    const CALL: &str = r#"{"channel":"General","people":[
        {"id":"2","name":"zoe","avatar":null,"talking":false,"muted":true,"deaf":true},
        {"id":"1","name":"Ana","avatar":"a_0f","talking":true,"muted":false,"deaf":false}]}"#;

    fn person(id: &str, avatar: &str) -> Person {
        Person { id: id.into(), avatar: Some(avatar.into()), ..Person::default() }
    }

    #[test]
    fn a_call_is_read_in_order_of_name() {
        let call = parse(CALL).unwrap();
        assert_eq!(call.channel, "General");
        let people: Vec<_> = call.people.iter().map(|person| (person.name.as_str(), person.talking, person.muted, person.deaf)).collect();
        assert_eq!(people, [("Ana", true, false, false), ("zoe", false, true, true)]);
        assert_eq!(parse(""), None);
        // Someone Discord knows nothing about yet; nobody twice, or without an id.
        let odd = parse(r#"{"people":[{"id":"3"},{"id":"3"},{"name":"x"}]}"#).unwrap();
        assert_eq!(odd.people.iter().map(|person| person.name.as_str()).collect::<Vec<_>>(), ["Someone"]);
        let long = parse(&json!({ "people": [{ "id": "1", "name": "é".repeat(90) }] }).to_string()).unwrap();
        assert_eq!(long.people[0].name.chars().count(), 40);
        for value in crate::fuzz::values(&serde_json::from_str(CALL).unwrap()) {
            let _ = parse(&value.to_string()).map(|call| call.people.iter().filter_map(Person::picture).count());
        }
        for text in crate::fuzz::texts(CALL) {
            parse(&text);
        }
    }

    #[test]
    fn pictures_come_from_discord_alone() {
        let (file, from) = person("80351110224678912", "a_8342729096ea3675442027381ff50dfe").picture().unwrap();
        assert_eq!(file, "80351110224678912-a_8342729096ea3675442027381ff50dfe.png");
        assert_eq!(from, "https://cdn.discordapp.com/avatars/80351110224678912/a_8342729096ea3675442027381ff50dfe.png?size=128");
        for (id, hash) in [("", "ab"), ("1/..", "ab"), ("1", ""), ("1", "../x"), ("1", "a?b"), ("1", "a.png")] {
            assert_eq!(person(id, hash).picture(), None, "{id} {hash}");
        }
        assert_eq!(Person { id: "1".into(), ..Person::default() }.picture(), None);
    }

    fn reader() -> (Reader, Rc<RefCell<Vec<String>>>) {
        let told = Rc::new(RefCell::new(Vec::new()));
        let to = told.clone();
        (Reader::telling(move |said| to.borrow_mut().push(said.to_string())), told)
    }

    fn says(page: &str, name: &str, what: &str) -> Value {
        json!({ "method": "Runtime.bindingCalled", "sessionId": page, "params": { "name": name, "payload": what, "executionContextId": 3 } })
    }

    #[test]
    fn every_page_gets_the_script_and_what_it_says_is_passed_on() {
        let (mut reader, told) = reader();
        let start = reader.start();
        assert_eq!(methods(&start), ["Target.setAutoAttach"]);
        assert_eq!(start[0]["params"]["waitForDebuggerOnStart"], false);
        let setup = reader.on_message(&attached("A", "page", false));
        assert_eq!(methods(&setup), ["Page.enable", "Runtime.evaluate"]);
        // Still loading: the script goes in once it has, and again when it
        // is loaded anew.
        assert!(reader.on_message(&state(&setup[1], "loading")).is_empty());
        for _ in 0..2 {
            let run = reader.on_message(&json!({ "method": "Page.loadEventFired", "sessionId": "A", "params": {} }));
            assert_eq!(methods(&run), ["Runtime.addBinding", "Runtime.evaluate"]);
            assert!(run.iter().all(|message| message["sessionId"] == "A"));
            // The name it is given is the one the script calls.
            assert_eq!(run[0]["params"]["name"], BINDING);
            assert!(SCRIPT.contains(&format!("self.{BINDING};")));
            assert_eq!(run[1]["params"]["expression"], SCRIPT);
        }

        reader.on_message(&says("A", BINDING, ""));
        reader.on_message(&says("A", BINDING, "call"));
        reader.on_message(&says("A", "other", "no"));
        // A second tab out of the call does not end it.
        reader.on_message(&attached("B", "page", false));
        reader.on_message(&says("B", BINDING, ""));
        assert_eq!(*told.borrow(), ["", "call", "call"]);
        // Closing the one that is in it does.
        reader.on_message(&json!({ "method": "Target.detachedFromTarget", "params": { "sessionId": "A" } }));
        reader.on_message(&json!({ "method": "Target.detachedFromTarget", "params": { "sessionId": "A" } }));
        assert_eq!(*told.borrow(), ["", "call", "call", ""]);
        reader.on_message(&says("B", BINDING, &"x".repeat(LONGEST + 1)));
        assert_eq!(told.borrow().len(), 4);
    }

    fn state(asked: &Value, state: &str) -> Value {
        json!({ "id": asked["id"], "sessionId": asked["sessionId"], "result": { "result": { "type": "string", "value": state } } })
    }

    #[test]
    fn a_page_that_had_already_loaded_gets_the_script_once() {
        let loaded = json!({ "method": "Page.loadEventFired", "sessionId": "A", "params": {} });
        let (mut early, _) = reader();
        let setup = early.on_message(&attached("A", "page", false));
        assert_eq!(methods(&early.on_message(&state(&setup[1], "complete"))), ["Runtime.addBinding", "Runtime.evaluate"]);
        // It finished loading just before it was asked, and said so first.
        let (mut close, _) = reader();
        let setup = close.on_message(&attached("A", "page", false));
        assert_eq!(close.on_message(&loaded).len(), 2);
        assert!(close.on_message(&state(&setup[1], "complete")).is_empty());
    }

    #[test]
    fn no_message_from_chrome_makes_it_panic() {
        let conversation = json!([{ "id": 1, "result": {} }, attached("A", "page", false), { "id": 5, "error": { "message": "no" } }, says("A", BINDING, "x")]);
        for value in crate::fuzz::values(&conversation) {
            let (mut reader, _) = reader();
            for message in value.as_array().cloned().unwrap_or_else(|| vec![value.clone()]) {
                reader.on_message(&message);
            }
        }
        for text in crate::fuzz::texts(&String::from_utf8_lossy(&nul_joined(conversation.as_array().unwrap()))) {
            conversed(&mut reader().0, text.as_bytes());
        }
    }

    /// `hear` on a thread of its own, at a socket of its own.
    fn hearing(name: &str) -> (PathBuf, Receiver<Option<Call>>) {
        let path = std::env::temp_dir().join(format!("molcajete-voice-{name}-{}", std::process::id()));
        let (tell, told) = channel();
        let at = path.clone();
        std::thread::spawn(move || hear(&at, Duration::from_millis(300), move |call| tell.send(call).is_ok()));
        for _ in 0..200 {
            if path.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        (path, told)
    }

    #[test]
    fn the_home_screen_hears_changes_and_when_discord_goes_quiet() {
        let (path, told) = hearing("quiet");
        let from = UnixDatagram::unbound().unwrap();
        let say = |what: &str| from.send_to(what.as_bytes(), &path).unwrap();
        let soon = Duration::from_secs(5);
        say("");
        say(CALL);
        assert_eq!(told.recv_timeout(soon).unwrap(), parse(CALL));
        // Said again with nothing new: not told.
        say(CALL);
        say(r#"{"people":[]}"#);
        assert_eq!(told.recv_timeout(soon).unwrap(), Some(Call::default()));
        // And then nothing at all.
        assert_eq!(told.recv_timeout(soon).unwrap(), None);
        std::fs::remove_file(path).unwrap();
    }
}
