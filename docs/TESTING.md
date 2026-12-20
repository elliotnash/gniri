# Testing

```
cargo test --workspace          # logic, theme values, backends; no display needed
cargo xtask diff quick-settings # looks: gniri against the GNOME reference
cargo xtask check               # behaviour: gniri driven in a live session
cargo xtask check overview      # one part of it (see "What the checks cover")
cargo xtask report              # diff every component, write an HTML page
cargo xtask --headless check    # any of these, with nothing on the screen
```

`diff`, `check` and `report` run gniri inside a nested niri window, so they
need a running Wayland session with the screen unlocked (a locked screen
stalls nested niri completely). You can keep working in other windows. They
also need ImageMagick (`magick`); `check` uses `wlrctl` for pointer input,
`wtype` for keys and `wl-mirror` to share the screen, and skips those checks
without them.

With `--headless`, before or after the command, the nested window goes
into a headless mutter that xtask starts and stops around the run, and
nothing appears on the screen. mutter's virtual monitor is the reference
screen (2240x1400 at scale 1.25), so the nested output has the size and
scale it has in a window and the comparisons come out the same. A headless
host never locks or blanks, so the run does not wait on the screen either.
It needs `mutter` and `dbus-daemon`; its log is
`target/visual/logs/host-mutter.log`.

Every run uses `tests/visual/scenes/config.toml`, never your own config, a
private D-Bus session bus, and a fixture in place of the system: no click in
a test turns your Wi-Fi off. It also runs in American English whatever your
own language is, since that is what the reference was captured in.

Every session also has an `XDG_RUNTIME_DIR` of its own,
`gniri-test-<pid>-<n>` inside yours, so that the portals started on its bus
leave yours, and with them your Flatpak applications, alone. It is removed
when the session ends; one left by a run that was killed goes with the next
run. Its state file (`XDG_STATE_HOME`) is in there too: a shell without a
fixture writes one. So is the first of its `XDG_DATA_DIRS`, an empty
directory for a check to install applications in; yours come after it. So
is the Claude Code directory gniri reads (`GNIRI_CLAUDE_DIR`), empty, so the
sessions you have running don't show; set `GNIRI_CLAUDE_DIR` yourself to
show some. Your sound server stays within the session's reach. To run something
in a session by hand, give it both the `XDG_RUNTIME_DIR` and the
`WAYLAND_DISPLAY` that `cargo xtask nest` prints.

Without `--headless` a run needs the screen unlocked. Behind GNOME's lock
screen a nested session stalls, and the harness refuses to start; behind
gniri's own it goes on slowly, the harness says so and waits five times
as long for everything, and what depends on the nested output's size (the
comparisons with the reference) is not to be trusted.

The session around it can be GNOME's or niri's own (with gniri as its
shell or without). Under niri the harness takes the nested session's
window out of the columns and sizes it itself, since niri would make it
as wide as a column and as high as the screen.

## Backends

`cargo test` also runs the backends against stand-ins for the system, and
skips each of these with a note when its tools are not installed:

- **UPower, NetworkManager, BlueZ**: python-dbusmock (`python3-dbusmock`) on
  a private bus (`crates/services/tests/*_bus.rs`).
- **The two agents** (for Wi-Fi passwords and for Bluetooth pairing): the
  test itself owns NetworkManager's or BlueZ's name on a private bus and
  asks the agent what the service would
  (`crates/services/tests/network_agent_bus.rs`, `bluetooth_agent_bus.rs`).
  Needs only `dbus-daemon`.
- **Sound**: a private PipeWire with null devices
  (`crates/services/tests/audio_server.rs`); your own sound server is not
  touched.
- **Notifications**: gniri's own server on a private bus, talked to with
  `notify-send` and with plain bus calls
  (`crates/services/tests/notifications_bus.rs`). Needs only `dbus-daemon`.
- **Media players**: a bare python-dbusmock object standing in for a player,
  and one the test serves itself, which needs only `dbus-daemon`
  (`crates/services/tests/mpris_bus.rs`).
- **Lyrics**: a web server in the test stands in for the providers
  (`crates/services/tests/lyrics_web.rs`). A scene has its own lyrics and asks
  nobody. `cargo run -p gniri-services --example watch -- lyrics ARTIST TITLE
  SECONDS` asks the real ones.
