//! For screenshots and tests: `MOLCAJETE_PREVIEW_*` open a page, a panel or
//! the keyboard as the home screen starts. Only in a test copy
//! (`crate::test_copy`); those that act (a cast, a sleep timer, presses, a
//! crash) only in a dry one. README's Environment switches lists them all.

use super::*;

impl Home {
    pub(super) fn open_previews(&mut self, cx: &mut Context<Self>) {
        // Never on the TV, whatever its environment holds.
        if !crate::test_copy() {
            return;
        }
        // For screenshots: the quick settings panel open at a row ("sleep").
        if let Ok(what) = std::env::var("MOLCAJETE_PREVIEW_QUICK") {
            let handle = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = handle.update(cx, |home, cx| home.preview_quick(&what, cx));
            });
        }
        // For screenshots: a made-up Discord call, showing whoever talks or
        // ("everyone") everyone, over anything but the home screen.
        if let Ok(show) = std::env::var("MOLCAJETE_PREVIEW_VOICE") {
            self.preview_voice(&show, cx);
        }
        // For screenshots: the sleep timer running with this many seconds left.
        // Only in a test copy, which never really sleeps.
        if let Some(left) = std::env::var("MOLCAJETE_PREVIEW_SLEEP").ok().and_then(|secs| secs.parse().ok())
            && crate::dry_launch()
        {
            self.sleep.set_left(Duration::from_secs(left), Instant::now());
        }
        // For screenshots: open the keyboard at start. Use with
        // MOLCAJETE_NO_CONTROLLERS so the real pads are left alone.
        if std::env::var_os("MOLCAJETE_PREVIEW_KEYBOARD").is_some() {
            let handle = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = handle.update(cx, |home, cx| home.open_keyboard(cx));
            });
        }
        // For tests: the tile with this title shown as opening, as if just
        // started, without starting anything (so no A on an app tile). Only
        // in a test copy.
        if let Ok(title) = std::env::var("MOLCAJETE_PREVIEW_OPENING")
            && crate::dry_launch()
            && let Some(item) = self.shelves.iter().flat_map(|shelf| &shelf.items).find(|item| item.title == title)
            && let Some(find) = item.window.clone()
        {
            self.opening.push((find, item.command.clone(), Instant::now()));
        }
        // For tests: a crash on the interface thread this many seconds in
        // (health.rs); 0 crashes the start itself, as a bad cache read as it
        // starts would. Only in a test copy.
        if let Some(after) = std::env::var("MOLCAJETE_PREVIEW_PANIC").ok().and_then(|secs| secs.parse::<f64>().ok())
            && crate::dry_launch()
        {
            if after <= 0. {
                panic!("MOLCAJETE_PREVIEW_PANIC");
            }
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(Duration::from_secs_f64(after)).await;
                panic!("MOLCAJETE_PREVIEW_PANIC");
            })
            .detach();
        }
        // For tests: a phone casting this query (dial.rs), as the home
        // screen starts. Only in a dry copy, which only says what it would
        // open.
        if let Ok(query) = std::env::var("MOLCAJETE_PREVIEW_CAST")
            && crate::dry_launch()
        {
            let _ = self.events.unbounded_send(Event::Cast(crate::dial::Cast::Launch(query)));
        }
        // For screenshots: the player's controls over a made-up episode, with
        // no mpv and nothing sent to Jellyfin. The value picks the scene.
        if let Ok(scene) = std::env::var("MOLCAJETE_PREVIEW_PLAYER") {
            let handle = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = handle.update(cx, |home, cx| home.preview_player(&scene, cx));
            });
        }
        // For screenshots: open a search page at start, so a test never
        // has to press Enter on the home shelf (a dropped key there could
        // start an app). The value names the scope: "apps", "games",
        // "jellyfin" or a Jellyfin library's name, which opens once the
        // libraries are read; anything else is all of Jellyfin.
        if let Ok(scope) = std::env::var("MOLCAJETE_PREVIEW_SEARCH") {
            let handle = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = handle.update(cx, |home, cx| home.preview_search(&scope, cx));
            });
        }
        // For screenshots: controller presses for the keyboard opened above,
        // by name ("right,down,shift"), as if from a pad.
        // Only in a test copy, which types nothing for real.
        if let Ok(names) = std::env::var("MOLCAJETE_PREVIEW_KEYS")
            && crate::dry_launch()
        {
            let handle = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = handle.update(cx, |home, cx| {
                    for key in names.split(',').filter_map(grab::preview_key) {
                        home.keyboard_key(key, cx);
                    }
                });
            });
        }
        // For screenshots: the Settings page at a section, such as
        // "network", "sound:2" or "network:password" (settings/mod.rs).
        if let Ok(what) = std::env::var("MOLCAJETE_PREVIEW_SETTINGS") {
            let handle = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = handle.update(cx, |home, cx| home.preview_settings(&what, cx));
            });
        }
        // For screenshots: the Requests page at a tab, such as "downloads"
        // or "search:fog" (requests/mod.rs).
        if let Ok(what) = std::env::var("MOLCAJETE_PREVIEW_REQUESTS") {
            let handle = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = handle.update(cx, |home, cx| home.preview_requests(&what, cx));
            });
        }
    }
}
