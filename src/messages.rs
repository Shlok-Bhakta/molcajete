//! What other apps have to say: a message on Discord, a finished download in
//! the browser. On a desktop some part of it shows these; here the home
//! screen does, as notices of its own (home/told.rs), so one is seen over a
//! game too. Without anyone to show them they are lost, or Chrome draws them
//! in windows of its own, over whatever is there.
//!
//! This is the session's `org.freedesktop.Notifications`, the service apps
//! hand them to, on a thread of its own. Another one already there keeps it.

use std::{
    collections::HashMap,
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
};

use futures::{StreamExt, channel::mpsc};
use zbus::{interface, object_server::SignalEmitter, zvariant::OwnedValue};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
/// As much as a notice has room for.
const TITLE: usize = 70;
const TEXT: usize = 160;

/// Whether they are shown (Settings, Picture).
static SHOWN: AtomicBool = AtomicBool::new(true);

pub fn enabled() -> bool {
    SHOWN.load(Ordering::Relaxed)
}

pub fn set_enabled(on: bool) {
    SHOWN.store(on, Ordering::Relaxed);
}

/// One of them.
#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    /// Its number: a newer one with the same is that one, changed.
    pub id: u32,
    pub title: String,
    pub text: String,
}

/// Tells the app that a message is no longer shown.
#[derive(Clone)]
pub struct Closer(mpsc::UnboundedSender<u32>);

impl Closer {
    pub fn close(&self, id: u32) {
        let _ = self.0.unbounded_send(id);
    }
}

struct Service<F> {
    /// Hears each message, and each one its app takes back (`Err`).
    hear: F,
    last: AtomicU32,
}

#[interface(name = "org.freedesktop.Notifications")]
impl<F: Fn(Result<Message, u32>) + Send + Sync + 'static> Service<F> {
    // The eight are the protocol's.
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        _app_icon: &str,
        summary: &str,
        body: &str,
        _actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        _expire_timeout: i32,
    ) -> u32 {
        // Never 0, which stands for none.
        let id = if replaces_id > 0 { replaces_id } else { self.last.fetch_add(1, Ordering::Relaxed).wrapping_add(1).max(1) };
        let quiet = hints.get("urgency").and_then(|urgency| u8::try_from(urgency).ok()) == Some(0);
        if !quiet && let Some(message) = message(id, app_name, summary, body) {
            (self.hear)(Ok(message));
        }
        id
    }

    fn close_notification(&self, id: u32) {
        (self.hear)(Err(id));
    }

    fn get_capabilities(&self) -> Vec<&'static str> {
        // Their buttons are not shown, but Chrome takes a server without
        // them for none, and draws its own windows.
        vec!["body", "actions"]
    }

    fn get_server_information(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        ("molcajete", "molcajete", env!("CARGO_PKG_VERSION"), "1.2")
    }

    #[zbus(signal)]
    async fn notification_closed(emitter: &SignalEmitter<'_>, id: u32, reason: u32) -> zbus::Result<()>;
}

/// Shows them from now on: `hear` is told each, on the service's thread. A
/// test copy leaves the session's to whoever has them.
pub fn serve(hear: impl Fn(Result<Message, u32>) + Send + Sync + 'static) -> Closer {
    let (close, mut closed) = mpsc::unbounded();
    if crate::test_copy() && std::env::var_os("MOLCAJETE_MESSAGES").is_none() {
        return Closer(close);
    }
    let run = async move {
        let service = Service { hear, last: AtomicU32::new(0) };
        let bus = zbus::connection::Builder::session()?.serve_at(PATH, service)?.name(NAME)?.build().await?;
        let emitter = SignalEmitter::new(&bus, PATH)?;
        while let Some(id) = closed.next().await {
            // 1: it had been up long enough.
            let _ = emitter.emit(NAME, "NotificationClosed", &(id, 1u32)).await;
        }
        zbus::Result::Ok(())
    };
    let started = std::thread::Builder::new().name("messages".into()).spawn(move || {
        if let Err(error) = futures::executor::block_on(run) {
            eprintln!("molcajete: apps' notifications are not shown here: {error}");
        }
    });
    if let Err(error) = started {
        eprintln!("molcajete: apps' notifications are not shown here: {error}");
    }
    Closer(close)
}

