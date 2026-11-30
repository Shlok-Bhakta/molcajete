//! Reading a page ahead, while focus rests on its tile, so it opens whole.

use super::*;

/// How long focus rests on a tile before its page is read ahead.
pub const READ_AHEAD_AFTER: Duration = Duration::from_millis(400);
/// How many episode pictures are read ahead, from the episode focus starts
/// on: about a screen's width of the row.
const STILLS_AHEAD: usize = 5;

/// Reads ahead the page `media` would open, a show's chosen season and the
/// first of its episode pictures, so that opening it shows it whole at
/// once (see `jellyfin::cached_details`). Once per tile until something is
/// watched; the page still reads everything again when it opens.
pub fn read_ahead(session: &Session, media: &Media) {
    static READING: OnceLock<std::sync::Mutex<HashSet<String>>> = OnceLock::new();
    let reading = || READING.get_or_init(Default::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let read = jellyfin::cached_details(session, media).is_some_and(|details| {
        details.season_id.as_ref().is_none_or(|season| jellyfin::has_cached_episodes(session, season))
    });
    if read || !reading().insert(media.id.clone()) {
        return;
    }
    let (session, media) = (session.clone(), media.clone());
    std::thread::spawn(move || {
        let started = Instant::now();
        let series = series_of(&media);
        // The season's episodes are read as soon as the season is known
        // (from the tile, or once the details know what Play starts), not
        // after the details' pictures.
        let read_season = |season: &str| {
            let (session, series, id) = (session.clone(), series.clone(), season.to_string());
            (season.to_string(), std::thread::spawn(move || jellyfin::episodes(&session, series.as_deref()?, &id).ok()))
        };
        let mut episodes = match media.kind.as_str() {
            "Season" => Some(read_season(&media.id)),
            "Episode" => media.season_id.as_deref().map(read_season),
            _ => None,
        };
        let details = jellyfin::details(&session, &media, |_| {}, |season| {
            episodes.get_or_insert_with(|| read_season(season));
        });
        if let Ok(details) = details {
            // The season the page will show, should it not be the one the
            // tile said (an episode whose own lookup failed, say).
            let episodes = match (episodes, details.season_id.as_deref()) {
                (Some((season, reading)), Some(chosen)) if season == chosen => reading.join().ok().flatten(),
                (_, Some(chosen)) => read_season(chosen).1.join().ok().flatten(),
                (_, None) => None,
            };
            if let Some(episodes) = episodes {
                let start = start_at(&episodes, Some(&details));
                for episode in episodes.iter().skip(start.saturating_sub(1)).take(STILLS_AHEAD).filter(|episode| episode.still.is_none()) {
                    jellyfin::still(&session, &episode.media.id);
                }
            }
        }
        crate::timing::note(|| format!("read ahead {} in {:.0} ms", media.title, crate::timing::ms(started)));
        reading().remove(&media.id);
    });
}
