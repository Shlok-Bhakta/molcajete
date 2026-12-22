//! Talking to a Samsung TV (Tizen, 2016 on) over the home network:
//!
//! - **What it is and whether it is on**: `http://<tv>:8001/api/v2/` answers
//!   with its name, model and `PowerState` ("on", or "standby" while it is
//!   off but still listening, which takes "Power On with Mobile" turned on
//!   in the TV's Expert Settings; off for a few hours, it says "" instead).
//! - **Its remote's buttons** over a websocket on `wss://<tv>:8002`. The
//!   first connection makes the TV ask "Allow?" on its screen; once allowed
//!   it hands out a token, sent with every later connection. The TV's
//!   certificate is its own self-signed one, so it is not checked. The
//!   power button turns it off when on and on from standby.
//! - **Its volume** through UPnP's RenderingControl on port 9197 (only while
//!   it is on): read, set and mute exactly, rather than button presses.
//! - **Finding it**: SSDP's M-SEARCH, then the answer on port 8001.
//! - **Waking it** from deeper sleep: a Wake-on-LAN packet, which this
//!   model ignores, sent anyway as a last try.
//!
//! Every call has a short time limit: none of it runs on the interface
//! thread, but a TV that has gone away must not hold anything up for long.

use std::{
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, UdpSocket},
    sync::Arc,
    time::{Duration, Instant},
};

use serde_json::Value;

/// How long a TV gets to answer on the network.
const ANSWER: Duration = Duration::from_secs(3);
/// How long a TV's "Allow?" waits for someone with the TV's remote.
pub const ALLOW_WAIT: Duration = Duration::from_secs(40);
/// The name the TV shows in its list of devices: "molcajete", in base64.
const NAME: &str = "bW9sY2FqZXRl";

/// What the TV says about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub name: String,
    pub model: String,
    /// "on", or else "standby" or "" (off for a while); older TVs that do
    /// not say at all are on when they answer.
    pub on: bool,
    pub token_auth: bool,
}

/// Reads what the TV at `ip` says about itself.
pub fn device(ip: IpAddr) -> Result<Device, String> {
    let mut answer = ureq::get(format!("http://{}/api/v2/", host(ip, 8001)))
        .config()
        .timeout_global(Some(ANSWER))
        .build()
        .call()
        .map_err(|error| error.to_string())?;
    let text = answer.body_mut().with_config().limit(64 * 1024).read_to_string().map_err(|error| error.to_string())?;
    parse_device(&text).ok_or_else(|| "Not a Samsung TV's answer".to_string())
}

pub fn parse_device(text: &str) -> Option<Device> {
    let value: Value = serde_json::from_str(text).ok()?;
    let device = value.get("device")?;
    let words = |key: &str| device.get(key).and_then(Value::as_str).map(unescape).unwrap_or_default();
    let kind = words("type");
    if !kind.to_lowercase().contains("tv") {
        return None;
    }
    Some(Device {
        name: words("name"),
        model: words("modelName"),
        on: device.get("PowerState").is_none() || words("PowerState").eq_ignore_ascii_case("on"),
        token_auth: words("TokenAuthSupport") == "true",
    })
}