/// A message in the words shown, or none where there are none.
fn message(id: u32, app: &str, summary: &str, body: &str) -> Option<Message> {
    let (title, text) = (words(summary, TITLE), words(without_site(body), TEXT));
    let title = match (title.is_empty(), text.is_empty()) {
        (true, true) => return None,
        (true, false) => words(app, TITLE),
        _ => title,
    };
    Some(Message { id, title, text })
}

/// Chrome puts the site a message is from over it: "discord.com", a line
/// left empty, and then the message.
fn without_site(body: &str) -> &str {
    match body.split_once("\n\n") {
        Some((site, rest)) if site.contains('.') && !site.ends_with('.') && site.bytes().all(|letter| letter.is_ascii_alphanumeric() || b".-:".contains(&letter)) => rest,
        _ => body,
    }
}

/// `text` on one line, without the marks some apps put in it anyway (a
/// server says whether it takes them, and this one does not), at most `most`
/// letters of it.
fn words(text: &str, most: usize) -> String {
    let mut plain = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        plain.push_str(&rest[..at]);
        // Only what looks like a tag: "a < b" and "<3" stay.
        let tag = rest[at + 1..].starts_with(|next: char| next == '/' || next.is_ascii_alphabetic()).then(|| rest[at..].find('>')).flatten();
        match tag {
            Some(end) => rest = &rest[at + end + 1..],
            None => {
                plain.push('<');
                rest = &rest[at + 1..];
            }
        }
    }
    plain.push_str(rest);
    for (code, letter) in [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&apos;", "'"), ("&#39;", "'"), ("&amp;", "&")] {
        plain = plain.replace(code, letter);
    }
    let line = plain.split(|letter: char| letter.is_whitespace() || letter.is_control()).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", line[..end].trim_end()),
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_put_in_plain_words() {
        let said = |summary: &str, body: &str| message(7, "Google Chrome", summary, body).map(|message| (message.title, message.text));
        let pair = |title: &str, text: &str| Some((title.to_string(), text.to_string()));
        assert_eq!(said("sam (#general, Friends)", "discord.com\n\nanyone on tonight?\nI am"), pair("sam (#general, Friends)", "anyone on tonight? I am"));
        assert_eq!(said("Download complete", "a.zip"), pair("Download complete", "a.zip"));
        assert_eq!(said("", "only this"), pair("Google Chrome", "only this"));
        assert_eq!(said(" ", "\n"), None);
        // A message with an empty line of its own is not a site's.
        assert_eq!(said("sam", "well.\n\nno"), pair("sam", "well. no"));
        assert_eq!(said("sam", "v1.2 is out\n\nget it"), pair("sam", "v1.2 is out get it"));
    }

    #[test]
    fn marks_are_left_out_and_long_ones_cut() {
        assert_eq!(words("<b>Tom &amp; Jerry</b> <a href=\"x\">here</a>", 99), "Tom & Jerry here");
        assert_eq!(words("I <3 you, 2 < 3 &lt;b&gt;", 99), "I <3 you, 2 < 3 <b>");
        assert_eq!(words("tab\there\u{7}\u{1b}[31m", 99), "tab here [31m");
        assert_eq!(words("ééééé", 3), "ééé…");
        assert_eq!(words("abc", 3), "abc");
        for text in crate::fuzz::texts("<b>Tom &amp; Jerry</b>, 2 < 3 \u{1f600}") {
            assert!(words(&text, 12).chars().count() <= 13);
            message(1, "x", &text, &text);
        }
    }
}