- **The session**: python-dbusmock's logind and a stand-in for the screen
  locker (`crates/services/tests/session_bus.rs`): locking on request,
  sleep waiting for the lock, a locker that dies.
- **The polkit agent**: a bare python-dbusmock object standing in for
  polkit and a shell script for its helper
  (`crates/services/tests/polkit_bus.rs`).

- **Calendar events**: the test itself owns GNOME Shell's calendar
  server's name on a private bus and answers as it does
  (`crates/services/tests/events_bus.rs`). Needs only `dbus-daemon`.

- **Search providers**: a bare python-dbusmock object standing in for an
  application that answers searches, with its key file and desktop entry
  in a directory of the test's own
  (`crates/services/tests/search_bus.rs`).

- **Caffeine**: the test itself owns `org.freedesktop.ScreenSaver`, as niri
  does, and reads what it is asked to hold off
  (`crates/services/tests/caffeine_bus.rs`). Needs only `dbus-daemon`.

- **App indicators**: gniri's own StatusNotifierWatcher on a private bus,
  with items the test itself serves as Electron and libappindicator would,
  a DBusMenu, and another program's watcher that gniri follows and then
  takes over from (`crates/services/tests/tray_bus.rs`). Needs only
  `dbus-daemon`.

One test asks the system's real PAM, with a wrong password, and so only
runs on request: `cargo test -p gniri-services -- --ignored real_pam`.

To see what a backend reports from the real system, without changing
anything: `cargo run -p gniri-services --example watch -- power` (or
`network`, `bluetooth`, `brightness`, `audio`, `rfkill`, `mpris`,
`session`, `idle`, `apps`, `events`, `tray`, `caffeine`). `tray` is the watcher while it
runs, where nothing else is: the indicators of running applications register
with it. `events` asks the calendar server
for the next thirty days, which starts it and Evolution Data Server. `-- search calc` asks the installed search
providers for "calc", which starts them, as GNOME Shell's search does.

## What is compared

| Tier | What | Where |
|---|---|---|
| 0 | Theme values against GNOME's computed styles | `crates/theme/tests/` |
| 1 | Each widget's box against its GNOME actor's | `xtask diff` |
| 2 | Pixels over flat wallpapers, text excluded | `xtask diff` |
| 3 | Low-passed pixels over the real wallpaper | `xtask diff` |

The pass marks are in `tests/visual/thresholds.toml`.

The reference is GNOME Shell as it was captured, which gniri was built to match.
The comparison stays because it catches changes nobody meant to make, not to
hold gniri to GNOME's look.

The reference is in `tests/visual/reference/gnome-51.1/`: `metrics/` holds
actor trees with their boxes and computed styles, `shots/` the matching
screenshot crops, both cut from a capture of the running GNOME Shell by
`tools/gnome-ref/`. The capture needs GNOME's unsafe mode and is only redone
when GNOME is upgraded.

The nested output is 1280x800 at scale 1.25; the reference screen is
1792x1120 at the same scale. Nothing is resized. Each component has a root
(the panel, a menu, the display): boxes and pixels are compared relative to
it, where it sits is compared as its distance from the screen edges it is
attached to, and for the real wallpaper the nested output is given the part
of the wallpaper that lies under it on the reference screen.

GNOME snaps every box to whole physical pixels; GTK antialiases an edge
where it falls. So in tier 2 a pixel only counts as different if it is
outside the range of colours the other picture has within one pixel of it.
A wrong colour, a missing line or an edge two pixels out still counts.

Screenshot runs start gniri with `--no-pointer`: your pointer passing over
the nested window must not show up as a hovered button.

`cargo xtask check` ends with a session that has no fixture, in which gniri
serves notifications on the nested session's own bus and `notify-send` is
run as any application would run it. That session reads the state of the
real system (battery, network) but changes nothing.

### Going another way than GNOME

A change that makes something look different from GNOME on purpose also changes
what it is compared with, in the same commit:

- **A box:** give its pair a `tolerance_px` in `tests/visual/map/`, or remove
  the pair.
