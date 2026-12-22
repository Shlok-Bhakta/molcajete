//! The panel of audio and subtitle tracks that X opens over a video.

use super::*;

impl PlayerView {
    pub fn tracks_open(&self) -> bool {
        self.panel.is_some()
    }

    /// An episode whose sound mpv has read, none of it English: the panel
    /// offers Y to switch its show to English when it's out (english.rs).
    pub fn lacks_english(&self) -> bool {
        self.media.kind == "Episode" && self.media.series_id.is_some() && lacks_english(&self.tracks)
    }

    /// The video's tracks, as mpv lists them. Named here, once: how one is
    /// told from the rest takes reading all of their titles.
    pub fn set_tracks(&mut self, tracks: Vec<Track>) {
        let of = |audio: bool| tracks.iter().filter(|track| track.audio == audio).collect::<Vec<_>>();
        let (mut audio, mut subtitles) = (track_labels(&of(true)).into_iter(), track_labels(&of(false)).into_iter());
        self.labels = tracks.iter().filter_map(|track| if track.audio { audio.next() } else { subtitles.next() }).collect();
        self.tracks = tracks;
    }

    /// The panel's rows of a column, with what each is called.
    pub(super) fn column(&self, column: usize) -> Vec<(Option<&Track>, &str)> {
        let label = |track: &Track| self.tracks.iter().position(|other| std::ptr::eq(other, track)).and_then(|at| self.labels.get(at));
        column_of(&self.tracks, column).into_iter().map(|track| (track, track.map_or("Off", |track| label(track).map_or("", String::as_str)))).collect()
    }

    /// At most this many tracks show, so the panel ends above the subtitles
    /// and what is chosen shows on them; each list scrolls.
    pub(super) fn tracks_that_fit(&self) -> usize {
        if self.lacks_english() { 4 } else { 5 }
    }

    /// Scrolls each list to what is focused in it.
    fn scroll_tracks(&mut self) {
        let (counts, fits) = ([self.column(0).len(), self.column(1).len()], self.tracks_that_fit());
        let Some(panel) = &mut self.panel else { return };
        for column in 0..2 {
            panel.first[column] = scrolled(panel.first[column], panel.row[column], counts[column], fits);
        }
    }

    /// Opens the audio and subtitle panel at the current subtitle track.
    pub fn open_tracks(&mut self) {
        self.panel = Some(opened(&self.tracks, Instant::now()));
        self.scroll_tracks();
        self.closed_panel = None;
        self.panel_shown.show_at(Instant::now());
        self.scrub = None;
    }

    /// Closes the panel; it fades out.
    pub(super) fn close_tracks(&mut self) {
        if let Some(panel) = self.panel.take() {
            self.closed_panel = Some(panel);
            self.panel_shown.hide_at(Instant::now());
        }
    }

    /// A press while the panel is open: what was chosen, when something was.
    pub fn tracks_nav(&mut self, nav: Nav, held: bool) -> Option<Chosen> {
        let pressed = panel_press(self.panel.as_mut()?, &mut self.tracks, nav, held, Instant::now());
        self.scroll_tracks();
        match pressed {
            PanelPress::Moved => None,
            PanelPress::Close => {
                self.close_tracks();
                None
            }
            PanelPress::Picked(pick) => Some(Chosen::Track(pick)),
            PanelPress::Turned(row) => {
                comfort::turn(row);
                Some(Chosen::Comfort)
            }
            PanelPress::Nudged(tenths) => {
                comfort::nudge(tenths);
                None
            }
        }
    }
}

/// What A chose in the panel.
pub enum Chosen {
    /// A track, or subtitles off.
    Track(Pick),
    /// One of comfort.rs's rows: done already.
    Comfort,
}

