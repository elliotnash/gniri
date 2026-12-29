# Testing

```
cargo test --workspace                  # logic, theme values, backends; no display needed
cargo xtask diff quick-settings         # looks: gniri against the GNOME reference
cargo xtask report                      # diff every component, write an HTML page
cargo xtask --headless check            # behaviour: gniri driven in a live session
cargo xtask --headless check overview   # one part of it (see "What the checks cover")
```

`diff`, `report` and `check` run gniri inside a nested niri. With `--headless`
that niri is in a headless mutter, with a virtual monitor like the reference's
screen (2240x1400 at scale 1.25), and nothing appears on yours. Without it, it
is a window: you can go on working in others, but not lock the screen. Behind
GNOME's lock screen the harness refuses to start; behind gniri's it goes on
slowly, and comparisons with the reference are not to be trusted.

They need ImageMagick (`magick`), `check` also `wtype`, and `--headless`
`mutter` and `dbus-daemon`. Checks that need something else (`notify-send`,
`wl-mirror`, GNOME Shell's translations) say so and are skipped without it.

`check --headless` runs four parts at a time, each with its own output printed
when it ends. Pictures and logs are in `target/visual/`.

Your config, state and Claude Code sessions are never used. Each session has a
D-Bus session bus and an `XDG_RUNTIME_DIR` of its own (`gniri-test-<pid>-<n>` in
yours, which goes when the session ends), and in that its config and state
directories and a data directory that comes before yours. It uses
`tests/visual/scenes/config.toml`, a fixture in place of the system, and
American English, as the reference does. A few sessions have no fixture: they
read the real system's state and your applications, and reach your sound
server. Set `GNIRI_CLAUDE_DIR` to show Claude Code sessions in those.

## Backends

`cargo test` also runs the backends against stand-ins for the system
(`crates/services/tests/`), on a private bus, and skips with a note each whose
tools are not installed:

| Backend | Stand-in | Needs |
|---|---|---|
| Power, network, Bluetooth, the session, polkit's agent, search providers | python-dbusmock | `python3-dbusmock` |
| Application actions, media players | python-dbusmock, and some the test serves | `python3-dbusmock` |
| Wi-Fi and Bluetooth agents, calendar events, Caffeine, app indicators | the test owns the service's name | `dbus-daemon` |
| Notifications | gniri's server, with `notify-send` and plain calls | `dbus-daemon` |
| Sound | a private PipeWire with null devices | `pipewire`, `wireplumber`, `pipewire-pulse` |
| Lyrics | a web server in the test | |

The network agent's test keeps its secrets in a gnome-keyring of its own.
The lock screen's unlocks one of oo7's, with the real PAM and a made-up user,
and needs `bwrap`, `dbus-daemon`, `oo7-daemon` and `pam_oo7`.

One test asks the system's real PAM, with a wrong password, and so only runs on
request: `cargo test -p gniri-services -- --ignored real_pam`.

`cargo run -p gniri-services --example watch -- power` prints what a backend
reports from the real system and changes nothing. The others are in
`crates/services/examples/watch.rs`.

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
captured in, with `shot`'s and `nest`'s `--light`.

Scenes with no GNOME capture to compare with are there for the checks and to be
looked at: `cargo xtask --headless shot look --scene tray --wallpaper
'#808080'`. They are the files in `tests/visual/scenes/` that no map names.

A scene that `extends` another adds to its fixture service by service:
`[fixture.apps.layout]` keeps the base scene's installed applications. A
scene's applications are in name order unless it gives an arrangement;
the real shell starts from GNOME's.

### Watching things move

A scene's shell shows the end of every animation at once, so that a
screenshot never catches one half way, holds the text cursor still, and
hides the scrollbar GTK shows for a while after a list changes. A fixture
with `animations = true` lets them run: the `motion` scene is the date
menu's with that, for `cargo xtask nest --scene motion` and screenshots
taken in a quick succession (`niri msg action screenshot-screen` with the
`NIRI_SOCKET` it prints). Behind the host's lock screen every animation
stands still; a headless host always draws.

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

| Part | What it drives |
|---|---|
| `panel` | Workspace dots, the overview's look, fullscreen, with real services; screen sharing |
| `overview` | The dash, the app grid, the search and its keys |
| `quick-search` | What it finds, its keys, what Enter does, the paths it opens, its filters (which scroll rather than widen the card) and menus, the overview's text carried over |
| `installing` | Applications installed, changed and removed while gniri runs, and an icon that arrives after its application |
| `folders` | App folders, and dragging icons in the grid, a folder and the dash |
| `app-menus` | The menus of the applications' icons: what they hold, where they open, what choosing does |
| `tray` | The applications' indicators: what shows where, what each click asks, their menus and the overflow's, tooltips, dragging |
| `media` | What is playing, beside the clock: its buttons, its lyrics, coming and going, its settings |
| `claude` | The indicator, the workspace dots and arrows, urgent windows, the card and the menu, sessions in the quick search, the computer-use pill |
| `quick-settings` | The menu, its toggles and sliders, the on-screen display |
| `vpn` | The VPN toggle, its menu of switches, its indicator in the bar |
| `caffeine` | Its toggle, menu, timer and command, fullscreen windows; niri's own idle time held off |
| `notifications` | Banners, the list, do not disturb, sounds |
| `calendar` | The date menu's events and world clocks |
| `notifications-bus` | Notifications over D-Bus, with `notify-send` |
| `session` | The end-session dialog, what idleness does, a notification waking the screens |
| `lock` | The lock screen, locking the nested session for real, and the notifications it lists |
| `polkit` | The authentication dialog, over an open menu |
| `agents` | The Wi-Fi password and Bluetooth pairing dialogs, a dialog over a menu and over another |
| `config` | The config file changing under a running shell, and a mistake in it |
| `outputs` | Outputs going and coming back, and one changing its scale |
| `language` | gniri in German: GNOME's translations, dates, sentences with numbers |

What a click asked for is read back from gniri's command log: under a fixture
no application or service is behind it. Some parts leave pictures to look at in
`target/visual/<part>/`.

None of them sees an animation: a scene's shell shows the end of each at once.

The nested output can't be unplugged (`niri msg output winit off` does nothing
there). For `outputs`, `gniri msg debug unplug` has the shell behave as if every
output had gone, and `--back` as if they had returned.

A test beside them (`cargo test -p xtask`) looks for every text gniri asks a
translation for in GNOME's installed catalogs: one that is a character off would
never be translated.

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

`nest` prints the sockets of the nested session: with its `GNIRI_SOCKET`,
`gniri msg` reaches that shell. To run something in the session, give it the
`XDG_RUNTIME_DIR` and `WAYLAND_DISPLAY` too. Without `--scene` the nested shell
uses the real services: what you click there happens. It is then also an agent
of the real NetworkManager and BlueZ for as long as it runs: joining a Wi-Fi
network from its menu asks for the password in its window, and a Bluetooth
pairing question may come up there.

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
