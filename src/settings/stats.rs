//! System usage for the graphs: CPU, GPU, memory, temperatures, network
//! throughput and power, sampled once a second on a background thread, and
//! only while the Settings page is open.
//!
//! Everything comes from files the kernel already keeps (`/proc/stat`,
//! `/proc/meminfo`, `/proc/net/dev`, `/sys/class/hwmon`, `/sys/class/thermal`,
//! `/sys/class/power_supply`) and from one `nvidia-smi` that stays running and
//! prints a line a second, so no new process is started per sample.

use std::{
    collections::VecDeque,
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// How often a sample is taken.
pub const EVERY: Duration = Duration::from_secs(1);
/// How many samples a graph shows: two minutes.
pub const KEEP: usize = 120;

/// CPU time counters from the first line of `/proc/stat`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CpuTimes {
    pub busy: u64,
    pub total: u64,
}

/// Parses the `cpu` line of `/proc/stat`: user nice system idle iowait irq
/// softirq steal (guest time is already counted in user and nice).
pub fn parse_cpu(stat: &str) -> Option<CpuTimes> {
    let line = stat.lines().find(|line| line.starts_with("cpu "))?;
    let fields: Vec<u64> = line.split_whitespace().skip(1).take(8).map(|field| field.parse().unwrap_or(0)).collect();
    if fields.len() < 4 {
        return None;
    }
    // Counters near the top of their range must not overflow: summed
    // without wrapping, and the idle share no more than the whole.
    let total = fields.iter().fold(0u64, |sum, field| sum.saturating_add(*field));
    let idle = fields[3].saturating_add(fields.get(4).copied().unwrap_or(0)).min(total);
    Some(CpuTimes { busy: total - idle, total })
}

/// The share of time the CPU was busy between two readings, 0 to 1.
pub fn cpu_usage(before: CpuTimes, after: CpuTimes) -> Option<f32> {
    let total = after.total.checked_sub(before.total)?;
    let busy = after.busy.checked_sub(before.busy)?;
    if total == 0 {
        return None;
    }
    Some((busy as f32 / total as f32).clamp(0., 1.))
}

/// Memory in use and the total, in bytes, from `/proc/meminfo`. In use is
/// what is not available (free memory and caches that can be dropped).
pub fn parse_meminfo(meminfo: &str) -> Option<(u64, u64)> {
    let field = |name: &str| -> Option<u64> {
        let line = meminfo.lines().find(|line| line.split(':').next() == Some(name))?;
        let kib: u64 = line.split(':').nth(1)?.split_whitespace().next()?.parse().ok()?;
        kib.checked_mul(1024)
    };
    let total = field("MemTotal")?;
    let available = field("MemAvailable").or_else(|| field("MemFree"))?;
    Some((total.saturating_sub(available), total))
}

/// Bytes received and sent so far by the network interfaces that are real
/// hardware (`physical`), from `/proc/net/dev`.
pub fn parse_net_dev(text: &str, physical: impl Fn(&str) -> bool) -> (u64, u64) {
    let mut received: u64 = 0;
    let mut sent: u64 = 0;
    for line in text.lines().skip(2) {
        let Some((name, counters)) = line.split_once(':') else { continue };
        let name = name.trim();
        if !physical(name) {
            continue;
        }
        let fields: Vec<u64> = counters.split_whitespace().map(|field| field.parse().unwrap_or(0)).collect();
        if fields.len() >= 9 {
            received = received.saturating_add(fields[0]);
            sent = sent.saturating_add(fields[8]);
        }
    }
    (received, sent)
}

/// Bytes a second between two counter readings `seconds` apart. A counter
/// that went backwards (an interface that went away) counts as nothing.
pub fn rate(before: u64, after: u64, seconds: f32) -> f32 {
    if seconds <= 0. { 0. } else { after.saturating_sub(before) as f32 / seconds }
}

/// One line of `nvidia-smi --query-gpu=utilization.gpu,memory.used,
/// memory.total,temperature.gpu,power.draw --format=csv,noheader,nounits`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Gpu {
    /// 0 to 1.
    pub usage: f32,
    pub memory_used: f32,
    pub memory_total: f32,
    pub temperature: Option<f32>,
    pub watts: Option<f32>,
}

pub const NVIDIA_QUERY: &str = "utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw";