/// The TV writes its name with HTML's escapes: `65&quot; OLED`.
fn unescape(text: &str) -> String {
    text.replace("&quot;", "\"").replace("&#39;", "'").replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

fn host(ip: IpAddr, port: u16) -> String {
    SocketAddr::new(ip, port).to_string()
}

/// Presses `key` ("KEY_POWER", "KEY_VOLUP"...) on the TV's remote. Returns
/// the token the TV handed back, which can be a new one.
pub fn press(ip: IpAddr, token: &str, key: &str) -> Result<Option<String>, String> {
    let mut socket = Socket::open(ip, Some(token), ANSWER)?;
    let token = socket.welcome(ANSWER)?;
    let message = serde_json::json!({
        "method": "ms.remote.control",
        "params": { "Cmd": "Click", "DataOfCmd": key, "Option": "false", "TypeOfRemote": "SendRemoteKey" },
    });
    socket.send(&message.to_string())?;
    // A moment for the TV to take it before the connection goes.
    std::thread::sleep(Duration::from_millis(250));
    socket.close();
    Ok(token)
}

/// Connects with the token and reads the TV's welcome, pressing nothing:
/// for the live test, which runs while the TV is off.
#[cfg(test)]
pub fn hello(ip: IpAddr, token: &str) -> Result<Option<String>, String> {
    let mut socket = Socket::open(ip, Some(token), ANSWER)?;
    let token = socket.welcome(ANSWER)?;
    socket.close();
    Ok(token)
}

/// Asks the TV to allow this machine: it shows "Allow?" and the token comes
/// back once someone says yes with the TV's remote.
pub fn pair(ip: IpAddr) -> Result<String, String> {
    let mut socket = Socket::open(ip, None, ANSWER)?;
    let token = socket.welcome(ALLOW_WAIT)?;
    socket.close();
    token.ok_or_else(|| "The TV allowed it but gave no token".to_string())
}

/// A websocket to the TV's remote, over TLS.
struct Socket {
    tls: rustls::StreamOwned<rustls::ClientConnection, TcpStream>,
}

impl Socket {
    fn open(ip: IpAddr, token: Option<&str>, limit: Duration) -> Result<Socket, String> {
        let tcp = TcpStream::connect_timeout(&SocketAddr::new(ip, 8002), limit).map_err(|error| format!("The TV did not answer: {error}"))?;
        tcp.set_write_timeout(Some(limit)).map_err(|error| error.to_string())?;
        tcp.set_read_timeout(Some(limit)).map_err(|error| error.to_string())?;
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|error| error.to_string())?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(TvCertificate(provider)))
            .with_no_client_auth();
        let name = rustls::pki_types::ServerName::IpAddress(ip.into());
        let connection = rustls::ClientConnection::new(Arc::new(config), name).map_err(|error| error.to_string())?;
        let mut tls = rustls::StreamOwned::new(connection, tcp);
        let mut path = format!("/api/v2/channels/samsung.remote.control?name={NAME}");
        if let Some(token) = token {
            path.push_str("&token=");
            path.push_str(&url_safe(token));
        }
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\n\r\n",
            host(ip, 8002),
            socket_key()
        );
        tls.write_all(request.as_bytes()).map_err(|error| format!("The TV's remote did not answer: {error}"))?;
        let head = read_head(&mut tls)?;
        if !head.lines().next().is_some_and(|status| status.split_whitespace().nth(1) == Some("101")) {
            return Err(format!("The TV's remote refused: {}", head.lines().next().unwrap_or("")));
        }
        Ok(Socket { tls })
    }

    /// The TV's first message: in once it says `ms.channel.connect`, with
    /// the token when it gives one. Waits up to `limit` (the "Allow?").
    fn welcome(&mut self, limit: Duration) -> Result<Option<String>, String> {
        self.tls.get_ref().set_read_timeout(Some(limit)).map_err(|error| error.to_string())?;
        let until = Instant::now() + limit;
        loop {
            let text = self.receive().map_err(|error| if ["timed out", "WouldBlock", "temporarily unavailable", "os error 11"].iter().any(|words| error.contains(words)) {
                "Nobody answered the TV's question".to_string()
            } else {
                error
            })?;
            match welcome(&text) {
                Welcome::In(token) => return Ok(token),
                Welcome::Refused(why) => return Err(why),
                Welcome::Other if Instant::now() < until => continue,
                Welcome::Other => return Err("The TV did not let it in".into()),
            }
        }
    }

    fn send(&mut self, text: &str) -> Result<(), String> {
        let frame = frame(0x1, text.as_bytes(), mask_key());
        self.tls.write_all(&frame).and_then(|()| self.tls.flush()).map_err(|error| error.to_string())
    }

    /// The next whole text message.
    fn receive(&mut self) -> Result<String, String> {
        let mut message = Vec::new();
        loop {
            let (fin, opcode, payload) = read_frame(&mut self.tls)?;
            match opcode {
                0x8 => return Err("The TV closed the connection".into()),
                // A ping wants its pong; the rest of the control frames mean nothing here.
                0x9 => {
                    let pong = frame(0xA, &payload, mask_key());
                    let _ = self.tls.write_all(&pong);
                    continue;
                }
                0xA => continue,
                _ => message.extend_from_slice(&payload),
            }
            if message.len() > MAX_MESSAGE {
                return Err("The TV's message was too long".into());
            }
            if fin {
                return String::from_utf8(message).map_err(|_| "The TV's message was not text".to_string());
            }
        }
    }

    fn close(mut self) {
        let _ = self.tls.write_all(&frame(0x8, &[], mask_key()));
        let _ = self.tls.flush();
        self.tls.conn.send_close_notify();
        let _ = self.tls.flush();
    }
}

/// A message from the TV is never this long; a longer one is not believed.
const MAX_MESSAGE: usize = 256 * 1024;

#[derive(Debug, PartialEq)]
pub(super) enum Welcome {
    In(Option<String>),
    Refused(String),
    Other,
}

pub(super) fn welcome(text: &str) -> Welcome {
    let Ok(value) = serde_json::from_str::<Value>(text) else { return Welcome::Other };
    match value.get("event").and_then(Value::as_str) {
        Some("ms.channel.connect") => {
            let token = value.pointer("/data/token").and_then(|token| match token {
                Value::String(token) => Some(token.clone()),
                Value::Number(token) => Some(token.to_string()),
                _ => None,
            });
            Welcome::In(token.filter(|token| !token.is_empty() && token.len() < 256))
        }
        Some("ms.channel.unauthorized") => Welcome::Refused("The TV said no. Allow it from the TV's remote".into()),
        Some("ms.channel.timeOut") => Welcome::Refused("Nobody answered the TV's question".into()),
        _ => Welcome::Other,
    }
}

