//! The time of day as it is written everywhere: `7:42`, or `19:42` with
//! "24-hour clock" on in Settings > Picture.

use std::{
    sync::atomic::{AtomicBool, AtomicI64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static FULL_DAY: AtomicBool = AtomicBool::new(false);

pub fn full_day() -> bool {
    FULL_DAY.load(Ordering::Relaxed)
}

pub fn set_full_day(on: bool) {
    FULL_DAY.store(on, Ordering::Relaxed);
}

/// Now, in seconds after 1970.
fn seconds() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs() as i64)
}

/// Local wall-clock time as `7:42`.
pub fn now() -> String {
    at(seconds())
}

/// The time of day at `seconds` after 1970 in the local zone.
pub fn at(seconds: i64) -> String {
    let (hour, minute) = local(seconds).unwrap_or((seconds.div_euclid(3600).rem_euclid(24), seconds.div_euclid(60).rem_euclid(60)));
    words(hour, minute, full_day(), false)
}

/// The local time `from_now` seconds from now, as `10:42 PM`. A nonsense
/// length from mpv (years) is no time rather than an overflow.
pub fn after(from_now: f64) -> String {
    let at = seconds().checked_add(from_now.max(0.) as i64);
    at.and_then(local).map_or_else(String::new, |(hour, minute)| words(hour, minute, full_day(), true))
}

/// The hour and minute there. The C library applies the zone's rules to each
/// moment, so a change to or from daylight saving time shows at once;
/// `tzset` once a minute also picks up a new zone.
fn local(seconds: i64) -> Option<(i64, i64)> {
    static ZONE_READ: AtomicI64 = AtomicI64::new(i64::MIN);
    let minute = seconds.div_euclid(60);
    if ZONE_READ.swap(minute, Ordering::Relaxed) != minute {
        unsafe extern "C" {
            fn tzset();
        }
        // Safe: glibc's tzset takes its own lock.
        unsafe { tzset() };
    }
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    let time = seconds as libc::time_t;
    // Safe: localtime_r only writes the `tm` it is given.
    let read = !unsafe { libc::localtime_r(&time, &mut local) }.is_null();
    read.then_some((local.tm_hour as i64, local.tm_min as i64))
}

/// `half` names the half of the day, where the clock has halves.
fn words(hour: i64, minute: i64, full_day: bool, half: bool) -> String {
    if full_day {
        return format!("{hour}:{minute:02}");
    }
    let half = match (half, hour < 12) {
        (false, _) => "",
        (true, true) => " AM",
        (true, false) => " PM",
    };
    format!("{}:{minute:02}{half}", if hour % 12 == 0 { 12 } else { hour % 12 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_daylight_saving() {
        // US Pacific as a rule, so no zone files are needed. No other test
        // reads the zone.
        unsafe { std::env::set_var("TZ", "PST8PDT,M3.2.0,M11.1.0") };
        // 2026-03-08 09:59 UTC is 1:59 standard time; a minute later the
        // clocks have gone forward to 3:00.
        assert_eq!(at(1_772_963_940), "1:59");
        assert_eq!(at(1_772_964_000), "3:00");
        // 2026-11-01 08:59 UTC is 1:59 daylight time; then back to 1:00.
        assert_eq!(at(1_793_523_540), "1:59");
        assert_eq!(at(1_793_523_600), "1:00");
        // Noon and midnight read 12.
        assert_eq!(at(1_793_563_200), "12:00");
        assert_eq!(at(1_793_606_400 - 60), "11:59");
    }

    #[test]
    fn both_clocks_read_as_people_write_them() {
        assert_eq!(words(0, 5, false, false), "12:05");
        assert_eq!(words(0, 5, false, true), "12:05 AM");
        assert_eq!(words(12, 0, false, true), "12:00 PM");
        assert_eq!(words(22, 42, false, true), "10:42 PM");
        assert_eq!(words(0, 5, true, true), "0:05");
        assert_eq!(words(9, 0, true, false), "9:00");
        assert_eq!(words(22, 42, true, true), "22:42");
    }

    #[test]
    fn a_nonsense_length_has_no_end() {
        assert!(!after(90.).is_empty());
        assert_eq!(after(9.223372036854776e18), "");
        assert_eq!(after(f64::INFINITY), "");
    }
}
