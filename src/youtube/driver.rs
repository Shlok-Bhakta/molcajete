//! What YouTube's helper tells its Chrome over the DevTools pipe
//! (devtools.rs). Its one job is `shim.js`: added to every page as it opens
//! (before YouTube's own scripts), for as long as the page lives, since the
//! app reloads and moves about by itself. A script added this way is dropped
//! when the connection closes, which is why the helper holds it until Chrome
//! exits (see youtube.rs).
//!
//! Chrome starts on about:blank. Each page is attached as it appears, paused
//! before it runs anything, is given the shim and a black background, then
//! let go; the first one is then sent to YouTube, and about:blank is dropped
//! from its history so YouTube's Back can never land on it. The background:
//! about:blank is white, and the window shows it for about 300 ms, all over
//! the TV, before YouTube's first paint.

use serde_json::{Value, json};

use super::small::{self, Page};
use crate::devtools::{self, Commands};

/// Answers YouTube's extended MediaSource.isTypeSupported probes as a 4K
/// SDR TV does (see the file).
pub const SHIM: &str = include_str!("shim.js");

/// What shows where a page paints nothing (about:blank, while Chrome opens):
/// the TV's black, not a white flash.
fn black() -> Value {
    json!({ "r": 0, "g": 0, "b": 0, "a": 1 })
}

/// What to tell YouTube's Chrome, as its news comes in.
pub struct Driver {
    /// Where the first page goes once it has the shim.
    url: String,
    /// The first page's session: the one sent to `url`.
    first: Option<String>,
    /// The same, for what the home screen asks of it.
    pub page: Page,
    navigated: bool,
    /// Whether YouTube's page has replaced about:blank in it.
    arrived: bool,
    /// Whether about:blank has been dropped from the first page's history.
    tidied: bool,
    commands: Commands,
}

impl Driver {
    pub fn new(url: &str) -> Self {
        Driver { url: url.to_string(), first: None, page: Page::default(), navigated: false, arrived: false, tidied: false, commands: Commands::default() }
    }

    fn command(&mut self, session: Option<String>, method: &'static str, params: Value) -> Value {
        self.commands.command(session, method, params)
    }

    fn on_reply(&mut self, message: &Value) -> Vec<Value> {
        let Some((session, method)) = self.commands.answered(<Self as devtools::Driver>::APP, message) else {
            return Vec::new();
        };
        if method != "Page.addScriptToEvaluateOnNewDocument" {
            return Vec::new();
        }
        // The page has the shim (or, on an error, never will: YouTube still
        // opens, only capped as before). Only now let it run, and only now
        // send the first page on, so the shim is there before YouTube is.
        let mut out = vec![self.command(session.clone(), "Runtime.runIfWaitingForDebugger", json!({}))];
        if session.is_some() && session == self.first && !self.navigated {
            self.navigated = true;
            let url = self.url.clone();
            out.push(self.command(session, "Page.navigate", json!({ "url": url })));
        }
        out
    }
}

impl devtools::Driver for Driver {
    const APP: &'static str = "youtube";

    /// Attach to every page, existing or new, and hold each new one before
    /// it runs anything.
    fn start(&mut self) -> Vec<Value> {
        vec![self.commands.follow_pages(true)]
    }