- **Pixels:** give the region a `real_rmse_percent` or the map a
  `flat_differing_percent`, or remove the region.
- **A theme value:** change the test in `crates/theme/tests/`.
- **A text:** one that is gniri's own goes into `OWN` in
  `crates/xtask/src/main.rs`. It stays English, as gniri has no translations of
  its own.

Say why beside it, and record the difference in `docs/FIDELITY.md`. Leave
`thresholds.toml` alone: it counts for every part. Once a part has little left
in common with GNOME's, remove its map and keep its scene and checks.

### What depends on the size of the screen

GNOME decides some things by the height of the screen: how large the
dash's icons are, how many icons a page of the app grid holds and at what
size, how far apart the overview's parts are. The nested output is lower
than the reference screen, so there GNOME's own rules give another
answer than the capture shows: 48px icons in the dash, 64px in the grid.

Those rules are plain arithmetic (`crates/shell/src/overview/layout.rs`)
and are tested as such, against the boxes of GNOME's own actors: every
icon of the captured app grid is where the arithmetic puts it
(`metrics/app-grid.json`, which is only measured and has no pictures).
What does not depend on the screen is compared as everything else is:

- the dash, with its icon size pinned in the test configuration to the
  64px the capture has;
- an application's tile, among the search results, where GNOME never
  makes it smaller;
- the page dots and the arrow of the app grid, and the lists of search
  results. A map says `placement = false` for these: their distance from
  the screen edges is not compared, and for the real-wallpaper tier the
  nested output is given the wallpaper that lies behind GNOME's.

The applications in these scenes are the scenes' own, and so is what a
search finds: under a fixture no desktop entry is read and nothing is
asked over D-Bus. The reference has the user's applications blacked out,
icons and names: an extract says `apps`, and the comparison skips those
boxes while still comparing where they are. A scene opens a window of an
application with `window = { color = "…", app-id = "…" }`.

The test session uses a smaller overview zoom than `data/niri/gniri.kdl`
sets (`tests/visual/niri/test.kdl` says why).

Any scene can be looked at in the light style, which GNOME was never
captured in: `cargo xtask shot look --scene quick-settings --light
--wallpaper '#808080'`.

