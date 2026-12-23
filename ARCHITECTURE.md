# How molcajete is put together

A map for working on it: what each part does, how a press travels, how the
home screen knows what is on the TV, and how a merge reaches the TV. The
README says what it does; each file's header says how.

## The parts

One Rust binary (`src/main.rs`) on GPUI, run full screen by labwc.

| Where | What it does |
|---|---|
| `home.rs`, `home/` | The home screen and everything that opens over it. `Home` is one GPUI view holding all the state; its methods are split by feature: `view.rs` draws, `nav.rs` routes a press, `listen.rs` handles the window list, pad presses and the tick, `quick.rs` is quick settings and `over.rs` the see-through layer it and the volume are shown on over a game, `rest.rs` the shade that layer has over a screen nobody is at, `events.rs` handles news from background threads, `apps.rs` opens apps and games and follows them (the controllers handed over, the opening tile, running games, taking the TV back), `video.rs` starts and steers videos, `aside.rs` keeps one left for something else paused and on the Home row, `search.rs` and `search/view.rs` the search, All apps and Add pages (everything in the libraries before anything is typed; Jellyseerr's shows and movies not in the library after Jellyfin's matches, opening the Requests page on that title alone; the Add page's filters and its grid of Jellyseerr's lists or search, a page at a time), `quick.rs` quick settings, `settings.rs` and `requests.rs` the Settings and Requests pages' home-side glue, `keys.rs` the on-screen keyboard, `browser.rs` the pointer and YouTube's remote keys, `mouse.rs` a mouse on the home screen and its pages (what is under it said by the covers of `spot.rs`, then focused and pressed as a controller would) and the session's pointer while one is used, `small.rs` YouTube's video in the corner, `small_video.rs` the home screen's own there (the same mpv window, renamed so that the window list and the session's `console-mode` know it, then moved by it), `sharp.rs` games drawn in the TV's own size, `desktop.rs` the desktop (what is behind the windows, its bar and menu; the windows themselves are labwc's, switched by `console-mode`), `on_row.rs` which apps are on the Home row, as changed with X's menu (`tile_menu.rs`), `connect.rs` Jellyfin sign-in and shelf reading, `browse.rs` whole-library shelves, `games.rs` Steam's shelves, `english.rs` switching shows to English when it's out (the thread started and told of the sign-in, the switch from a page or the tracks panel, its notices and Y to open the show), `ribbon.rs`/`backdrop.rs`/`corner.rs`/`logo.rs` the row of tiles, the picture behind, the clock corner and game logos, `idle.rs` and `sleep.rs` panel care and the sleep timer, `tv_off.rs` pausing what plays when the TV is turned off, `cast_watch.rs` a cast whose YouTube helper ended too soon to have started (said, not left "opening"), `previews.rs` the `MOLCAJETE_PREVIEW_*` screenshot scenes. |
| `detail/` | The details page of a show or movie (`mod.rs` state and presses, `view.rs` drawing, `ahead.rs` reading a page ahead while focus rests on its tile, `trashing.rs` the Trash button's question and the page after something went in, `marking.rs` the page after something on it was marked watched or not, `versions.rs` X's menu and the list of other versions (and the panels drawn like quick settings), `coming.rs` episodes on their way after a swap, asked about every few seconds, `missing.rs` the episodes Sonarr has and the library does not, dimmed in their places, with Sonarr's names for file-named ones; seasons only Sonarr has are added with all their episodes; A on one out already watches it, streamed). |
| `versions.rs` | Other versions of a library item: where it is in Sonarr or Radarr (matched by its files, or from Sonarr for an episode not in the library), the releases for it from Prowlarr (by id and name at once) or else from their own search, each release's sound read from its name, the English ones best first, and taking one: a movie Radarr does not have is put there, what is there goes in the trash unheld, their rescan is waited for, and the release is pushed to them (`release/push`), watched for meanwhile (watch.rs), for the streaming or the downloading client. |
| `watch.rs` | Watching what is not in the library, streamed, one episode or movie at a time: the show or movie put in Sonarr or Radarr (tagged `stream`, watched for nothing) if it is not there, the releases for that episode from versions.rs, only those Sonarr reads as that episode alone, each handed to the streaming client in turn until one is in the library (the episode watched for only until it is queued), Jellyfin had to look at once, its item's id returned to play. `bring_next` does the same for the episode after the one playing. The home screen's side is `home/watching.rs` (the notice kept up while it starts, then playing it). |
| `schedule.rs` | A show's episodes as Sonarr has them (the show found by its folder): which are missing from the library, when those still to come come out, and Sonarr's names. |
| `english.rs` | Switching shows to English when it's out: the shows turned on (`english.json`), and the `english` thread that looks every half hour for episodes with no English sound, takes a version with English sound for that very episode (versions.rs), and follows it until it is in. |
| `trash/` | The trash for the libraries: `mod.rs` entries, moving in and out (renames on the same drive, `entry.json` written before anything moves), deleting and the hourly sweep of what has been in 30 days; `pick.rs` what to move for each kind of thing; `arr.rs` Sonarr and Radarr unmonitoring what went in and watching for it again on the way out, matching folders by device and inode; `jobs.rs` the two jobs with Jellyfin told (`jellyfin/files.rs` reads where an item's files are and asks for a rescan). Put in from a details page (`home/trashing.rs`), taken out on the Requests page's Trash tab (`requests/trash_tab.rs`, `trash_view.rs`). |
| `player/` | The controls window drawn over mpv: timeline, scrubbing, Skip opening, next episode card (`mod.rs`), the Starting card (`start.rs`), the tracks panel (`tracks.rs`), the mouse over all of it (`mouse.rs`: what it asks for goes to the home screen as `Pointed`), how a video is watched under it: the volume evened out, the speed, the subtitles' size and timing (`comfort.rs`), what each track is called (`labels.rs`: read out of the file's own title, with the rest of it only where two would look the same), chapter and language names (`names.rs`), drawing (`view.rs`). |
| `settings/` | The Settings page: its state and background reading (`mod.rs`), sections and rows (`types.rs`, `rows.rs`, `pages/`, with `pages/mod.rs` the rows and actions of each section that has its own), moving and changes (`moving.rs`, `nav.rs`), drawing (`view.rs`), one file per section with rows of its own in `pages/` (`network.rs`, `bluetooth.rs`, `controllers.rs`, `sound.rs`, `picture.rs`, `tv.rs`, `power.rs`, `storage.rs`, `about.rs`), and one file per thing it reads or drives (`network.rs` nmcli, `bluetooth.rs`, `audio.rs` wpctl, `phone.rs` a Bluetooth phone and headset (pw-dump, PipeWire's telephony service), `display.rs` wlr-randr, `power.rs`, `storage.rs`, `stats.rs` and `graph.rs` for Activity, `controllers.rs` from the kernel's device list, `system.rs` for About and updates), the tools run through `run.rs` (reads with a time limit). `prefs.rs` keeps the page's own few choices; `tests.rs` drives the page as a whole, and `testdata/` holds a TV's EDID for the parser's tests. |
| `requests/` | The Downloads page (once the Requests page): following downloads, requests and the trash, and the servers. `mod.rs` state and the page's own background work, `news.rs` what it makes of each piece of news from its threads, `moving.rs` presses on the tabs and the text box, `title.rs` a title's own page (opened over the tabs from a request, or alone from the Add page and the home screen's search: watching it streamed, a show by the episodes of the season focused, downloading it by seasons, approving, its download, what is like it) and `title_view.rs` its drawing, `poll.rs` the reads while it is open, `view.rs` drawing the tabs, `api.rs` Jellyseerr's search and requests, `discover.rs` the Add page's lists and filtered search, and a title's details, `fetch.rs` the page's pictures (a few threads on one queue, posters on screen first, kept in `~/.cache/molcajete/tmdb` and trimmed), `downloads.rs` the queues of Sonarr, Radarr and SABnzbd, `giving_way.rs` SABnzbd slowed while a game runs or a video streams from a network mount (its own thread from start-up, told of games by `home/apps.rs` and of videos by `jellyfin/playback`; whose limit it is is read from SABnzbd, never remembered), `stopping.rs` and `download_choice.rs` stopping a download or asking for another version, `quality.rs` the size asked for with a request, `trash_tab.rs` and `trash_view.rs` the Trash tab, `servers.rs` their addresses and keys (Prowlarr's too) (`$XDG_CONFIG_HOME/molcajete/media-servers.json`, `~/.config` by default; never shown or logged). `tests.rs` drives the page as a whole; tests read recorded answers from `fixtures/`. |
| `jellyfin/` | The server: sign-in and requests (`mod.rs`), shelves, search and pictures (`library.rs`), details (`details.rs`), which language a video nobody picked one for starts in (`dubs.rs`), how much of something has been watched and marking it by hand (`watched.rs`, from X's menu on a tile, `home/tile_menu.rs`, or on a details page), and `playback/`: mpv driven over its socket, the videos queued in it and the next episode (`mod.rs`), one mpv at a time (`slot.rs`), the spare mpv kept ready (`spare.rs`), following mpv over its socket (`reader.rs`), a keyboard's keys over the video (`keys.rs`), progress reports in order (`reports.rs`). |
| `instance.rs`, `health.rs` | Taken first thing in `main`: one copy per display (a lock beside the compositor's socket), and the crash-loop net that sets the kept cache aside after a start that died soon (see Starting up). |
| `input.rs`, `grab.rs`, `away.rs`, `pointer.rs`, `cursor.rs` | Controllers: reading pads (gilrs), held-direction repeats, who holds the pads, one that goes away while in use, the keyboard's exclusive grab, the browser pointer and its drawing. |
| `keyboard.rs`, `keyboard/` | The on-screen keyboard window, drawn by `keyboard.rs`; its keys, layers and moves are `layout.rs` (ported from ES-DE's). It types through a uinput keyboard. |
| `windows.rs`, `toplevel.rs`, `seat.rs`, `plugged.rs` | What is on screen: the compositor's window list and the front file (below); whether anyone is at the keyboard or mouse; and whether a mouse is being moved, with the few keys that mean the same whatever is in front (volume, mute, play, the Windows key). |
| `library.rs`, `apps.rs`, `steam/`, `prism.rs` | The tiles: Home row, installed apps from `.desktop` files, Steam games and downloads read from Steam's own files (`steam/vdf.rs` parses them), games added to Steam (`steam/shortcuts.rs`), and Prism Launcher's Minecrafts: a tile for each, what it knows of them, and which is being played (`prism.rs`). |
| `dial.rs`, `youtube.rs`, `youtube/` | Casting from a phone (DIAL and SSDP), and YouTube's TV interface in its own Chrome, started by a helper (`molcajete --youtube <url>`) that holds Chrome's DevTools pipe (`devtools.rs`) and puts `shim.js` in every page (`youtube/driver.rs`). |
| `phones.rs`, `phones/` | Phones as controllers: what `dial.rs` passes on under `/p/`, the key in the link, and each phone's websocket (its frames read as the TV's are, `tv/samsung.rs`). `page.html` is the whole page a phone gets, script and all; `pad.rs` and `mouse.rs` are the Xbox pad and the mouse each one makes through uinput. |
| `discord.rs`, `discord/` | Discord's web app in its own Chrome, started the same way (`molcajete --discord`). `voice.js` in its page says who is in the call and who is talking; `voice.rs` passes that to the home screen as datagrams on a socket beside the display's, and `home/talking.rs` shows it over games. |
| `messages.rs` | The session's notification service (`org.freedesktop.Notifications`, on a thread of its own with `zbus`): other apps' messages, put in plain words, for `home/told.rs` to show as notices one after the other. |
| `tv/` | The TV over the network: `samsung.rs` speaks to a Samsung TV (its answer on port 8001, its remote's websocket over TLS on 8002, UPnP volume on 9197, SSDP to find it, Wake-on-LAN), `mod.rs` the `tv` thread that looks at it every few seconds and takes what is asked (on from a controller, off from quick settings or with sleep, the volume from Settings' TV section, pairing), publishing a `Status` the pages read. |
| `status.rs`, `sound.rs`, `update.rs`, `choices.rs` | The corner's network and battery status, interface sounds, update status, remembered audio and subtitle tracks per show and movie. |
| `pictures.rs`, `motion.rs`, `icons.rs`, `spot.rs`, `timing.rs`, `tools.rs` | Shared: a bounded picture cache (only the last frame's pictures while away), motion curves, icons, what a mouse can click, `MOLCAJETE_TIMING`, running other programs with a time limit, and `serial` threads that take jobs one at a time. `fuzz.rs` (tests only) makes the hostile input every parser of outside data is tested with. |
| `clock.rs` | The time of day as it is written everywhere, 12 or 24-hour, in the zone's own rules |
| `text.rs` | Room for the tails of g, p and y where text is cut off at its box: Patrick Hand reaches further down than the tight lines used here |
| `scripts/` | Testing without the TV, in a hidden labwc: `headless-shot.sh` (a screenshot after some presses), `soak.sh` (rounds of browsing, pages and searches, watching memory, threads and open files), and `virtual-pad.py` (a uinput controller for the real session; it reaches every program on the machine). |

## Threads and news

The interface runs on GPUI's thread. Anything slow runs on a thread of its
own and sends an `Event` (home.rs) down one channel. `Home::new` starts one
`follow` loop per stream (the window list, pad presses, the on-screen
keyboard's keys, the browser pointer, update status, events), each of which
hands what arrives to a `Home` method on the interface thread. Long-running
threads: `windows` (window list), `controllers` and `gilrs` (pads), `updates`
(status file, once a second), `status` (nmcli and batteries, every 20 s),
`dial` and `ssdp` (casting), one `phone` per phone used as a controller, `windows-ask` and `casts` (window requests and
casts, one at a time, `tools::serial`), `sound`, the shelf reader (every 2
minutes), `english` (every half hour, english.rs), the Requests page's readers (every few seconds while it is open),
`trash-sweep` (hourly), `tv` (the TV, every few seconds), and one per mpv (the spare's, or a video's). Anything that can fail retries
with a growing pause rather than spinning or giving up for good. A thread
that cannot start leaves its feature off rather than take the home screen
down.

## Starting up

From the process starting to the first frame takes about 210-250 ms on
guac, nearly all of it inside GPUI opening the window. Measured with wgpu's
own log lines, in a hidden nested labwc, the steps are:

| Step | Time |
|---|---|
| Process start to `application().run` | 4 ms |
| wgpu instance and its list of adapters | 100-125 ms |
| Device and surface test on the NVIDIA GPU | 70-80 ms |
| Surface configured, window open | 30 ms |
| `Home::new` (games, remembered shelves) and the first frame | 6-8 ms |

GPUI fixes the instance to Vulkan plus GL and lists every adapter (NVIDIA
and Intel under Vulkan, NVIDIA under GL through EGL, and llvmpipe) before
trying the best one. Nothing outside GPUI shortens that:
- Hiding the EGL vendors to skip the GL backend also loses NVIDIA's Vulkan
  driver, which loads through them, and GPUI falls back to the Intel GPU.
- `VK_LOADER_DRIVERS_SELECT=*nvidia*` (no Intel, no llvmpipe) gave the same
  median, 212 ms to the first frame over 8 starts each, and every game and
  app started from here would inherit it.
- NVIDIA's shader cache is warm (`~/.cache/nvidia/GLCache`): no pipelines
  are compiled at start.

The Jellyfin shelves remembered from last time are read in `Home::new`, so
they are in that first frame; the server is asked after.

### One copy per display, and no crash loop

Before anything else, `main` does two things:

- **Takes the display's lock** (`instance.rs`): an exclusive `flock` on a
  file beside the compositor's socket. A second copy on the same display,
  or one with no display at all (over ssh), says so and exits 2 before it
  reads a controller. A nested labwc has its own socket and lock.
- **Reads the last start's health note** (`health.rs`), kept beside the
  lock in XDG_RUNTIME_DIR. Each start writes `starting`, and removes the
  note once it has run 10 s (the console's own count, below) and drawn its
  first frame (a start slow to open its window has not read its kept
  shelves yet). A quit on
  purpose (an update's restart, Settings' restart) or a SIGTERM in that
  time writes `stopped`; a panic on the main thread or a SIGABRT writes a
  crash marker beside it, which nothing else writes.

The `console-app` loop below gives up on a version after three exits
within ten seconds of starting, and one bad file read at every start (a
kept-shelves file with an empty shelf once crashed every start) would get
there on its own. So a crash marker, or a note still saying `starting` (it
died some other way, a segfault in a driver say, within its ten seconds),
makes the next start move the cache folder (`~/.cache/molcajete`, with the
kept shelves) beside as `.set-aside` before reading anything, and read no
kept shelves that start even if the folder could not be moved. That is the
only thing a start reads that it did not make itself and no person typed:
the settings and the Jellyfin sign-in read as defaults or "signed out"
whatever is in them, and the track choices, storage scan and browser hint
are only read later, so they are never set aside. The copy set aside the
time before is deleted once the start is under way.

Bad kept state therefore costs one quick exit, never three. `stopped` or
no note counts for nothing, a power cut empties XDG_RUNTIME_DIR, and a
note older than ten minutes (left by a version without this) is ignored.
A test copy only says what it would set aside, and leaves the note
alone for the real start next, unless `MOLCAJETE_TEST_HEALTH` is set.
Desktop files and Steam's files read at start are bounded too (a damaged
one could ask for gigabytes). A panic on the main thread ends the
process at once (exit 101): unwound, it dropped the window through the
NVIDIA driver over a half-closed Wayland connection, which was seen to
hang for seconds (a frozen TV that nothing restarts) or die of SIGSEGV;
an alarm ends it in 3 s should even printing the panic block. mpv dies
with it (`PR_SET_PDEATHSIG`) and a Bluetooth scan is stopped first.

`MOLCAJETE_PREVIEW_PANIC=<seconds>` (test copies only)
crashes a start on purpose: 0 at once, as a bad file read at start would.

Files that must survive are written with `library::write_atomic`: a
temporary file beside, synced, renamed over the old one, and the folder
synced, so a power cut leaves the old file or the new, never an empty one.
Caches use `write_cache`, the same without the syncing.

## Memory

Started, the home screen takes about 165 MB, of which only some 50 MB is its
own (heap and anonymous maps). The rest is code mapped from disk, clean
pages the system can drop under pressure: NVIDIA's libraries (about 50 MB),
the binary (26 MB) and LLVM and Mesa (32 MB), there because wgpu loads every
Vulkan driver, llvmpipe included, to list them. Leaving those drivers out
takes `VK_LOADER_DRIVERS_SELECT`, which every game and app started from here
would inherit, so it is not done.

What grows is decoded pictures, held twice: in memory and on the graphics
card. `pictures.rs` keeps up to 96 MB of them, the tiles of the shelves
visited last, so a shelf comes back whole at once, but at most three
backdrops (4.8 to 8.3 MB each) beyond those on screen: a backdrop is read
again in the quarter second before it shows. Pictures are already about the
size they are drawn at (tiles 480 to 720 wide, backdrops 1920), so decoding
them smaller would gain little. After a minute behind a game or an app only
the pictures on screen are kept. glibc hands freed memory back after each
eviction (`malloc_trim`); fewer malloc arenas (`MALLOC_ARENA_MAX=2`) changed
nothing measurable.

On the graphics card, about 130 MiB at 4K is GPUI's own and fixed: three
swap chain images (FIFO, a frame latency of 2) and a depth buffer, each the
size of the screen. The pictures in its atlas are the rest; behind a game or
an app the spare mpv closes too (about 260 MiB more). `scripts/soak.sh`
prints memory and graphics memory after each round, to check a change.

## Under load

guac also runs Steam updates, Jellyfin transcodes and builds. Measured on its
TV at 60 Hz, a held scroll along a shelf keeps every frame (16.7 ms apart,
the same 90-odd frames in three seconds) with all 16 cores busy, at nice 0
or 19, with a 4 GB direct disk write, and with 6 GB of memory taken; presses
reach the screen within the frame. Frames take about a millisecond to build,
so there is room to spare. Asking the scheduler for short slices for the
interface thread (`sched_setattr`, EEVDF's custom slice) therefore changed
nothing and is not done; note that it is refused unless the thread's own
nice is passed along, since asking for a lower nice than it has needs
privilege. To measure a held scroll, start each one from the beginning of a
shelf: one that reaches the end stops there, and the frames left look like
a stall.

## Opening things

Measured on the TV from the press, with mpv's own events read on a second
IPC client and 4K screenshots every 65 ms:

- **A Jellyfin episode** goes to the spare mpv at once: no Jellyfin request
  first (the source is the file on disk, or its stream URL), no mpv to start
  or connect to. The file is open about 45 ms after the press, and the first
  frame shows at about 130 ms. A resume starts at the keyframe before the
  saved position (`hr-seek=no` for that file, `file_options`): a precise
  start decoded every frame from that keyframe up to the saved second
  first, and took 305 ms. Jellyfin still hears the saved position while
  the video is just short of it (`Now::reported_position`), so a quick
  stop never moves the bookmark back; the player's own seeks say `exact`.
  The next episode follows the end of one in 100 to 135 ms.
- **YouTube** spends nothing on our side: the helper and Chrome are started
  23 ms after the press. Chrome takes 250 ms (700 ms cold) to reach its first
  page, the shim is in 50 ms later, and YouTube's own page then needs 1 to 2
  s more before its grid can be used. Each page gets a black background
  before it runs, or about:blank flashes white across the TV for 300 ms.
- **Waking from the dim or the screensaver**: the first press is handled
  as a press (focus moves) within the frame, and the screen is back to full
  brightness in about 270 ms. No press is lost.

To test on guac outside a nested labwc, give every molcajete
`MOLCAJETE_NO_CONTROLLERS=1` and `MOLCAJETE_MUTE=1`: one started on the real
seat reads the real pads and grabs them (EVIOCGRAB) as if it were the home
screen, and the TV's own home then gets no presses at all.

## How a press travels

1. A controller: `input.rs` reads it with gilrs, turns sticks and the d-pad
   into `Nav` moves with repeats while held, and sends `(Nav, repeat)`.
2. A keyboard: GPUI key bindings (main.rs) become the same `Nav` moves.
3. `Home::on_pad` (listen.rs) handles the home button and Select + Start
   first, then `press_for` decides whose the press is from what is in
   front: the home screen, the video (`player_nav`, video.rs), YouTube (sent
   on as remote keys) or nobody (a game or Steam has the pads).
4. `Home::nav` (nav.rs) gives a home-screen press to whatever is open on
   top, in this order: a video (its Starting card included), the sleep
   timer's last minute, quick settings, Settings, Requests, search, a details
   page, else the shelves and the ribbon.

While the on-screen keyboard is open, `grab.rs` holds every pad exclusively
and its presses come in as `Key`s instead (`Home::keyboard_key`, keys.rs).

Who gets the raw pads: `input.rs` grabs them (EVIOCGRAB) while the home
screen, its video or YouTube is in front (`own_pads`), and lets go when
another app is in front, so games and Steam read them themselves.

## What is in front

`windows.rs` follows the compositor's window list over the wlr
foreign-toplevel protocol (`toplevel.rs`), or `wlrctl` if that fails, and
sends a `Snapshot` (every window, the active one, and the one on top) to
`Home::on_screen`. From it the home screen knows when a game, Steam, mpv or
Chrome is in front, keeps full-screen apps full screen, hides Steam's
pop-ups and takes the TV back when nothing else is open. It writes
`$XDG_RUNTIME_DIR/molcajete-front-<display>` ("home" or "other") so the next
copy, after an update or a crash, knows whether to take the screen or stay
behind the game that was in front.

The active window alone is not enough. labwc raises every window as it
opens, but only offers the focus to an X11 window that takes it itself, as
Wine's do; a Proton game that does not take it covers the screen while the
home screen stays the active window. Presses then reached the home screen
and the game at once (Steam reads the pads over hidraw, which the grab does
not stop), and the home button opened quick settings out of sight instead
of coming home. So the watcher also keeps the order windows were raised in
(`Stacking`: on opening, coming back from minimized, being focused, and
being asked forward from here), and the home screen is only in front when
it is also on top of that order.

A game set to 4K has the output at scale 1 while it is in front
(`sharp.rs`, on every snapshot and tick, with `wlr-randr`); the usual scale
is noted in `$XDG_RUNTIME_DIR/molcajete-usual-scale` meanwhile, for a copy
started before it is put back. The compositor tells a covered window its new
size but not its new scale, and gives up on a size the window does not
commit, so the home screen's window, which draws nothing while covered,
commits each new size on its own and does not grow its buffers until it
hears the scale. Its layers (`layer_options`) are sized to the screen as they
open, and with it when it changes.

It acts on windows over the same protocol (`toplevel::act`, through
`windows::bring_forward`, `windows::stop` and the watcher's tidying):
bringing one forward, closing, minimizing and full screen, each with a
two-second limit and `wlrctl` only as the fallback. Requests made from the
home screen go through one thread in the order they were made
(`tools::serial`), so a later one (the home button) is never overtaken by an
earlier one (a video coming forward). Casts go one at a time the same way,
coming down to the newest.

Videos: mpv runs as its own full-screen window (app id `mpv`) under the
controls window, a GPUI layer-shell overlay. A spare mpv waits minimized
with its GPU ready; the home screen brings it forward on the video's first
report. After a minute behind a game or an app it closes, and opens again
when the home screen is back in front. Every mpv dies with the home screen.
YouTube does not: its Chrome lives as long as its helper process, which
outlives the home screen, and the next home screen finds its window again.

## How a merge reaches the TV

1. A push to `main` is built by CI (`.github/workflows/build.yml`), which
   runs the tests and clippy (any warning fails it), and signs the result
   into a binary cache published on GitHub Pages. Pull requests get the same
   build and checks.
2. On guac a systemd timer (nixos-config, `molcajete-update`) checks `main`
   once a minute, builds it from that cache into
   `~/.local/state/molcajete/profile`, and writes the status file
   `~/.local/state/molcajete/update`.
3. The home screen reads that file (`update.rs`), shows a notice, and quits
   once it is idle and in front (see the README's Updates).
4. labwc's `console-app` loop (nixos-config, `console-session`) starts the
   next copy: `~/.local/bin/molcajete-dev` if present, else the downloaded
   profile, else the copy built into the system. Three exits within ten
   seconds of starting move it down a step (which is why a start that dies
   soon sets its caches aside for the next: see Starting up).

To try a build on the TV without merging, put a wrapper at
`~/.local/bin/molcajete-dev` and stop the running copy; remove it after.