    fn on_message(&mut self, message: &Value) -> Vec<Value> {
        if small::answered(message) {
            return Vec::new();
        }
        if message["id"].is_u64() {
            return self.on_reply(message);
        }
        let session = message["sessionId"].as_str().map(str::to_owned);
        let params = &message["params"];
        match message["method"].as_str() {
            Some("Target.attachedToTarget") => {
                let Some(attached) = params["sessionId"].as_str().map(str::to_owned) else {
                    return Vec::new();
                };
                if self.first.is_none() {
                    self.first = Some(attached.clone());
                    *self.page.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(attached.clone());
                }
                // Page.enable first: without it the script was not kept.
                vec![
                    self.command(Some(attached.clone()), "Page.enable", json!({})),
                    self.command(Some(attached.clone()), "Page.addScriptToEvaluateOnNewDocument", json!({ "source": SHIM })),
                    self.command(Some(attached), "Emulation.setDefaultBackgroundColorOverride", json!({ "color": black() })),
                ]
            }
            // YouTube is in: once its page has loaded (any sooner and Chrome
            // can still be swapping the page's process, and refuses), drop
            // about:blank from the history, once.
            Some("Page.frameNavigated")
                if self.navigated
                    && session.is_some()
                    && session == self.first
                    && params["frame"]["parentId"].is_null()
                    && params["frame"]["url"].as_str().is_some_and(|url| url != "about:blank") =>
            {
                self.arrived = true;
                Vec::new()
            }
            Some("Page.loadEventFired") if self.arrived && !self.tidied && session.is_some() && session == self.first => {
                self.tidied = true;
                vec![self.command(session, "Page.resetNavigationHistory", json!({}))]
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

    const TV: &str = "https://www.youtube.com/tv";

    fn reply(to: &Value) -> Value {
        json!({ "id": to["id"], "result": {}, "sessionId": to["sessionId"] })
    }

    fn navigated(session: &str, url: &str) -> Value {
        json!({ "method": "Page.frameNavigated", "sessionId": session, "params": { "frame": { "id": "f", "url": url } } })
    }

    #[test]
    fn the_first_page_gets_the_shim_before_it_goes_to_youtube() {
        let mut driver = Driver::new("https://www.youtube.com/tv?v=abc");
        let start = driver.start();
        assert_eq!(methods(&start), ["Target.setAutoAttach"]);
        assert_eq!(start[0]["params"]["waitForDebuggerOnStart"], true);
        assert_eq!(start[0]["params"]["flatten"], true);
        assert!(start[0].get("sessionId").is_none());
        assert!(driver.on_message(&reply(&start[0])).is_empty());

        let setup = driver.on_message(&attached("S1", "page", false));
        assert_eq!(methods(&setup), ["Page.enable", "Page.addScriptToEvaluateOnNewDocument", "Emulation.setDefaultBackgroundColorOverride"]);
        assert!(setup.iter().all(|message| message["sessionId"] == "S1"));
        assert_eq!(setup[1]["params"]["source"], SHIM);
        assert_eq!(setup[2]["params"]["color"], json!({ "r": 0, "g": 0, "b": 0, "a": 1 }));
        // Nothing moves until the script is in.
        assert!(driver.on_message(&reply(&setup[0])).is_empty());
        assert!(driver.on_message(&reply(&setup[2])).is_empty());
        let go = driver.on_message(&reply(&setup[1]));
        assert_eq!(methods(&go), ["Runtime.runIfWaitingForDebugger", "Page.navigate"]);
        assert_eq!(go[1]["params"]["url"], "https://www.youtube.com/tv?v=abc");
        assert_eq!(go[1]["sessionId"], "S1");

        // about:blank leaves the history once YouTube has loaded, once.
        let loaded = |session: &str| json!({ "method": "Page.loadEventFired", "sessionId": session, "params": {} });
        assert!(driver.on_message(&navigated("S1", "about:blank")).is_empty());
        assert!(driver.on_message(&loaded("S1")).is_empty());
        assert!(driver.on_message(&navigated("S1", "https://www.youtube.com/tv?v=abc")).is_empty());
        let tidy = driver.on_message(&loaded("S1"));
        assert_eq!(methods(&tidy), ["Page.resetNavigationHistory"]);
        assert!(driver.on_message(&navigated("S1", "https://www.youtube.com/tv#/watch")).is_empty());
        assert!(driver.on_message(&loaded("S1")).is_empty());
    }

    #[test]
    fn later_pages_get_the_shim_and_stay_where_they_are() {
        let mut driver = Driver::new(TV);
        driver.start();
        let first = driver.on_message(&attached("S1", "page", false));
        driver.on_message(&reply(&first[1]));
        let setup = driver.on_message(&attached("S2", "page", true));
        assert_eq!(methods(&setup), ["Page.enable", "Page.addScriptToEvaluateOnNewDocument", "Emulation.setDefaultBackgroundColorOverride"]);
        let go = driver.on_message(&reply(&setup[1]));
        assert_eq!(methods(&go), ["Runtime.runIfWaitingForDebugger"]);
        assert_eq!(go[0]["sessionId"], "S2");
        assert!(driver.on_message(&navigated("S2", "https://example.com/")).is_empty());
        let loaded = json!({ "method": "Page.loadEventFired", "sessionId": "S2", "params": {} });
        assert!(driver.on_message(&loaded).is_empty());
    }

    #[test]
    fn youtube_still_opens_if_the_shim_is_refused() {
        let mut driver = Driver::new(TV);
        driver.start();
        let setup = driver.on_message(&attached("S1", "page", false));
        let refused = json!({ "id": setup[1]["id"], "error": { "code": -32000, "message": "no" }, "sessionId": "S1" });
        assert_eq!(methods(&driver.on_message(&refused)), ["Runtime.runIfWaitingForDebugger", "Page.navigate"]);
    }

    #[test]
    fn no_message_from_chrome_makes_the_driver_panic() {
        let conversation = json!([
            { "id": 1, "result": {} },
            attached("A", "page", true),
            { "id": 2, "result": {}, "sessionId": "A" },
            { "id": 3, "result": { "identifier": "1" }, "sessionId": "A" },
            navigated("A", "https://www.youtube.com/tv"),
            { "method": "Page.loadEventFired", "sessionId": "A", "params": { "timestamp": 1.5 } },
            { "id": 5, "error": { "code": -32000, "message": "refused" } },
        ]);
        for value in crate::fuzz::values(&conversation) {
            let mut driver = Driver::new(TV);
            driver.start();
            for message in value.as_array().cloned().unwrap_or_else(|| vec![value.clone()]) {
                driver.on_message(&message);
            }
        }
        for text in crate::fuzz::texts(&String::from_utf8_lossy(&nul_joined(conversation.as_array().unwrap()))) {
            conversed(&mut Driver::new(TV), text.as_bytes());
        }
    }
}
