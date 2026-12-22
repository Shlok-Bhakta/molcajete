//! The picture: resolution, refresh rate, scale and variable refresh,
//! through `wlr-randr`, which talks to the compositor (labwc).
//!
//! A change takes effect at once, and a wrong one can leave the TV black
//! (4K at 120 Hz needs a setting on the TV itself). So every change is a
//! trial: the page asks "Keep this picture?" and goes back to the old one
//! by itself unless A is pressed within a few seconds. The compositor does
//! not keep changes made this way; the session's own setup (kanshi) sets
//! the picture again the next time it starts.

use serde::Deserialize;

use super::run;

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    /// Hz, as the compositor reports it: 119.879997.
    pub refresh: f64,
    #[serde(default)]
    pub preferred: bool,
    #[serde(default)]
    pub current: bool,
}

impl Mode {
    /// What wlr-randr's `--mode` takes. It rounds the rate to whole
    /// millihertz and needs an exact match, so three decimals is exact.
    pub fn arg(&self) -> String {
        format!("{}x{}@{:.3}Hz", self.width, self.height, self.refresh)
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Rates that differ by less than this are the same rate to a person
    /// (59.94 and 60).
    pub fn same_rate(a: f64, b: f64) -> bool {
        (a - b).abs() < 0.5
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Output {
    pub name: String,
    /// Null for screens that do not say (and for a headless output).
    #[serde(default, deserialize_with = "text")]
    pub description: String,
    #[serde(default, deserialize_with = "text")]
    pub make: String,
    #[serde(default, deserialize_with = "text")]
    pub model: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub modes: Vec<Mode>,
    #[serde(default = "one")]
    pub scale: f64,
    #[serde(default)]
    pub adaptive_sync: Option<bool>,
    /// Whether HDR can be had on this screen (not from wlr-randr: read
    /// separately).
    #[serde(skip)]
    pub hdr: Option<Hdr>,
    /// Whether the screen says it takes a variable refresh, where it can be
    /// asked (over HDMI; read separately).
    #[serde(skip)]
    pub takes_vrr: Option<bool>,
}

/// Whether HDR is possible, and if not, what is missing.
#[derive(Clone, Debug, PartialEq)]
pub enum Hdr {
    /// The screen does not say it takes HDR10 or HLG.
    NoScreen,
    /// The compositor (named) offers no colour management, so it cannot
    /// send an HDR picture: labwc before 0.20, and later ones without
    /// their Vulkan renderer.
    NoCompositor(String),
    /// The compositor has colour management, but there is no common way to
    /// ask it to switch the screen to HDR.
    CompositorOnly(String),
    /// The compositor could not be asked.
    Unknown,
}

impl Hdr {
    /// One short line for the row.
    pub fn words(&self) -> String {
        match self {
            Hdr::NoScreen => "This screen doesn't support HDR".into(),
            Hdr::NoCompositor(name) => format!("This machine isn't set up to send it ({name})"),
            Hdr::CompositorOnly(name) => format!("{name} has colour management, but HDR can't be turned on from here"),
            Hdr::Unknown => "Couldn't ask the compositor whether it can".into(),
        }
    }
}

/// The data blocks of an EDID's CTA-861 extensions: each one's tag and what
/// is in it.
fn data_blocks(edid: &[u8]) -> Vec<(u8, &[u8])> {
    let mut found = Vec::new();
    for block in edid.as_chunks::<128>().0.iter().skip(1).filter(|block| block[0] == 0x02) {
        let end = (block[2] as usize).clamp(4, 127);
        let mut at = 4;
        while at < end {
            let len = (block[at] & 0x1f) as usize;
            found.push((block[at] >> 5, &block[at + 1..(at + 1 + len).min(block.len())]));
            at += 1 + len;
        }
    }
    found
}

/// Whether an EDID says the screen takes an HDR signal: an HDR Static
/// Metadata block (extended tag 6) listing SMPTE ST 2084 (HDR10, bit 2) or
/// Hybrid Log-Gamma (bit 3).
pub fn edid_hdr(edid: &[u8]) -> bool {
    data_blocks(edid).iter().any(|(tag, data)| *tag == 7 && matches!(data, [6, transfer, ..] if transfer & 0b1100 != 0))
}

/// Whether an EDID says the screen takes a variable refresh over HDMI: the
/// HDMI Forum's block (its own, C45DD8, or extended tag 121) with a lowest
/// rate, or AMD's (00001A), which is FreeSync's. A TV can leave this out
/// while its Game Mode is off.
pub fn edid_vrr(edid: &[u8]) -> bool {
    data_blocks(edid).iter().any(|(tag, data)| match (tag, data) {
        (3, [0x1a, 0, 0, ..]) => true,
        // Version, TMDS rate, two of flags, one of features, then the
        // lowest rate in six bits.
        (3, [0xd8, 0x5d, 0xc4, _, _, _, _, _, rates, ..]) | (7, [121, _, _, _, _, _, _, _, rates, ..]) => rates & 0x3f != 0,
        _ => false,
    })
}

/// The screen's EDID, from the kernel's connector of that name.
fn edid(output: &str) -> Option<Vec<u8>> {
    let cards = std::fs::read_dir("/sys/class/drm").ok()?;
    cards
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().split_once('-').is_some_and(|(_, name)| name == output))
        .find_map(|entry| std::fs::read(entry.path().join("edid")).ok().filter(|edid| !edid.is_empty()))
}

/// Whether the compositor offers colour management (`wp_color_manager_v1`),
/// which it needs to send HDR. Asked until it answers once: the compositor
/// does not change while the home screen runs.
fn color_management() -> Option<bool> {
    static ANSWER: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if let Some(answer) = ANSWER.get() {
        return Some(*answer);
    }
    let answer = (|| {
        use wayland_client::{Connection, Dispatch, QueueHandle, protocol::wl_registry};
        struct Globals(Vec<String>);
        impl Dispatch<wl_registry::WlRegistry, ()> for Globals {
            fn event(state: &mut Self, _: &wl_registry::WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
                if let wl_registry::Event::Global { interface, .. } = event {
                    state.0.push(interface);
                }
            }
        }
        let connection = Connection::connect_to_env().ok()?;
        let mut queue = connection.new_event_queue();
        let _registry = connection.display().get_registry(&queue.handle(), ());
        let mut globals = Globals(Vec::new());
        queue.roundtrip(&mut globals).ok()?;
        Some(globals.0.iter().any(|name| name == "wp_color_manager_v1"))
    })()?;
    Some(*ANSWER.get_or_init(|| answer))
}

/// The compositor's name, as the session says: "labwc".
fn compositor() -> String {
    std::env::var("XDG_CURRENT_DESKTOP")
        .ok()
        .and_then(|names| names.split(':').next().map(str::to_string))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "The compositor".into())
}

/// Whether HDR is possible on `output`, and if not, why.
pub fn hdr(output: &str) -> Hdr {
    if edid(output).is_some_and(|edid| !edid_hdr(&edid)) {
        return Hdr::NoScreen;
    }
    match color_management() {
        Some(true) => Hdr::CompositorOnly(compositor()),
        Some(false) => Hdr::NoCompositor(compositor()),
        None => Hdr::Unknown,
    }
}

/// A string that may be null.
fn text<'de, D: serde::Deserializer<'de>>(from: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(from)?.unwrap_or_default())
}

