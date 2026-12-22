//! Casting from a phone: a small DIAL server, the protocol the YouTube app
//! on a phone uses to find TVs on the same network and start YouTube on
//! them. With it, this machine shows up in the phone's cast menu under its
//! name; picking it opens YouTube's TV interface with the phone's pairing
//! code, and the phone then drives it (play, pause, the queue) through
//! YouTube's own servers, as with a smart TV.
//!
//! Two parts, each on a thread of its own:
//! - SSDP: answers the phone's "who is there?" (an M-SEARCH sent to
//!   239.255.255.250:1900) with where to find this machine's description.
//! - HTTP on `PORT`: the description (`/dd.xml`), and the YouTube app's
//!   state, launch (POST) and stop (DELETE) under `/apps/YouTube`.
//!
//! This is not Google Cast (a Chromecast's own protocol), which only
//! Google-certified devices can receive. YouTube's own "Link with TV code"
//! (in YouTube's Settings on the TV) pairs a phone without any of this.
//!
//! The machine's firewall has to let both in: UDP 1900 and TCP `PORT`.
//!
//! Phones used as controllers come in by the same port, under `/p/`
//! (phones.rs).

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    os::fd::FromRawFd,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use futures::channel::mpsc::UnboundedSender;

/// The DIAL server's TCP port, unless `MOLCAJETE_DIAL_PORT` names another.
pub const PORT: u16 = 56790;

const SSDP_GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
const SSDP_PORT: u16 = 1900;
const DIAL_ST: &str = "urn:dial-multiscreen-org:service:dial:1";

/// The YouTube app's DIAL name.
const APP: &str = "YouTube";

/// Whether YouTube's window is open, for the app's DIAL state. Kept by the
/// home screen from its window watcher.
pub static RUNNING: AtomicBool = AtomicBool::new(false);

/// What a phone asked for.
#[derive(Debug, PartialEq, Eq)]
pub enum Cast {
    /// Open YouTube with this query (the pairing code and the video).
    Launch(String),
    Stop,
}

/// Starts the server, unless `MOLCAJETE_DIAL=0`. A test copy only runs it
/// when given a port of its own (`MOLCAJETE_DIAL_PORT`), so it never
/// answers phones in the real copy's place.
pub fn serve(send: UnboundedSender<Cast>) {
    if std::env::var("MOLCAJETE_DIAL").is_ok_and(|value| value == "0") {
        return;
    }
    let port = match std::env::var("MOLCAJETE_DIAL_PORT").ok().and_then(|port| port.parse().ok()) {
        Some(port) => port,
        None if crate::dry_launch() => return,
        None => PORT,
    };
    let listener = match TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)) {
        Ok(listener) => listener,
        Err(error) => return eprintln!("molcajete: casting off, no port {port}: {error}"),
    };
    crate::phones::listening(port);
    let device = Device { uuid: uuid(), name: friendly_name(), port };
    let ssdp = device.clone();
    // Joining the group fails while the network is not up yet (just after
    // a boot), and an answer can fail if the network goes away: phones would
    // not find the TV again until a restart. Tried again, more slowly each
    // time, up to every five minutes (`this_wait`).
    let _ = std::thread::Builder::new().name("ssdp".into()).spawn(move || {
        let mut wait = FIRST_WAIT;
        loop {
            let started = std::time::Instant::now();
            if let Err(error) = answer_searches(&ssdp) {
                wait = this_wait(wait, started.elapsed());
                eprintln!("molcajete: casting: no SSDP on port {SSDP_PORT}: {error}; trying again in {} s", wait.as_secs());
            }
            std::thread::sleep(wait);
            wait = (wait * 2).min(LONGEST_WAIT);
        }
    });
    let _ = std::thread::Builder::new().name("dial".into()).spawn(move || {
        // Each phone on its own thread: one that connects and says nothing
        // (or says it slowly) must not keep another's cast waiting.
        let open = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        for stream in listener.incoming().flatten() {
            // The request's time runs from here, waiting for a slot included.
            let until = std::time::Instant::now() + REQUEST_TIME;
            while open.load(Ordering::Relaxed) >= MAX_OPEN && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(50));
            }
            if open.load(Ordering::Relaxed) >= MAX_OPEN || std::time::Instant::now() >= until {
                continue;
            }
            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
            open.fetch_add(1, Ordering::Relaxed);
            let (device, send, done) = (device.clone(), send.clone(), open.clone());
            let spawned = std::thread::Builder::new().name("dial-request".into()).spawn(move || {
                if let Err(error) = handle(stream, until, &device, &send) {
                    eprintln!("molcajete: casting: {error}");
                }
                done.fetch_sub(1, Ordering::Relaxed);
            });
            if spawned.is_err() {
                open.fetch_sub(1, Ordering::Relaxed);
            }
        }
    });
}