pub fn parse_nvidia(line: &str) -> Option<Gpu> {
    let fields: Vec<&str> = line.split(',').map(str::trim).collect();
    if fields.len() < 5 {
        return None;
    }
    // "[N/A]" or "[Not Supported]" for anything the card does not report.
    let number = |text: &str| text.parse::<f32>().ok();
    Some(Gpu {
        usage: number(fields[0])? / 100.,
        memory_used: number(fields[1]).unwrap_or(0.),
        memory_total: number(fields[2]).unwrap_or(0.),
        temperature: number(fields[3]),
        watts: number(fields[4]),
    })
}

/// Battery charge (0 to 1), whether it is charging, and the power it is
/// taking or giving in watts, from a `power_supply` uevent file. Only the
/// machine's own battery: a wireless controller's or a mouse's is a battery
/// too, with the scope "Device".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Battery {
    pub charge: f32,
    pub status: String,
    pub watts: Option<f32>,
}

pub fn parse_battery(uevent: &str) -> Option<Battery> {
    let field = |name: &str| {
        uevent.lines().find_map(|line| line.strip_prefix("POWER_SUPPLY_")?.strip_prefix(name)?.strip_prefix('=').map(str::to_string))
    };
    let number = |name: &str| field(name).and_then(|value| value.parse::<f64>().ok());
    if field("TYPE").as_deref() != Some("Battery") || field("SCOPE").as_deref() == Some("Device") {
        return None;
    }
    let charge = number("CAPACITY")? as f32 / 100.;
    // Microwatts, or microamps times microvolts. Some drivers give the
    // current a sign while discharging; the graph and its peak want the size.
    let watts = number("POWER_NOW")
        .map(|uw| uw / 1e6)
        .or_else(|| Some(number("CURRENT_NOW")? * number("VOLTAGE_NOW")? / 1e12))
        .map(|watts| watts.abs() as f32);
    Some(Battery { charge: charge.clamp(0., 1.), status: field("STATUS").unwrap_or_default(), watts })
}

/// One second of everything the graphs show. `None` where it could not be read.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    pub cpu: Option<f32>,
    pub gpu: Option<f32>,
    /// Memory in use, 0 to 1, and in bytes.
    pub memory: Option<f32>,
    pub memory_bytes: Option<(u64, u64)>,
    /// Degrees Celsius.
    pub cpu_temp: Option<f32>,
    pub gpu_temp: Option<f32>,
    /// Bytes a second.
    pub down: Option<f32>,
    pub up: Option<f32>,
    /// Watts.
    pub gpu_watts: Option<f32>,
    pub battery_watts: Option<f32>,
}

/// The last `KEEP` samples, oldest first, and when the newest came.
#[derive(Clone, Debug)]
pub struct History {
    pub samples: VecDeque<Sample>,
    pub at: Instant,
}

impl Default for History {
    fn default() -> Self {
        History { samples: VecDeque::with_capacity(KEEP), at: Instant::now() }
    }
}

