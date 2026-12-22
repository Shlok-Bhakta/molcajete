//! Phones as controllers, with nothing to install: a code on the TV
//! (Settings, Controllers) opens a page in the phone's browser, which is a
//! remote with a keyboard when held upright and a gamepad on its side.
//!
//! The page comes from the server that answers casts (dial.rs), whose port
//! the firewall already lets in, and talks back over a websocket. Each phone
//! gets a controller of its own (`pad`), so a game sees one more player.
//!
//! The link in the code has a long random key in it, made the first time the
//! code is shown: without it nothing here answers. Like a paired controller,
//! a phone that has it can come back any day, until "Forget every phone"
//! makes the key a new one.

mod mouse;
mod pad;

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io::{BufReader, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicU16, AtomicU64, Ordering},
    },
    time::Duration,
};

use crate::keyboard::Typist;
use mouse::{Does, Mouse};
use pad::{Pad, State};

const PAGE: &str = include_str!("phones/page.html");
const FONT: &[u8] = include_bytes!("../assets/fonts/PatrickHand-Regular.ttf");

/// As many as Steam's games mostly take.
const MOST: usize = 4;
/// The page says something every second: nothing for this long, and what it
/// held is let go of.
const SILENT: Duration = Duration::from_secs(4);
/// A phone that locked, or lost the Wi-Fi, keeps its controller this long:
/// a game would otherwise lose its player for a moment's silence.
const KEPT: Duration = Duration::from_secs(120);
/// The most typed at once.
const TYPED: usize = 500;

/// The server's port, once it is listening; 0 before.
static PORT: AtomicU16 = AtomicU16::new(0);
/// Goes up as phones come and go.
static CHANGES: AtomicU64 = AtomicU64::new(0);
static PHONES: Mutex<Phones> = Mutex::new(Phones { key: None, here: Vec::new(), lines: 0, typist: None, known: Vec::new(), new: None });

struct Phones {
    /// Read from its file, or made, when first wanted.
    key: Option<String>,
    here: Vec<Phone>,
    /// Counts connections: each has a number of its own.
    lines: u64,
    typist: Option<Typist>,
    /// The ids of the phones there have been since the start, and one the
    /// home screen has yet to say has joined.
    known: Vec<String>,
    new: Option<&'static str>,
}

struct Phone {
    /// Made up by the page and kept by the phone, so that it gets its own
    /// controller back.
    id: String,
    name: &'static str,
    pad: Pad,
    /// Made when its trackpad is first opened.
    mouse: Option<Mouse>,
    /// Its latest connection, and whether that is still up.
    line: u64,
    on: bool,
}

impl Phone {
    /// Lets go of all it holds.
    fn let_go(&mut self) {
        self.pad.hold(State::default());
        if let Some(mouse) = self.mouse.as_mut() {
            mouse.does(Does::Hold(0));
        }
    }
}

fn phones() -> MutexGuard<'static, Phones> {
    PHONES.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn listening(port: u16) {
    PORT.store(port, Ordering::Relaxed);
}

pub fn changes() -> u64 {
    CHANGES.load(Ordering::Relaxed)
}

fn changed() {
    CHANGES.fetch_add(1, Ordering::Relaxed);
}

/// The phones connected now, by what they are.
pub fn connected() -> Vec<&'static str> {
    phones().here.iter().filter(|phone| phone.on).map(|phone| phone.name).collect()
}

/// A phone that joined for the first time since the start, told once: whoever
/// is watching should know that somebody else can press things.
pub fn newcomer() -> Option<&'static str> {
    static SEEN: AtomicU64 = AtomicU64::new(0);
    let now = changes();
    (SEEN.swap(now, Ordering::Relaxed) != now).then(|| phones().new.take()).flatten()
}

/// The link the code on the TV holds, or why there is none.
pub fn link() -> Result<String, &'static str> {
    let port = PORT.load(Ordering::Relaxed);
    if port == 0 {
        return Err("The home screen isn't answering phones right now");
    }
    // Nothing is sent: only which address would be used to go out.
    let here = crate::dial::local_address(SocketAddr::from((Ipv4Addr::new(192, 0, 2, 1), 9))).ok_or("No network to reach it on")?;
    let mut phones = phones();
    if phones.key.is_none() {
        phones.key = Some(kept_key().or_else(new_key).ok_or("Couldn't make a code")?);
    }
    Ok(format!("http://{here}:{port}/p/{}/", phones.key.as_deref().unwrap_or_default()))
}

/// Turns every phone away: the next one needs the new code.
pub fn forget() {
    if let Some(path) = key_path() {
        let _ = std::fs::remove_file(path);
    }
    let mut phones = phones();
    phones.key = None;
    phones.here.clear();
    drop(phones);
    changed();
}

