//! The panel of audio and subtitle tracks that X opens over a video.

use super::*;

impl PlayerView {
    pub fn tracks_open(&self) -> bool {
        self.panel.is_some()
    }

    pub(super) fn column(&self, column: usize) -> Vec<Option<&Track>> {
        if column == 0 {
            self.tracks.iter().filter(|track| track.audio).map(Some).collect()
        } else {
            // Subtitles start with "Off".
            std::iter::once(None).chain(self.tracks.iter().filter(|track| !track.audio).map(Some)).collect()
        }
    }

    fn chosen_row(&self, column: usize) -> usize {
        let rows = self.column(column);
        rows.iter().position(|track| track.is_some_and(|track| track.selected)).unwrap_or(0)
    }

    /// Opens the audio and subtitle panel at the current subtitle track.
    pub fn open_tracks(&mut self) {
        let column = if self.tracks.iter().any(|track| !track.audio) || !self.tracks.iter().any(|track| track.audio) { 1 } else { 0 };
        let row = [self.chosen_row(0), self.chosen_row(1)];
        self.panel = Some(Panel {
            column,
            row,
            touched: Instant::now(),
            ring: Highlight::at((column, row[column]), motion::QUICK),
        });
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

    /// A press while the panel is open. Returns the track picked (or
    /// subtitles off), when one was.
    pub fn tracks_nav(&mut self, nav: Nav) -> Option<Pick> {
        let lengths = [self.column(0).len(), self.column(1).len()];
        let panel = self.panel.as_mut()?;
        panel.touched = Instant::now();
        match nav {
            Nav::Up => panel.row[panel.column] = panel.row[panel.column].saturating_sub(1),
            Nav::Down => panel.row[panel.column] = (panel.row[panel.column] + 1).min(lengths[panel.column].saturating_sub(1)),
            Nav::Left if lengths[0] > 0 => panel.column = 0,
            Nav::Right if lengths[1] > 0 => panel.column = 1,
            Nav::Back | Nav::Secondary => {
                self.close_tracks();
                return None;
            }
            Nav::Select => {
                let (column, row) = (panel.column, panel.row[panel.column]);
                let chosen = self.column(column).get(row).copied()?.cloned();
                let audio = column == 0;
                // Tick it now; mpv's own track list follows a moment later.
                for track in self.tracks.iter_mut().filter(|track| track.audio == audio) {
                    track.selected = chosen.as_ref().map(|chosen| chosen.id) == Some(track.id);
                }
                return Some(Pick { audio, track: chosen });
            }
            _ => {}
        }
        panel.ring.focus_at((panel.column, panel.row[panel.column]), Instant::now());
        None
    }
}