/// Whether there are sound tracks and none is English, by language or name.
/// One in a language the file does not say may well be.
fn lacks_english(tracks: &[Track]) -> bool {
    let english = |track: &Track| {
        let lang = language_name(track.lang.as_deref().unwrap_or(""));
        lang.is_empty()
            || lang.eq_ignore_ascii_case("english")
            || track.title.as_deref().is_some_and(|title| title.to_lowercase().contains("english"))
    };
    let mut audio = tracks.iter().filter(|track| track.audio).peekable();
    audio.peek().is_some() && !audio.any(english)
}

/// One column of the panel: 0 the audio tracks, 1 the subtitle tracks after
/// "Off" (`None`).
fn column_of(tracks: &[Track], column: usize) -> Vec<Option<&Track>> {
    if column == 0 {
        tracks.iter().filter(|track| track.audio).map(Some).collect()
    } else {
        std::iter::once(None).chain(tracks.iter().filter(|track| !track.audio).map(Some)).collect()
    }
}

/// The row of the track in use in a column ("Off" for subtitles when none).
fn chosen_row(tracks: &[Track], column: usize) -> usize {
    column_of(tracks, column).iter().position(|track| track.is_some_and(|track| track.selected)).unwrap_or(0)
}

/// The panel as it opens: on the subtitles, unless there are only audio
/// tracks, each column at the track in use.
fn opened(tracks: &[Track], now: Instant) -> Panel {
    let column = if tracks.iter().any(|track| !track.audio) || !tracks.iter().any(|track| track.audio) { 1 } else { 0 };
    let row = [chosen_row(tracks, 0), chosen_row(tracks, 1)];
    Panel { column, row, first: [0; 2], touched: now, timing: false, ring: Highlight::at((column, row[column]), motion::QUICK) }
}

/// The first of `count` tracks to show with room for `fits`, from `first`
/// before: no further than brings `row` into view. The rows under the list
/// (`row` past its end) leave it where it is, so that the ticked track is
/// still there.
pub(super) fn scrolled(first: usize, row: usize, count: usize, fits: usize) -> usize {
    let first = if row < count { first.clamp((row + 1).saturating_sub(fits), row) } else { first };
    first.min(count.saturating_sub(fits))
}

/// What a press on the open panel did.
#[derive(Debug, PartialEq)]
enum PanelPress {
    Moved,
    Close,
    Picked(Pick),
    /// A on a row under the tracks.
    Turned(comfort::Row),
    /// The subtitles moved so many tenths of a second.
    Nudged(i32),
}

