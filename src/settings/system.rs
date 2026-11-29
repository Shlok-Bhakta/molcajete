//! About this machine, its drives, and updates to the home screen.

use std::{fs, path::PathBuf};

use super::run;
use crate::{steam, update};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct About {
    pub name: String,
    pub model: Option<String>,
    pub system: Option<String>,
    pub kernel: Option<String>,
    pub processor: Option<String>,
    pub graphics: Option<String>,
    pub memory: Option<u64>,
    pub version: Option<String>,
    pub update: Option<update::Status>,
}

/// One mounted drive.
#[derive(Clone, Debug, PartialEq)]
pub struct Drive {
    pub mount: String,
    pub size: u64,
    pub used: u64,
    pub free: u64,
}

impl Drive {
    /// How full it looks: everything that is not free, as the words say
    /// ("free of"), so space kept back for root counts as taken.
    pub fn used_share(&self) -> f32 {
        if self.size == 0 { 0. } else { (self.size.saturating_sub(self.free) as f64 / self.size as f64) as f32 }
    }

    /// "This machine" for the system drive, else the folder it is mounted at.
    pub fn label(&self) -> String {
        match self.mount.as_str() {
            "/" => "This machine".into(),
            "/home" => "Home folder".into(),
            mount => mount.rsplit('/').find(|part| !part.is_empty()).unwrap_or(mount).to_string(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Storage {
    pub drives: Vec<Drive>,
    /// Bytes the installed Steam games take.
    pub games: Option<u64>,
    /// Bytes the home screen's own picture cache takes.
    pub cache: Option<u64>,
}

/// `/etc/os-release`: "NixOS 26.05 (Yarara)".
pub fn parse_os_release(text: &str) -> Option<String> {
    let field = |name: &str| {
        text.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix('=').map(|value| value.trim_matches('"').to_string()))
    };
    field("PRETTY_NAME").or_else(|| Some(format!("{} {}", field("NAME")?, field("VERSION_ID").unwrap_or_default()).trim().to_string()))
}

/// The processor's name from `/proc/cpuinfo`, without the trademark signs
/// and the clock speed: "11th Gen Intel Core i7-11800H".
pub fn parse_cpu_model(cpuinfo: &str) -> Option<String> {
    let line = cpuinfo.lines().find(|line| line.starts_with("model name"))?;
    let name = line.split_once(':')?.1.trim();
    let name = name.split(" @ ").next().unwrap_or(name);
    let name = name.replace("(R)", "").replace("(TM)", "").replace(" CPU", "");
    Some(name.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// `df -B1 --output=target,size,used,avail` for real filesystems. The boot
/// partition and anything mounted inside /nix, /boot or /run is left out.
pub fn parse_df(text: &str) -> Vec<Drive> {
    let mut drives: Vec<Drive> = Vec::new();
    for line in text.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 4 {
            continue;
        }
        let number = |index: usize| fields[fields.len() - 4 + index].parse::<u64>().ok();
        let mount = fields[..fields.len() - 3].join(" ");
        let (Some(size), Some(used), Some(free)) = (number(1), number(2), number(3)) else { continue };
        let hidden = ["/boot", "/efi", "/nix", "/run", "/dev", "/sys", "/proc", "/tmp"]
            .iter()
            .any(|prefix| mount == *prefix || mount.starts_with(&format!("{prefix}/")));
        // Tiny filesystems are not drives anyone fills.
        if hidden || size < 2_000_000_000 {
            continue;
        }
        drives.push(Drive { mount, size, used, free });
    }
    drives
}

/// "441 GB free of 989 GB".
pub fn drive_words(drive: &Drive) -> String {
    format!("{} free of {}", super::stats::bytes_short(drive.free as f64), super::stats::bytes_short(drive.size as f64))
}

pub fn read_about() -> About {
    let text = |path: &str| fs::read_to_string(path).ok().map(|text| text.trim().to_string()).filter(|text| !text.is_empty());
    let name = text("/proc/sys/kernel/hostname").unwrap_or_else(|| "This machine".into());
    let model = match (text("/sys/class/dmi/id/sys_vendor"), text("/sys/class/dmi/id/product_name")) {
        (Some(vendor), Some(product)) => Some(format!("{} {product}", short_vendor(&vendor))),
        (None, product) => product,
        (vendor, None) => vendor,
    };
    let graphics = run::read("nvidia-smi", &["--query-gpu=name,driver_version", "--format=csv,noheader"])
        .ok()
        .and_then(|out| parse_gpu_name(&out))
        .or_else(gpu_from_drm);
    let memory = fs::read_to_string("/proc/meminfo").ok().as_deref().and_then(super::stats::parse_meminfo).map(|(_, total)| total);
    About {
        name,
        model,
        system: text("/etc/os-release").as_deref().and_then(parse_os_release),
        kernel: text("/proc/sys/kernel/osrelease"),
        processor: text("/proc/cpuinfo").as_deref().and_then(parse_cpu_model),
        graphics,
        memory,
        version: update::running_version(),
        update: update::read_status(),
    }
}

/// "Micro-Star International Co., Ltd." is MSI.
pub fn short_vendor(vendor: &str) -> String {
    match vendor {
        "Micro-Star International Co., Ltd." => "MSI".into(),
        "LENOVO" => "Lenovo".into(),
        "ASUSTeK COMPUTER INC." => "ASUS".into(),
        other => other.trim_end_matches(" Inc.").to_string(),
    }
}

/// "NVIDIA GeForce RTX 3060 Laptop GPU, 595.112.07" reads as
/// "NVIDIA GeForce RTX 3060 Laptop GPU, driver 595.112.07".
pub fn parse_gpu_name(text: &str) -> Option<String> {
    let line = text.lines().next()?.trim();
    let (name, driver) = line.split_once(',')?;
    Some(format!("{}, driver {}", name.trim(), driver.trim()))
}

/// Without nvidia-smi: the kernel driver of the first graphics card.
fn gpu_from_drm() -> Option<String> {
    let link = fs::read_link("/sys/class/drm/card0/device/driver").or_else(|_| fs::read_link("/sys/class/drm/card1/device/driver")).ok()?;
    Some(format!("{} driver", link.file_name()?.to_string_lossy()))
}

pub fn read_storage() -> Storage {
    let drives = run::read("df", &["-B1", "--output=target,size,used,avail", "-x", "tmpfs", "-x", "devtmpfs", "-x", "efivarfs", "-x", "overlay", "-x", "squashfs"])
        .map(|out| parse_df(&out))
        .unwrap_or_default();
    Storage { drives, games: steam_games_size(), cache: cache_size() }
}

/// What Steam says each installed game takes on disk, added up.
fn steam_games_size() -> Option<u64> {
    let root = steam::root()?;
    let folders = steam::Vdf::parse(&fs::read_to_string(root.join("steamapps/libraryfolders.vdf")).unwrap_or_default());
    let mut paths: Vec<PathBuf> = vec![root.clone()];
    if let Some(list) = folders.block("libraryfolders") {
        for (_, folder) in list.blocks() {
            if let Some(path) = folder.text("path").map(PathBuf::from)
                && !paths.contains(&path)
            {
                paths.push(path);
            }
        }
    }
    let mut total = 0;
    let mut seen = std::collections::HashSet::new();
    for folder in paths {
        let Ok(entries) = fs::read_dir(folder.join("steamapps")) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !(name.starts_with("appmanifest_") && name.ends_with(".acf")) || !seen.insert(name) {
                continue;
            }
            let manifest = steam::Vdf::parse(&fs::read_to_string(entry.path()).unwrap_or_default());
            total += manifest.block("AppState").map_or(0, |app| app.number("SizeOnDisk"));
        }
    }
    Some(total)
}

fn cache_size() -> Option<u64> {
    let cache = PathBuf::from(std::env::var_os("HOME")?).join(".cache/molcajete");
    Some(folder_size(&cache, 4))
}

fn folder_size(path: &std::path::Path, depth: u32) -> u64 {
    let Ok(entries) = fs::read_dir(path) else { return 0 };
    entries
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(meta) if meta.is_dir() && depth > 0 => folder_size(&entry.path(), depth - 1),
            Ok(meta) if meta.is_file() => meta.len(),
            _ => 0,
        })
        .sum()
}

/// The updater's status in words.
pub fn update_words(status: Option<&update::Status>, running: Option<&str>) -> String {
    let short = |version: &str| version.get(..7).unwrap_or(version).to_string();
    match status {
        Some(status) if status.state == update::State::Downloading => format!("Downloading {}", status.short_version()),
        Some(status) if status.state == update::State::Failed => {
            if status.message.is_empty() { "The last update did not install".into() } else { status.message.clone() }
        }
        Some(status) if running.is_some_and(|running| running != status.version) => {
            format!("{} is ready; it starts when the home screen is idle", status.short_version())
        }
        Some(_) => "Up to date. Checks for new versions every minute".into(),
        None => match running {
            Some(version) => format!("Version {}", short(version)),
            None => "A test build: updates are off".into(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_release() {
        assert_eq!(parse_os_release("NAME=NixOS\nPRETTY_NAME=\"NixOS 26.05 (Yarara)\"\nVERSION_ID=\"26.05\"\n").as_deref(), Some("NixOS 26.05 (Yarara)"));
        assert_eq!(parse_os_release("NAME=Arch\nVERSION_ID=rolling\n").as_deref(), Some("Arch rolling"));
        assert_eq!(parse_os_release("ID=x\n"), None);
    }

    #[test]
    fn cpu_model() {
        let cpuinfo = "processor\t: 0\nvendor_id\t: GenuineIntel\nmodel name\t: 11th Gen Intel(R) Core(TM) i7-11800H @ 2.30GHz\n";
        assert_eq!(parse_cpu_model(cpuinfo).as_deref(), Some("11th Gen Intel Core i7-11800H"));
        assert_eq!(parse_cpu_model("model name\t: AMD Ryzen 7 5800X 8-Core Processor\n").as_deref(), Some("AMD Ryzen 7 5800X 8-Core Processor"));
        assert_eq!(parse_cpu_model("nothing"), None);
    }

    #[test]
    fn drives_from_df() {
        let df = "Mounted on            1B-blocks         Used        Avail\n\
                  /                  988620103680 496545038336 441780490240\n\
                  /boot                 535805952    258355200    277450752\n\
                  /mnt/Media Drive  4000000000000 880000000000 3120000000000\n\
                  /run/user/1000       1645000000     10000000   1635000000\n";
        let drives = parse_df(df);
        assert_eq!(drives.len(), 2);
        assert_eq!(drives[0], Drive { mount: "/".into(), size: 988620103680, used: 496545038336, free: 441780490240 });
        assert_eq!(drives[0].label(), "This machine");
        assert_eq!(drive_words(&drives[0]), "442 GB free of 989 GB");
        assert!((drives[0].used_share() - 0.5531).abs() < 0.001);
        assert_eq!(drives[1].mount, "/mnt/Media Drive");
        assert_eq!(drives[1].label(), "Media Drive");
    }

    #[test]
    fn gpu_name() {
        assert_eq!(
            parse_gpu_name("NVIDIA GeForce RTX 3060 Laptop GPU, 595.112.07\n").as_deref(),
            Some("NVIDIA GeForce RTX 3060 Laptop GPU, driver 595.112.07")
        );
        assert_eq!(parse_gpu_name(""), None);
    }

    #[test]
    fn vendors() {
        assert_eq!(short_vendor("Micro-Star International Co., Ltd."), "MSI");
        assert_eq!(short_vendor("Framework"), "Framework");
    }

    #[test]
    fn update_status_in_words() {
        let status = |state, version: &str| update::Status { state, version: version.into(), message: "Fix it".into(), fresh: true };
        let ready = status(update::State::Ready, "acd712da2a1c0dba981f8379b8a38eaa2e37005c");
        assert_eq!(update_words(Some(&ready), Some("acd712da2a1c0dba981f8379b8a38eaa2e37005c")), "Up to date. Checks for new versions every minute");
        assert_eq!(update_words(Some(&ready), Some("b37bce8")), "acd712d is ready; it starts when the home screen is idle");
        assert_eq!(update_words(Some(&status(update::State::Downloading, "1234567890")), None), "Downloading 1234567");
        assert_eq!(update_words(Some(&status(update::State::Failed, "x")), None), "Fix it");
        assert_eq!(update_words(None, None), "A test build: updates are off");
    }
}
