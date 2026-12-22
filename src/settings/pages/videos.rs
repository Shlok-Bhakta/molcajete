//! Videos: how shows and films play (player/comfort.rs).

use super::super::*;
use crate::player::comfort::{self, NEXTS, SIZES};

pub(in crate::settings) fn video_rows() -> Vec<Row> {
    let skips = comfort::skips_openings();
    let next = Kind::Choose { options: NEXTS.map(|next| next.words().to_string()).to_vec(), at: comfort::next() as usize };
    let size = Kind::Choose { options: SIZES.map(|size| size.words().to_string()).to_vec(), at: comfort::size() as usize };
    vec![
        Row::new(Key::Heading("Episodes"), "Episodes", Kind::Heading),
        Row::new(Key::SkipOpenings, "Skip openings", Kind::Toggle(skips))
            .sub(if skips { "Each one as it starts; go back a chapter to watch it" } else { "A button for it comes up for a few seconds" })
            .icon(Icon::Play),
        Row::new(Key::NextEpisode, "Next episode", next).sub("Its card comes up as the credits start").icon(Icon::Tv),
        Row::new(Key::Heading("Watching"), "Every video", Kind::Heading),
        Row::new(Key::EvenVolume, "Even volume", Kind::Toggle(comfort::even())).sub("Quiet voices up, loud scenes down. Also under X in a video").icon(Icon::Volume),
        Row::new(Key::SubtitleSize, "Subtitles", size).sub("How big they are. Also under X in a video").icon(Icon::Tag),
    ]
}