/// The first wait before SSDP is tried again, and the longest.
const FIRST_WAIT: Duration = Duration::from_secs(5);
const LONGEST_WAIT: Duration = Duration::from_secs(300);

/// How long to wait before trying SSDP again after a try that ran for
/// `ran`, when the wait had come to `wait` (it doubles with each failure in
/// a row). A try that answered searches for a while starts over from
/// `FIRST_WAIT`: the failures before it (a network slow to come up after a
/// boot) say nothing about a later one, and a wait left at five minutes kept
/// the TV out of phones' cast menus that long after a moment's Wi-Fi drop.
fn this_wait(wait: Duration, ran: Duration) -> Duration {
    if ran >= REJOIN_EVERY * 2 { FIRST_WAIT } else { wait }
}

#[derive(Clone)]
struct Device {
    uuid: String,
    name: String,
    port: u16,
}

/// Listens for SSDP searches and answers the ones looking for DIAL.
/// How often the SSDP group is joined again. A network interface that goes
/// away and comes back (Wi-Fi reconnecting through a driver reset, a USB
/// adapter) takes the membership with it, and searches then never arrive,
/// with no error to say so.
const REJOIN_EVERY: Duration = Duration::from_secs(30);

fn answer_searches(device: &Device) -> std::io::Result<()> {
    let socket = shared_udp(SSDP_PORT)?;
    socket.join_multicast_v4(&SSDP_GROUP, &Ipv4Addr::UNSPECIFIED)?;
    socket.set_read_timeout(Some(REJOIN_EVERY))?;
    let mut joined = std::time::Instant::now();
    let mut buffer = [0u8; 2048];
    loop {
        if joined.elapsed() >= REJOIN_EVERY {
            joined = std::time::Instant::now();
            // Still a member: the system says so, and nothing changes. No
            // network at all: the caller tries again later.
            match socket.join_multicast_v4(&SSDP_GROUP, &Ipv4Addr::UNSPECIFIED) {
                Err(error) if error.raw_os_error() != Some(libc::EADDRINUSE) => return Err(error),
                _ => {}
            }
        }
        let (len, from) = match socket.recv_from(&mut buffer) {
            Ok(received) => received,
            Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => continue,
            Err(error) => return Err(error),
        };
        let request = String::from_utf8_lossy(&buffer[..len]);
        if !wants_dial(&request) {
            continue;
        }
        // The address the phone can reach this machine at: the one the
        // system would answer it from.
        let Some(local) = local_address(from) else { continue };
        let reply = search_reply(device, local);
        if let Err(error) = socket.send_to(reply.as_bytes(), from) {
            eprintln!("molcajete: casting: no answer to {from}: {error}");
        }
    }
}

/// Whether an SSDP datagram is a search for DIAL devices (or for anything).
fn wants_dial(request: &str) -> bool {
    let mut lines = request.lines();
    if !lines.next().is_some_and(|first| first.starts_with("M-SEARCH ")) {
        return false;
    }
    lines.filter_map(|line| line.split_once(':')).any(|(name, value)| {
        name.trim().eq_ignore_ascii_case("ST") && matches!(value.trim(), DIAL_ST | "ssdp:all")
    })
}

fn search_reply(device: &Device, local: Ipv4Addr) -> String {
    format!(
        "HTTP/1.1 200 OK\r\n\
         CACHE-CONTROL: max-age=1800\r\n\
         EXT:\r\n\
         LOCATION: http://{local}:{port}/dd.xml\r\n\
         SERVER: Linux/1.0 UPnP/1.1 molcajete/{version}\r\n\
         ST: {DIAL_ST}\r\n\
         USN: uuid:{uuid}::{DIAL_ST}\r\n\
         BOOTID.UPNP.ORG: 1\r\n\
         CONFIGID.UPNP.ORG: 1\r\n\r\n",
        port = device.port,
        version = env!("CARGO_PKG_VERSION"),
        uuid = device.uuid,
    )
}

/// The address this machine would reach `to` from.
pub fn local_address(to: SocketAddr) -> Option<Ipv4Addr> {
    let probe = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    probe.connect(to).ok()?;
    match probe.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) if !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

