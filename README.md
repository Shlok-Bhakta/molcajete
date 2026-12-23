# molcajete

A home screen for a PC that lives under a TV and is driven by game controllers.
It replaces the desktop: the machine boots straight into it, and from there you
start a game, a show or a browser without touching a keyboard.

A molcajete is the stone mortar guacamole is made in. The machine this was
built for is called `guac`.

**Status: early, in daily use.** The home screen launches Steam games and
installed apps, plays Jellyfin shows and movies in mpv, and runs YouTube,
the browser and Discord from the couch, with Settings and quick settings for the
machine.

## What it does today

- Starts the Home row like an app launcher: Steam Big Picture first, then
  Jellyfin, YouTube, the browser and Discord, then up to four other installed players, games
  and web apps, **All apps**, **Add**, **Downloads** and **Settings** last. The installed apps are
  read from the `.desktop` files in `XDG_DATA_HOME` and `XDG_DATA_DIRS`,
  with each app's icon from its icon theme. Hidden entries (`NoDisplay`,
  `Hidden`, other desktops' `OnlyShowIn`), terminals and terminal programs,
  settings panels, system tools and monitors, text editors and archive tools,
  Steam's own game shortcuts and mpv (which only plays a file it is given)
  are left out; other apps are only under All apps. **All apps** (or Start on the Home row) opens a grid
  of every app, A to Z; typing narrows it down. One that is open is marked there. X on an app there puts it on
  the Home row or takes it off, and closes it if it is open, and X on an app on that row that is not open
  puts it first or takes it off (All apps still has it). The row is kept that
  way in `~/.config/molcajete/settings.json`. An app whose program is not
  installed (a stale `.desktop` file) says it did not start, and why; All
  apps stays open until the app's window is there, so the place in it is kept.
  **Desktop**, where the session has one, switches to windows and a pointer
  (see [The desktop](#the-desktop)).
- Shows the installed Steam games, read from Steam's own files: **Jump
  back in** has the games played last, newest first ("Played 2 days ago ·
  115 h"); **Downloads** appears while Steam is downloading, updating or
  has an update waiting, with a bar on each tile ("Updating · 340 MB of
  1.2 GB"), and a notice says when one is ready; **Games** has them all, A
  to Z, after the Jellyfin libraries, behind its **Search Games** tile.
  Tools such as Proton and the Steam Linux Runtime are left out. Games
  added to Steam from outside its store (Prism Launcher, through Steam's
  "Add a Non-Steam Game") are there too, and start through Steam, so
  Steam's controller layout for them applies. Their tile is made of the
  background and logo given to them in Steam ("Set custom artwork"), or is
  a banner with their icon. Every Minecraft in Prism Launcher is there as
  well, as soon as Prism Launcher has it: A starts that one, without Prism
  Launcher's own window in between. The modpack then needs a mod that reads
  the controller (Controlify, say): Steam's layouts are only for one added to
  Steam, with `--launch <instance>`, which starts through Steam and is there
  once. They have
  what Prism Launcher knows of them: when each was
  last played and for how long, which puts it in Jump back in, its icon, and
  the background and logo of its modpack's own title screen where it has one
  (made with FancyMenu), or else its newest screenshot (F2) behind it. A
  game whose window opens smaller than the screen (Minecraft does) is put
  full screen once, as there are no title bars to make it bigger; one put
  back in a window from its own settings stays so.
  `MOLCAJETE_STEAM_ROOT` points a test copy at a made-up Steam folder.
- Starting a game whose last run is still going (quit from its menu, a
  process can stay: Slay the Spire 2's crash reporter did, for a day, and
  Steam then takes the game for still running and starts nothing) asks
  first: A ends that run and starts the game, B leaves it. Only that game's
  processes under Steam's `reaper` for it, this user's and on this display,
  are ended; a game with its window up comes forward instead. A test copy
  never looks.
- A game or an app that is open has a tile at the front of the Home row,
  with a green ring: A goes back to it, X closes it (a game, which may not
  have saved, on a second press). That goes for one
  opened from All apps and for the Minecraft a launcher started too, which
  has the name and the pictures of the modpack Prism Launcher started. Coming
  back from it lands on that tile. A game closed with X has four seconds to
  go before it is ended for good; Minecraft has half a minute, to save its
  world.
- A game whose launcher's window has gone (Prism Launcher's "Please
  wait...") and that shows nothing yet stays marked as opening until its own
  window comes, for as long as its processes are up (five minutes at most).
- The focused item's art fills the screen and fades into true black.
- A focused game, show or movie shows its own title logo over the art instead
  of its name, with a soft shadow so it reads over bright pictures. A game's
  is Steam's copy from its library cache, or, when Steam has none, one fetched
  once from Steam's store into `~/.cache/molcajete/steam-logos`; a show's or
  movie's (and an episode's, its show's) is Jellyfin's, made ready as focus
  comes near. One with no logo, or one too dark to read on black, shows its
  name.
- Moves with a controller's d-pad or left stick, or the arrow keys. A or Enter
  opens the focused item. Up from the top row goes round to the bottom one,
  and down from the bottom back to the top; a held controller direction stops at
  the end. While an app or game is starting, its line says
  "Opening…" until its window appears, and A again does not start it twice.
- Drifts the whole interface slowly so no bright pixel rests in one place,
  which matters on an OLED TV.
- Left alone on the home screen, the picture starts a very slow pan and zoom
  after two minutes; after five the screen dims and the picture turns over
  to other shows' and games' pictures every minute and a half. Any input
  brings it all back. After an hour it goes black but for the time, as below.
  `MOLCAJETE_IDLE_FAST=1` shortens these waits for testing.
  With the TV off it is drawn only every ten seconds, so the machine rests
  too.
- Anything else left up rests too: Big Picture, a page in the browser, the
  desktop, a paused video, Settings. With no controller, keyboard or mouse
  touched for ten minutes and nothing playing, the screen dims, and after
  half an hour it goes black but for the time, somewhere else every minute.
  A game that plays its music to nobody gets 30 minutes, then an hour; a
  video, or anything else that can be heard, is left alone, and so is a
  Discord call. A keyboard left up on the screen is put away first.
  Whatever wakes it does nothing else: the press is not the
  game's, nor the click the page's, and on the dimmed home screen nothing
  moves or opens. An update that comes meanwhile restarts the home screen
  without a sound, and it comes back as dark as it was. On a black screen no
  other notice (a game downloaded, say) makes one either. "Rest the screen" in
  Settings > Picture turns it off.
- "With nobody here" in Settings > Power turns it off after one, two or four
  hours like that: the machine sleeps, or where it may not, the TV goes off.
  A notice a minute before says so, and any button calls it off. Not over a
  video, music or a Discord call. It starts out as "Stay on", because the
  machine cannot tell whether the TV is showing something else by then.
- The TV turned off with its own remote pauses what plays: a video, YouTube,
  a page in the browser. Without that the episodes went on to nobody and
  were watched by morning. Back on, the video shows where it was, and A goes
  on. Not with the sound on headphones or streamed elsewhere, nor in a
  Discord call.
- Plays short, soft "bubble" sounds when focus moves or something opens.
  `MOLCAJETE_MUTE=1` turns them off, and so does Settings > Sound. After
  five minutes without one the sound output is let go of, so PipeWire and the
  TV's end of the cable can rest; the next one opens it again (15 ms).
- Shows, beside the clock in the top right, how the machine is on the
  network (Wi-Fi bars, "Wired" or "Offline"), the charge of each wireless
  controller that reports one, and the sleep timer while it runs. The
  network and batteries are read every 20 seconds. A controller at 15% or
  less gets a notice once, and again at 5%; charging it resets that, and an
  update's restart does not say it again. Many never say their charge, so one
  that goes away within a minute and a half of a press, and is not back in
  three seconds, gets "Controller disconnected"; one put down that went to
  sleep does not.
- Notices (that, a game that finished downloading, sleep in a minute) come
  up wherever you are: on the home screen, over a game or an app, or in a
  video's controls. An update is not news in the middle of a game, and is
  not said there.
  `MOLCAJETE_PREVIEW_PADS="Xbox Wireless Controller:12,DualSense:80+"` makes
  up controllers for screenshots (`+` means charging).

## Quick settings

The controller's home button, pressed on the home screen, opens a panel
down the right side over whatever is showing (the shelves, search, a
details page, Settings); the home button or B closes it again. Elsewhere
the home button still brings you back here first. Up and down pick a row;
left and right change it.

**Select + the home button** opens the same panel over anything else: a
game, Big Picture, a video, the browser. The controllers are the panel's
while it is up, and the game's again once it closes. It then has rows for
what is under it too: the keyboard and the controller as a mouse (not over a
video), the home screen, and closing it (A twice). **Select with up or down** on the d-pad
changes the volume anywhere, shown for a moment in the corner. Both are
drawn on a see-through layer that is only open meanwhile.

- **Volume** in steps of 5, and **Mute**. Turning the volume up unmutes.
  A press changes the output whose volume is shown, and only while it is
  still the one in use: when a headset drops and the sound goes back to the
  TV, a press before the TV's own volume has been read changes nothing
  (rather than set the TV a step from the headset's level) and reads it.
- **Sound to:** where the sound goes, when there is more than one output,
  such as the TV and a Bluetooth headset that is connected. The sound is
  read again every few seconds while the panel is up, so a headset that
  connects meanwhile shows up.
- **Phone**, while a phone is connected over Bluetooth. A phone paired with
  this machine uses it as a speaker and a car kit: whatever it plays comes
  out of the TV or the headset, mixed in with the game or video, and on a
  call the other end is heard there too while the headset's mic (or, with
  no headset, the laptop's) goes back to the phone. WirePlumber routes all
  of it on its own; the row says whether it is playing, left
  and right set its level in the mix, and A mutes it. While a call rings
  it says who is calling and A answers (the panel opens at it); on a call,
  A twice hangs up.
- **Mic**: the level of the mic in use, which it names; left and right set
  it, A mutes it, and turning it up unmutes. Muted or at 0 it turns red and
  says nobody hears you. A Bluetooth headset's mic has two levels in
  PipeWire, WirePlumber's own source and the headset's real one (at 0 the
  real one sends only silence, whatever the other says); both are set.
- **Mic from**, when there is more than one: which mic is used (PipeWire's
  default source), as Sound to picks the output. A mic socket with nothing
  plugged into it is not offered: WirePlumber never uses one.
- **Test mic**: A records 5 seconds from the mic in use with a meter that
  moves with your voice, plays them back through the sound output, and
  says whether it heard anything. A test copy makes up a voice instead.
- **Headset mic**, while a Bluetooth headset is connected: on (as it starts),
  anything that records, a call or a game's voice chat, switches the headset
  to its mic, and its sound drops to call quality (mono) while it does. Off
  keeps the headset on full-quality sound, and calls use the laptop's mic.
  The choice is WirePlumber's own (`bluetooth.autoswitch-to-headset-profile`)
  and is kept. More rows than fit scroll.
- **Game's picture**, over a game on a TV with a scale above 1: **1080p** or
  **4K** (or whatever the two sizes are). A 4K TV is laid out like a 1080p
  one, at scale 2, and games, being X11 programs, are given a screen of that
  size and stretched, which suits the heavy ones. For a game set to 4K the
  screen is at scale 1 while the game is in front, so it can draw all of the
  TV's pixels. An open game is given the new size at once; some only take it
  when they next start. It is remembered for each game, whoever starts it
  (`~/.local/state/molcajete/4k-games.json`), and is in place before the
  window opens when the game is started from here. Big Picture, open behind
  the game, is drawn at 4K then too, for some 0.6 GB more video memory. Minecraft's
  menus are half the size at 4K until its GUI Scale (Video Settings) is turned
  up, which the row says.
- **YouTube in the corner**, while YouTube is open: its video small, over
  anything (see [YouTube](#youtube)).
- **Video in the corner**, while a show or movie is open: the same for it (see
  [Jellyfin](#jellyfin)). There is one corner: the other makes way.
- **Discord call**, while Discord is open: who is shown in the corner over
  games and videos: nobody, people **as they talk**, or **everyone** in the
  call (see Discord below).
- **Sleep timer:** off, 15, 30, 45 minutes, 1, 1½ or 2 hours, and while a
  show or movie plays also **After this episode** (or movie): nothing plays
  after it, and its last minute, below, starts when it is over. The video's
  controls say so beside when it ends, and the home screen by the clock. The row says
  when it will sleep. A minute before, a notice says so (over a playing
  video too), and the left stick, the d-pad, A, B, X or Y then gives it 15
  more minutes, also in a game or another app (where the press goes to the game
  as well). When it runs
  out, a playing video is stopped first, so Jellyfin keeps its place, and
  the machine sleeps. If the machine sleeps another way while the timer
  runs, the timer is off when it wakes. On a machine that may not sleep,
  the timer turns the TV off instead, once one is connected.
- **Turn off TV**, once a TV is connected (Settings > TV): the TV goes off
  and this machine stays on. Any button on a controller turns it back on.
- **All settings** opens the Settings page (over an app or a video, B on it
  goes back there), and **Sleep now** sleeps after a second A. Where the machine's configuration forbids sleep (logind's
  `CanSuspend` is "no" or "na"), there is no Sleep now, and no sleep timer
  either without a TV to turn off; one set before that was known is called
  off with a notice rather than stopping the video at its end. When Sleep now or the
  sleep timer cannot put the machine to sleep, a notice says why.

`MOLCAJETE_PREVIEW_QUICK=sleep` (or `volume`, `output`, `phone`, `mic`, `micfrom`, `mictest`, `headsetmic`, `talking`, `youtube`, `tv`, `sleepnow`) opens
the panel at start, and `MOLCAJETE_PREVIEW_SLEEP=70` starts the sleep timer
with that many seconds left (in a test copy only), for screenshots. A test
copy (`MOLCAJETE_DRY_LAUNCH`) only logs the volume, output and sleep changes.

## Settings

The **Settings** tile, always last on the top row, opens a full-screen page
with the sections down the left. Up and down pick a section, right or A go
into its rows, B goes back out and then closes the page. Left and right
change a choice or a slider; A opens, toggles or asks. Each section has its
own colour and line icon. A section with more rows than fit says how many
are below. Rows are grouped under thin lines, and what a switch
turns on (the networks under Wi-Fi, the devices under Bluetooth, the picture's
settings under the screen) sits in under it. Facts such as Saved, Connected or
a device's battery stand quieter on the right.

- **Network:** the cable (A shows its address and can disconnect or
  reconnect it), the Wi-Fi switch, and the networks in range, strongest
  first. A on a new secured network asks for its password on the on-screen
  keyboard (8 to 63 characters, or the key as 64 hex digits), and a new open
  one joins straight away; on a saved one it offers Connect or Forget; on
  the one in use, Disconnect or Forget. A new 802.1X (enterprise) or WEP
  network says to set it up from a computer instead. "Look for networks
  again" rescans, and "Join a hidden network" asks for a name and a
  password. Turning off the only connection asks first.
- **Bluetooth:** the switch, the paired devices (connect, disconnect,
  forget), and "Look for devices", which lists what is nearby for 30 seconds;
  A on one pairs, trusts and connects it, and goes on looking for the next
  40 seconds while it pairs. Forgetting the only connected Bluetooth
  controller, or turning
  Bluetooth off with one connected, says that getting it back takes another
  controller or a keyboard.
- **Controllers:** the controllers plugged in or paired, a shortcut to pair a
  Bluetooth one, the code that makes a phone one (see
  [A phone as a controller](#a-phone-as-a-controller)), and the buttons worth
  knowing, drawn as the controller's own buttons.
- **Sound:** the output, the volume, mute, and the interface sounds.
- **Picture:** resolution, refresh rate, scale and variable refresh,
  whether a screen nobody is at rests, a 24-hour clock, and whether apps'
  messages are shown (see [Discord](#discord)). Each change to the picture
  is tried first and goes back by itself after 15 seconds unless A
  keeps it. The session's own display setup applies again when it restarts.
  The HDR row says whether HDR is possible and, if not, what is missing: it
  reads the TV's EDID for HDR10 or HLG and asks the compositor for colour
  management (`wp_color_manager_v1`). labwc can send it from 0.20 on, with
  `<hdr>yes</hdr>` and `WLR_RENDERER=vulkan`, which the session does not use.
  Variable refresh says so when the TV is not offering it: Samsung's can
  leave it out until **Game Mode** is on for that HDMI input, in the TV's
  own settings.
- **Videos:** how shows and films play. **Skip openings** skips each one as
  it starts, rather than offering to (going back a chapter plays it), and
  **Next episode** starts ten seconds into the credits, when this one ends,
  or only with A on its card. Even volume and the size of subtitles are here
  too, as under X in a video.
- **TV:** the TV this machine is plugged into, over the home network (a
  Samsung TV from 2016 on). "Connect to the TV" finds it and asks it to
  allow this machine; the TV asks on its own screen, and Allow is chosen
  with the TV's remote. Then: whether it is on, the TV's own volume (0 to
  100, steps of one, while it is on) and mute, "Turn on with a controller"
  (a controller turning on, or any button, turns an off TV on and switches
  it to this machine's input), "Turn off with this machine" (sleep, the
  sleep timer and Turn off take the TV with them), Turn off the TV, and
  Forget this TV. Both switches start on. See [The TV](#the-tv).
- **Power:** the battery, where charging stops, the laptop's performance
  mode (MSI's msi-ec driver), going off with nobody here, sleep, restart and
  turn off (each asks first),
  and restarting the home screen. The charge limit row says when the battery
  is not keeping to it: "Not working" if it is still charging above the
  limit, and, if it was fuller before the limit was set, that it stays there
  until it runs on battery (the limit stops charging; it never drains).
- **Storage:** each drive's free space, with a bar split by what uses it:
  each Jellyfin library (its folders come from the server), downloads
  (`~/Downloads` and a `downloads` folder beside the libraries), Steam, the
  home screen's picture cache, and "System and other" for the rest, so the
  parts add up to the used space. Counting walks every file, which can take
  a minute, so it runs in the background at low priority; the last count is
  kept in `~/.local/state/molcajete/storage.json` and shown at once, and is
  counted again when the page opens if it is more than ten minutes old.
- **Activity:** live graphs of the last two minutes: processor, graphics,
  memory, temperatures, network and power, sampled once a second only while
  the page is open. Temperature, Network and Power also show their peak in
  those two minutes. Power
  is what the graphics card draws (from `nvidia-smi`), or without one, the
  battery's charge or drain rate: not the whole machine.
- **About:** the machine, its system and hardware, its address on the
  network, this home screen's version and the updater's status.

It works through the system's own tools: `nmcli` (NetworkManager),
`bluetoothctl` (BlueZ), `wpctl` (PipeWire), `wlr-randr`, `systemctl` and
`nvidia-smi`. Wi-Fi passwords are handed to NetworkManager on standard input,
never on a command line. Writing the charge limit and the performance mode
needs the system to let the user write those files; until then the page says
so. A test copy (`MOLCAJETE_DRY_LAUNCH`) only logs what it would change.
`MOLCAJETE_PREVIEW_SETTINGS=network` (or `sound:2`, `network:password`) opens
the page at start, for screenshots.

## Jellyfin

Select **Connect Jellyfin** on the home screen. It shows a six-digit code; in
any signed-in Jellyfin app, open your profile, then Quick Connect, and enter
it. The home screen then shows Continue watching, Next up and Recently added
from your server (`http://localhost:8096`, or set `MOLCAJETE_JELLYFIN`),
followed by one shelf per library (Shows, Movies...) with every series and
movie in it, sorted by name. An episode already started is under Continue
watching alone, not Next up too. After a restart (every update) these shelves
show at once as they were last time, kept per user in
`~/.cache/molcajete/shelves-*.json`, and the server's answer replaces them.
Until the server answers (Jellyfin still starting after a boot, say),
choosing a tile on one of them, or Start there for its search, says
Jellyfin isn't answering yet and asks it again at once. A details page, a
search or a page of the Add grid that could not be read says so and is read
again every five seconds while it is up.
Pictures are downloaded once into `~/.cache/molcajete/jellyfin`, each under
the tag Jellyfin gives it, which changes with the picture: one changed on
the server (a new episode's real still, another poster) is downloaded again.

Search belongs to each part of the home screen rather than the whole of it.
The first tile of each library's shelf (**Search Shows**, **Search
Movies**) and of the Games shelf (**Search Games**), or the Start (menu)
button anywhere on a shelf, opens that shelf's search with the on-screen
keyboard up, titled with what it searches. Search Games matches the
installed games as you type (case, apostrophes and the common accents do
not count: "baldurs" finds Baldur's Gate, "pokemon" finds Pokémon); a
library's search asks Jellyfin about that
library alone, and Start on Continue watching, Next up or Recently added
searches all of Jellyfin. Before anything is typed, a show-and-movie
search shows everything it can find as one big grid, by name ("43 in
all"), to browse. Shows and movies come first, then episodes, then, under
**Not in your library**, the shows and movies Jellyseerr knows that are
not here yet: A on one opens its page to watch it (streamed, episode by
episode for a show) or download it, and B there comes back to the search. B
puts the keyboard away, then goes from the results back to the text field,
then leaves the page. Each search keeps its own last text, which is still
there when it is opened again. `MOLCAJETE_PREVIEW_SEARCH=games` (or
`apps`, `jellyfin`, `add`, or a library's name such as `Shows`) opens one at
start, for screenshots. While a small video is in the corner the rows and
the text field are shorter, clear of it.
Selecting an episode, or a movie you were watching, plays it full screen in
mpv, straight from the file when it is on the same machine, and reports the
position back so Jellyfin's own apps stay in step. Series and other movies
open their details page. While it plays: A pauses, left and right scrub (10
second steps, growing to 30 and then 60 seconds while held), LB and RB scrub a
minute at a time, up and down go to
the next or previous chapter, X opens the audio and subtitle tracks, B hides
the controls and then stops: the home screen is back at once, while the player
closes behind it (more B presses in that second do nothing). The home button
(or an app coming up over it) leaves it for something else: it waits, paused,
as the first tile on the Home row, where A goes back to it and X closes it.
After ten minutes it closes by itself, with its place kept. Y puts it **in
the corner** instead: small, on the right below the clock, where it plays on
over everything, games included, and takes no presses. The next episode starts
there too, and Settings, menus and side panels are drawn beside it. A on its
tile, or a click on the video itself, brings it back to the whole screen, and
quick settings has it as a row (**Video in the corner**), to bring up one that
waits, or put it away, without leaving a game. An app that was still opening
when a video was started opens behind it, and says so. Quick settings over a
video holds back the next episode's countdown. A show's page left for one of
its episodes is found at the episode last played. Tracks are
listed by what they are for ("English · Signs & songs", "Spanish · Latin
America", "Japanese · 5.1"), whatever the file titles them. Under the tracks
are two choices that hold for every video, kept with the settings: **Even
volume** brings quiet voices up and holds loud scenes down, for films mixed
for a cinema and for late at night, and **Size** is how big subtitles are
(Small, Normal, Large, Largest). Two more are for what plays now: **Speed**
(0.75× to 2×, at the same pitch; the next episode keeps it, and the controls
say so) and **Timing**, for subtitles that come too early or late: A on it,
then left and right move them a tenth of a second at a time, half a second
while held. A mouse (one plugged in, a phone's trackpad, or the controller as
one) works too: moving it brings the controls, with a cross to leave by, a
click pauses, the timeline goes where it is clicked or dragged to, a click
with the right button opens the tracks, and what A would answer can be
clicked. An episode with
no English sound says so in the tracks panel, and Y there switches its show
to English when it's out (below). The audio and subtitles picked with X are kept
for the show: its next episodes start in the same language, with the same
kind of subtitles, and subtitles turned off stay off, also after a restart
(`~/.local/state/molcajete/tracks.json`). An episode that does not have the
sound picked (a new one, before its dub) has subtitles in that language even
if they were turned off. A film keeps its own picks. With nothing
picked, a file made for another country (a SpongeBob that starts in German, an
American film in Italian) starts in English if it has it, without the dub's
subtitles; Japanese, and whatever else a title was made in, is left as it is
(Jellyseerr says which that is, once per title). Tracks are matched by language and
name, so files that number them differently still get the right one. While the
controls are up the subtitles sit above them. A video that comes in over the
network (a stream, or a file on infinidysk's mount) is read up to 256 MB
ahead, about four minutes of an episode, so a slow minute is not seen; one
that does run dry shows a spinner, and one that takes long to open says so on
its "Starting" card, which stays until there is a picture (one that opens at
once only goes through black). The
timeline shows the time left and when the video will end. In a chapter named Opening, Intro or OP, "Skip opening" comes
up for a few seconds: A skips it, B dismisses it (or it is skipped by itself:
Settings, Videos). When an episode's credits
start (a chapter named Ending, Credits or ED, else 30 seconds before the end),
a card shows the next episode and starts it after 10 seconds, or at the end of
the file; A starts it now, B dismisses it, and Settings has it wait for the
end or for A. An episode or film left anywhere
in its credits (by the card or by B) counts as watched: Jellyfin hears it
stopped at the end, since it only marks a video played past 90%, and an
anime's ending can start at 87%. After three hours with no button pressed
the card asks "Still watching?" and counts nothing: any press sets it going
again, and with none the episode is the last. The next episode opens in the same player
window, so the home screen never shows in between. Once signed in, one
mpv waits in the background, its window minimized and the GPU and decoder
ready, with no sound (about 230 MB of memory and 180 MB of graphics memory
on guac), so a video starts without first starting a player: on guac's TV
it plays about 30 ms after A and is in front by 55-110 ms, where a spare
that opened them only for the video took 450-480 and 250-290. Another
takes its place after each video, and it closes with the home screen. After a
minute with a game or an app in front it closes, leaving that memory to the
game, and opens again as soon as the home screen is back; the home screen
also keeps only the pictures on screen then.

Y on any of those tiles (or A on a show, or on a movie under Recently added)
opens its details page: the backdrop, logo, facts and overview, Resume or
Play, and for a show its seasons and episodes, with what has been watched
ticked off. B from the seasons or episodes goes back up to the buttons, and
from the buttons closes the page. The picture behind the shelves stays up
while the page over it comes and goes.

**X** on any of them, on a shelf or in a search, has a small menu: *Mark as
watched* or *not watched* (all its episodes, for a show), and for something
stopped part way *Start over next time*, which forgets where it stopped. Either
way it leaves Continue watching, in Jellyfin's own apps too. X on its details
page has the same for the whole show, a season or an episode.

A show's row also has the episodes Sonarr knows and the library does not,
in their places and dimmed, as a frame with words instead of a picture:
one still to come says when (*Friday*, *Fri, Dec 18*, or *No date yet*), and
A on it says Sonarr gets it then; one that is out and not downloaded says
so, and A on it lists its versions to stream or download, as Other versions
does (below). Once it is in, it plays from its place like the rest.
Episodes Jellyfin knows only by their file's name get Sonarr's names
("Episode 8" becomes "Hemp and Folk Religion"). The show is found in Sonarr
by its folder; a show Sonarr does not have shows only what Jellyfin has.
A page is read ahead once focus has rested on its tile for a moment, and
kept until something is watched, so it usually opens whole at once.

`MOLCAJETE_TIMING=1` prints how long Jellyfin requests, start-up, starting a
video (the press, mpv started or the spare used, playing, mpv in front) and
the details page take; `MOLCAJETE_TIMING=frames` also prints every frame the
home screen builds. Each controller press is noted twice, as `pad` when the
controller thread sends it and as `nav` when the home screen takes it, so
the time from a press to the frame it changes can be read off. In a hidden
1080p session that is under a millisecond to `nav` and about one more to
the next frame built.

## Finding new things, and downloads

What is not in the library yet is found from the home screen, without
leaving it for a page of tabs:

- **The Add page** (its tile after All apps): a search field, a row of
  filters under it, and everything they find from
  [Jellyseerr](https://github.com/fallenbagel/jellyseerr) as a grid of wide
  pictures across the screen, three rows of six at a time. The filters are
  **Everything**, **Shows**, **Movies** or **Anime** (animated and
  Japanese), and **Popular**, **Top rated**, **Newest** (out already) or
  **Coming soon**. With nothing typed it browses those lists; typed text is
  searched within them. More come as focus nears the end ("120 so far").
  Down from the field goes to the filters, A on one picks it, and down again
  goes to the grid. Each tile says what it is, its year and score, and where
  it stands when it is asked for, on its way or in the library. The filters
  are kept for the next time.
- **The search page** finds it as you type, under **Not in your library**
  (see Search above).

A (or Y) on one of those opens its page alone (one in the library opens its
details page instead), and B comes back.

The **Downloads** tile, just before Settings, opens a full-screen page with
its tabs down the left, starting in **Downloads** (below), or on the tabs
themselves while nothing is downloading:

- **Requests:** everything asked for, each with its poster, who asked and
  when, and where it stands: Pending, On its way, Available, Partly available
  or Declined, or its download's bar with how far, how fast and how long to
  go. Left and right on the first row filter the list. It is read again
  every five seconds while the page is open, and a request that becomes
  available raises a notice, as does one that could not be made after its
  page was left.

**A title's own page** (from the Add page, the search or a request):
its wide picture, age rating, year, length or seasons, score, genres, what
it is about and who made it. Under that:

- Where it stands, in a word and a sentence, with its download's bar while
  there is one ("Downloading  62%  ·  12.5 MB/s  ·  4 min left"), read again
  every few seconds. A movie still to come out says when it does.
- **Watch**, where the server can stream (below): a movie, or a show's
  first episode out in the season focused (*Watch S1:E1*). It plays in
  about twenty seconds, and nothing is kept on disk.
- **Episodes:** under a show's row of seasons, the focused season's
  episodes, each with its picture and name. A on one watches it, streamed,
  the same way; one not out yet says when it is.
- **Request**, for a movie; for a show, **Request all 5 seasons**, or as many
  as are ticked in the row of seasons. Where the server can stream it reads
  **Download**, and with several seasons none starts ticked (seasons are only
  ever downloaded, never streamed): **Download…** goes down to them.
  Otherwise every season that can still be asked for starts ticked. A on a
  season ticks or unticks it. Seasons in
  Jellyfin, on their way or asked for say so and cannot be ticked. Specials
  are left out.
- **Open in Jellyfin** once some of it is there, **Approve** and **Decline**
  for a request someone else made that is waiting, and **See downloads**.
- **More like this:** a row of what Jellyseerr recommends beside it. A on one
  opens its page over this one, and B goes back one page at a time.

**Streaming instead of downloading.** Programs such as
[infinidysk](https://github.com/infinidysk/infinidysk) act as a second
download client for Sonarr and Radarr that never downloads: the release's
files show in a mount, read from the Usenet provider as they are played, and
the library gets a symlink. Give that client a tag named `stream` in Sonarr
and Radarr and **Watch** appears by itself (Jellyseerr is asked which tags
its servers have each time the page opens).

Watching (`watch.rs`) is one episode, or one movie, at a time, and goes
around Jellyseerr:

1. The show or movie is put in Sonarr or Radarr if it is not there
   (Jellyseerr's folder and size for requests, anime in its own folder),
   tagged `stream`, watched for nothing, so neither ever fetches anything
   for it on its own.
2. Prowlarr is asked for that one episode. Only releases that Sonarr reads
   as that episode alone are tried: never a season, never a pack of
   seasons. English sound first (English and Japanese together before
   English alone), then 1080p.
3. The best one is handed to the streaming client. The episode is watched
   for only until it is in the queue (Sonarr will not take a release for one
   it is not watching for, and one left watched would be searched for again
   by itself if a release failed).
4. A release that fails (missing articles, in a few seconds) or cannot be
   taken in is dropped, never offered again, and the next is tried, up to
   six.
5. Once it is in the library (15 to 30 seconds), Jellyfin is had to look
   through the show (or its library, for a show it does not have yet) at
   once rather than after its own delay, and the episode plays.

A notice says how it is going meanwhile ("Starting My Hero Academia S1 E3
· Starting English + Japanese WEB-DL 1080p… · 12s"). Starting another
stops the one before. While an episode plays, the next one, if the library
does not have it and Sonarr says it is out, is streamed in the same way, so
it is there, and offered as the next episode, when this one ends.

**Downloads make way.** While a Steam game is running, or a video is
playing from such a mount, SABnzbd is held to just under 2 MB/s (2047 KB/s),
and let go again after; the Downloads tab says so meanwhile. A video played
from the disk does not slow anything. Whose limit it is is read from
SABnzbd each time, not remembered: a limit of exactly that odd amount is
this app's own, so one left behind by a copy that ended while holding it
(an update, a crash) is taken up or let go by the next, and any other limit
is yours, set in SABnzbd by hand: it is neither replaced nor lifted, also
when you set it while a game was running. No limit at all is not a limit of
yours, though: lifted by hand under a game, this app's is back within
seconds, so to download faster meanwhile, set one of your own. A test copy
never touches SABnzbd.

Only shows and movies are ever offered: people, collections and anything
TMDB marks as adult are dropped from every list, no shelf is an adult
category, and an adult title's page does not open.

- **Downloads:** each download's progress, speed and time left, and which
  services know about it ("Jellyseerr → Radarr → SABnzbd"). Jellyseerr's own
  download status comes first; Sonarr, Radarr and SABnzbd are read directly
  when they have a key, which adds what was not requested through Jellyseerr,
  fresher numbers and SABnzbd's speed. Items are matched by download id.
  Where no service gives a speed, it is worked out from two reads in a row.
- **Trash:** what was put in the trash (below), the newest first, each with
  its size and the days it has left. A on one puts it back or deletes it
  now; the first row empties the whole trash.
- **Servers:** each service's address and API key. A changes one on the
  on-screen keyboard. Keys are never shown again, only replaced. They are kept
  in `~/.config/molcajete/media-servers.json`, readable by this user only, and
  taken out of any error message. A field left empty falls back to
  `MOLCAJETE_JELLYSEERR_URL` / `_KEY` (likewise `SONARR`, `RADARR`,
  `SABNZBD`), then to the service's usual port on this machine. "Check the
  connections" tries each one.

### Other versions

**X** on an episode, a season's tab or a movie (or a movie's **Other
versions** button) brings up a menu: *Other versions*, *Switch to English
when it's out* (on a show's page) or *Move to the trash*.
Other versions lists what the indexers have for it in about a second
(Prowlarr asked directly, by the show's or movie's id and by name at once;
without Prowlarr, Sonarr's or Radarr's own search, which takes a minute):
each release's sound, read from its name (*English + Japanese* for Dual
Audio, *English* for a dub, *Several languages* for MULTi), its quality,
size and age, English first, disc images and posts too small to be whole
left out. A on one, then **Stream it** (in a minute, nothing kept on the
drive) or **Download it**. What was there goes in the trash (Sonarr or
Radarr still watching for it), the release is handed to them to fetch, and
the episode stays on its page, dimmed, *On its way* with how far it has got,
until the new one is in. Each episode's line says what languages its sound
is in. Neither has to be watching for it: it is only while the release is
handed over. A movie that was on the drive before Radarr knew of it is
looked for by its TMDB number, and put in Radarr, watched for nothing, when
a version of it is taken; a show has none to offer until Sonarr's Library
Import page has taken it in, and says so. A season Sonarr knows and the library has nothing of yet is in the
row of seasons too, every episode in it ready to stream. An episode not in
the library yet has the same list in X's menu,
with nothing to put in the trash; A on it simply watches it, streamed (see
*Streaming instead of downloading*).

### English when it's out

Dubs come out a week or a few after the original. *Switch to English when
it's out*, in X's menu on a show's page (or Y in the tracks panel over one
of its episodes), turns it on for that show, kept in
`~/.local/state/molcajete/english.json`. Every half hour, and at once when
turned on, the episodes in the library whose sound is read and none of it
English are looked for through the indexers; a version with English sound
that names that very episode (`S03E08`, not an absolute "- 08" that may be
another season's) is downloaded instead, English and Japanese together
first, 1080p first. The old file goes in the trash as with Other versions.
A notice says when one is on its way, and again when it is in, with **Y**
to open the show while it is up. An episode looked for in vain waits six
hours before the next look, and only a few are looked for each round. The
same menu turns it off.

**Asking for something** (Stream or Request on a title's page) asks which
size first: 1080p (the usual), 4K or 720p, sent as Sonarr's or Radarr's
profile of that name. On the server, requests default to HD-1080p, and its
Remux and disc releases are turned off: the streaming client cannot open a
disc image, and a remux is 20-60 GB.

**A on a download**, on the Downloads tab: *Stop and forget it* (out of the
queue and the client; a movie with nothing on the drive leaves Radarr and
Jellyseerr, so it can be asked for again; an episode is no longer watched
for) or *Get a different version* (the one stopped is never taken again, and
another is looked for whether or not Sonarr or Radarr are watching for it;
the page says whether one is on its way).

### The trash

Anything in the libraries can be put in the trash from its details page: the
**Trash** button takes the whole show or movie, and *Move to the trash* in
X's menu takes a season or an episode. A question comes up first. Its files leave the
library at once and Jellyfin is told, so it is gone from every shelf in a few
seconds; Downloads > Trash puts it back exactly where it was (watch history
and all: Jellyfin knows it by its path) for 30 days, after which it is
deleted for good. Delete now, or Empty the trash, frees the space at once.

- A season goes by its own files: when its folder also has another season's
  episode or a special in it, those stay, and so does the folder.
- Nothing is copied: the files are moved into a hidden `.trash` folder in
  the library folder they were in, on the same drive, so a whole show goes
  in instantly. A `.ignore` file in it keeps Jellyfin out. Each thing has a
  folder of its own with `entry.json` saying where every file came from,
  written before anything moves, so a move cut short can still be put back.
- A movie in a folder of its own, a season with its own folder, and a show
  go folder and all; otherwise the files go with those named after them
  (subtitles, `.nfo`, thumbnails). A library's own folder never goes.
- Sonarr and Radarr stop watching for what went in (it is unmonitored), or
  they would download it again; putting it back watches for it again,
  exactly as before. They match their folders by the folder itself, not its
  name, since Jellyfin may see a library through a bind mount. If one has a
  key but cannot be reached, nothing moves. Something deleted from the trash
  stays unmonitored: asking for it again on this page brings it back.
- Put back over something downloaded again meanwhile, what is already there
  stays, and the copy in the trash stays in the trash.
- The trash is looked through at start-up and every hour. The trash folders
  are remembered in `~/.local/state/molcajete/trash-places.json`.
- The home screen needs to be able to change the library folders: on this
  setup it is in the `media` group with the services (a session started
  before it joined needs a new login first; until then it says it cannot
  change that folder and moves nothing).
- Steam games have no trash: Steam keeps no copy to put back, and moving a
  game's files would break it. Uninstall them in Steam.

`MOLCAJETE_PREVIEW_REQUESTS=downloads` (or `requests`, `trash`, `servers`;
`title:tv:1396` or `title:movie:603`,
a title's page by its TMDB id) opens the page at start, for screenshots.
`MOLCAJETE_TMDB_IMAGES` points picture downloads at a stand-in for TMDB's
image server. Pictures are kept in `~/.cache/molcajete/tmdb`, which is
brought back under 400 MB, oldest first, each time the page opens.

**Watching while it downloads** is not offered, because the download stack
cannot do it. Usenet has no streaming: SABnzbd fetches a release's articles
over many connections, usually into RAR volumes that are often obfuscated
and repaired with par2. The video only exists once SABnzbd has verified,
repaired and unpacked it. Then Sonarr or Radarr move it into the library,
and only then can Jellyfin see it. Playing a partial file would need all of
these:

- a release that is neither obfuscated nor damaged
- SABnzbd's Direct Unpack turned on
- reading the growing file from SABnzbd's incomplete folder, whose path its
  queue API does not give
- playback outside Jellyfin, so no watch state
- seeking only in what has arrived, since an MKV's index often sits at the end

That is neither a small change nor one that reliably works. On this
connection an episode takes a few minutes anyway.

## Run it

It needs Linux with a Wayland compositor that offers wlr foreign-toplevel
management (labwc, sway, Hyprland), a Vulkan driver, and mpv with OpenGL
(EGL) for Jellyfin videos. `wlrctl` is used only if the compositor will not
answer that way.

```sh
nix run github:Shlok-Bhakta/molcajete              # full screen
nix run github:Shlok-Bhakta/molcajete -- --windowed
```

Every push to `main` is built by CI and published, a few minutes later, to a
small binary cache at `https://shlok-bhakta.github.io/molcajete` (key
`molcajete.cache-1:1yyQtkRb/7f3TQ2hummCEyAftpUseAOz55xvBeHbzIo=`), so
`nix run` downloads it instead of compiling (a commit CI has not finished
yet is compiled). Accept the flake's settings when
asked, or add the cache to your Nix configuration.

To work on it:

```sh
nix develop
cargo run -- --windowed
```

`nix develop` brings the Rust toolchain and everything it builds against.
Without Nix, cargo also needs pkg-config, cmake, perl, protobuf and libclang
(for bindgen), with the development files of alsa-lib, fontconfig, freetype,
libxkbcommon, OpenSSL, udev, Wayland and zlib; running it needs a Vulkan
loader (`flake.nix` lists them). `cargo test` and clippy need the same, but
no display.

A test copy started with `MOLCAJETE_NO_CONTROLLERS=1` leaves the real
controllers alone and plays real videos; `MOLCAJETE_PREVIEW_PAD` (see the
browser, below) then drives it, also while mpv is in front.

Two scripts test without the TV, in a hidden Wayland session:
`scripts/headless-shot.sh` takes a screenshot after some key presses (of
`target/debug/molcajete`, as `cargo build` leaves it), and
`scripts/soak.sh [cycles]` browses, opens details pages, quick settings and
searches over and over, printing the memory, threads and open files after
each round (a dry run: nothing plays, no watch history changes). It measures
a release build, so `cargo build --release` first. It fails if
threads or open files keep growing. `nix develop` brings grim, wtype and
wlr-randr for them; labwc comes from the system, since packaging it would
pull a desktop's worth into the shell.

### The TV

The home screen drives a Samsung TV (Tizen, 2016 on) over the network, as
the TV's phone app does: what it is and whether it is on from
`http://<tv>:8001/api/v2/`, its remote's buttons over a websocket on port
8002 (with the token the TV gives once Allow is chosen on its screen), and
its volume over UPnP on port 9197. Two settings on the TV make it work:

- **Power On with Mobile** (Settings > All Settings > Connection > Network >
  Expert Settings): the TV keeps listening while it is off, so it can be
  turned on. Without it, it can only be turned off.
- **IP Remote**, on the same page, where the TV has it.

The power button toggles, so it is only pressed after a fresh look: off
only when the TV says it is on and its UPnP side answers (it goes quiet as
the screen goes off, while the TV still says "on" for a moment), on only
when it says standby (or, off for a few hours, nothing: `PowerState` is
then ""), never twice within ten seconds, and not again after
turning it on until it says it is on. Going to sleep waits for the TV
to be off (up to 16 seconds, longer for a TV a press is still bringing
up), and no press turns it back on for 30 seconds after. A TV that says
"on" with its UPnP side quiet for six seconds in a row is taken as on. A controller turning on shows up as a
new controller (an 8BitDo's receiver shows "IDLE" while its controller
sleeps); that, or any button, turns an off TV on and then presses the TV's
button for this machine's input, which the TV's EDID names (its HDMI-CEC
address: `4.0.0.0` is HDMI 4). Pads made by programs (Steam's mirrors,
the phone pads) do not count, nor controllers that say they connected as
the home screen started, as this machine woke, or within ten seconds of
going away: a receiver that resets shows its controller again with nobody
there, and turned the TV back on after it was turned off (a press still
counts in all of these). A
TV a controller turned on with nothing more pressed for five minutes
after goes off again (kept across a restart of the home screen, and tried
until it is off), so a controller waking in a drawer, or a button held
down in a bag, does not leave it on all night.
Otherwise the TV is not turned off for being left alone unless "With
nobody here" says so: this machine cannot tell which input the TV shows,
and it may be showing another box. A TV turned on with its own remote
counts as someone there.

The pairing is kept in `~/.local/state/molcajete/tv.json`, readable only
by this user. A test copy leaves the TV alone unless `MOLCAJETE_TEST_TV=1`
(it then reads the TV, and changes it only when told to on its pages).

### Environment switches

Every `MOLCAJETE_*` variable, in one place. The `PREVIEW_` ones only act in
a test copy (dry, or with `NO_CONTROLLERS`), and those marked *dry* only in
a dry one, so none of them can act on the TV's own copy.

| Variable | What it does |
|---|---|
| **Set by the TV's session** | |
| `VERSION` | The commit this copy was built from (console-app), for Settings > About and updates |
| `CURSORS` | The folder of icon themes with the desktop's pointer, `arrow`; set by a session that has `console-mode` (see [The desktop](#the-desktop)) |
| `DEBUG` | Logs every controller move and pointer event (console-app sets it while a version is new) |
| **Configuration** | |
| `JELLYFIN` | The Jellyfin server (`http://localhost:8096`) |
| `JELLYSEERR_URL`, `JELLYSEERR_KEY`, `SONARR_URL`, `SONARR_KEY`, `RADARR_URL`, `RADARR_KEY`, `SABNZBD_URL`, `SABNZBD_KEY` | Media servers for the Downloads page and finding new things: each field one was not typed in for (a typed address can go with a key from here) |
| `MEDIA_SERVERS` | Another servers file for the Downloads page |
| `PROWLARR_URL`, `PROWLARR_KEY` | Prowlarr, for Other versions' quick searches |
| `TMDB_IMAGES` | A stand-in for TMDB's poster server |
| `STEAM_ROOT` | Another Steam folder than `~/.local/share/Steam` (a made-up one, for tests) |
| `DIAL`, `DIAL_PORT`, `DIAL_NAME` | Casting from phones, and phones as controllers: `0` turns both off; another port (a dry copy runs it only with one); another name |
| **Tests and measuring** | |
| `DRY_LAUNCH` | A test copy: starts no apps or videos, changes no settings, only says what it would do |
| `NO_CONTROLLERS` | Leaves the real controllers alone (and plays real videos when not dry) |
| `MUTE` | No interface sounds |
| `IDLE_FAST` | `1`, in a test copy: the idle pan after 10 s, dimming after 20; `home/rest.rs`'s minutes are seconds |
| `TIMING` | `1`: how long start-up, requests and pages take; `frames`: every frame too |
| `SOUND_OUT` | In `cargo test` only: a folder the sound test also writes every interface sound to, as WAV files |
| `TEST_HEALTH` | Lets a dry copy set aside its cache after a crash (ARCHITECTURE's Starting up) |
| `TEST_TV` | `1`: a test copy drives the TV too (it leaves it alone otherwise) |
| `TV_FILE` | Another file for the TV's pairing than `~/.local/state/molcajete/tv.json` |
| `LIVE_TV` | In `cargo test -- --ignored` only: a pairing file, for `live_tv` (reads, presses nothing) and `live_tv_cycle` (on, muted, put back, off) |
| `PIPE_TEST` | In `cargo test` only, internal: the DevTools pipe test runs itself again alone with it |
| `BIN` | For `scripts/headless-shot.sh` and `scripts/soak.sh`: the binary to run (`target/debug/molcajete` and `target/release/molcajete` by default) |
| **Screenshots and tests** (`PREVIEW_`) | |
| `PREVIEW_PAD` | A named pipe; lines such as `press South` drive a made-up pad, also while mpv is in front |
| `PREVIEW_PADS` | Made-up controllers and batteries: `Xbox Wireless Controller:12,DualSense:80+` |
| `PREVIEW_QUICK` | Quick settings open at a row: `volume`, `output`, `phone`, `mic`, `micfrom`, `mictest`, `headsetmic`, `talking`, `sleep`, `tv`, `sleepnow` |
| `PREVIEW_PHONE` | Made-up sound with a phone, a headset and two mics, for quick settings: `playing`, `call`, `ringing`, `nomic` (headset mic off), `micmuted`, `micoff` (the mic at 0), or anything else for a quiet phone |
| `PREVIEW_SETTINGS` | Settings at a section: `network`, `sound:2`, `tv`, `network:password` |
| `PREVIEW_REQUESTS` | The Downloads page at a tab (`downloads`, `requests`, `trash`, `servers`) or at a title's page (`title:tv:1396`) |
| `PREVIEW_SEARCH` | A search open: `apps`, `games`, `jellyfin` or a library's name |
| `PREVIEW_PLAYER` | The video controls over a made-up episode, no mpv: `opening`, `next`, `tracks`, `starting` |
| `PREVIEW_KEYBOARD` | The on-screen keyboard open at start |
| `PREVIEW_KEYS` | *dry*: presses for that keyboard: `right,down,press` |
| `PREVIEW_VOICE` | A made-up Discord call shown over anything but the home screen: `talking` or `everyone` |
| `PREVIEW_OPENING` | *dry*: the tile with this title shown as opening, nothing started |
| `PREVIEW_CAST` | *dry*: a phone casting this query |
| `PREVIEW_TV` | As though a TV were connected (`off`: and turned off; a path: a file that says `off` or not, to turn it off and on); it is never spoken to |
| `PREVIEW_SLEEP` | *dry*: the sleep timer running with this many seconds left |
| `PREVIEW_PANIC` | *dry*: a crash this many seconds in, `0` at once |

| Input | Action |
|---|---|
| D-pad, left stick, arrow keys | Move |
| A, Enter | Open |
| B, Escape, Backspace | Back |
| Home button | Back here, except while Steam is in front: then it is Steam's. Here, quick settings |
| Select + Start together | Back here from anywhere, Steam included; things keep running, and a video waits, paused. Here already: out of any page, to the start of the Home row |
| X on a running tile | Close that game, app or video |
| X on an app that is not open | Its place on the Home row: first, off it, or on it (from All apps) |
| X on a show, movie or episode | Mark it watched or not, or start it over next time |
| Y on a show or movie | Its details page: overview, play or resume, seasons and episodes |
| LB / RB, Page Up / Page Down | A bigger step: five tiles along a shelf, a screenful of a search page, the season before or after on a show's page, the section or tab in Settings and Downloads, a minute in a video |
| B on the shelves | The start of the shelf, then the first shelf |
| Start (menu button), / | Search the shelf you are on: Search Games on the game shelves, Search Shows on Shows, all of Jellyfin on its short lists, All apps on the Home row. On a search page: type |
| Select + home button | Quick settings over anything: a game, Big Picture, a video |
| Select + d-pad up / down | The volume, anywhere |
| Select + Y | Open the on-screen keyboard over any app or game (not in Big Picture, which has its own) |
| Select + B | The controller becomes a mouse over anything on screen, Big Picture included (see below) |
| Left stick, in the browser, Discord, a launcher or another app in a window | Move the pointer (faster the further it is pushed, and faster still when held all the way) |
| A, there | Click (held, it drags) |
| X, there | Right click |
| Right stick, there | Scroll |
| B, there | Back a page; in a launcher or another app, Escape (out of a dialog) |
| LB / RB, there | Previous / next tab |
| Y, in the browser | Show or hide the tabs and the address bar |
| Ctrl+Q | Quit |

Over a game or app, holding Select takes the controller for the home screen
until Select is let go of, so the B, Y, Start, home button, up or down of a
Select chord never reaches the game (a B that closes the inventory, say). Select itself still
reaches it, and so does anything else pressed with Select held (Select + X,
Steam's keyboard) or a stick pushed: the controller is given back at once.

Hints on screen draw the buttons as an Xbox controller's, with A, B, X and Y
in their own colours. `src/icons.rs` holds those glyphs and the line icons, for
any screen to use.

The on-screen keyboard has ES-DE's layout: digits, then qwerty, asdf and
zxcv rows with every US symbol, a Delete key, a tall OK key, an Alt key, and
Shift, Space, Clear and Cancel along the bottom. Left and right wrap around a
row (a held direction stops at the end instead). Its first eight buttons are
ES-DE's; the rest are on buttons ES-DE leaves free:

| Button | On the keyboard |
| --- | --- |
| D-pad, left stick | Move between keys (repeats when held) |
| A | Press the key |
| B | Put the keyboard away |
| LB | Backspace (repeats when held) |
| RB | Space |
| LT | Shift on or off |
| RT | Accents and symbols (Alt) on or off; search page only |
| X / Y | Next / previous field (Tab / Shift+Tab); not on the search page |
| Right stick | Move the text cursor (arrow keys); on the search page, down goes to the results |
| Start | Enter, keeping the keyboard up |
| Right stick click | Move the keyboard to the top or bottom of the screen; not on the search page |
| Select + Y, Home button | Put the keyboard away |
| Select + B | Put the keyboard away and make the controller a mouse |

OK presses Enter and puts the keyboard away, Cancel just puts it away, and
Clear empties the text box (Ctrl+A, then Backspace). Other apps are typed into
through a virtual US keyboard, which has no keys for accents, so Alt only
works on the search page, where the keyboard edits the field directly. There,
OK and Start go to the results. Over the home screen itself OK just puts the
keyboard away.

In a Steam game, picking a text box can bring up Steam's own keyboard. It
typed nothing into a Proton game here (Big Walk): put it away and use
Select + Y instead, which types through a virtual keyboard, as a real one
would. Big Picture keeps its own keyboard.

Game launchers made for a mouse (Prism Launcher, Modrinth, MultiMC, Lutris,
Heroic, Bottles: `MOUSE_APPS` in `src/windows.rs`) open full screen with the
browser's pointer already on, and it goes as the game's own window comes
forward, whose game reads the controller itself. The pointer is on over any
other ordinary app too (a file manager, a drawing program): one whose desktop
file does not call it a game, while its window is not full screen. A full
screen one (Kodi) was made for a TV, or is showing a video.

Select + B makes the controller a mouse over whatever else is on screen, for
the odd window that only takes one. The pointer is the browser's, with its cursor
drawn on top, and the controller is grabbed as for the keyboard, so its
presses reach only the mouse. The grab waits until every button is let go,
so the Select + B that turns the mouse on still reaches the app underneath,
as Select + Y does; the mouse moves and clicks only once the grab is in:

| Button | As a mouse |
| --- | --- |
| Left stick | Move the pointer |
| A | Left click (held, it drags) |
| B | Right click |
| Right stick | Scroll |
| Select + B, Home button | Stop being a mouse |
| Select + Start | Stop, and back to the home screen |
| Select + Y | Stop, and open the on-screen keyboard in its place (not in Big Picture) |

The mouse and the keyboard never share the controller: opening either puts
the other away. A controller that goes away (switched off, asleep) ends the
mouse, as does the home screen restarting, and an update does not restart it
while the mouse is on.

### A mouse

A mouse plugged in, the trackpad of a keyboard or a phone's (below) works on
the home screen and all its pages. A click on anything the focus can go to is
A on it: a tile, a row, a button, a season. Where a row has a value between
arrows, the first click goes to it and the arrows change it; a slider goes
where it is clicked or dragged. What the buttons do is said along the bottom,
and can be clicked there too. The right button is X on a picture (its menu)
and B anywhere else, a click beside a panel closes it, and the wheel goes
along a row of pictures or up and down a list. The first press of a button, or
a key, puts the pointer away. Quick settings takes clicks over a video or an
app as well, but not over a game, which may have taken hold of the mouse.

The TV's session draws no pointer until a mouse is moved. The home screen
watches for that (`src/plugged.rs`) and has the session draw one, whatever is in
front but a game, until fifteen seconds after it was last moved. The session
does it with `console-mode pointer-shown` and `pointer-hidden`; one without
them has no pointer there.

### A keyboard

A keyboard plugged in works everywhere a controller does: arrows, Enter as A,
Escape or Backspace as B, `X` and `Y` as themselves, `/` as Start, Page Up and
Page Down as LB and RB. Over a video Space pauses, and mpv
keeps no keys of its own.

These keys mean the same whatever is in front, a game included, since the home
screen reads them from the keyboard itself (`src/plugged.rs`):

- **Volume up, volume down and mute**, with the level shown.
- **The Windows key** on its own, or a Home key: what the controller's home
  button does. On the desktop it opens the apps menu.
- **Play/pause**, for a movie or an episode, also one in the corner.

### A phone as a controller

Settings > Controllers > **Use a phone as a controller** shows a code. The
phone's camera opens it as a page in its browser, on the same Wi-Fi, with
nothing to install:

- **Upright** it is a remote: a d-pad with OK, Back, Home, Menu (X), Details
  (Y), Start, the volume and quick settings (the two-button shortcuts, on one
  button each). Letters typed in its text box appear on the TV as they are
  typed, in whatever has the keyboard there; accents are left off. **Mouse**
  makes the d-pad a trackpad, for the desktop, the browser and launchers made
  for a mouse: slide, tap to click, two fingers to scroll or tap to
  right-click, and hold, then slide, to drag.
- **On its side** it is a gamepad, with both sticks (tap one twice, holding
  the second, to press it in), the triggers and eight-way d-pad. **Gamepad** turns
  the pad instead, for a phone whose own turning is locked.

Each phone, up to four, is an Xbox controller of its own, so a game sees one
more player. The TV says so the first time a phone joins. One that locks or
loses the Wi-Fi lets go of what it held, and has two minutes to come back to
the same controller.

The code has a long random key in it, kept in
`~/.local/state/molcajete/phones`. A phone that scanned it can come back any
day, as a paired controller can, and wakes the TV as one does. **Forget every
phone** makes a new key, and the old links stop working. The page and what it
sends are plain HTTP on TCP port 56790, the port casting uses: anyone who can
read the network's traffic could take the key from it, so this is for a
network you trust.

## YouTube

The **YouTube** tile opens YouTube's own TV app (youtube.com/tv), the one
smart TVs and consoles run: Home with your recommended videos (go back to it
to refresh), subscriptions, search with its own on-screen keyboard, and
casting from your phone. It runs in Chrome, full screen, in a profile of its
own (`~/.local/share/molcajete/youtube`), so it stays signed in and never
mixes with the Browser tile's tabs. Chrome tells YouTube it is a 4K TV: it
has a real TV's user agent (YouTube's own TV browser, Cobalt, on a Sony
BRAVIA), decodes video on the Intel GPU when there is one, and answers the
player's questions about frame rate and resolution as a TV does. Without the
user agent youtube.com/tv sends it to the desktop site, or sends blurry
thumbnails; without the rest the player stops at 720p30. Videos play up to
2160p60, in SDR.

Decoding on the Intel GPU also makes Chrome draw there, and handing an Intel
buffer straight to the NVIDIA card's screen crashed its driver in the kernel
and froze the TV. So Chrome uses the Intel GPU only when the compositor runs
with `WLR_SCENE_DISABLE_DIRECT_SCANOUT=1` (read from labwc's own environment,
found through the Wayland socket); without it Chrome draws on the NVIDIA card
and the player stops lower, as on a machine with no Intel GPU, and the session
log says why.

To sign in, choose Sign in in YouTube's menu: it shows a code and a QR code
for yt.be/activate, which you open on your phone. That is Google's own sign-in
for TVs, so a Premium account plays without ads, as on any TV.

While YouTube is in front the controller is its remote:

| Button | In YouTube |
|---|---|
| D-pad, left stick | Move (repeats when held) |
| A | Select |
| B | Back (Escape) |
| X | Play or pause |
| Y | The video in the corner, over the home screen (below) |
| Home button, Select + Start | Back to the home screen; YouTube keeps playing in the background |
| Select + Y | The on-screen keyboard (YouTube's search has its own, too) |

A TV remote that is a keyboard underneath, as most PC and Bluetooth remotes
are, works in it directly: arrows, Enter and Back.

**In the corner:** Y shrinks the video to a small picture on the right, below
the clock, and comes back to the home screen; it plays on there over
everything, games included, and takes no presses. Quick settings has the same
as a row (**YouTube in the corner**), to bring it up or put it away without
leaving a game. Going back to YouTube puts the video back in it. It is
Chrome's own picture in picture, which only a script in the page can start:
YouTube's helper listens on a socket beside the display's for the home
screen's word. One started from a page in the browser sits in the same place.
The session places the window (labwc's window rules), so without
`console-mode` (see [The desktop](#the-desktop)) there is none of this.

### Casting from a phone

Two ways, both YouTube's own:

- **Link with TV code:** in YouTube on the TV, Settings > Link with TV code;
  on the phone, YouTube's Settings > Watch on TV > Enter TV code. After that
  the phone's cast button lists this TV whenever YouTube is open on it. This
  goes through YouTube's servers, so it needs nothing more on this machine.
- **Found on the network:** the home screen also answers the YouTube app's
  search for TVs on the same Wi-Fi (DIAL, the protocol smart TVs use), under
  the machine's host name (`MOLCAJETE_DIAL_NAME` gives it another). Casting
  then opens YouTube on the TV even when it was not open, in front of
  whatever was showing. The firewall has to let in UDP port 1900 (SSDP) and
  TCP port 56790. `MOLCAJETE_DIAL=0` turns this off; a test copy only runs it
  when `MOLCAJETE_DIAL_PORT` gives it a port of its own.

This is not Google Cast: a Chromecast's own protocol only works on devices
Google has certified, so apps other than YouTube will not list this machine.

## The browser

The **Browser** tile opens Chrome full screen, half again as big as the rest
of the session (`--force-device-scale-factor=1.5`). Chrome multiplies that by
the screen's scale, so it follows Settings > Picture > Scale: at 4K with
scale 2, pages are laid out 1280 pixels wide, a comfortable size from the
sofa, and still drawn at the screen's full sharpness. Choosing 1080p with
scale 1 in Settings > Picture lays pages out the same size with a quarter of
the pixels to draw.

While Chrome is in front, the controller is a pointer (see the table above).
It reaches the compositor through the wlr virtual-pointer protocol, so a test
copy in a hidden session only moves its own pointer. The session's cursor
theme is invisible (but for [a mouse](#a-mouse)), so the home screen draws the
pointer itself: an arrow
on a see-through layer that lets every click through, and that fades a few
seconds after the pointer stops. To type into a page, click the text box and
open the on-screen keyboard with Select + Y. Y leaves full screen to show
Chrome's tabs and address bar (click the address bar, then Select + Y to type
an address), and Y again goes back. The first time the browser opens, a card
lists these controls. Anything else that comes forward (the home screen,
Steam, a video, or quick settings over the page) turns the pointer off. `MOLCAJETE_DEBUG=1` logs where the
pointer goes and every click, and in a test copy `MOLCAJETE_PREVIEW_PAD`
names a pipe that takes made-up pad events (`axis LeftStickX 0.8`,
`press South`, `release South`) in place of the real controllers.

## The desktop

The **Desktop** tile turns the same session into a desktop, for what tiles
are no use for: windows with title bars to move, resize, minimise and close,
an arrow pointer, and a bar along the bottom. Nothing is closed on the way
there or back, so a download, a call or a paused game carries on. The
controller is the pointer (the browser's controls above) over anything but a
game, or a video of the home screen's, which it drives as on the TV; a mouse
and keyboard work as on any desktop. The bar has:

- **TV**, back to the home screen, as Select + Start and the home button are;
- **Apps**, every app on the machine, terminals and settings panels included:
  type to find one, Enter or a click to start it. The bar says it is opening
  until its window shows, and a notice says so if it never started;
- a button for each open window: a click brings it forward, or puts it away
  if it is in front; the cross on it, or a click with the middle button,
  closes it;
- the on-screen keyboard, whose keys can be clicked; the volume (a click
  mutes, scrolling changes it); the network and the clock.

Behind the windows is `~/.config/molcajete/wallpaper.jpg` (or `.png`,
`.webp`), else the picture of what was last watched or played, dimmed. Games,
videos and Big Picture stay full screen there, put away until their button
on the bar is clicked. Back on the TV, apps are full screen again and lose their
title bars.

The windows are the compositor's own: the session's `console-mode tv` and
`console-mode desktop` switch its settings (labwc's title bars and pointer),
and there is no Desktop tile without that program and `MOLCAJETE_CURSORS`.

## Discord

The **Discord** tile opens Discord's web app (discord.com/app), for voice
chat with a headset from the sofa. Sign in once with Discord's own page:
type with the on-screen keyboard, or scan its QR code with Discord on your
phone. It runs in Chrome in a profile of its own
(`~/.local/share/molcajete/discord`), so it stays signed in and never mixes
with the Browser tile's tabs, and in a window of its own
(`molcajete-discord`). It is the same size as the browser and is kept full
screen the same way.

While Discord is in front the controller is the browser's pointer (see the
table above): left stick to move, A to click, right stick to scroll,
Select + Y for the on-screen keyboard. Y does nothing here, since Discord
stays in full screen. Home goes back to the home screen and leaves Discord running,
so a call stays connected through a game or a video; choosing the tile
again brings the same window back, and X on its tile closes it.

Discord is allowed the microphone in that profile before Chrome starts, so
there is no permission bubble to hit with the pointer: the home screen
writes the "Allow" Chrome itself would save into the profile's
preferences, for discord.com alone. The mic and headset it uses are the
ones chosen in quick settings. Chrome is also told not to slow the page
down while something else covers it, as Discord's desktop app does.

While Discord is in a call, whoever talks is shown in the top left corner
over a game, a video or an app: their picture with a green ring, and their
name, gone again a moment after they stop. Quick settings (**Discord call**)
changes that to everyone in the call, dimmed until they talk and with a mark
on whoever is muted, or to nothing; the choice is kept. Discord gives games
this only through its desktop app, so it is read from the web app's own
state in this Chrome: the helper that starts it (`molcajete --discord`)
stays with it, puts `discord/voice.js` in its page over a private pipe, and
passes on what that sees to the home screen. It only reads, and nothing
leaves the machine; pictures come from Discord's own server and are kept
in `~/.cache/molcajete/discord`. If Discord changes its app so the script no
longer finds its way about, the list stays empty and nothing else changes.

A message is shown as a notice in the top right, over a game too, when
Discord is set to say so (its own settings, Notifications, **Enable Desktop
Notifications**): discord.com is allowed to in this profile, unless it has
been blocked there. The same goes for every app (a finished download in the
browser, a site that was allowed to notify): the home screen is the session's
notification service (`org.freedesktop.Notifications`), as part of a desktop
would be. Without one Chrome draws windows of its own in the middle of the
screen. They come one after the other, in plain words and without a sound of
ours, never over a video, and not on a screen resting with nobody there.
Settings, Picture has a switch for them (**Messages from apps**).

## Updates

Every push to `main` is built by CI. On the machine it was written for, a
timer checks GitHub once a minute, downloads a new build as soon as CI has
published it, and the home screen restarts into it the next time it is in
front and idle: once four seconds have passed since it was last used (a
held direction counts) or came back to the front, not while something it
launched is still coming up (for up to a minute), and not while the
on-screen keyboard or a Jellyfin sign-in code is up, nor while a video is open or its last position
is still being reported, nor while the sleep timer runs or waits for a
video to stop, nor while work started here is still under way after its
page closed (another version being swapped in, files going in or out of
the trash, a download being stopped, something streamed starting; up to
ten minutes each). Quick settings, Settings, the Downloads page, a details page
and a search hold it back too, but only for ten minutes after they were last
touched: left open on an idle TV, they do not keep updates away. A notice in the top right says what is happening; the
restart lets any notice stay up three seconds first. The NixOS
side is in
[`system/features/molcajete-update`](https://github.com/Shlok-Bhakta/nixos-config/tree/main/system/features/molcajete-update).
The home screen only reads the status file the updater writes
(`~/.local/state/molcajete/update`), so any updater can drive it.

## Use it as the session on NixOS

Add the flake as an input and start `molcajete` from a small Wayland
compositor such as labwc, in place of a desktop. The machine it was written
for does this in
[`system/features/console-session`](https://github.com/Shlok-Bhakta/nixos-config/tree/main/system/features/console-session).

## How it is built

- **Rust**, with [GPUI](https://www.gpui.rs/) (the UI framework from the Zed
  editor) for layout, text and drawing. GPUI is taken from Zed's repository at
  a pinned commit, because the overlay window type the in-game menu needs is
  not in the crates.io release yet.
- **gilrs** reads controllers. GPUI itself only knows keyboards and pointers.
- No web view and no Electron.

How the parts fit together (the folders, threads, how a press travels, how
the home screen tracks what is in front, and deploys) is in
[ARCHITECTURE.md](ARCHITECTURE.md).

## Rules for the screen

These exist to protect an OLED panel and apply to every screen that gets added:

- Everything drifts. Nothing bright stays on the same pixels.
- Nothing bright is thicker than a thin line unless it is a picture. Focus is
  a ring, never a filled block.
- Black is true black, so those pixels are off.

## Licence

MIT. The bundled Patrick Hand font is under the SIL Open Font License; see
`assets/fonts/OFL.txt`. The interface sounds are generated in code.
The controller button glyphs in `assets/glyphs` are from Kenney's
[Input Prompts](https://kenney.nl/assets/input-prompts) (CC0, www.kenney.nl).
The line icons in `assets/icons` are from [Lucide](https://lucide.dev)
(ISC, © Lucide Contributors, portions © Cole Bemis as part of Feather; see
`assets/icons/LICENSE`).
The on-screen keyboard's layout, layers and controller map are ported from
[ES-DE](https://gitlab.com/es-de/emulationstation-de)'s
`GuiTextEditKeyboardPopup` (MIT, © 2014 Alec Lofquist, © 2020-2024 Leon
Styhre, © 2024-2026 Northwestern Software AB).