fn one() -> f64 {
    1.
}

/// A setup to try: the mode, the scale and variable refresh.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Setup {
    pub mode: Mode,
    pub scale: f64,
    pub adaptive_sync: Option<bool>,
}

impl Output {
    pub fn current(&self) -> Option<Mode> {
        self.modes.iter().copied().find(|mode| mode.current)
    }

    pub fn setup(&self) -> Option<Setup> {
        Some(Setup { mode: self.current()?, scale: self.scale, adaptive_sync: self.adaptive_sync })
    }

    /// "Samsung S85F", or the connector when the screen does not say.
    pub fn label(&self) -> String {
        let make = self.make.split_whitespace().next().unwrap_or_default();
        match (make.is_empty(), self.model.is_empty()) {
            (false, false) => format!("{make} {}", self.model),
            (true, false) => self.model.clone(),
            _ => self.name.clone(),
        }
    }

    /// The sizes on offer, largest first, each once.
    pub fn sizes(&self) -> Vec<(u32, u32)> {
        let mut sizes: Vec<(u32, u32)> = Vec::new();
        for mode in &self.modes {
            if !sizes.contains(&mode.size()) {
                sizes.push(mode.size());
            }
        }
        let area = |size: &(u32, u32)| u64::from(size.0) * u64::from(size.1);
        sizes.sort_by(|a, b| area(b).cmp(&area(a)).then(b.0.cmp(&a.0)));
        sizes
    }