/// A UDP socket on `port` that other programs (another SSDP listener, such
/// as a media server) can share.
fn shared_udp(port: u16) -> std::io::Result<UdpSocket> {
    unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0);
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // Owned from here, so an early return closes it.
        let socket = UdpSocket::from_raw_fd(fd);
        let on: libc::c_int = 1;
        for option in [libc::SO_REUSEADDR, libc::SO_REUSEPORT] {
            libc::setsockopt(fd, libc::SOL_SOCKET, option, (&on as *const libc::c_int).cast(), size_of::<libc::c_int>() as _);
        }
        let address = libc::sockaddr_in {
            sin_family: libc::AF_INET as _,
            sin_port: port.to_be(),
            sin_addr: libc::in_addr { s_addr: 0 },
            sin_zero: [0; 8],
        };
        if libc::bind(fd, (&address as *const libc::sockaddr_in).cast(), size_of::<libc::sockaddr_in>() as _) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(socket)
    }
}

/// One HTTP request.
#[derive(Debug, PartialEq, Eq)]
struct Request {
    method: String,
    path: String,
    origin: Option<String>,
    /// What the browser calls itself, and its key for the websocket it
    /// wants opened: only a phone used as a controller needs these.
    agent: String,
    socket: Option<String>,
    body: String,
}

/// The most a launch may send, as the DIAL specification allows.
const MAX_BODY: usize = 4096;
/// The request line and headers together: phones send a few hundred bytes.
const MAX_HEAD: u64 = 16 * 1024;
/// Requests answered at once; more wait for a free one, within their time.
const MAX_OPEN: usize = 16;

/// The most a request may take to arrive, all of it: one that trickles in
/// must not hold its place for ever.
const REQUEST_TIME: Duration = Duration::from_secs(5);

/// A connection read until a deadline for the whole request, not each read.
struct Deadline<'a> {
    stream: &'a TcpStream,
    until: std::time::Instant,
}

impl Read for Deadline<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let left = self.until.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "request too slow"));
        }
        self.stream.set_read_timeout(Some(left))?;
        (&mut &*self.stream).read(buffer)
    }
}

fn read_request(stream: impl Read) -> std::io::Result<Request> {
    // Read no further than a request's head could be: a line that never
    // ends would otherwise be kept growing.
    let mut reader = BufReader::new(stream.take(MAX_HEAD));
    let cut_short = || std::io::Error::new(std::io::ErrorKind::InvalidData, "request cut short");
    let mut first = String::new();
    reader.read_line(&mut first)?;
    if !first.ends_with('\n') {
        return Err(cut_short());
    }
    let mut words = first.split_whitespace();
    let (Some(method), Some(path)) = (words.next(), words.next()) else {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "not HTTP"));
    };
    let (mut length, mut origin, mut agent, mut socket) = (0usize, None, String::new(), None);
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        // Only a whole head, ended by its blank line, is answered.
        if !line.ends_with('\n') {
            return Err(cut_short());
        }
        if line.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            match name.trim().to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap_or(0),
                "origin" => origin = Some(value.trim().to_string()),
                "user-agent" => agent = value.trim().to_string(),
                "sec-websocket-key" => socket = Some(value.trim().to_string()),
                _ => {}
            }
        }
    }
    if length > MAX_BODY {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "launch too long"));
    }
    // The body has its own allowance, past what the head used.
    reader.get_mut().set_limit(MAX_BODY as u64);
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    Ok(Request { method: method.to_string(), path: path.to_string(), origin, agent, socket, body: String::from_utf8_lossy(&body).into_owned() })
}

/// What to answer: the status line, extra headers, and the body.
#[derive(Debug, PartialEq, Eq)]
struct Response {
    status: &'static str,
    headers: Vec<(String, String)>,
    body: String,
}

impl Response {
    fn empty(status: &'static str) -> Self {
        Response { status, headers: Vec::new(), body: String::new() }
    }

    fn xml(body: String) -> Self {
        Response { status: "200 OK", headers: vec![("Content-Type".into(), "text/xml; charset=\"utf-8\"".into())], body }
    }
}

