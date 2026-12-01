//! The pictures a window has decoded, kept within a budget.
//!
//! GPUI keeps every picture it has ever drawn, decoded in memory and on the
//! graphics card, for as long as the program runs. Every background picture
//! a tile shows is 8 MB decoded at 1920x1080, so an evening of browsing (or
//! a night of the idle screen turning to other shows' pictures) grew the
//! home screen by hundreds of megabytes. This cache keeps the pictures shown
//! most recently and lets go of the rest once they pass a budget; a picture
//! needed again is read from disk again. While the window has been out of
//! sight for a while, only the pictures its last frame drew are kept
//! (`keep_only_last_frame`), so coming back shows the same screen at once.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use gpui::{App, AppContext, Entity, ImageCache, ImageCacheError, ImageCacheItem, RenderImage, Resource, Window, hash};

/// Decoded pictures the home screen keeps, in bytes. A shelf on screen is
/// about ten tiles of 1.2 MB and a backdrop or two of 8 MB; this keeps the
/// last few shelves visited, so going back to one shows its tiles at once.
pub const HOME_BUDGET: usize = 96 * 1024 * 1024;
/// What the video controls keep: the seek previews (about 0.2 MB each, a
/// new one for every step of a scrub) and the next episode's picture.
pub const PLAYER_BUDGET: usize = 24 * 1024 * 1024;

/// A picture this big (decoded) is a backdrop: 4.8 to 8.3 MB, against a
/// tile's 0.2 to 2.1. Only the newest `LARGE_KEPT` of them are kept beyond
/// those on screen: a backdrop comes up only once focus has rested on its
/// tile, and it starts being read the moment focus lands there, so reading
/// one again is hidden in that wait. Tiles keep the whole budget, so a shelf
/// visited again shows its tiles at once.
const LARGE: usize = 3 * 1024 * 1024;
const LARGE_KEPT: usize = 3;

/// Pictures drawn this recently are on screen (or about to be: the
/// backdrop lays out the next picture unseen) and are never let go of.
const ON_SCREEN: Duration = Duration::from_secs(2);

pub struct Pictures {
    kept: HashMap<u64, Kept>,
    budget: usize,
    /// When the last frame started: every picture it drew was used since.
    frame: Instant,
}

struct Kept {
    item: ImageCacheItem,
    /// When it was last drawn, so the least recently drawn go first.
    used: Instant,
}

impl Pictures {
    /// A cache keeping about `budget` bytes of decoded pictures.
    pub fn new(cx: &mut App, budget: usize) -> Entity<Pictures> {
        let pictures = cx.new(|_| Pictures { kept: HashMap::new(), budget, frame: Instant::now() });
        // Gone with its window's view: its pictures leave the atlas too.
        cx.observe_release(&pictures, |pictures, cx| {
            for kept in std::mem::take(&mut pictures.kept).into_values() {
                if let Some(Ok(image)) = kept.item.get() {
                    cx.drop_image(image, None);
                }
            }
        })
        .detach();
        pictures
    }

    /// Lets go of the least recently drawn pictures until the rest fit in
    /// the budget. Called at the start of each frame, before any picture is
    /// asked for: whatever the last frame drew was drawn within
    /// `ON_SCREEN` and stays, and pictures still being read are left alone.
    pub fn trim(&mut self, window: &mut Window, cx: &mut App) {
        let now = Instant::now();
        self.frame = now;
        let drawn_since = now.checked_sub(ON_SCREEN).unwrap_or(now);
        let size = |kept: &Kept| match kept.item.get() {
            Some(Ok(image)) => bytes(&image),
            _ => 0,
        };
        let mut total: usize = self.kept.values().map(size).sum();
        let mut large: Vec<(Instant, u64)> =
            self.kept.iter().filter(|(_, kept)| size(kept) >= LARGE).map(|(key, kept)| (kept.used, *key)).collect();
        if total <= self.budget && large.len() <= LARGE_KEPT {
            return;
        }
        // The newest large pictures first: past `LARGE_KEPT`, any not on
        // screen goes.
        large.sort_unstable_by_key(|(used, _)| std::cmp::Reverse(*used));
        let mut gone: Vec<u64> = large.into_iter().skip(LARGE_KEPT).filter(|(used, _)| *used < drawn_since).map(|(_, key)| key).collect();
        // Then the least recently drawn of the rest, while over the budget.
        let mut oldest: Vec<(Instant, u64)> =
            self.kept.iter().filter(|(key, kept)| size(kept) > 0 && !gone.contains(key)).map(|(key, kept)| (kept.used, *key)).collect();
        oldest.sort_unstable();
        total -= gone.iter().filter_map(|key| self.kept.get(key)).map(size).sum::<usize>();
        for (used, key) in oldest {
            if total <= self.budget || used >= drawn_since {
                break;
            }
            total -= self.kept.get(&key).map(size).unwrap_or(0);
            gone.push(key);
        }
        let mut evicted = false;
        for key in gone {
            if let Some(kept) = self.kept.remove(&key) {
                if let Some(Ok(image)) = kept.item.get() {
                    cx.drop_image(image, Some(window));
                }
                evicted = true;
            }
        }
        // The decoded pictures were large blocks the allocator would keep
        // for the next ones: hand them back.
        if evicted {
            give_back_memory();
        }
    }
}

impl Pictures {
    /// Lets go of every picture the last frame did not draw, for while the
    /// window is out of sight: what it shows on coming back is still there.
    /// Pictures still being read are left alone. Returns the bytes let go.
    pub fn keep_only_last_frame(&mut self, cx: &mut App) -> usize {
        let frame = self.frame;
        let unseen: Vec<u64> = self
            .kept
            .iter()
            .filter(|(_, kept)| kept.used < frame && matches!(kept.item.get(), Some(Ok(_))))
            .map(|(key, _)| *key)
            .collect();
        let mut gone = 0;
        for key in unseen {
            if let Some(kept) = self.kept.remove(&key)
                && let Some(Ok(image)) = kept.item.get()
            {
                gone += bytes(&image);
                cx.drop_image(image, None);
            }
        }
        if gone > 0 {
            give_back_memory();
        }
        gone
    }
}

/// Hands memory the allocator is keeping for later back to the system: after
/// large blocks were freed (decoded pictures, a closed window). It takes a
/// few milliseconds, so not on the interface thread, and one at a time.
pub fn give_back_memory() {
    static TRIMMING: AtomicBool = AtomicBool::new(false);
    if !TRIMMING.swap(true, Ordering::AcqRel) {
        std::thread::spawn(|| {
            // SAFETY: malloc_trim only returns free memory to the system.
            unsafe { libc::malloc_trim(0) };
            TRIMMING.store(false, Ordering::Release);
        });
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