fn key_path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state/molcajete/phones"))
}

const LETTERS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
const KEY: usize = 20;

fn kept_key() -> Option<String> {
    let key = std::fs::read_to_string(key_path()?).ok()?.trim().to_string();
    (key.len() == KEY && key.bytes().all(|letter| LETTERS.contains(&letter))).then_some(key)
}

fn new_key() -> Option<String> {
    let random: [u8; KEY] = ring::rand::generate(&ring::rand::SystemRandom::new()).ok()?.expose();
    let key: String = random.iter().map(|byte| LETTERS[*byte as usize % LETTERS.len()] as char).collect();
    let path = key_path()?;
    std::fs::create_dir_all(path.parent()?).ok()?;
    // Whoever reads it can press buttons here.
    let kept = crate::library::write_atomic(&path, |temp| {
        std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(temp)?.write_all(key.as_bytes())
    });
    if let Err(error) = kept {
        eprintln!("molcajete: phones: the code will not last past a restart: {error}");
    }
    Some(key)
}

/// Whether `given` is the key. As long a look at a wrong one as at the right
/// one. With no key kept there is nothing to be let in with.
fn is_key(given: &str) -> bool {
    let mut phones = phones();
    if phones.key.is_none() {
        phones.key = kept_key();
    }
    phones.key.as_ref().is_some_and(|key| {
        key.len() == given.len() && key.bytes().zip(given.bytes()).fold(0, |wrong, (a, b)| wrong | (a ^ b)) == 0
    })
}

/// What a request under `/p/` is for.
#[derive(Debug, PartialEq)]
enum Wants<'a> {
    Page,
    Font,
    /// The websocket, for the phone with this id.
    Line(&'a str),
}

/// The key a path has in it, and what it is for.
fn wants(path: &str) -> Option<(&str, Wants<'_>)> {
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let (key, rest) = path.strip_prefix("/p/")?.split_once('/')?;
    let id = |id: &str| (1..=32).contains(&id.len()) && id.bytes().all(|letter| letter.is_ascii_alphanumeric());
    Some((key, match rest {
        "" => Wants::Page,
        "hand.ttf" => Wants::Font,
        "line" if id(query) => Wants::Line(query),
        _ => return None,
    }))
}

/// Answers a request for something under `/p/`: `socket` is its websocket
/// key, if it wants one opened, and `agent` what the browser calls itself.
pub fn answer(mut stream: TcpStream, path: &str, socket: Option<&str>, agent: &str, host: &str) -> std::io::Result<()> {
    let mut send = |status: &str, kind: &str, keep: &str, body: &[u8]| {
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: {keep}\r\nReferrer-Policy: no-referrer\r\nX-Frame-Options: DENY\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes())?;
        stream.write_all(body)
    };
    match (wants(path).filter(|(key, _)| is_key(key)), socket) {
        (Some((_, Wants::Page)), _) => send("200 OK", "text/html; charset=utf-8", "no-store", page(host).as_bytes()),
        (Some((_, Wants::Font)), _) => send("200 OK", "font/ttf", "max-age=31536000, immutable", FONT),
        (Some((_, Wants::Line(id))), Some(socket)) => {
            let (id, accept, name) = (id.to_string(), accept(socket), called(agent));
            // On a thread of its own, out of the way of the next request.
            std::thread::Builder::new().name("phone".into()).spawn(move || {
                if let Err(error) = line(stream, &accept, &id, name) {
                    eprintln!("molcajete: phones: {error}");
                }
            })?;
            Ok(())
        }
        _ => send("404 Not Found", "text/html; charset=utf-8", "no-store", OLD.as_bytes()),
    }
}

/// For a phone with a link from before "Forget every phone".
const OLD: &str = "<!doctype html><meta name=viewport content=\"width=device-width\"><body style=\"background:#000;color:#cdd6f4;font:22px sans-serif;padding:20vh 10vw;text-align:center\">This code is an old one. Scan the one on the TV: Settings, Controllers.";

/// The page, filled in. `host` is this machine's name.
fn page(host: &str) -> String {
    PAGE.replace("{{buttons}}", &pad::names()).replace("{{page}}", &page_number()).replace("{{name}}", &crate::dial::escape(host))
}

/// Which page this copy has: a phone with another one, from before an
/// update, gets it afresh.
fn page_number() -> String {
    let mut hasher = DefaultHasher::new();
    PAGE.hash(&mut hasher);
    format!("{:x}", hasher.finish())
}

/// What answers a websocket's opening, as RFC 6455 has it.
fn accept(key: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes());
    crate::tv::base64(digest.as_ref())
}