Some scenes have no GNOME capture to compare with and exist to be looked
at: `cargo xtask shot look --scene date-menu-media --wallpaper '#808080'`
(a media player's card), `media` (what is playing, beside the clock),
`date-menu-group` (an opened group), `date-menu-long` (more notifications
than fit),
`date-menu-empty`, `quick-settings-busy`, `quick-settings-vpn` (the same
with the VPN menu open), `end-session` (the dialog that
asks before powering off), `wifi-password` (the one that asks for a
network's password), `bluetooth-pairing` (a number to compare),
`app-grid-folders` and `app-folder` (a folder's dialog open),
`date-menu-events` (a calendar with events, and world clocks),
`search-long` (the overview's search with more than fits), `tray`
(applications' indicators, some in the overflow), `claude` (Claude Code's
sessions in every state, and the card for a question), `claude-menu` (the
same with the menu open), `claude-search` (the quick search finding
sessions), `claude-screens` (sessions on screens to the left and right),
`claude-desktop` and `claude-desktop-menu` (a session driving
the desktop, and the menu opened from its pill), and the
quick search, which GNOME does not have: `quick-search` (a search with
every kind of section), `quick-search-calculation` (a calculation's
card) and `quick-search-recent` (nothing typed).

A scene that `extends` another adds to its fixture service by service:
`[fixture.apps.layout]` keeps the base scene's installed applications. A
scene's applications are in name order unless it gives an arrangement;
the real shell starts from GNOME's.

### Watching things move

A scene's shell shows the end of every animation at once, so that a
screenshot never catches one half way. A fixture with `animations = true`
lets them run: the `motion` scene is the date menu's with that, for
`cargo xtask nest --scene motion` and screenshots taken in a quick
succession (`niri msg action screenshot-screen`).

A nested niri draws only when its host shows its window: behind the host's
lock screen, or with its screens off, every animation stands still until
something asks for a frame. A headless host always draws:
`cargo xtask --headless nest --scene motion`, then screenshots with the
`NIRI_SOCKET` it prints.

### Lock screen and dialogs

The lock screen and the polkit agent are processes of their own. A scene
starts one with a `spawn` step, with the scene's fixture; the process then
answers `dump-tree` and `sync` on a socket of its own, and the harness
reads its widgets along with the shell's. A scene's lock screen takes the
scene's password and never asks PAM; a scene's agent shows the scene's
request and never talks to polkit. Only a debug build accepts a fixture
for the lock screen. The lock screen asks the shell for the notifications
to list, so a scene's lists the scene's (`lock-notifications`, with a media
player's card, for looking at).

niri takes no screenshot of a locked session. So the scenes that are
compared with GNOME (`lock`, `lock-prompt`) show a preview: the same
widgets on an ordinary surface, nothing locked. `cargo xtask check lock`
locks the nested session for real and goes by the widget dump and a
virtual keyboard: a wrong password, the right one, the desktop back.

GNOME's own lock screen was only captured over the real wallpaper, so
`lock-clock` and `lock-prompt` have no flat-wallpaper tier. The user's
name and picture are blacked out of the committed references.

### What the checks cover

`cargo xtask check` runs these parts, each in a session of its own; a
part's name after `check` runs that one alone.

| Part | What it drives |
|---|---|
| `panel` | Workspace dots, the overview's look, fullscreen, with real services |
| `overview` | The dash, the app grid, the search and its keys; leaves `search-scrolled.png` (a long search scrolled to the selection) |
| `quick-settings` | The menu, its toggles and sliders, the on-screen display |
| `vpn` | The VPN toggle, its menu of switches, its indicator in the bar |
| `caffeine` | The Caffeine toggle, its menu and timer, its command, fullscreen windows; then niri's own idle time held off, and a timer going on after a restart |
| `notifications` | Banners, the list, do not disturb, sounds |
| `calendar` | The date menu's events and world clocks |
| `notifications-bus` | The same over D-Bus, with `notify-send` |
| `session` | The end-session dialog, what idleness does, a notification waking the screens |
| `lock` | The lock screen, locking the nested session for real, and the notifications it lists |
| `polkit` | The authentication dialog, over an open menu |
| `agents` | The Wi-Fi password and Bluetooth pairing dialogs, a dialog over a menu and over another |
| `config` | The config file changing under a running shell |
| `outputs` | Outputs going and coming back, and one changing its scale |
| `folders` | App folders, and dragging icons in the grid, a folder and the dash |
| `app-menus` | The menus of the applications' icons: what they hold, where they open, what choosing does, that their lines do not light up under the pointer |
| `tray` | The applications' indicators in the bar: what shows where, what each click asks of an application, their menus and the overflow's, tooltips |
| `media` | What is playing, beside the clock: what shows, its buttons, the words changing as the song goes on, the lyrics asked for, coming and going, its settings |
| `claude` | The Claude indicator, the workspace dots and arrows that say where a session wants you and what a click on each does, the windows marked urgent, its card and its menu: answering questions and permission prompts with keys and clicks, the card's keyboard, the sessions by what they need, the plan's limits, replying, going to a session; finding, resuming and starting sessions from the quick search; the computer-use pill and taking the desktop back |
| `quick-search` | The quick search: what it finds, its keys, what Enter does, the paths it opens, its filters and menus, the overview's text carried over |
| `installing` | Applications installed, changed and removed while gniri runs, without the overview having been opened; an icon that arrives after its application |
| `language` | gniri in German: GNOME's translations, dates, sentences with numbers |

`language` asks gettext what each text should read and compares, so it
checks that GNOME's translations are found and not what they say; it is
skipped where GNOME Shell's German catalog or the German locale is not
installed. A unit test beside it (`cargo test -p xtask`) reads every text
gniri asks a translation for out of the source and looks for it in GNOME's
installed catalogs: a text that is a character off would never be
translated, and nobody reading English would see why.

`folders` drags with a pointer of the harness's own
(`crates/xtask/src/pointer.rs`, a client of the nested compositor's
virtual pointer), since `wlrctl` can click but not hold a button down. It
leaves two pictures of drags under way, `target/visual/drag-room.png` and
`drag-folder-preview.png`, to look at.

`app-menus` uses the same pointer, which has a second button, with the
`app-menu` scene's applications: one with actions of its own, one that
says it has a single window, and one the scene has on the session bus
with a quit action and no new window. It leaves `dash.png`, `grid.png`
and `search.png` under `target/visual/app-menus/`, each with a menu
open, and `dash-separator.png`, the dash's menu with the pointer on its
last line. What a running application offers on the bus is asked by a backend
of its own, whose test (`crates/services/tests/app_actions_bus.rs`) has
python-dbusmock objects stand in for applications and GNOME Software.

`tray` uses the same pointer, with its middle button too, on the `tray`
scene's indicators, which the fixture invents: no application is behind
them, and what a click asked for is read back from the command log. It
leaves `bar.png`, `menu.png` (a submenu unfolded), `overflow.png` and
`tooltip.png` under `target/visual/tray/`. The backend is checked on a
private bus by `crates/services/tests/tray_bus.rs`, with stand-ins for
an Electron application, a libappindicator one and another watcher.

`media` uses the same pointer on the `media` scene's player, whose song stands
still until `gniri msg debug media playing`; `--at 30` goes to a second of it.
It leaves `hover.png` under `target/visual/media/`. The `media-motion` scene is
the same with animations, for watching.

`claude` uses the same pointer and types with `wtype`, and is skipped
without it. Its sessions are the `claude` scene's; what the menu asked of
Claude Code is read back from the command log. Windows with the sessions'
titles stand in for their terminals; the test niri config opens them
without the focus, as looking at one marks its session seen. It leaves
`dots.png` (the dots marked), `card.png` (a question), `card-several.png`
(a question with several answers marked) and `reply.png` (a session's
answer unfolded with a reply typed) under `target/visual/claude/`. A second
session, from the `claude-screens` scene, checks the arrows to other
screens, the room they get, the highlight under the pointer and clicks on
the dots, and leaves `arrows.png` and three `hover-*.png`; a third, from
the `claude-desktop` scene, checks the computer-use pill.
The service is checked against stand-ins for the hook and the plugin by
the tests of `crates/services/src/claude/backend.rs`.

`quick-search` types with `wtype` and is skipped without it; its clicks
need `wlrctl`. It leaves `scrolled.png` (the results faded where they
scroll on), `section-menu.png`, `help.png`, `path.png`,
`path-missing.png`, `tooltip-help.png` and `tooltip.png` under
`target/visual/quick-search/`. A search's menu opens on the stage over
the quick search, and niri gives the keyboard to the older of two
exclusive surfaces, so the quick search lets go of the keyboard while the
menu is open; the part checks, by the dump's `keyboard`, that the menu
has it and that the quick search has it back once it closes. A dialog
over the quick search, or over a menu, takes the keyboard the same way
(docs/DECISIONS.md, "A dialog over a menu"): `quick-search`, `agents` and
`polkit` check that it has it, from the shell or from the polkit agent,
and that what was under it has it back once it closes.

A click on a surface that was only just mapped goes to whatever is
behind it until the compositor has the surface under the pointer. The
checks wait for the widget to show the pointer on it before they click
(`click_on`, and `choose` in `app-menus`).

The network agent's bus test (`crates/services/tests/network_agent_bus.rs`)
runs a gnome-keyring of its own on its private bus, with a login keyring
made for it and unlocked from its standard input, to check what is kept
there; the agent's other tests run without a keyring, and none of them
touches the user's. It is skipped where gnome-keyring is not installed.

None of the checks sees an animation: a scene's shell shows the end of
each at once. "Watching things move" above says how to look at them.

Three of the others need saying more about.

**`caffeine`** ends in a session without a fixture, whose niri is told to
take its names on the session's bus
(`dbus-interfaces-in-non-session-instances`). The screen there fades after
two seconds without input; with Caffeine on it must not, unless the
session is locked.

**`config`** writes a config file of its own and rewrites it step by
step, moving each version into place as an editor does. With a fixture
for services, what a backend was told is read from the command log. Its
last steps run without a fixture, on the nested session's own bus, where
gniri is the notification server: a file with a mistake in it has to
produce a banner.

**`outputs`**: the nested compositor has one output, and it cannot be
unplugged (`niri msg output winit off` does nothing there). So `gniri msg
debug unplug` has the shell behave as if every output had gone, and
`--back` as if they had returned. From the moment GTK reports the change
that is the same code a real unplugging runs: every surface of the output
is torn down, and built again. What it cannot show is what the
compositor and GTK do before that moment, and anything that needs two
outputs at once; those are on the list for the real session below. The
change of scale in the same part is the compositor's own.

## What it costs

```
cargo xtask --headless --refresh 120 bench                       # every scenario, about ten minutes
cargo xtask --headless --refresh 120 bench date-menu --save now  # those that start with date-menu
cargo xtask --headless --refresh 120 bench --against now         # and the change since
cargo xtask --headless --refresh 120 bench osd --record          # a profile of one round
```

`bench` plays a scene with animations on in a release build, then opens,
scrolls or types something in it a few times (`crates/xtask/src/bench.rs`).
For the round in the middle it prints the instructions gniri and niri ran in
user space, how long the GPU worked for each and, for each surface, its frames
and how long one took on the main thread. Run nothing else meanwhile. It needs
`perf` and no privileges. The GPU's time is there with drivers that give it in
nanoseconds (i915, amdgpu), and depends on its clock speed.

Results and profiles are in `target/visual/bench/`. A profile is of the main
thread: `perf report -i target/visual/bench/osd.perf --no-inline`. GTK's
functions have names in it only where its debug symbols are installed.

`gniri msg debug frames` gives the same count of frames from any shell, since
it was last asked.

## Comparing another part with GNOME

Only for a part that is meant to look like GNOME's. One of gniri's own needs a
scene (step 2) and a check.

1. Add it to `EXTRACTS` in `tools/gnome-ref/extract.py`, run the script,
   look at the files it wrote and commit them. Text that is private (a
   Wi-Fi name) is listed under `redact`: it is blacked out of the pictures
   and the comparison skips it.
2. Write a scene, `tests/visual/scenes/<name>.toml`: the fixture (frozen
   clock, service state) and the steps that bring the session to the state
   the reference shows: windows, niri actions and `gniri msg` requests. The
   format is described in `crates/xtask/src/scene.rs`.
3. Write the map, `tests/visual/map/<name>.toml`: our surface and root
   widget, which widget is which actor, and which regions to compare. See
   `quick-settings.toml`; selectors are described in
   `crates/xtask/src/tree.rs`.
   A surface that the compositor places below the panel (a banner, the
   overview) says so with `below = "gniri-panel"`: a widget dump cannot
   tell where its surface was put. A component whose parts are not all
   inside its root names a widget above it as `tree`, where the pairs'
   selectors then start (the dash's items are beside its background).
4. `cargo xtask diff <name>`, then open the pictures under
   `target/visual/report/<name>/`: ours on top, GNOME in the middle,
   differing pixels marked at the bottom.

## Looking inside a running shell

```
cargo xtask nest --scene quick-settings --wallpaper '#808080'   # until Ctrl-C
gniri msg debug dump-tree        # every mapped widget
gniri msg debug commands         # what the shell asked its services for, and when
gniri msg debug open-submenu wifi
gniri msg debug open-menu date-menu
gniri msg debug notify --app Chat --action reply=Reply "A message" "Its text"
gniri msg debug open-group debug:Chat   # a group of the date menu's list
gniri msg debug open-tray-menu org.example.Chat   # an indicator's menu, by its application
gniri msg debug open-tray-menu   # the menu of the indicators the bar has no room for
gniri msg power-off              # the end-session dialog
gniri msg debug close-dialog
gniri msg debug idle dim         # as if nobody had touched anything for that long
gniri msg debug idle dim --resumed
gniri msg debug claude-turn <session id> --answer "Done."   # a turn that finishes, in the claude scene
gniri msg apps                   # the overview, on the app grid
gniri msg debug show-apps --off  # back to the windows
gniri msg debug search calc      # as if typed into the overview
gniri msg search                 # the quick search, or closes it
gniri msg debug quick-search 12*7   # the quick search, as if that were typed
gniri msg debug page 1           # the app grid's second page
gniri msg debug pairing confirm --device Phone --pin 482193   # as if BlueZ asked
gniri msg debug unplug           # as if every output had been unplugged
gniri msg debug unplug --back
```

`debug notify` delivers a notification as if an application had sent it.
Under a fixture that is the only way to get one: no notification server
runs there.

`nest` prints the sockets of the nested session. With `GNIRI_SOCKET` set to
the `gniri_socket` path in `target/visual/logs/nest.ready`, `gniri msg`
reaches that shell. Without `--scene` the nested shell uses the real
services: what you click there happens. It is then also an agent of the
real NetworkManager and BlueZ for as long as it runs: joining a Wi-Fi
network from its menu asks for the password in its window, and a
Bluetooth pairing question may come up there.

## Testing in a real session

What no nested session can show, and so what is checked by hand after
logging in to niri with gniri as the shell: locking with the real password
and a fingerprint, suspend and lid close, the idle chain on the real
backlight, `pkexec`, restart, power off and log out, a real Wi-Fi password
and a real Bluetooth pairing, and a second monitor.

Before the first try, know the way back in. The lock is the compositor's:
if the lock screen ever fails to take a password, or dies, the session
stays locked.

1. Switch to another terminal (Ctrl+Alt+F3) and log in.
2. `loginctl unlock-session <id>` (`loginctl list-sessions` shows the id)
   tells a running lock screen to unlock.
3. If no lock screen runs (the screen is blank), start one for the locked
   session and unlock it there, or on its prompt:
   `WAYLAND_DISPLAY=wayland-1 gniri lock`.
4. As a last resort `loginctl terminate-session <id>` ends the session.

Then, in the session:

- `gniri msg lock` (or Super+Alt+L): the clock, a key, the password. A
  wrong one is refused after PAM's delay. With a finger enrolled, the
  reader unlocks while the prompt shows.
- `loginctl lock-session` from a terminal locks the same way.
- Close the lid or `systemctl suspend`: on waking, the lock screen is
  there before the desktop ever shows.
- Leave the machine: the screen dims after four minutes, turns off and
  locks after five (`[idle]` and `[lock]` in the config file shorten this
  for a test), and a locked screen turns off after 15 seconds.
- `pkexec true` in a terminal: the authentication dialog, a wrong
  password, the right one, Escape.
- The power menu: "Restart…" and "Power Off…" ask first and count down;
  Cancel and Escape stop them. "Log Out…" ends the session.
- The overview, by the hot corner, the touchpad's four-finger swipe and
  your own bind: the entry and the dash come with it and go with it; a
  window can still be clicked and dragged between them.
- Type a few letters there: your applications, and under them what Files,
  Settings, Calculator and the others find. Enter starts the first; the
  new window has the focus.
- A click on a dash icon whose application runs goes to its window, on
  whatever workspace; on one that does not, starts it.
- Super+A: every application, in pages; scrolling and the arrows turn
  them. On a second monitor the same shows, and the keyboard is with the
  output that has the focus.
- A Wi-Fi network you have never joined, from the Wi-Fi menu: the dialog
  asks for its password, a wrong one makes NetworkManager ask again, the
  right one connects, and the network is known afterwards. Cancel leaves
  it unconnected. (`nmcli connection delete <name>` forgets it for another
  try.)
- Bluetooth: put a phone in pairing mode and start the pairing from the
  phone, with GNOME Settings closed. gniri's dialog shows the number the
  phone shows; Confirm pairs, Cancel does not. For a device that only
  takes pairings, `bluetoothctl` with `agent off` and then `pair <address>`
  leaves the questions to gniri.
- Change `~/.config/gniri/config.toml` while gniri runs: the clock's
  format, the wallpaper, the dash's favourites. Each shows at once. Put a
  mistake in: a banner says where, and nothing changes.
- With a second monitor: plug it in and out while a menu, the overview
  and a dialog are open in turn, on either screen. Each output has its
  bar and wallpaper again when it returns, and its bar's workspace dots
  are of its own workspaces only; nothing is left behind on the
  one that stayed, and gniri keeps running. Close the lid with the
  external monitor attached, and open it again.
- `journalctl --user -b | grep gniri` afterwards: nothing unexpected.