fn handle(mut stream: TcpStream, until: std::time::Instant, device: &Device, send: &UnboundedSender<Cast>) -> std::io::Result<()> {
    let local = match stream.local_addr()?.ip() {
        std::net::IpAddr::V4(ip) => ip,
        std::net::IpAddr::V6(ip) => ip.to_ipv4_mapped().unwrap_or(Ipv4Addr::LOCALHOST),
    };
    let response = match read_request(Deadline { stream: &stream, until }) {
        Ok(request) if request.path.starts_with("/p/") => {
            return crate::phones::answer(stream, &request.path, request.socket.as_deref(), &request.agent, &device.name);
        }
        Ok(request) => {
            let (response, cast) = respond(&request, device, local, RUNNING.load(Ordering::Relaxed));
            if let Some(cast) = cast {
                eprintln!("molcajete: casting: {cast:?}");
                let _ = send.unbounded_send(cast);
            }
            response
        }
        Err(error) if error.to_string() == "launch too long" => Response::empty("413 Request Entity Too Large"),
        Err(error) => return Err(error),
    };
    let mut head = format!("HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n", response.status, response.body.len());
    for (name, value) in &response.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(response.body.as_bytes())
}

/// The answer to one request, and what it asks the home screen to do.
fn respond(request: &Request, device: &Device, local: Ipv4Addr, running: bool) -> (Response, Option<Cast>) {
    let app_url = format!("http://{local}:{}/apps/", device.port);
    // A web page in a browser on the network must not start apps here
    // (DIAL's rule): phones' apps send no web origin. A sandboxed page or a
    // file sends "null".
    let web = |origin: &str| origin == "null" || ["http:", "https:", "file:"].iter().any(|scheme| origin.starts_with(scheme));
    if request.origin.as_deref().is_some_and(web) {
        return (Response::empty("403 Forbidden"), None);
    }
    let path = request.path.split('?').next().unwrap_or_default();
    let app_path = format!("/apps/{APP}");
    let run_path = format!("/apps/{APP}/run");
    match (request.method.as_str(), path) {
        ("GET", "/dd.xml") => {
            let mut response = Response::xml(description(device));
            response.headers.push(("Application-URL".into(), app_url));
            (response, None)
        }
        ("GET", path) if path == app_path => (Response::xml(app_state(running)), None),
        // What would not be opened is refused here, not accepted and dropped.
        ("POST", path) if path == app_path && crate::youtube::cast_url(&request.body).is_none() => (Response::empty("400 Bad Request"), None),
        ("POST", path) if path == app_path => {
            let mut response = Response::empty("201 Created");
            response.headers.push(("Location".into(), format!("{app_url}{APP}/run")));
            (response, Some(Cast::Launch(request.body.clone())))
        }
        ("DELETE", path) if path == run_path => {
            if running {
                (Response::empty("200 OK"), Some(Cast::Stop))
            } else {
                (Response::empty("404 Not Found"), None)
            }
        }
        _ => (Response::empty("404 Not Found"), None),
    }
}

fn description(device: &Device) -> String {
    format!(
        "<?xml version=\"1.0\"?>\n\
         <root xmlns=\"urn:schemas-upnp-org:device-1-0\">\n\
         <specVersion><major>1</major><minor>0</minor></specVersion>\n\
         <device>\n\
         <deviceType>urn:dial-multiscreen-org:device:dial:1</deviceType>\n\
         <friendlyName>{}</friendlyName>\n\
         <manufacturer>molcajete</manufacturer>\n\
         <modelName>molcajete</modelName>\n\
         <UDN>uuid:{}</UDN>\n\
         </device>\n\
         </root>\n",
        escape(&device.name),
        device.uuid
    )
}

fn app_state(running: bool) -> String {
    let (state, link) = if running { ("running", "\n<link rel=\"run\" href=\"run\"/>") } else { ("stopped", "") };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <service xmlns=\"urn:dial-multiscreen-org:schemas:dial\" dialVer=\"2.1\">\n\
         <name>{APP}</name>\n\
         <options allowStop=\"true\"/>\n\
         <state>{state}</state>{link}\n\
         </service>\n"
    )
}

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The name phones list this machine under: `MOLCAJETE_DIAL_NAME`, or its
/// host name.
fn friendly_name() -> String {
    std::env::var("MOLCAJETE_DIAL_NAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/proc/sys/kernel/hostname").ok())
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "molcajete".into())
}