    /// The rates on offer at one size, fastest first, with rates a person
    /// would call the same (59.94 and 60) kept once: the one in use, else
    /// the screen's preferred, else the round one.
    pub fn rates(&self, size: (u32, u32)) -> Vec<Mode> {
        let mut modes: Vec<Mode> = self.modes.iter().copied().filter(|mode| mode.size() == size).collect();
        modes.sort_by(|a, b| {
            let rank = |mode: &Mode| (mode.current, mode.preferred, (mode.refresh - mode.refresh.round()).abs() < 0.01);
            rank(b).cmp(&rank(a))
        });
        let mut kept: Vec<Mode> = Vec::new();
        for mode in modes {
            if !kept.iter().any(|other| Mode::same_rate(other.refresh, mode.refresh)) {
                kept.push(mode);
            }
        }
        kept.sort_by(|a, b| b.refresh.total_cmp(&a.refresh));
        kept
    }

    /// The mode at `size` closest to `rate`: what changing the size keeps.
    pub fn closest(&self, size: (u32, u32), rate: f64) -> Option<Mode> {
        self.rates(size).into_iter().min_by(|a, b| (a.refresh - rate).abs().total_cmp(&(b.refresh - rate).abs()))
    }
}

pub fn parse(json: &str) -> Result<Vec<Output>, String> {
    serde_json::from_str(json).map_err(|error| format!("wlr-randr: {error}"))
}

/// "3840 × 2160 (4K)", "1920 × 1080 (1080p)".
pub fn size_words((width, height): (u32, u32)) -> String {
    let name = match (width, height) {
        (3840, 2160) => " (4K)",
        (4096, 2160) => " (Cinema 4K)",
        (2560, 1440) => " (1440p)",
        (1920, 1080) => " (1080p)",
        (1280, 720) => " (720p)",
        _ => "",
    };
    format!("{width} × {height}{name}")
}

/// "120 Hz", "59.94 Hz".
pub fn rate_words(rate: f64) -> String {
    if (rate - rate.round()).abs() < 0.13 { format!("{} Hz", rate.round()) } else { format!("{rate:.2} Hz") }
}

/// "2×", "1.5×".
pub fn scale_words(scale: f64) -> String {
    let text = format!("{scale:.2}");
    format!("{}×", text.trim_end_matches('0').trim_end_matches('.'))
}

pub const SCALES: [f64; 5] = [1., 1.25, 1.5, 1.75, 2.];

/// The screen that is on: the first enabled output.
pub fn read() -> Result<Option<Output>, String> {
    let outputs = parse(&run::read("wlr-randr", &["--json"])?)?;
    Ok(outputs.into_iter().find(|output| output.enabled).map(|mut output| {
        output.hdr = Some(hdr(&output.name));
        // DisplayPort says it elsewhere.
        output.takes_vrr = edid(&output.name).filter(|_| output.name.starts_with("HDMI")).map(|edid| edid_vrr(&edid));
        output
    }))
}

/// The arguments that apply `setup` to `output`.
pub fn args(output: &str, setup: &Setup) -> Vec<String> {
    let mut args = vec!["--output".into(), output.into(), "--mode".into(), setup.mode.arg(), "--scale".into(), format!("{:.3}", setup.scale)];
    if let Some(on) = setup.adaptive_sync {
        args.extend(["--adaptive-sync".into(), if on { "enabled" } else { "disabled" }.into()]);
    }
    args
}

pub fn apply(output: &str, setup: &Setup) -> Result<String, String> {
    let args = args(output, setup);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    run::change("wlr-randr", &args, None)
}