/// The HTTP answer's head, up to the blank line, read a byte at a time so
/// nothing after it is taken.
fn read_head(stream: &mut impl Read) -> Result<String, String> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 16 * 1024 {
            return Err("The TV's answer was too long".into());
        }
        match stream.read(&mut byte) {
            Ok(0) => return Err("The TV hung up".into()),
            Ok(_) => head.push(byte[0]),
            Err(error) => return Err(format!("The TV's remote did not answer: {error}")),
        }
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

/// One websocket frame from this side: always masked, as clients must.
pub(super) fn frame(opcode: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut out = vec![0x80 | opcode];
    match payload.len() {
        len @ 0..=125 => out.push(0x80 | len as u8),
        len @ 126..=0xFFFF => {
            out.push(0x80 | 126);
            out.extend_from_slice(&(len as u16).to_be_bytes());
        }
        len => {
            out.push(0x80 | 127);
            out.extend_from_slice(&(len as u64).to_be_bytes());
        }
    }
    out.extend_from_slice(&mask);
    out.extend(payload.iter().enumerate().map(|(index, byte)| byte ^ mask[index % 4]));
    out
}

/// One frame from the TV (or a phone, phones.rs): whether it ends its
/// message, its opcode and payload.
pub(crate) fn read_frame(stream: &mut impl Read) -> Result<(bool, u8, Vec<u8>), String> {
    fn exact(stream: &mut impl Read, count: usize) -> Result<Vec<u8>, String> {
        let mut buffer = vec![0u8; count];
        stream.read_exact(&mut buffer).map_err(|error| error.to_string())?;
        Ok(buffer)
    }
    let head = exact(stream, 2)?;
    let (fin, opcode, masked) = (head[0] & 0x80 != 0, head[0] & 0x0F, head[1] & 0x80 != 0);
    let len = match head[1] & 0x7F {
        126 => {
            let bytes = exact(stream, 2)?;
            u16::from_be_bytes([bytes[0], bytes[1]]) as u64
        }
        127 => {
            let bytes = exact(stream, 8)?;
            u64::from_be_bytes(bytes.try_into().map_err(|_| "A broken frame".to_string())?)
        }
        len => len as u64,
    };
    if len > MAX_MESSAGE as u64 {
        return Err("The TV's message was too long".into());
    }
    let mask = if masked { Some(exact(stream, 4)?) } else { None };
    let mut payload = exact(stream, len as usize)?;
    if let Some(mask) = mask {
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[index % 4];
        }
    }
    Ok((fin, opcode, payload))
}

/// A key for the handshake: 16 bytes, base64. The TV does not check it is
/// random; it only has to be well formed.
fn socket_key() -> String {
    base64(&random_bytes::<16>())
}

fn mask_key() -> [u8; 4] {
    random_bytes::<4>()
}

/// Bytes that differ from call to call: nothing secret rides on them.
fn random_bytes<const N: usize>() -> [u8; N] {
    use std::hash::{BuildHasher, Hasher};
    let mut out = [0u8; N];
    for chunk in out.chunks_mut(8) {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
        let bytes = hasher.finish().to_le_bytes();
        chunk.copy_from_slice(&bytes[..chunk.len()]);
    }
    out
}

