//! Picture: resolution, refresh rate, scale and variable refresh, each tried
//! first and kept only if A is pressed in time.

use super::super::*;

impl Settings {
    pub(in crate::settings) fn picture_rows(&self) -> Vec<Row> {
        let output = match &self.state.display {
            None => return Self::reading("the picture"),
            Some(Err(error)) => return Self::failed(error),
            Some(Ok(None)) => return vec![Row::new(Key::Screen, "Screen", Kind::Info("None found".into())).icon(Icon::Tv)],
            Some(Ok(Some(output))) => output,
        };
        // The screen, and its settings in under it.
        let mut rows = vec![Row::new(Key::Screen, "Screen", Kind::Info(output.label())).sub(output.name.clone()).icon(Icon::Tv)];
        if let Some(mode) = output.current() {
            rows.push(Row::new(Key::Resolution, "Resolution", Kind::Pick(display::size_words(mode.size()))).icon(Icon::Monitor).inner());
            rows.push(Row::new(Key::Rate, "Refresh rate", Kind::Pick(display::rate_words(mode.refresh))).icon(Icon::Gauge).inner());
        }
        rows.push(
            Row::new(Key::Scale, "Scale", Kind::Pick(display::scale_words(output.scale)))
                .sub("How big Steam and the browser draw things")
                .icon(Icon::Scale)
                .inner(),
        );
        if output.takes_vrr == Some(false) && output.adaptive_sync == Some(false) {
            rows.push(
                Row::new(Key::AdaptiveSync, "Variable refresh", Kind::Info("Not available".into()))
                    .sub("This screen isn't offering it. A TV may need its own Game Mode on")
                    .icon(Icon::Activity)
                    .inner(),
            );
        } else if let Some(on) = output.adaptive_sync {
            rows.push(
                Row::new(Key::AdaptiveSync, "Variable refresh", Kind::Toggle(on))
                    .sub("Smoother games on a TV that supports it")
                    .icon(Icon::Activity)
                    .inner(),
            );
        }
        if let Some(hdr) = &output.hdr {
            rows.push(Row::new(Key::Hdr, "HDR", Kind::Info("Not available".into())).sub(hdr.words()).icon(Icon::Image).inner());
        }
        rows.push(Row::new(Key::Heading("On it"), "On the screen", Kind::Heading));
        rows.push(
            Row::new(Key::RestScreen, "Rest the screen", Kind::Toggle(crate::home::rest::enabled()))
                .sub("Dims after 10 minutes with nobody there and nothing playing, and later goes black")
                .icon(Icon::Moon),
        );
        rows.push(Row::new(Key::FullDay, "24-hour clock", Kind::Toggle(crate::clock::full_day())).icon(Icon::Clock));
        rows.push(
            Row::new(Key::Messages, "Messages from apps", Kind::Toggle(crate::messages::enabled()))
                .sub("What Discord or the browser has to say, over games too. Never over a video")
                .icon(Icon::Info),
        );
        rows
    }

    /// Whether the picture can be changed now: not while a change is still
    /// running or before the picture has been read again after one.
    pub(in crate::settings) fn picture_ready(&mut self) -> bool {
        // The picture as read must be from after every change so far, from
        // this page or a page closed before it.
        let ready = PICTURE_PENDING.load(Ordering::SeqCst) == 0 && self.picture_read_after == Some(PICTURE_DONE.load(Ordering::SeqCst));
        if !ready {
            self.refresh.fetch_or(part::DISPLAY, Ordering::Relaxed);
            self.say("One moment: the picture is still changing", false);
        }
        ready
    }

    /// Applies a picture setup and asks whether to keep it.
    pub(in crate::settings) fn try_picture(&mut self, output: String, before: display::Setup, next: display::Setup) {
        sound::play(Sound::Select);
        let apply = output.clone();
        let ticket =
            self.start_change(Key::Screen, String::new(), String::new(), part::DISPLAY, Failed::EndTrial, move || display::apply(&apply, &next));
        self.popup = Some(Popup::Trial { before, output, until: Instant::now() + TRIAL_TIME, at: 0, applied: false, ticket });
        self.popup_at = Instant::now();
    }

    pub(in crate::settings) fn revert_picture(&mut self, output: String, before: display::Setup, words: &str) {
        let words = words.to_string();
        self.spawn(Key::Screen, String::new(), words, part::DISPLAY, Failed::Say, move || display::apply(&output, &before));
    }
}
