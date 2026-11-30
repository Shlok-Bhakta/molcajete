//! Reporting playback to Jellyfin, so its own apps stay in step: one
//! thread per playback sends its reports in order, retrying a slow server,
//! after the previous playback's final report.

use super::*;

/// Jellyfin reports go out in playback order: one playback's reports wait
/// until the previous playback's final report is done, so an old stop can
/// never land after a newer playback's position. (last registered, last done)
pub(in crate::jellyfin) static REPORT_ORDER: (std::sync::Mutex<(u64, u64)>, std::sync::Condvar) =
    (std::sync::Mutex::new((0, 0)), std::sync::Condvar::new());

/// Starts the reporting thread for `playback`: it sends each report it is
/// given, in order, after the previous playback's reports, then `Stopped`.
pub(in crate::jellyfin) fn reporter(
    playback: u64,
    item: String,
    session: Session,
    on_event: std::sync::Arc<dyn Fn(u64, PlayerEvent) + Send + Sync>,
) -> std::sync::mpsc::Sender<Report> {
    let (send, reports) = std::sync::mpsc::channel::<Report>();
    let previous = {
        let mut state = REPORT_ORDER.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::replace(&mut state.0, playback)
    };
    std::thread::spawn(move || {
        let (order, changed) = &REPORT_ORDER;
        {
            let mut state = order.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            while state.1 != previous {
                state = changed.wait(state).unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        }
        let mut waiting: Vec<Report> = Vec::new();
        loop {
            if waiting.is_empty() {
                match reports.recv() {
                    Ok(report) => waiting.push(report),
                    Err(_) => break,
                }
            }
            // Whatever piled up while the last one was out (a slow server):
            // only what is still news goes, looked at again before each.
            waiting.extend(reports.try_iter());
            waiting = still_news(waiting);
            let (path, position, paused) = waiting.remove(0);
            let ticks = (position * 10_000_000.) as u64;
            let body = json!({ "ItemId": item, "PositionTicks": ticks, "IsPaused": paused, "CanSeek": true, "PlayMethod": "DirectPlay" });
            send_report(path, &session.token, body);
        }
        order.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).1 = playback;
        changed.notify_all();
        on_event(playback, PlayerEvent::Stopped);
    });
    send
}

/// A report to Jellyfin: the endpoint, the position in seconds and whether
/// it is paused.
pub(in crate::jellyfin) type Report = (&'static str, f64, bool);

pub(in crate::jellyfin) const PLAYING: &str = "/Sessions/Playing";
pub(in crate::jellyfin) const PROGRESS: &str = "/Sessions/Playing/Progress";
pub(in crate::jellyfin) const STOPPED: &str = "/Sessions/Playing/Stopped";

/// How long a report may take. Jellyfin paged out to swap can take 10 s or
/// more to answer the first request, and a report cut off is lost.
pub(in crate::jellyfin) const REPORT_WAIT: Duration = Duration::from_secs(30);
/// Pauses between tries of a report that must arrive: the start, and above
/// all the stop with the final position, which "Continue watching" and
/// "Next up" are made from.
pub(in crate::jellyfin) const REPORT_RETRIES: [Duration; 3] = [Duration::from_secs(2), Duration::from_secs(5), Duration::from_secs(15)];

/// Of the reports waiting to go, those still worth sending, in order: a
/// progress report is stale once any later report is waiting (the stop
/// carries the final position anyway).
pub(in crate::jellyfin) fn still_news(waiting: Vec<Report>) -> Vec<Report> {
    let last = waiting.len().saturating_sub(1);
    waiting.into_iter().enumerate().filter(|(at, (path, _, _))| *path != PROGRESS || *at == last).map(|(_, report)| report).collect()
}

/// Sends one report. A progress report is tried once, since another comes
/// soon; the start and the stop are tried again after `REPORT_RETRIES`.
pub(in crate::jellyfin) fn send_report(path: &'static str, token: &str, body: Value) {
    let retries: &[Duration] = if path == PROGRESS { &[] } else { &REPORT_RETRIES };
    let mut pauses = retries.iter();
    loop {
        match post_within(path, Some(token), body.clone(), REPORT_WAIT) {
            Ok(_) => return,
            Err(error) => match pauses.next() {
                Some(pause) => {
                    eprintln!("molcajete: could not report playback ({path}), trying again: {error}");
                    std::thread::sleep(*pause);
                }
                None => return eprintln!("molcajete: could not report playback ({path}): {error}"),
            },
        }
    }
}