/// This machine's DIAL id, made once and kept, so a phone knows it again.
fn uuid() -> String {
    let path = std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state/molcajete/dial-uuid"));
    if let Some(saved) = path.as_ref().and_then(|path| std::fs::read_to_string(path).ok()).map(|text| text.trim().to_string())
        && saved.len() == 36
    {
        return saved;
    }
    let mut bytes = [0u8; 16];
    if let Ok(mut random) = std::fs::File::open("/dev/urandom") {
        let _ = random.read_exact(&mut bytes);
    }
    let made = format_uuid(bytes);
    if let Some(path) = path {
        let _ = std::fs::create_dir_all(path.parent().unwrap_or(&path));
        let _ = crate::library::write_atomic(&path, |temp| std::fs::write(temp, &made));
    }
    made
}

/// A random (version 4) UUID from 16 random bytes.
fn format_uuid(mut bytes: [u8; 16]) -> String {
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssdp_that_worked_a_while_is_tried_again_soon_after_it_fails() {
        let secs = Duration::from_secs;
        // Failing at once, after a boot: the waits grow, as before.
        let mut wait = FIRST_WAIT;
        let mut waits = Vec::new();
        for _ in 0..8 {
            wait = this_wait(wait, Duration::ZERO);
            waits.push(wait.as_secs());
            wait = (wait * 2).min(LONGEST_WAIT);
        }
        assert_eq!(waits, [5, 10, 20, 40, 80, 160, 300, 300]);
        // Then up for an hour, and the Wi-Fi drops: 5 s, not five minutes.
        assert_eq!(this_wait(wait, secs(3600)), FIRST_WAIT);
        assert_eq!(this_wait(secs(40), secs(59)), secs(40));
    }

    fn device() -> Device {
        Device { uuid: "0d1c2b3a-4f5e-4d6c-8b7a-1234567890ab".into(), name: "guac".into(), port: 56790 }
    }

    fn request(method: &str, path: &str, origin: Option<&str>, body: &str) -> Request {
        Request { method: method.into(), path: path.into(), origin: origin.map(Into::into), agent: String::new(), socket: None, body: body.into() }
    }

    const HERE: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 20);

    #[test]
    fn answers_searches_for_dial_only() {
        let search = |st: &str| format!("M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: {st}\r\n\r\n");
        assert!(wants_dial(&search("urn:dial-multiscreen-org:service:dial:1")));
        assert!(wants_dial(&search("ssdp:all")));
        assert!(!wants_dial(&search("urn:schemas-upnp-org:device:MediaRenderer:1")));
        assert!(!wants_dial("NOTIFY * HTTP/1.1\r\nST: urn:dial-multiscreen-org:service:dial:1\r\n\r\n"));
        let reply = search_reply(&device(), HERE);
        assert!(reply.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(reply.contains("LOCATION: http://192.168.1.20:56790/dd.xml\r\n"));
        assert!(reply.contains("USN: uuid:0d1c2b3a-4f5e-4d6c-8b7a-1234567890ab::urn:dial-multiscreen-org:service:dial:1\r\n"));
        assert!(reply.ends_with("\r\n\r\n"));
    }

    #[test]
    fn the_description_says_where_the_apps_are() {
        let (response, cast) = respond(&request("GET", "/dd.xml", None, ""), &device(), HERE, false);
        assert_eq!(response.status, "200 OK");
        assert!(response.headers.contains(&("Application-URL".into(), "http://192.168.1.20:56790/apps/".into())));
        assert!(response.body.contains("<friendlyName>guac</friendlyName>"));
        assert!(response.body.contains("urn:dial-multiscreen-org:device:dial:1"));
        assert_eq!(cast, None);
    }

    #[test]
    fn youtube_state_follows_its_window() {
        let (stopped, _) = respond(&request("GET", "/apps/YouTube", None, ""), &device(), HERE, false);
        assert!(stopped.body.contains("<state>stopped</state>"));
        assert!(!stopped.body.contains("rel=\"run\""));
        let (running, _) = respond(&request("GET", "/apps/YouTube?clientDialVer=2.1", None, ""), &device(), HERE, true);
        assert!(running.body.contains("<state>running</state>"));
        assert!(running.body.contains("<link rel=\"run\" href=\"run\"/>"));
        let (other, _) = respond(&request("GET", "/apps/Netflix", None, ""), &device(), HERE, true);
        assert_eq!(other.status, "404 Not Found");
    }

    #[test]
    fn a_launch_opens_youtube_with_the_phones_pairing_code() {
        let body = "pairingCode=8a6c-77&v=dQw4w9WgXcQ&t=0&theme=cl";
        let (response, cast) = respond(&request("POST", "/apps/YouTube", Some("package:com.google.android.youtube"), body), &device(), HERE, false);
        assert_eq!(response.status, "201 Created");
        assert!(response.headers.contains(&("Location".into(), "http://192.168.1.20:56790/apps/YouTube/run".into())));
        assert_eq!(cast, Some(Cast::Launch(body.into())));
    }

    #[test]
    fn web_pages_cannot_start_it() {
        for origin in ["https://evil.example", "http://192.168.1.5", "file://", "null"] {
            let (response, cast) = respond(&request("POST", "/apps/YouTube", Some(origin), "v=1"), &device(), HERE, false);
            assert_eq!(response.status, "403 Forbidden");
            assert_eq!(cast, None);
        }
    }

    #[test]
    fn a_launch_that_would_not_open_is_refused() {
        let (response, cast) = respond(&request("POST", "/apps/YouTube", None, "v=$(id)"), &device(), HERE, false);
        assert_eq!((response.status, cast), ("400 Bad Request", None));
    }

    #[test]
    fn stop_closes_a_running_youtube() {
        let (response, cast) = respond(&request("DELETE", "/apps/YouTube/run", None, ""), &device(), HERE, true);
        assert_eq!((response.status, cast), ("200 OK", Some(Cast::Stop)));
        let (response, cast) = respond(&request("DELETE", "/apps/YouTube/run", None, ""), &device(), HERE, false);
        assert_eq!((response.status, cast), ("404 Not Found", None));
    }

    #[test]
    fn a_line_that_never_ends_is_not_read_for_ever() {
        assert!(read_request(std::io::repeat(b'a')).is_err());
        // Nor endless headers.
        let endless = "POST /apps/YouTube HTTP/1.1\r\n".as_bytes().chain(std::io::repeat(b'a'));
        assert!(read_request(endless).is_err());
    }

    #[test]
    fn a_request_cut_short_is_not_answered() {
        for wire in ["POST /apps/YouTube HTTP/1.1", "POST /apps/YouTube HTTP/1.1\r\nHost: x\r\n"] {
            assert!(read_request(wire.as_bytes()).is_err(), "{wire:?}");
        }
    }

    #[test]
    fn a_full_body_still_fits() {
        let body = "a".repeat(MAX_BODY);
        let wire = format!("POST /apps/YouTube HTTP/1.1\r\nContent-Length: {MAX_BODY}\r\n\r\n{body}");
        assert_eq!(read_request(wire.as_bytes()).unwrap().body, body);
    }

    #[test]
    fn reads_a_launch_off_the_wire() {
        let wire = "POST /apps/YouTube HTTP/1.1\r\nHost: x\r\nContent-Type: text/plain\r\nContent-Length: 13\r\n\r\npairingCode=1";
        let request = read_request(wire.as_bytes()).unwrap();
        assert_eq!(request, Request { method: "POST".into(), path: "/apps/YouTube".into(), origin: None, agent: String::new(), socket: None, body: "pairingCode=1".into() });
        let long = format!("POST /apps/YouTube HTTP/1.1\r\nContent-Length: {}\r\n\r\n", MAX_BODY + 1);
        assert!(read_request(long.as_bytes()).is_err());
    }

    #[test]
    fn uuids_are_version_four() {
        let id = format_uuid([0xff; 16]);
        assert_eq!(id, "ffffffff-ffff-4fff-bfff-ffffffffffff");
        assert_eq!(id.len(), 36);
    }

    #[test]
    fn bad_requests_never_panic() {
        let body = "pairingCode=1234-abcd&v=dQw4w9WgXcQ&t=12&theme=cl";
        let wire = format!("POST /apps/YouTube HTTP/1.1\r\nHost: 192.168.1.20:56790\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nOrigin: package:com.google.android.youtube\r\n\r\n{body}", body.len());
        for text in crate::fuzz::texts(&wire) {
            if let Ok(request) = read_request(std::io::Cursor::new(text.as_bytes())) {
                respond(&request, &device(), HERE, true);
                respond(&request, &device(), HERE, false);
            }
            wants_dial(&text);
        }
        for text in crate::fuzz::texts(body) {
            for path in ["/apps/YouTube", "/apps/YouTube/run", "/dd.xml", "/apps/", &text] {
                for method in ["GET", "POST", "DELETE", &text] {
                    respond(&request(method, path, None, &text), &device(), HERE, true);
                }
            }
        }
        for text in crate::fuzz::texts("M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nST: urn:dial-multiscreen-org:service:dial:1\r\n") {
            wants_dial(&text);
        }
    }
}