pub(crate) fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for index in 0..4 {
            if index <= chunk.len() {
                out.push(LETTERS[(n >> (18 - 6 * index) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A token as it goes in the address: anything but letters and digits escaped.
fn url_safe(text: &str) -> String {
    text.bytes()
        .map(|byte| if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) { (byte as char).to_string() } else { format!("%{byte:02X}") })
        .collect()
}

/// Takes any certificate the TV shows (its own, self-signed), but still
/// checks the handshake is signed by it.
#[derive(Debug)]
struct TvCertificate(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for TvCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

// --- Volume (UPnP) -------------------------------------------------------

fn soap(ip: IpAddr, action: &str, args: &str) -> Result<String, String> {
    let body = format!(
        r#"<?xml version="1.0" encoding="utf-8"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><s:Body><u:{action} xmlns:u="urn:schemas-upnp-org:service:RenderingControl:1"><InstanceID>0</InstanceID><Channel>Master</Channel>{args}</u:{action}></s:Body></s:Envelope>"#
    );
    let mut answer = ureq::post(format!("http://{}/upnp/control/RenderingControl1", host(ip, 9197)))
        .config()
        .timeout_global(Some(ANSWER))
        .build()
        .header("Content-Type", r#"text/xml; charset="utf-8""#)
        .header("SOAPACTION", format!(r#""urn:schemas-upnp-org:service:RenderingControl:1#{action}""#))
        .send(body)
        .map_err(|error| error.to_string())?;
    answer.body_mut().with_config().limit(64 * 1024).read_to_string().map_err(|error| error.to_string())
}

/// Whether the TV's UPnP side answers, which it does only while the screen
/// is on: a second opinion before the power button, since the TV still
/// says "on" for a moment after its own remote turned it off.
pub fn screen_on(ip: IpAddr) -> bool {
    ureq::get(format!("http://{}/dmr", host(ip, 9197)))
        .config()
        .timeout_global(Some(Duration::from_millis(1500)))
        .build()
        .call()
        .is_ok()
}

/// The TV's own volume (0 to 100) and whether it is muted.
pub fn volume(ip: IpAddr) -> Result<(u8, bool), String> {
    let level = tag(&soap(ip, "GetVolume", "")?, "CurrentVolume").and_then(|level| level.trim().parse::<u8>().ok());
    let muted = tag(&soap(ip, "GetMute", "")?, "CurrentMute").map(|muted| matches!(muted.trim(), "1" | "true"));
    match (level, muted) {
        (Some(level), Some(muted)) => Ok((level.min(100), muted)),
        _ => Err("The TV did not say its volume".into()),
    }
}

pub fn set_volume(ip: IpAddr, level: u8) -> Result<(), String> {
    soap(ip, "SetVolume", &format!("<DesiredVolume>{}</DesiredVolume>", level.min(100))).map(drop)
}

pub fn set_mute(ip: IpAddr, muted: bool) -> Result<(), String> {
    soap(ip, "SetMute", &format!("<DesiredMute>{}</DesiredMute>", u8::from(muted))).map(drop)
}

/// The words inside `<name>...</name>`, with or without a namespace.
pub(super) fn tag<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let open = xml.find(&format!("<{name}>")).map(|at| at + name.len() + 2)?;
    let close = xml[open..].find(&format!("</{name}>"))?;
    Some(&xml[open..open + close])
}

// --- Finding and waking --------------------------------------------------

/// TVs on the network: their addresses, from SSDP answers that point at a
/// Samsung TV's port 8001 answer.
pub fn discover(wait: Duration) -> Vec<(IpAddr, Device)> {
    let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) else { return Vec::new() };
    let _ = socket.set_read_timeout(Some(Duration::from_millis(250)));
    let ask = "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: urn:samsung.com:device:RemoteControlReceiver:1\r\n\r\n";
    let mut seen: Vec<IpAddr> = Vec::new();
    let until = Instant::now() + wait;
    let mut asked = 0;
    let mut buffer = [0u8; 2048];
    while Instant::now() < until {
        // Asked a few times: one packet can be lost.
        if asked < 3 {
            let _ = socket.send_to(ask.as_bytes(), (Ipv4Addr::new(239, 255, 255, 250), 1900));
            asked += 1;
        }
        if let Ok((_, from)) = socket.recv_from(&mut buffer)
            && !seen.contains(&from.ip())
        {
            seen.push(from.ip());
        }
    }
    seen.into_iter().filter_map(|ip| device(ip).ok().map(|device| (ip, device))).collect()
}

/// The TV's wired or Wi-Fi address, as the kernel last saw it answer.
pub fn hardware_address(ip: IpAddr) -> Option<String> {
    arp_entry(&std::fs::read_to_string("/proc/net/arp").ok()?, ip)
}

pub(super) fn arp_entry(table: &str, ip: IpAddr) -> Option<String> {
    let ip = ip.to_string();
    table.lines().skip(1).find_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        (fields.first() == Some(&ip.as_str()) && fields.get(3).is_some_and(|mac| *mac != "00:00:00:00:00:00")).then(|| fields[3].to_lowercase())
    })
}

/// A Wake-on-LAN packet for `mac`, to the whole network and to the TV.
pub fn wake(mac: &str, ip: IpAddr) {
    let Some(packet) = magic_packet(mac) else { return };
    let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) else { return };
    let _ = socket.set_broadcast(true);
    for target in [IpAddr::V4(Ipv4Addr::BROADCAST), ip] {
        for port in [9, 7] {
            let _ = socket.send_to(&packet, (target, port));
        }
    }
}

pub(super) fn magic_packet(mac: &str) -> Option<Vec<u8>> {
    let bytes: Vec<u8> = mac.split([':', '-']).map(|part| u8::from_str_radix(part, 16)).collect::<Result<_, _>>().ok()?;
    if bytes.len() != 6 {
        return None;
    }
    let mut packet = vec![0xFF; 6];
    for _ in 0..16 {
        packet.extend_from_slice(&bytes);
    }
    Some(packet)
}
