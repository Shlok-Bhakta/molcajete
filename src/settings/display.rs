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
        sizes.sort_by(|a, b| (b.0 * b.1).cmp(&(a.0 * a.1)).then(b.0.cmp(&a.0)));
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
    Ok(outputs.into_iter().find(|output| output.enabled))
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

    #[test]
    fn apply_arguments() {
        let tv = &parse(JSON).unwrap()[0];
        let setup = Setup { mode: tv.closest((1920, 1080), 60.).unwrap(), scale: 1., adaptive_sync: Some(true) };
        assert_eq!(args("HDMI-A-1", &setup).join(" "), "--output HDMI-A-1 --mode 1920x1080@60.000Hz --scale 1.000 --adaptive-sync enabled");
        let setup = Setup { adaptive_sync: None, ..setup };
        assert!(!args("HDMI-A-1", &setup).join(" ").contains("adaptive"));
    }
}