/// Changes the scale alone, the mode staying as it is.
pub fn set_scale(output: &str, scale: f64) -> Result<(), String> {
    run::change("wlr-randr", &["--output", output, "--scale", &format!("{scale:.3}")], None).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    const JSON: &str = r#"[
  {
    "name": "HDMI-A-1",
    "description": "Samsung Electric Company S85F 0x01000E00 (HDMI-A-1)",
    "make": "Samsung Electric Company",
    "model": "S85F",
    "serial": "0x01000E00",
    "physical_size": { "width": 1420, "height": 800 },
    "enabled": true,
    "modes": [
      { "width": 3840, "height": 2160, "refresh": 60.000000, "preferred": true, "current": false },
      { "width": 3840, "height": 2160, "refresh": 119.879997, "preferred": false, "current": true },
      { "width": 3840, "height": 2160, "refresh": 59.939999, "preferred": false, "current": false },
      { "width": 1920, "height": 1080, "refresh": 119.878998, "preferred": false, "current": false },
      { "width": 1920, "height": 1080, "refresh": 60.000000, "preferred": false, "current": false },
      { "width": 1920, "height": 1080, "refresh": 59.938999, "preferred": false, "current": false },
      { "width": 4096, "height": 2160, "refresh": 50.000000, "preferred": false, "current": false }
    ],
    "position": { "x": 0, "y": 0 },
    "transform": "normal",
    "scale": 2.000000,
    "adaptive_sync": false
  },
  { "name": "eDP-1", "description": "AU Optronics", "make": "AU Optronics", "model": "0x978F", "enabled": false, "modes": [] }
]"#;

    #[test]
    fn outputs_from_json() {
        let outputs = parse(JSON).unwrap();
        assert_eq!(outputs.len(), 2);
        let tv = &outputs[0];
        assert_eq!(tv.label(), "Samsung S85F");
        assert_eq!(tv.scale, 2.);
        assert_eq!(tv.adaptive_sync, Some(false));
        let current = tv.current().unwrap();
        assert_eq!((current.width, current.height), (3840, 2160));
        assert_eq!(current.arg(), "3840x2160@119.880Hz");
        assert!(!outputs[1].enabled);
        assert_eq!(outputs[1].scale, 1.);
        assert!(parse("not json").is_err());
    }

    #[test]
    fn a_screen_that_does_not_say_what_it_is() {
        let json = r#"[{"name":"HEADLESS-1","description":"Headless output 1","make":null,"model":null,"serial":null,
            "enabled":true,"modes":[{"width":1920,"height":1080,"refresh":60.0,"preferred":false,"current":true}],"scale":1.0,"adaptive_sync":false}]"#;
        let outputs = parse(json).unwrap();
        assert_eq!(outputs[0].label(), "HEADLESS-1");
        assert_eq!(outputs[0].current().unwrap().arg(), "1920x1080@60.000Hz");
    }

    #[test]
    fn sizes_largest_first() {
        let tv = &parse(JSON).unwrap()[0];
        assert_eq!(tv.sizes(), vec![(4096, 2160), (3840, 2160), (1920, 1080)]);
        // A size whose area does not fit 32 bits still sorts first.
        let mut odd = parse(JSON).unwrap().remove(0);
        let mut huge = odd.modes[0];
        (huge.width, huge.height) = (65536, 65536);
        odd.modes.push(huge);
        assert_eq!(odd.sizes()[0], (65536, 65536));
    }

    #[test]
    fn rates_once_each_fastest_first() {
        let tv = &parse(JSON).unwrap()[0];
        let rates: Vec<f64> = tv.rates((3840, 2160)).iter().map(|mode| mode.refresh).collect();
        // 59.94 and 60 are one choice: the preferred 60 is kept.
        assert_eq!(rates, vec![119.879997, 60.]);
        let rates: Vec<f64> = tv.rates((1920, 1080)).iter().map(|mode| mode.refresh).collect();
        assert_eq!(rates, vec![119.878998, 60.]);
    }

    #[test]
    fn changing_size_keeps_the_rate_close() {
        let tv = &parse(JSON).unwrap()[0];
        assert_eq!(tv.closest((1920, 1080), 119.88).unwrap().refresh, 119.878998);
        assert_eq!(tv.closest((4096, 2160), 119.88).unwrap().refresh, 50.);
        assert_eq!(tv.closest((640, 480), 60.), None);
    }

    #[test]
    fn words() {
        assert_eq!(size_words((3840, 2160)), "3840 × 2160 (4K)");
        assert_eq!(size_words((1680, 1050)), "1680 × 1050");
        assert_eq!(rate_words(119.879997), "120 Hz");
        assert_eq!(rate_words(60.), "60 Hz");
        assert_eq!(rate_words(59.5), "59.50 Hz");
        assert_eq!(scale_words(2.), "2×");
        assert_eq!(scale_words(1.5), "1.5×");
        assert_eq!(scale_words(1.25), "1.25×");
    }

    /// The Samsung S85F's EDID, as guac reads it over HDMI.
    const S85F: &[u8] = include_bytes!("testdata/s85f.edid");

    #[test]
    fn hdr_from_edid() {
        assert!(edid_hdr(S85F));
        // The same screen without its HDR block's ST 2084 and HLG bits.
        let mut sdr = S85F.to_vec();
        let block = &mut sdr[128..256];
        let mut at = 4;
        while at < block[2] as usize {
            let len = (block[at] & 0x1f) as usize;
            if block[at] >> 5 == 7 && block[at + 1] == 6 {
                block[at + 2] &= !0b1100;
            }
            at += 1 + len;
        }
        assert!(!edid_hdr(&sdr));
        assert!(!edid_hdr(&S85F[..128]));
        assert!(!edid_hdr(&[]));
        assert_eq!(Hdr::NoCompositor("labwc".into()).words(), "This machine isn't set up to send it (labwc)");
    }

    #[test]
    fn variable_refresh_from_edid() {
        // With its Game Mode off, the TV has the HDMI Forum's block but no
        // rates in it.
        assert!(!edid_vrr(S85F));
        assert!(!edid_vrr(&S85F[..128]) && !edid_vrr(&[]));
        let forum = S85F.windows(3).position(|bytes| bytes == [0xd8, 0x5d, 0xc4]).unwrap();
        let mut offering = S85F.to_vec();
        offering[forum + 8] = 48;
        assert!(edid_vrr(&offering));
        // Only the high bits, which are the highest rate's: no.
        offering[forum + 8] = 0xc0;
        assert!(!edid_vrr(&offering));
        // FreeSync's block, in place of the HDMI Forum's.
        offering[forum..forum + 3].copy_from_slice(&[0x1a, 0, 0]);
        assert!(edid_vrr(&offering));
    }

    #[test]
    fn apply_arguments() {
        let tv = &parse(JSON).unwrap()[0];
        let setup = Setup { mode: tv.closest((1920, 1080), 60.).unwrap(), scale: 1., adaptive_sync: Some(true) };
        assert_eq!(args("HDMI-A-1", &setup).join(" "), "--output HDMI-A-1 --mode 1920x1080@60.000Hz --scale 1.000 --adaptive-sync enabled");
        let setup = Setup { adaptive_sync: None, ..setup };
        assert!(!args("HDMI-A-1", &setup).join(" ").contains("adaptive"));
    }

    #[test]
    fn bad_wlr_randr_output_never_panics() {
        for text in crate::fuzz::texts(JSON) {
            for output in parse(&text).unwrap_or_default() {
                output.label();
                output.current();
                output.setup();
                for size in output.sizes() {
                    size_words(size);
                    for mode in output.rates(size) {
                        rate_words(mode.refresh);
                    }
                    output.closest(size, 60.);
                }
                scale_words(output.scale);
            }
        }
        for value in crate::fuzz::values(&serde_json::from_str(JSON).unwrap()) {
            let _ = parse(&value.to_string());
        }
        for words in [f64::NAN, f64::INFINITY, -1., 0., 1e300] {
            rate_words(words);
            scale_words(words);
        }
        size_words((0, 0));
        size_words((u32::MAX, u32::MAX));
    }

    #[test]
    fn a_bad_edid_never_panics() {
        let mut edid = vec![0u8; 256];
        edid[128] = 0x02;
        edid[130] = 127;
        for bytes in crate::fuzz::bytes(&edid) {
            edid_hdr(&bytes);
            edid_vrr(&bytes);
        }
        // Every length byte and tag in an extension block.
        for fill in [0x00, 0x1f, 0xe2, 0xff] {
            let mut edid = vec![fill; 256];
            edid[128] = 0x02;
            edid_hdr(&edid);
            edid_vrr(&edid);
        }
    }
}