fn called(agent: &str) -> &'static str {
    [("iPhone", "iPhone"), ("iPad", "iPad"), ("Android", "Android phone")].iter().find(|(word, _)| agent.contains(word)).map_or("Phone", |(_, name)| name)
}

/// One frame to the phone: only ever a short one.
fn frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let payload = &payload[..payload.len().min(125)];
    [&[0x80 | opcode, payload.len() as u8], payload].concat()
}

/// A phone's connection, until it goes.
fn line(mut stream: TcpStream, accept: &str, id: &str, name: &'static str) -> std::io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(SILENT))?;
    stream.write_all(format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n").as_bytes())?;
    let number = match came(id, name) {
        Ok(number) => number,
        Err(why) => return stream.write_all(&[frame(0x1, why.as_bytes()), frame(0x8, &[])].concat()),
    };
    let mut talk = || -> std::io::Result<()> {
        stream.write_all(&frame(0x1, format!("page {}", page_number()).as_bytes()))?;
        let mut reader = BufReader::new(stream.try_clone()?);
        loop {
            // Silent too long, or gone.
            let Ok((whole, opcode, payload)) = crate::tv::read_frame(&mut reader) else { return Ok(()) };
            match opcode {
                0x1 if whole => {
                    let said = Said::parse(&String::from_utf8_lossy(&payload));
                    if !heard(number, said) {
                        return Ok(());
                    }
                    // So the phone knows this end is still here.
                    if payload.is_empty() {
                        stream.write_all(&frame(0x1, &[]))?;
                    }
                }
                0x8 => return stream.write_all(&frame(0x8, &[])),
                0x9 => stream.write_all(&frame(0xA, &payload))?,
                _ => {}
            }
        }
    };
    let ended = talk();
    went(number);
    ended
}

/// What a phone says.
#[derive(Debug, PartialEq)]
enum Said {
    /// Everything held now.
    Holds(State),
    /// Letters taken back off the end, and then typed.
    Types { back: usize, text: String },
    Enter,
    Mouse(Does),
    /// Only that it is there.
    Here,
}

impl Said {
    fn parse(text: &str) -> Said {
        let said = match text.split_once(' ').unwrap_or((text, "")) {
            ("p", held) => State::parse(held).map(Said::Holds),
            ("t", typed) => typed.split_once(' ').and_then(|(back, text)| {
                Some(Said::Types { back: back.parse::<usize>().ok()?.min(TYPED), text: text.chars().filter(|letter| (' '..='~').contains(letter)).take(TYPED).collect() })
            }),
            ("e", "") => Some(Said::Enter),
            ("m", does) => Does::parse(does).map(Said::Mouse),
            _ => None,
        };
        said.unwrap_or(Said::Here)
    }
}

/// A phone connected: the number of its connection, or the word for why it
/// cannot have a controller.
fn came(id: &str, name: &'static str) -> Result<u64, &'static str> {
    let mut phones = phones();
    phones.lines += 1;
    let number = phones.lines;
    match phones.here.iter_mut().find(|phone| phone.id == id) {
        // Back, or in a second tab: the newest one has it. What the old line
        // held is let go of: its end may not have been heard of yet, and
        // will not count then.
        Some(phone) => {
            phone.let_go();
            (phone.line, phone.on, phone.name) = (number, true, name);
        }
        None => {
            if phones.here.len() >= MOST {
                // One that went gives up its place.
                let away = phones.here.iter().position(|phone| !phone.on).ok_or("full")?;
                phones.here.remove(away);
            }
            let pad = Pad::new().map_err(|error| {
                eprintln!("molcajete: phones: no controller: {error}");
                "broken"
            })?;
            phones.here.push(Phone { id: id.to_string(), name, pad, mouse: None, line: number, on: true });
            if !phones.known.iter().any(|known| known == id) {
                // Ids are the phone's own word: no more of them than this.
                if phones.known.len() >= 64 {
                    phones.known.remove(0);
                }
                phones.known.push(id.to_string());
                phones.new = Some(name);
            }
        }
    }
    // Made now, not with the first letter: the apps take a moment to see it.
    if phones.typist.is_none() {
        phones.typist = Typist::new("molcajete phone keyboard").map_err(|error| eprintln!("molcajete: phones: no typing: {error}")).ok();
    }
    drop(phones);
    changed();
    Ok(number)
}

/// Does what a phone said. False once its connection is not the one that
/// counts: it was forgotten, or came back on another.
fn heard(number: u64, said: Said) -> bool {
    let mut phones = phones();
    let phones = &mut *phones;
    let Some(phone) = phones.here.iter_mut().find(|phone| phone.line == number && phone.on) else { return false };
    match (said, phones.typist.as_mut()) {
        (Said::Holds(state), _) => phone.pad.hold(state),
        (Said::Mouse(does), _) => {
            if phone.mouse.is_none() {
                phone.mouse = Mouse::new().map_err(|error| eprintln!("molcajete: phones: no mouse: {error}")).ok();
            }
            if let Some(mouse) = phone.mouse.as_mut() {
                mouse.does(does);
            }
        }
        (Said::Types { back, text }, Some(typist)) => typist.write(back, &text),
        (Said::Enter, Some(typist)) => typist.act(crate::keyboard::Action::Enter),
        _ => {}
    }
    true
}

/// A connection ended: what it held is let go of at once, and the controller
/// goes too if the phone stays away.
fn went(number: u64) {
    let away = {
        let mut phones = phones();
        let phone = phones.here.iter_mut().find(|phone| phone.line == number);
        phone.map(|phone| {
            phone.let_go();
            phone.on = false;
        })
    };
    if away.is_none() {
        return;
    }
    changed();
    let _ = std::thread::Builder::new().name("phone-gone".into()).spawn(move || {
        std::thread::sleep(KEPT);
        phones().here.retain(|phone| phone.on || phone.line != number);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_has_its_key_and_what_it_is_for() {
        assert_eq!(wants("/p/abc/"), Some(("abc", Wants::Page)));
        assert_eq!(wants("/p/abc/?x"), Some(("abc", Wants::Page)));
        assert_eq!(wants("/p/abc/hand.ttf"), Some(("abc", Wants::Font)));
        assert_eq!(wants("/p/abc/line?4f2a"), Some(("abc", Wants::Line("4f2a"))));
        for path in ["/p/abc", "/p/", "/p/abc/line", "/p/abc/line?a/b", "/p/abc/../../etc/passwd", "/dd.xml", ""] {
            assert_eq!(wants(path), None, "{path}");
        }
        for path in crate::fuzz::texts("/p/abcdefghijkmnpqrstuv/line?4f2a9c") {
            wants(&path);
        }
    }

    #[test]
    fn opens_a_websocket_as_browsers_check() {
        // The one worked out in RFC 6455.
        assert_eq!(accept("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
        assert_eq!(frame(0x1, b"full"), b"\x81\x04full");
    }

    #[test]
    fn hears_what_a_phone_says() {
        assert_eq!(Said::parse("p 8 0 0 0 0"), Said::Holds(State::parse("8 0 0 0 0").unwrap()));
        assert_eq!(Said::parse("t 2 the end "), Said::Types { back: 2, text: "the end ".into() });
        assert_eq!(Said::parse("t 1 "), Said::Types { back: 1, text: String::new() });
        assert_eq!(Said::parse("e"), Said::Enter);
        assert_eq!(Said::parse("m hold 1"), Said::Mouse(Does::Hold(1)));
        for text in ["", "p", "p x", "t", "t 1", "t x y", "e 1", "m", "m hold 9", "\u{1b}"] {
            assert_eq!(Said::parse(text), Said::Here, "{text:?}");
        }
        // Nothing but letters: no key a shell or a shortcut would take.
        assert_eq!(Said::parse("t 0 a\n\u{1b}\u{7}é b"), Said::Types { back: 0, text: "a b".into() });
        assert!(matches!(Said::parse(&format!("t 99999 {}", "a".repeat(9999))), Said::Types { back: TYPED, text } if text.len() == TYPED));
        for text in crate::fuzz::texts("t 12 some words").into_iter().chain(crate::fuzz::texts("p 1f 0 -5 0 5")) {
            Said::parse(&text);
        }
    }

    #[test]
    fn the_page_is_filled_in() {
        let page = page("<guac>");
        assert!(!page.contains("{{"), "a blank left in the page");
        assert!(page.contains("&lt;guac&gt;") && page.contains(&page_number()));
        // Every button on it is one the pad has.
        let names = pad::names();
        for held in page.split("data-b=\"").skip(1).filter_map(|rest| rest.split('"').next()) {
            for name in held.split(' ') {
                assert!(names.contains(&format!("{{{name}:")) || names.contains(&format!(",{name}:")), "{name}");
            }
        }
    }

    #[test]
    fn knows_a_phone_by_its_browser() {
        assert_eq!(called("Mozilla/5.0 (iPhone; CPU iPhone OS 26_1 like Mac OS X) AppleWebKit/605.1.15"), "iPhone");
        assert_eq!(called("Mozilla/5.0 (Linux; Android 16; Pixel 9) AppleWebKit/537.36"), "Android phone");
        assert_eq!(called(""), "Phone");
    }
}
