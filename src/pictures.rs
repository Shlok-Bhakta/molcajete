//! The pictures the home screen has decoded, kept within a budget.
//!
//! GPUI keeps every picture it has ever drawn, decoded in memory and on the
//! graphics card, for as long as the program runs. Every background picture
//! a tile shows is 8 MB decoded at 1920x1080, so an evening of browsing (or
//! a night of the idle screen turning to other shows' pictures) grew the
//! home screen by hundreds of megabytes. This cache keeps the pictures shown
//! most recently and lets go of the rest once they pass `BUDGET`; a picture
//! needed again is read from disk again.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{App, AppContext, Entity, ImageCache, ImageCacheError, ImageCacheItem, RenderImage, Resource, Window, hash};

/// Decoded pictures kept, in bytes. A shelf on screen is about ten tiles of
/// 1.2 MB and a backdrop or two of 8 MB; this keeps the last few shelves
/// visited, so going back to one shows its tiles at once.
const BUDGET: usize = 96 * 1024 * 1024;

/// Pictures drawn this recently are on screen (or about to be: the
/// backdrop lays out the next picture unseen) and are never let go of.
const ON_SCREEN: Duration = Duration::from_secs(2);

pub struct Pictures {
    kept: HashMap<u64, Kept>,
}

struct Kept {
    item: ImageCacheItem,
    /// When it was last drawn, so the least recently drawn go first.
    used: Instant,
}

impl Pictures {
    pub fn new(cx: &mut App) -> Entity<Pictures> {
        cx.new(|_| Pictures { kept: HashMap::new() })
    }

    /// Lets go of the least recently drawn pictures until the rest fit in
    /// the budget. Called at the start of each frame, before any picture is
    /// asked for: whatever the last frame drew was drawn within
    /// `ON_SCREEN` and stays, and pictures still being read are left alone.
    pub fn trim(&mut self, window: &mut Window, cx: &mut App) {
        let now = Instant::now();
        let drawn_since = now.checked_sub(ON_SCREEN).unwrap_or(now);
        let size = |kept: &Kept| match kept.item.get() {
            Some(Ok(image)) => bytes(&image),
            _ => 0,
        };
        let mut total: usize = self.kept.values().map(size).sum();
        if total <= BUDGET {
            return;
        }
        let mut oldest: Vec<(Instant, u64)> =
            self.kept.iter().filter(|(_, kept)| size(kept) > 0).map(|(key, kept)| (kept.used, *key)).collect();
        oldest.sort_unstable();
        let mut evicted = false;
        for (used, key) in oldest {
            if total <= BUDGET || used >= drawn_since {
                break;
            }
            if let Some(kept) = self.kept.remove(&key) {
                total -= size(&kept);
                if let Some(Ok(image)) = kept.item.get() {
                    cx.drop_image(image, Some(window));
                }
                evicted = true;
            }
        }
        if evicted {
            // The decoded pictures were large blocks the allocator would keep
            // for the next ones: hand them back. It takes a few milliseconds,
            // so not on the interface thread.
            std::thread::spawn(|| unsafe {
                libc::malloc_trim(0);
            });
        }
    }
}

fn bytes(image: &RenderImage) -> usize {
    (0..image.frame_count())
        .map(|frame| {
            let size = image.size(frame);
            size.width.0.max(0) as usize * size.height.0.max(0) as usize * 4
        })
        .sum()
}

impl ImageCache for Pictures {
    fn load(&mut self, resource: &Resource, window: &mut Window, cx: &mut App) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        let now = Instant::now();
        let kept = self.kept.entry(hash(resource)).or_insert_with(|| Kept { item: ImageCacheItem::new(resource, cx), used: now });
        kept.used = now;
        kept.item.use_image(window)
    }
}