fn panel_press(panel: &mut Panel, tracks: &mut [Track], nav: Nav, held: bool, now: Instant) -> PanelPress {
    // Each column has comfort.rs's rows after its tracks.
    let tracks_in = [column_of(tracks, 0).len(), column_of(tracks, 1).len()];
    let under = comfort::ROWS[panel.column];
    panel.touched = now;
    if panel.timing {
        match nav {
            Nav::Left | Nav::Right => {
                let by = if held { 5 } else { 1 };
                return PanelPress::Nudged(if nav == Nav::Left { -by } else { by });
            }
            Nav::Up | Nav::Down => panel.timing = false,
            _ => {
                panel.timing = false;
                return PanelPress::Moved;
            }
        }
    }
    match nav {
        // Round from the top to the bottom and back, but not while held: the
        // row under 25 subtitles is one press up from Off.
        Nav::Up | Nav::Down => {
            panel.row[panel.column] = crate::input::cycle(panel.row[panel.column], tracks_in[panel.column] + under.len(), nav == Nav::Down, held);
        }
        Nav::Left if tracks_in[0] > 0 => panel.column = 0,
        Nav::Right => panel.column = 1,
        Nav::Back | Nav::Secondary => return PanelPress::Close,
        Nav::Select => {
            let (column, row) = (panel.column, panel.row[panel.column]);
            match row.checked_sub(tracks_in[column]).and_then(|row| under.get(row)) {
                Some(comfort::Row::Timing) => {
                    panel.timing = true;
                    return PanelPress::Moved;
                }
                Some(row) => return PanelPress::Turned(*row),
                None => {}
            }
            let Some(chosen) = column_of(tracks, column).get(row).copied() else { return PanelPress::Moved };
            let chosen = chosen.cloned();
            let audio = column == 0;
            // Tick it now; mpv's own track list follows a moment later.
            for track in tracks.iter_mut().filter(|track| track.audio == audio) {
                track.selected = chosen.as_ref().map(|chosen| chosen.id) == Some(track.id);
            }
            return PanelPress::Picked(Pick { audio, track: chosen });
        }
        _ => {}
    }
    panel.ring.focus_at((panel.column, panel.row[panel.column]), now);
    PanelPress::Moved
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: i64, audio: bool, selected: bool) -> Track {
        Track { id, audio, title: None, lang: None, channels: None, forced: false, selected }
    }

    #[test]
    fn english_is_found_by_language_or_name() {
        let audio = |lang: Option<&str>, title: Option<&str>| Track { id: 1, audio: true, title: title.map(String::from), lang: lang.map(String::from), channels: None, forced: false, selected: true };
        assert!(lacks_english(&[audio(Some("jpn"), None), track(3, false, false)]));
        assert!(!lacks_english(&[audio(Some("jpn"), None), audio(Some("eng"), None)]));
        assert!(!lacks_english(&[audio(Some("en-US"), None)]));
        assert!(!lacks_english(&[audio(Some("jpn"), Some("English 5.1"))]));
        // A file that does not say what language its sound is in.
        assert!(!lacks_english(&[audio(Some("und"), None)]));
        assert!(!lacks_english(&[audio(None, None), audio(Some("jpn"), None)]));
        // No sound tracks read yet: nothing offered.
        assert!(!lacks_english(&[track(3, false, false)]));
    }

    #[test]
    fn the_panel_opens_on_the_subtitles_at_the_tracks_in_use() {
        let tracks = vec![track(1, true, false), track(2, true, true), track(3, false, false), track(4, false, true)];
        let panel = opened(&tracks, Instant::now());
        // Subtitles: Off, 3, 4.
        assert_eq!((panel.column, panel.row), (1, [1, 2]));
        // No subtitle in use: on Off.
        let tracks = vec![track(1, true, true), track(3, false, false)];
        assert_eq!(opened(&tracks, Instant::now()).row, [0, 0]);
        // Only audio: on the audio.
        assert_eq!(opened(&[track(1, true, true), track(2, true, false)], Instant::now()).column, 0);
        // Nothing at all: on the subtitles, with only Off.
        assert_eq!(column_of(&[], 1), [None]);
        assert_eq!(opened(&[], Instant::now()).column, 1);
    }

    #[test]
    fn a_list_scrolls_only_as_far_as_it_must() {
        // It opens with the ticked track in view, and moving within what
        // shows moves nothing.
        assert_eq!(scrolled(0, 12, 28, 5), 8);
        assert_eq!(scrolled(8, 9, 28, 5), 8);
        assert_eq!(scrolled(8, 7, 28, 5), 7);
        // Round from the top to the rows under it: the list stays.
        assert_eq!(scrolled(0, 29, 28, 5), 0);
        assert_eq!(scrolled(8, 28, 28, 5), 8);
        assert_eq!(scrolled(0, 27, 28, 5), 23);
        // Fewer than fit, and none.
        assert_eq!(scrolled(3, 1, 3, 5), 0);
        assert_eq!(scrolled(0, 0, 0, 5), 0);
    }

    #[test]
    fn moves_stay_in_their_column_and_left_needs_audio_tracks() {
        let mut tracks = vec![track(1, true, true), track(3, false, false), track(4, false, false)];
        let now = Instant::now();
        let mut panel = opened(&tracks, now);
        assert_eq!(panel_press(&mut panel, &mut tracks, Nav::Up, true, now), PanelPress::Moved);
        assert_eq!(panel.row[1], 0, "Off is the top");
        for _ in 0..3 {
            panel_press(&mut panel, &mut tracks, Nav::Down, true, now);
        }
        assert_eq!(panel_press(&mut panel, &mut tracks, Nav::Select, true, now), PanelPress::Turned(comfort::Row::Size));
        for _ in 0..3 {
            panel_press(&mut panel, &mut tracks, Nav::Down, true, now);
        }
        assert_eq!(panel.row[1], 4, "stops at the last row under the subtitles");
        // A press of its own goes round.
        panel_press(&mut panel, &mut tracks, Nav::Down, false, now);
        assert_eq!(panel.row[1], 0);
        panel_press(&mut panel, &mut tracks, Nav::Up, false, now);
        assert_eq!(panel.row[1], 4);
        panel_press(&mut panel, &mut tracks, Nav::Left, true, now);
        assert_eq!(panel.column, 0);
        // With no audio tracks, Left stays on the subtitles.
        let mut subtitles_only = vec![track(3, false, false)];
        let mut panel = opened(&subtitles_only, now);
        panel_press(&mut panel, &mut subtitles_only, Nav::Left, true, now);
        assert_eq!(panel.column, 1);
        assert_eq!(panel_press(&mut panel, &mut subtitles_only, Nav::Back, true, now), PanelPress::Close);
        assert_eq!(panel_press(&mut panel, &mut subtitles_only, Nav::Secondary, true, now), PanelPress::Close);
    }

    #[test]
    fn left_and_right_move_the_subtitles_once_a_is_pressed_there() {
        let mut tracks = vec![track(1, true, true), track(3, false, true)];
        let now = Instant::now();
        let mut panel = opened(&tracks, now);
        // Off, the subtitle, Size, Timing.
        panel.row[1] = 3;
        assert_eq!(panel_press(&mut panel, &mut tracks, Nav::Select, false, now), PanelPress::Moved);
        assert_eq!(panel_press(&mut panel, &mut tracks, Nav::Right, false, now), PanelPress::Nudged(1));
        assert_eq!(panel_press(&mut panel, &mut tracks, Nav::Left, true, now), PanelPress::Nudged(-5));
        // B is done with it, and leaves the panel open.
        assert_eq!(panel_press(&mut panel, &mut tracks, Nav::Back, false, now), PanelPress::Moved);
        // Left is the other column again.
        panel_press(&mut panel, &mut tracks, Nav::Left, false, now);
        assert_eq!(panel.column, 0);
        panel.column = 1;
        // Up leaves it, and moves.
        panel_press(&mut panel, &mut tracks, Nav::Select, false, now);
        panel_press(&mut panel, &mut tracks, Nav::Up, false, now);
        assert!(!panel.timing && panel.row[1] == 2);
    }

    #[test]
    fn a_pick_ticks_the_track_at_once_and_off_unticks_them_all() {
        let mut tracks = vec![track(1, true, true), track(2, true, false), track(3, false, true), track(4, false, false)];
        let now = Instant::now();
        let mut panel = opened(&tracks, now);
        // Subtitle 4.
        panel_press(&mut panel, &mut tracks, Nav::Down, true, now);
        let picked = panel_press(&mut panel, &mut tracks, Nav::Select, true, now);
        assert_eq!(picked, PanelPress::Picked(Pick { audio: false, track: Some(track(4, false, false)) }));
        assert!(tracks[3].selected && !tracks[2].selected);
        assert!(tracks[0].selected, "the audio is left as it was");
        // Off.
        panel.row[1] = 0;
        assert_eq!(panel_press(&mut panel, &mut tracks, Nav::Select, true, now), PanelPress::Picked(Pick { audio: false, track: None }));
        assert!(!tracks[2].selected && !tracks[3].selected);
        // Audio 2.
        panel.column = 0;
        panel.row[0] = 1;
        panel_press(&mut panel, &mut tracks, Nav::Select, true, now);
        assert!(tracks[1].selected && !tracks[0].selected);
        // A row that no longer exists (the list shrank): nothing picked.
        panel.row[0] = 9;
        assert_eq!(panel_press(&mut panel, &mut tracks, Nav::Select, true, now), PanelPress::Moved);
    }
}
