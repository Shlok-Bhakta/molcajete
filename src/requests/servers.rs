//! Where the request and download services are, and their API keys.
//!
//! Kept in `~/.config/molcajete/media-servers.json`, readable by this user
//! only, and edited on the page's Servers tab. A field left empty there
//! falls back to `MOLCAJETE_<SERVICE>_URL` / `MOLCAJETE_<SERVICE>_KEY`, and
//! an address to the service's usual port on this machine. Keys are never
//! shown, logged or put in error messages (`redact`).

use std::{io::Write, path::PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Service {
    /// Search, requests and their progress (Jellyseerr or Seerr).
    Jellyseerr,
    /// Downloads, read straight from the queues when set up.
    Sonarr,
    Radarr,
    Sabnzbd,
    /// The indexers, asked directly for other versions of something: a
    /// second, where Sonarr's own search takes a minute.
    Prowlarr,
}

pub const SERVICES: [Service; 5] = [Service::Jellyseerr, Service::Sonarr, Service::Radarr, Service::Sabnzbd, Service::Prowlarr];

impl Service {
    pub fn name(self) -> &'static str {
        match self {
            Service::Jellyseerr => "Jellyseerr",
            Service::Sonarr => "Sonarr",
            Service::Radarr => "Radarr",
            Service::Sabnzbd => "SABnzbd",
            Service::Prowlarr => "Prowlarr",
        }
    }

    fn env(self) -> &'static str {
        match self {
            Service::Jellyseerr => "JELLYSEERR",
            Service::Sonarr => "SONARR",
            Service::Radarr => "RADARR",
            Service::Sabnzbd => "SABNZBD",
            Service::Prowlarr => "PROWLARR",
        }
    }

    pub fn default_url(self) -> &'static str {
        match self {
            Service::Jellyseerr => "http://localhost:5055",
            Service::Sonarr => "http://localhost:8989",
            Service::Radarr => "http://localhost:7878",
            Service::Sabnzbd => "http://localhost:8080",
            Service::Prowlarr => "http://localhost:9696",
        }
    }
}

#[derive(Clone, Default, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Server {
    pub url: String,
    pub key: String,
}

/// As saved: only what was typed on the Servers tab.
#[derive(Clone, Default, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Servers {
    pub jellyseerr: Server,
    pub sonarr: Server,
    pub radarr: Server,
    pub sabnzbd: Server,
    pub prowlarr: Server,
}

impl Servers {
    pub fn saved(&self, service: Service) -> &Server {
        match service {
            Service::Jellyseerr => &self.jellyseerr,
            Service::Sonarr => &self.sonarr,
            Service::Radarr => &self.radarr,
            Service::Sabnzbd => &self.sabnzbd,
            Service::Prowlarr => &self.prowlarr,
        }
    }

    pub fn saved_mut(&mut self, service: Service) -> &mut Server {
        match service {
            Service::Jellyseerr => &mut self.jellyseerr,
            Service::Sonarr => &mut self.sonarr,
            Service::Radarr => &mut self.radarr,
            Service::Sabnzbd => &mut self.sabnzbd,
            Service::Prowlarr => &mut self.prowlarr,
        }
    }

    /// What is used: the saved value, else the environment, else (for the
    /// address) the usual port here. `env` is `std::env::var` but swappable
    /// for tests.
    pub fn resolve_with(&self, service: Service, env: impl Fn(&str) -> Option<String>) -> Server {
        let saved = self.saved(service);
        let pick = |value: &str, name: &str| {
            let value = value.trim();
            if value.is_empty() { env(&format!("MOLCAJETE_{}_{name}", service.env())).map(|v| v.trim().to_string()).unwrap_or_default() } else { value.to_string() }
        };
        let mut url = pick(&saved.url, "URL");
        if url.is_empty() {
            url = service.default_url().to_string();
        }
        Server { url: url.trim_end_matches('/').to_string(), key: pick(&saved.key, "KEY") }
    }

    pub fn resolve(&self, service: Service) -> Server {
        self.resolve_with(service, |name| std::env::var(name).ok().filter(|value| !value.is_empty()))
    }
}

fn path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("MOLCAJETE_MEDIA_SERVERS") {
        return Some(PathBuf::from(path));
    }
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(config.join("molcajete/media-servers.json"))
}

pub fn parse(text: &str) -> Servers {
    serde_json::from_str(text).unwrap_or_default()
}

pub fn load() -> Servers {
    path().and_then(|path| std::fs::read_to_string(path).ok()).map(|text| parse(&text)).unwrap_or_default()
}

/// Saves what was typed, readable by this user only, replacing the file
/// whole so a half-written one is never read.
pub fn save(servers: &Servers) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    let path = path().ok_or("no home folder")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    }
    let text = serde_json::to_string_pretty(servers).map_err(|error| error.to_string())?;
    // Whole, readable by this user only, and on the disk once saved.
    crate::library::write_atomic(&path, |temp| {
        std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(temp)?.write_all(text.as_bytes())
    })
    .map_err(|error| error.to_string())
}

/// Takes a key out of text that may contain it (an error naming the URL it
/// was sent in, say).
pub fn redact(text: &str, key: &str) -> String {
    if key.len() < 4 { text.to_string() } else { text.replace(key, "•••") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_values_win_then_the_environment_then_the_usual_port() {
        let mut servers = Servers::default();
        let env = |name: &str| match name {
            "MOLCAJETE_SONARR_URL" => Some("http://media.lan:8989/".to_string()),
            "MOLCAJETE_SONARR_KEY" => Some("env-key-for-tests".to_string()),
            _ => None,
        };
        assert_eq!(servers.resolve_with(Service::Jellyseerr, env), Server { url: "http://localhost:5055".into(), key: String::new() });
        assert_eq!(servers.resolve_with(Service::Sonarr, env), Server { url: "http://media.lan:8989".into(), key: "env-key-for-tests".into() });
        servers.sonarr = Server { url: " http://other:1/ ".into(), key: "typed-key".into() };
        assert_eq!(servers.resolve_with(Service::Sonarr, env), Server { url: "http://other:1".into(), key: "typed-key".into() });
    }

    #[test]
    fn broken_files_are_empty_and_keys_are_redacted() {
        assert_eq!(parse("{"), Servers::default());
        assert_eq!(parse(r#"{"radarr": {"url": "http://r"}}"#).radarr, Server { url: "http://r".into(), key: String::new() });
        assert_eq!(redact("GET http://sab/api?apikey=abcd1234&mode=queue failed", "abcd1234"), "GET http://sab/api?apikey=•••&mode=queue failed");
        assert_eq!(redact("no key here", ""), "no key here");
    }

    #[test]
    fn saved_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("molcajete-servers-{}", std::process::id()));
        let file = dir.join("media-servers.json");
        // Only this test reads the variable.
        unsafe { std::env::set_var("MOLCAJETE_MEDIA_SERVERS", &file) };
        let mut servers = Servers::default();
        servers.jellyseerr.key = "mock-key".into();
        save(&servers).unwrap();
        assert_eq!(load(), servers);
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        unsafe { std::env::remove_var("MOLCAJETE_MEDIA_SERVERS") };
        let _ = std::fs::remove_dir_all(dir);
    }
}