impl History {
    pub fn push(&mut self, sample: Sample, at: Instant) {
        if self.samples.len() == KEEP {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
        self.at = at;
    }

    pub fn latest(&self) -> Option<&Sample> {
        self.samples.back()
    }

    /// One series of values, oldest first.
    pub fn series(&self, pick: impl Fn(&Sample) -> Option<f32>) -> Vec<Option<f32>> {
        self.samples.iter().map(pick).collect()
    }
}

/// The top of a graph's scale for values up to `max`: the next "round"
/// number (1, 2 or 5 times a power of ten), and never below `floor`, so a
/// quiet network does not fill the graph with noise.
pub fn nice_ceiling(max: f32, floor: f32) -> f32 {
    let max = max.max(floor);
    if !max.is_finite() || max <= 0. {
        return floor.max(1.);
    }
    let power = 10f32.powf(max.log10().floor());
    for step in [1., 2., 5., 10.] {
        if max <= step * power * 1.0001 {
            return step * power;
        }
    }
    10. * power
}

/// Where each sample of a series goes in a graph `width` by `height`, newest
/// at the right edge. `slide` (0 to 1) is how far through the second since
/// the newest sample came: the whole line moves left by that share of one
/// step, so the graph scrolls smoothly instead of jumping once a second.
/// Missing samples break the line; each run is its own list of points.
pub fn points(series: &[Option<f32>], top: f32, width: f32, height: f32, slide: f32) -> Vec<Vec<(f32, f32)>> {
    let step = width / (KEEP - 1) as f32;
    let newest = series.len() as f32 - 1.;
    let mut runs: Vec<Vec<(f32, f32)>> = Vec::new();
    let mut run = Vec::new();
    for (index, value) in series.iter().enumerate() {
        match value {
            Some(value) => {
                let x = width - (newest - index as f32 + slide.clamp(0., 1.)) * step;
                let y = height - (value / top).clamp(0., 1.) * height;
                run.push((x, y));
            }
            None if !run.is_empty() => runs.push(std::mem::take(&mut run)),
            None => {}
        }
    }
    if !run.is_empty() {
        runs.push(run);
    }
    // A point that has slid off the left edge is cut where it crosses it.
    for run in &mut runs {
        while run.len() >= 2 && run[1].0 <= 0. {
            run.remove(0);
        }
        if run.len() >= 2 && run[0].0 < 0. {
            let ((x0, y0), (x1, y1)) = (run[0], run[1]);
            let t = -x0 / (x1 - x0);
            run[0] = (0., y0 + (y1 - y0) * t);
        }
    }
    runs.retain(|run| run.iter().any(|(x, _)| *x >= 0.));
    runs
}

/// "12.3 MB/s", "840 KB/s", "0 B/s".
pub fn bytes_rate(bytes: f32) -> String {
    format!("{}/s", bytes_short(bytes as f64))
}

/// "1.2 GB", "340 MB", "12 KB": one decimal below ten, none above.
pub fn bytes_short(bytes: f64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes.max(0.);
    let mut unit = 0;
    while value >= 1000. && unit < units.len() - 1 {
        value /= 1000.;
        unit += 1;
    }
    if unit == 0 || value >= 10. { format!("{value:.0} {}", units[unit]) } else { format!("{value:.1} {}", units[unit]) }
}

/// Starts sampling into `history` once a second until `alive` goes false.
/// `changed` is called after each sample, so the page can repaint.
pub fn start(alive: Arc<AtomicBool>, history: Arc<Mutex<History>>, changed: impl Fn() + Send + 'static) {
    let _ = std::thread::Builder::new().name("settings-stats".into()).spawn(move || {
        let gpu = Arc::new(Mutex::new(None::<Gpu>));
        let mut nvidia = start_nvidia(gpu.clone());
        let mut cpu_before = read("/proc/stat").as_deref().and_then(parse_cpu);
        let mut net_before = read("/proc/net/dev").map(|text| parse_net_dev(&text, is_physical));
        let mut before = Instant::now();
        while alive.load(Ordering::Relaxed) {
            std::thread::sleep(EVERY);
            if !alive.load(Ordering::Relaxed) {
                break;
            }
            let now = Instant::now();
            let seconds = (now - before).as_secs_f32();
            before = now;

            let cpu_now = read("/proc/stat").as_deref().and_then(parse_cpu);
            let cpu = cpu_before.zip(cpu_now).and_then(|(a, b)| cpu_usage(a, b));
            cpu_before = cpu_now;

            let net_now = read("/proc/net/dev").map(|text| parse_net_dev(&text, is_physical));
            let (down, up) = match (net_before, net_now) {
                (Some(a), Some(b)) => (Some(rate(a.0, b.0, seconds)), Some(rate(a.1, b.1, seconds))),
                _ => (None, None),
            };
            net_before = net_now;

            let memory_bytes = read("/proc/meminfo").as_deref().and_then(parse_meminfo);
            let gpu_now = *gpu.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let battery = battery();
            let sample = Sample {
                cpu,
                gpu: gpu_now.map(|gpu| gpu.usage),
                memory: memory_bytes.map(|(used, total)| used as f32 / total.max(1) as f32),
                memory_bytes,
                cpu_temp: cpu_temperature(),
                gpu_temp: gpu_now.and_then(|gpu| gpu.temperature),
                down,
                up,
                gpu_watts: gpu_now.and_then(|gpu| gpu.watts),
                battery_watts: battery.and_then(|battery| battery.watts),
            };
            history.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(sample, now);
            changed();
        }
        if let Some(child) = nvidia.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    });
}

/// One `nvidia-smi` printing a line a second; each line lands in `latest`.
fn start_nvidia(latest: Arc<Mutex<Option<Gpu>>>) -> Option<Child> {
    let mut child = Command::new("nvidia-smi")
        .args([&format!("--query-gpu={NVIDIA_QUERY}"), "--format=csv,noheader,nounits", "-lms", "1000"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .stdin(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let _ = std::thread::Builder::new().name("settings-nvidia".into()).spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            // Only the first GPU.
            if let Some(gpu) = parse_nvidia(&line) {
                *latest.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(gpu);
            }
        }
    });
    Some(child)
}

fn read(path: impl AsRef<Path>) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Real network hardware: interfaces with a device behind them, so loopback,
/// VPN tunnels and bridges are not counted twice.
fn is_physical(name: &str) -> bool {
    Path::new("/sys/class/net").join(name).join("device").exists()
}

/// The CPU package temperature: Intel's coretemp or AMD's k10temp in
/// hwmon, else the `x86_pkg_temp` thermal zone.
pub fn cpu_temperature() -> Option<f32> {
    let hwmon = std::fs::read_dir("/sys/class/hwmon").ok()?.flatten().find_map(|entry| {
        let name = read(entry.path().join("name"))?;
        matches!(name.trim(), "coretemp" | "k10temp" | "zenpower").then(|| read(entry.path().join("temp1_input")))?
    });
    let zone = || {
        std::fs::read_dir("/sys/class/thermal").ok()?.flatten().find_map(|entry| {
            (read(entry.path().join("type"))?.trim() == "x86_pkg_temp").then(|| read(entry.path().join("temp")))?
        })
    };
    let millis: f32 = hwmon.or_else(zone)?.trim().parse().ok()?;
    Some(millis / 1000.)
}

/// The machine's battery, if it has one.
pub fn battery() -> Option<Battery> {
    std::fs::read_dir("/sys/class/power_supply")
        .ok()?
        .flatten()
        .find_map(|entry| parse_battery(&read(entry.path().join("uevent"))?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAT: &str = "cpu  1747560 7630731 461159 57372045 128141 245333 74566 0 0 0\n\
                        cpu0 103510 304421 39475 3721087 6152 13400 37032 0 0 0\n";

    #[test]
    fn cpu_counts_idle_and_iowait_as_idle() {
        let times = parse_cpu(STAT).unwrap();
        assert_eq!(times.total, 1747560 + 7630731 + 461159 + 57372045 + 128141 + 245333 + 74566);
        assert_eq!(times.busy, times.total - 57372045 - 128141);
    }

    #[test]
    fn cpu_usage_is_the_busy_share_between_readings() {
        let before = CpuTimes { busy: 100, total: 1000 };
        let after = CpuTimes { busy: 175, total: 1100 };
        assert_eq!(cpu_usage(before, after), Some(0.75));
        // No time passed, or the counters went backwards (a reboot of the
        // counters): nothing to say.
        assert_eq!(cpu_usage(after, after), None);
        assert_eq!(cpu_usage(after, before), None);
    }

    #[test]
    fn cpu_line_missing_or_short() {
        assert_eq!(parse_cpu("intr 1 2 3\n"), None);
        assert_eq!(parse_cpu("cpu  1 2\n"), None);
    }

    #[test]
    fn memory_in_use_is_total_minus_available() {
        let meminfo = "MemTotal:       16070424 kB\nMemFree:         4223016 kB\nMemAvailable:   12427804 kB\nBuffers:          187992 kB\n";
        let (used, total) = parse_meminfo(meminfo).unwrap();
        assert_eq!(total, 16070424 * 1024);
        assert_eq!(used, (16070424 - 12427804) * 1024);
        // Old kernels have no MemAvailable.
        let old = "MemTotal: 1000 kB\nMemFree: 250 kB\n";
        assert_eq!(parse_meminfo(old), Some((750 * 1024, 1000 * 1024)));
        assert_eq!(parse_meminfo("Buffers: 1 kB\n"), None);
        // A counter too big for bytes is no reading.
        assert_eq!(parse_meminfo("MemTotal: 18014398509481984 kB\nMemAvailable: 1 kB\n"), None);
    }

    const NET_DEV: &str = "Inter-|   Receive                                                |  Transmit\n \
         face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n    \
         lo: 151594478  250367    0    0    0     0          0         0 151594478  250367    0    0    0     0       0          0\n\
         enp46s0: 13859797447 9649504    0    9    0     0          0     18533 935428612 5128527    0    0    0     0       0          0\n\
         wlp48s0: 30263308  135480    0    3    0     0          0         0  1224449    8195    0   14    0     0       0          0\n\
         tailscale0: 30103106  207194    0    0    0     0          0         0 437467017  106829    0    0    0     0       0          0\n";

    #[test]
    fn network_counts_only_real_interfaces() {
        let physical = |name: &str| name == "enp46s0" || name == "wlp48s0";
        assert_eq!(parse_net_dev(NET_DEV, physical), (13859797447 + 30263308, 935428612 + 1224449));
        assert_eq!(parse_net_dev(NET_DEV, |_| false), (0, 0));
    }

    #[test]
    fn rate_is_bytes_a_second_and_never_negative() {
        assert_eq!(rate(1000, 3000, 2.), 1000.);
        assert_eq!(rate(3000, 1000, 1.), 0.);
        assert_eq!(rate(0, 10, 0.), 0.);
    }

    #[test]
    fn nvidia_line() {
        let gpu = parse_nvidia("37, 1000, 6144, 53, 15.00").unwrap();
        assert_eq!(gpu, Gpu { usage: 0.37, memory_used: 1000., memory_total: 6144., temperature: Some(53.), watts: Some(15.) });
        // A card that does not report its power.
        let gpu = parse_nvidia("0, 5, 4096, 40, [N/A]").unwrap();
        assert_eq!(gpu.watts, None);
        assert_eq!(gpu.usage, 0.);
        assert_eq!(parse_nvidia("NVIDIA-SMI has failed"), None);
        assert_eq!(parse_nvidia("[N/A], 1, 2, 3, 4"), None);
    }

    #[test]
    fn battery_from_uevent() {
        let uevent = "DEVTYPE=power_supply\nPOWER_SUPPLY_NAME=BAT1\nPOWER_SUPPLY_TYPE=Battery\nPOWER_SUPPLY_STATUS=Not charging\n\
                      POWER_SUPPLY_VOLTAGE_NOW=16050000\nPOWER_SUPPLY_CURRENT_NOW=1500000\nPOWER_SUPPLY_CAPACITY=99\n";
        let battery = parse_battery(uevent).unwrap();
        assert_eq!(battery.charge, 0.99);
        assert_eq!(battery.status, "Not charging");
        assert!((battery.watts.unwrap() - 24.075).abs() < 0.001);
        // The charger is a power supply too, but not a battery.
        assert_eq!(parse_battery("POWER_SUPPLY_NAME=ADP1\nPOWER_SUPPLY_TYPE=Mains\nPOWER_SUPPLY_ONLINE=1\n"), None);
        let with_power = "POWER_SUPPLY_TYPE=Battery\nPOWER_SUPPLY_CAPACITY=50\nPOWER_SUPPLY_POWER_NOW=7500000\n";
        assert_eq!(parse_battery(with_power).unwrap().watts, Some(7.5));
        let signed = "POWER_SUPPLY_TYPE=Battery\nPOWER_SUPPLY_CAPACITY=50\nPOWER_SUPPLY_VOLTAGE_NOW=10000000\nPOWER_SUPPLY_CURRENT_NOW=-800000\n";
        assert_eq!(parse_battery(signed).unwrap().watts, Some(8.));
        // A Bluetooth controller's battery is not the machine's.
        let pad = "POWER_SUPPLY_NAME=ps-controller-battery-a0:5a:5c:00:00:01\nPOWER_SUPPLY_TYPE=Battery\n\
                   POWER_SUPPLY_SCOPE=Device\nPOWER_SUPPLY_STATUS=Discharging\nPOWER_SUPPLY_CAPACITY=40\n";
        assert_eq!(parse_battery(pad), None);
        assert!(parse_battery(&pad.replace("SCOPE=Device", "SCOPE=System")).is_some());
    }

    #[test]
    fn ceiling_is_a_round_number_above_the_peak() {
        assert_eq!(nice_ceiling(0.3, 1.), 1.);
        assert_eq!(nice_ceiling(1.7, 1.), 2.);
        assert_eq!(nice_ceiling(3.2, 1.), 5.);
        assert_eq!(nice_ceiling(7., 1.), 10.);
        assert_eq!(nice_ceiling(2_000_000., 100_000.), 2_000_000.);
        assert_eq!(nice_ceiling(2_100_000., 100_000.), 5_000_000.);
        assert_eq!(nice_ceiling(0., 100_000.), 100_000.);
        assert_eq!(nice_ceiling(f32::NAN, 0.), 1.);
    }

    #[test]
    fn history_keeps_the_last_two_minutes() {
        let mut history = History::default();
        let now = Instant::now();
        for i in 0..KEEP + 5 {
            history.push(Sample { cpu: Some(i as f32), ..Default::default() }, now);
        }
        assert_eq!(history.samples.len(), KEEP);
        assert_eq!(history.samples.front().unwrap().cpu, Some(5.));
        assert_eq!(history.latest().unwrap().cpu, Some((KEEP + 4) as f32));
    }

    #[test]
    fn newest_point_sits_at_the_right_edge_and_slides_left() {
        let series = vec![Some(0.), Some(0.5), Some(1.)];
        let runs = points(&series, 1., 119., 100., 0.);
        assert_eq!(runs, vec![vec![(117., 100.), (118., 50.), (119., 0.)]]);
        // Halfway through the second, everything is half a step left.
        let runs = points(&series, 1., 119., 100., 0.5);
        assert_eq!(runs[0][2], (118.5, 0.));
        // Values above the scale stay inside the graph.
        let runs = points(&[Some(5.)], 1., 119., 100., 0.);
        assert_eq!(runs[0][0].1, 0.);
    }

    #[test]
    fn missing_samples_break_the_line() {
        let series = vec![Some(1.), None, Some(1.), Some(1.)];
        let runs = points(&series, 1., 119., 10., 0.);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].len(), 1);
        assert_eq!(runs[1].len(), 2);
        assert!(points(&[None, None], 1., 119., 10., 0.).is_empty());
    }

    #[test]
    fn the_oldest_point_is_cut_at_the_left_edge() {
        let series: Vec<Option<f32>> = (0..KEEP).map(|i| Some(i as f32)).collect();
        let width = (KEEP - 1) as f32;
        let runs = points(&series, KEEP as f32, width, 100., 0.5);
        let first = runs[0][0];
        assert_eq!(first.0, 0.);
        // Halfway between the first two samples' heights.
        let y = |v: f32| 100. - v / KEEP as f32 * 100.;
        assert!((first.1 - (y(0.) + y(1.)) / 2.).abs() < 0.001);
        assert!(runs[0].iter().all(|(x, _)| *x >= 0. && *x <= width));
    }

    #[test]
    fn byte_counts_read_short() {
        assert_eq!(bytes_short(0.), "0 B");
        assert_eq!(bytes_short(999.), "999 B");
        assert_eq!(bytes_short(1500.), "1.5 KB");
        assert_eq!(bytes_short(12_300_000.), "12 MB");
        assert_eq!(bytes_short(441_780_490_240.), "442 GB");
        assert_eq!(bytes_rate(2_500_000.), "2.5 MB/s");
    }

    #[test]
    fn bad_proc_and_nvidia_output_never_panics() {
        let sample = format!("{STAT}\n{NET_DEV}\nMemTotal: 16070424 kB\nMemAvailable: 12427804 kB\n37, 1000, 6144, 53, 15.00\nPOWER_SUPPLY_STATUS=Charging\nPOWER_SUPPLY_CAPACITY=55\nPOWER_SUPPLY_POWER_NOW=15000000\nPOWER_SUPPLY_ENERGY_NOW=30000000\nPOWER_SUPPLY_ENERGY_FULL=60000000\n");
        let before = parse_cpu(STAT).unwrap();
        for text in crate::fuzz::texts(&sample) {
            if let Some(after) = parse_cpu(&text) {
                cpu_usage(before, after);
                cpu_usage(after, before);
            }
            parse_meminfo(&text);
            parse_net_dev(&text, |_| true);
            parse_nvidia(&text);
            parse_battery(&text);
        }
        // Counters at the very top of their range.
        let top = format!("cpu  {}\n", vec![u64::MAX.to_string(); 8].join(" "));
        parse_cpu(&top);
        parse_net_dev(&format!("a\nb\n eth0: {}\n eth1: {0}\n", vec![u64::MAX.to_string(); 16].join(" ")), |_| true);
    }
}
