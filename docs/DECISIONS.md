# Design decisions

What gniri does where the reason is not plain from the code, and what was
measured to find out. The sections called S and M were the early experiments and
milestones. They keep those names because the code points to them.

Measured with niri 26.04, GTK 4.24.1 and libadwaita 1.10, unless a section says
otherwise. The scripts of the experiments are in git history, in `spikes/`.

## A style of its own

- **GNOME is a reference, not the measure**, since December 2026. Matching it to
  the pixel gave the core of gniri its shape. What looks and works best decides
  now. "As GNOME does" is no reason to keep something.
- **Differences are recorded** (docs/FIDELITY.md), and the comparisons with
  GNOME stay for as long as they catch mistakes (docs/TESTING.md).
- **The text cursor blinks.** GNOME Shell's does not. GTK draws the surface for
  each step of the fade, which adds about a fifth to what the quick search
  costs. It is worth that.

## Blur

### S2: GTK asks for the blur

- GTK binds `ext_background_effect_surface_v1` for every surface before our code
  runs. Never bind the protocol ourselves.
- The region GTK sends follows the widget's size, place and round corners, so
  several blurred widgets can share one surface. The stage covers the output and
  holds every menu: no surface for each menu and no region of our own.
- Only a blur radius of 10px or more in CSS (20 as a render node) sends a
  region. The radius does not change how strong the blur is. niri's `blur {}`
  section does.
- gniri asks with render nodes of its own, not with `backdrop-filter`
  ("Drawing").

### S3: what the region does not follow

- **Never scale a blurred widget.** With a CSS `scale` GTK sent a region of the
  wrong size and place. Blurred widgets only move and fade. One that is not
  blurred may be scaled.
- **Opacity is not in the region.** niri blurs at full strength behind a widget
  that is half faded. "Closing what is blurred" is the answer to that.
- **A mapped surface must always have something to draw.** GTK skips a frame
  that would be empty, so the last one stays on the screen, blur included. And a
  surface whose first frame is empty is never mapped: it has no buffer, and GTK
  waits for a frame callback that never comes. So the stage draws one pixel that
  is as good as clear, and surfaces are unmapped when what they show has gone.

### S4: real blur or the wallpaper's

By default niri blurs only the wallpaper behind a surface ("xray"). The panel
keeps that. What opens over windows has `xray false` in `data/niri/gniri.kdl`.
It costs niri's CPU no more; the GPU was not measured. The dash and the search
entry have it too: they had the default at first, which looked wrong beside
menus that blur the real thing.

### S5: matching blur-my-shell

- blur-my-shell's panel is its tint over the blurred wallpaper dimmed to 0.6:
  `0.5 * (30,30,33) + 0.5 * 0.6 * wallpaper`. niri cannot dim, so the dimming is
  folded into the tint: `rgba(21, 21, 24, 0.7)` gives the same pixels over any
  backdrop (`bms-fold` in `crates/theme/scss/_bms.scss`).
- In the overview the backdrop is dimmed already, so the dash, the entry and the
  tiles use the extension's colours as they are. With a workspace behind it the
  dash has the folded tint.
- A menu is darker than the panel, as St paints a box-shadow under the element
  too and GTK does not. That factor (0.8) is folded in as well
  (`$bms_menu_backdrop`).
- niri's `noise` and `saturation` would change the colours, so `gniri.kdl` turns
  them off.
- **Strength.** The extension's radius of 30 is a Gaussian with a sigma of 7.5
  logical pixels (`unscaled_radius / 4`). The closest niri gets is `passes 3`,
  `offset 1.3`: RMSE 0.31%, no pixel more than 2% off. niri's defaults (3 and 3)
  are visibly stronger. `passes 2`, `offset 3` is as close and cheaper, but
  large offsets on few passes risk artifacts. `tools/blur-fit/fit.py` finds
  these values. They are fitted at scale 1.25; whether niri's `offset` grows
  with the scale, as the extension's radius does, is untested.

### S14: wallpaper and backdrop

- GTK loads a 5120x5120 JXL in about 160 ms and honours its colour profile, as
  GNOME does. The image is 105 MB uncompressed, so it is drawn once at the
  output's size and the original dropped.
- The blurred backdrop is drawn by gniri once, not by niri: the same picture
  through a GSK blur node with 40% black on top. GSK's radius is twice the
  sigma, so a sigma of 7.5 is a radius of 15.
- A blur node sees transparency beyond its child's edges, which would darken the
  edges of the screen. Mirrored copies of the image lie around it.
- `place-within-backdrop` puts that surface behind the workspaces in the
  overview.

### Drawing

- **The shell asks for a blur without drawing one**
  (`crates/shell/src/widgets/backdrop.rs`). The theme's `backdrop-filter` cost
  25 to 80% of what a menu took to draw. GTK blurs the nothing behind the
  surface as well as asking the compositor to. To know where, it follows
  everything drawn in the widget and traces each icon and round corner with
  cairo, for every frame. It finds the same region in a copy of the background
  that is pasted back blurred inside a composite node whose operator keeps what
  is there, and never draws such a node. Only the ends of a box have round clips
  there, as those are traced pixel by pixel.
- **GTK does blur the overview's cover behind the entry and the dash**
  (`crates/shell/src/overview/controls.rs`). Once the cover is in place and the
  grid has passed over it, a picture of that blur is drawn and no region asked
  for.
- **Pictures stand in only for what stays the same**
  (`crates/shell/src/widgets/still.rs`). One is taken when a second frame needs
  the same thing. A folder's dialog blurs a picture of the overview, and zooms
  as a picture of itself from the first frame, as GTK rasterises letters and SVG
  icons anew for every size they are drawn at.
- **What slides moves by whole pixels of the screen**
  (`crates/shell/src/widgets/snap.rs`). GTK rasterises an icon anew for each
  32nd of a pixel it is off the last one, and forgets it 15 seconds after its
  last use. With a fractional scale each frame of the overview's opening drew
  every icon with cairo. The theme's `transform` cannot round, so the overview's
  layout slides the entry and the dash.

### Closing what is blurred

A menu that fades out would leave a patch of the screen blurred to its last
frame, where the blur goes at once.

- The protocol says where to blur, not how much. niri blurs at full strength
  whatever the surface's pixels are, and has no closing animation for layer
  surfaces.
- So a box that closes asks for a picture of the screen where it is, draws that
  in place of its content, and stops asking for the blur in the same frame
  (`Frosted`, `crates/shell/src/widgets/frosted.rs`). The theme's transition
  then fades and moves the picture.
- Five other ways were tried (`spikes/gjs/close_blur.js`). Thinning the region
  out row by row shows as scanlines. Turning the tint opaque first shows as a
  flash. Rolling the box up, or shrinking it, works but is another animation.
- The picture comes over `wlr-screencopy` on a connection of its own
  (`crates/services/src/capture.rs`), in about 5 ms for a menu and 30 ms for a
  whole output. After 100 ms without one the box closes with the patch.
- It is taken on whole device pixels of the surface. At scale 1.25 four logical
  pixels are five device pixels, so the edges asked for are multiples of four
  from the surface's corner. It comes as the output scans it out, so it has to
  be turned back where the output is turned.
- A surface that is centred is at `width / 2 - surface / 2`, each half rounded
  down (smithay's `LayerMap::arrange`).
- The box's border is drawn over what is no longer blurred, as `overflow:
  hidden` cuts at the padding box. No pixel of a menu changes by more than 4 in
  255.
- A box that has not finished opening closes without a picture, which would be
  faded twice. So does everything where GTK's animations are off.

## Surfaces, keyboard and pointer

### S9: typing in the overview

A surface on the top layer that takes the keyboard exclusively gets every key
while niri's overview is open, and niri acts on none of them. So the shell
closes the overview on Escape, and sends Enter and the arrows back to niri as
actions while nothing is typed. The text field has the focus all along. Binds in
niri's config come first.

### S12: the stage leaves the panel free

While a menu of the panel is open, the stage's input region is everything below
the panel, so that another button of the panel switches menus.

### One surface for the overview

Nothing says in what order a compositor stacks surfaces of one layer. The app
grid needs an opaque cover under the entry and the dash, so all of it is one
surface (`gniri-overview`), and while the windows show only the entry and the
dash take input. The cover is the backdrop's own texture, laid out to land on
the backdrop's pixels. The surface starts below the panel, so the panel draws
the cover's top itself.

The compositor cannot blur one part of a surface under another part of it. An
icon's menu is therefore on the stage. A folder's dialog draws the overview's
parts behind itself again, through a GSK blur, and has to redraw that at each
step of its zoom: GTK keeps a widget's drawing when only its transform changes.

### The search entry looks at what is behind it

White text on the entry's 7% of white cannot be read over a white window. niri
does not say what is behind the entry: it names the active workspace only once a
scroll has ended, and not the colour of a window. So the shell takes a picture
of the screen there ten times a second while the windows show (about 2 ms of
niri's time), and the entry has a darker fill over what is light
(`crates/shell/src/overview/behind.rs`). That fill is folded for a brightness of
0.3, as at 0.6 white still came out at 160 under white text.

### Quick search: a menu over another exclusive surface

Of two surfaces on one layer that both take the keyboard exclusively, niri gives
it to the one that has had it longer, whichever is in front
(`spikes/gjs/stacked_overlay.js`). The quick search and the stage, which has its
menus, are both on the overlay layer. So the quick search gives up the keyboard
while one of its menus is open, and takes it back as soon as the menu's state
says it closed, without waiting for the fade.

### A dialog over a menu

For the same reason a password dialog that opened over a menu was shown while
the keys went to the menu. The shell keeps a stack of open dialogs
(`dialogs::Modals`), and everything under the newest lets go of the keyboard.

- The stage and the quick search let go while any dialog is open. So does a
  dialog under a newer one.
- A dialog lets go as it starts to close: what is typed during the fade is for
  what is under it.
- The polkit agent is a process of its own. It sends `Modal` over the shell's
  socket and keeps the connection until its dialog closes or it dies.
- `gniri msg search` fails under a dialog. The quick search would be drawn in
  front without the keyboard.
- Left: a dialog of the shell's that opens over the agent's is in front without
  the keyboard, as the agent is not told to let go.

### What the app menus taught

- **A stage whose first frame is empty never appears** (S3). A closed menu is
  not drawn, so it depended on whether GTK painted before the class that opens
  the menu was there. The second menu of a session lost that race every time.
- **GTK moves the focus on from a widget that is taken away, later.** The next
  menu then began with its first item chosen. The stage takes the focus away
  before it removes a menu and after a window is shown.
- **The menu does not wait for the application.** A backend follows the
  applications that have windows and keeps what each offers on the bus
  (`app_actions`).
- **Gestures for menus and drags are on the whole surface**, not on the icons.
  An icon can be rebuilt during a drag without losing it. The gesture that
  claims the sequence first ends the icon's own click.
- **An icon under an open menu cannot be hovered**, as the stage is in front of
  it. The class `menu-open` gives it the look.

## M1: porting St's styles to GTK

- **GTK rounds lengths differently.** St rounds to the nearest pixel. GTK rounds
  paddings, margins and borders down when it measures and minimum sizes up, but
  draws the box with the exact value. Upstream's three-decimal em values often
  land just under a pixel. So `to_em()` rounds up, and a minimum size that must
  not grow is the largest em value that is not above it (`em_at_most()`).
- **St measures a line of small text one pixel taller** (19px for Adwaita Sans
  11, Pango 18). Labels get that pixel as padding (`st_line_height`). At 15pt
  bold and 20pt the two agree. The clock and the battery percentage do without
  it: centred looked better.
- **St sets Adwaita Sans at a larger optical size**, which puts the letters
  closer together. St's widths are those of the axis at about 1.5 times the
  font's pixel size; GTK leaves it at its minimum. `st-optical-size()` sets it.
  Why St ends up there is not known.
- **`all: unset` goes first in a rule whose selector is one class.** In a more
  specific selector (`button.popup-menu-item`) it wipes what other rules set.
  Those rules are needed: an unset padding is zero, and `padding: 0` in a rule
  for every `label` beats a class's own.
- **libadwaita has class names of its own**, such as `.dimmed`, which makes a
  widget 55% opaque. Check a new name against its stylesheet.
- **A St button's child covers the button's border.** In GTK the child gets
  negative margins for that.
- **St's inset box-shadow fill** is a background with `background-clip:
  padding-box`. Its shadows reach further than GTK's (`st-shadow()`).
- **St's `st-mix` is opaque.** `color-mix` carries the alpha over.
- **St centres by rounding down, GTK by rounding up.** Nesting the same boxes
  gives the same place; otherwise a margin of one pixel does.
- **St's `offset-y` is a translation.** A negative margin makes GTK measure
  wrongly.
- **Symbolic icons** have St's built-in colours for "success", "warning" and
  "error", which are darker than libadwaita's (`-gtk-icon-palette`).
- **GTK's CSS has no `overflow` and no `max-width`.** They are the widget's
  `overflow` property and an `AdwClamp`.
- **A widget's measure, its size request and its boxes have surprises.** The
  request counts CSS margins in, and so does the measure. An invisible widget
  measures as nothing (`set_child_visible` hides one that keeps its room).
  `vexpand` travels up to the parents. The boxes include the CSS transform, so
  nothing may be read from them during a slide. A label asks for the width of
  its text unless it is ellipsised with `max-width-chars` 1.
- **Translucent cards cannot lie on one another.** `GniriMessageGroup` cuts the
  shape of the card above out of each card below.
- **Only GTK's own box layout may read `border-spacing`.** The panel's rows have
  a layout of their own (`widgets/sliding.rs`) and get their spacing in code.
- **The light style is the same theme compiled again.** blur-my-shell's light
  colours mostly swap white for black at the same strength (`bms-ink()`), with a
  few values of its own (`bms-pick()`).

## M2: services

- **A service is state and two kinds of message** (`gniri_services::Model`):
  events from the backend and commands from the shell, both pure functions on
  the state. A fixture replaces the backend with the prediction function and a
  log, which the checks read.
- **A backend's loop never waits for a reply.** zbus stops reading the socket
  while any signal stream's queue (64 messages) is full, so a backend that
  awaits a reply while its own signals pile up waits for ever. A backend that
  waits for answers is two halves (`bus::queued`): one only moves signals and
  commands into a queue, the other works the queue off.
- **Calls have time limits** (`bus::call`), so that a program that hangs does
  not keep the others waiting.
- **The backends of the system bus share one connection and one thread.** A
  panic is caught for each backend (`bus::contain`). Uncaught, it ended the
  thread and all seven without a word. A command for a backend that has stopped
  is dropped and reported, not predicted. So a backend returns only once the
  shell has gone, even with nothing to do.
- **No GLib in the services crate.** Sound runs libpulse's plain main loop on a
  thread, woken through a pipe. Desktop entries are read by hand. GIO watches
  for applications and files in the shell.
- **The notification backend keeps a copy of the shell's state** and runs the
  same functions on it. That answers what the protocol asks, such as whether a
  `replaces_id` still exists.
- **A callback may own a subscription to the store it is subscribed to**, so a
  subscription is dropped only once the store's list is free again. In the same
  way, a list is taken out of its cell while its members are built or dropped,
  as both run code that may ask for the list.
- **Two calls from two threads, or from two clients, arrive in either order.**

### Night Light

It has a Wayland connection of its own, never GTK's. So have the idle timers,
activation tokens and screen pictures. niri offers `wlr-gamma-control` only on
real outputs, so the toggle is hidden in a nested session.

### Secrets and agents

- Whoever gets an answer from the secret agent gets a password, and any program
  on the system bus can call it. So the caller has to be the connection that
  owns NetworkManager's name, and likewise for BlueZ.
- The keyring is read over the Secret Service with the "plain" session: the
  encrypted one would hide secrets only from the user's own processes. Its calls
  have threads of their own, as unlocking a keyring waits for the user and
  NetworkManager may withdraw the request meanwhile.
- Both agents are in the shell, unlike the polkit agent. In a nested session
  without a fixture they register with the real services, so a question about
  the real machine can come up there.
- With no output left a question waits for one to return. The end-session dialog
  is cancelled, so that nothing counts down unseen.

### Settings and state

- A widget that shows a setting subscribes to it. A surface built from a setting
  is built anew, and only that one (`Changes::between`). The bar never is: one
  that goes and comes back moves every window twice.
- The shell never writes the config file. What it keeps is in `state.toml`: the
  arrangement of the app grid as one value, Do Not Disturb, Night Light and so
  on. A state file that cannot be read is set aside, never overwritten.
- Favourites dragged in the dash are kept beside the list in the config file
  they were made from. A config file with another list is the newer word.
- The one GSettings key gniri writes is the colour scheme.

### Translations

Texts are looked up by GNOME's English in GNOME's catalogs, so a text has to be
GNOME's letter for letter, dashes and ellipsis included. A test finds each one
in the installed catalogs. gniri's own texts stay English. Date formats are
texts like any other.

### Applications

- niri starts applications (`Action::Spawn`), which gives each a systemd scope
  of its own. A child of gniri's would live and die with gniri's unit.
- `GAppInfoMonitor` says nothing more after one change until
  `g_app_info_get_all()` has been called again. A change is acted on a second
  later, once for all that came with it, and the icon theme is reloaded with it:
  dnf updates the icon cache last.
- Entries with `OnlyShowIn=GNOME` are shown, for GNOME Settings.
- The installer writes full paths into the niri fragment and the unit. niri and
  systemd start programs with a `PATH` that need not be the login shell's.

## M4: lock screen and dialogs

- **The locker is a process of its own**, `gniri lock`, which the session
  backend starts and starts again if it dies: a session whose locker died stays
  locked with nothing shown. Restarting gniri must not take it along, hence
  `KillMode=process` in the unit.
- **The polkit agent must go with the shell.** One that is left behind keeps
  polkit's registration, and polkit refuses the next. So the shell quits on
  SIGTERM instead of dying of it, and the agent ends when the pipe that is its
  standard input closes. An agent that crashes is started again.
- **The only ways out of the lock** are PAM's yes and logind's `Unlock`. The
  locker waits until the compositor has heard `unlock` (`gdk_display_sync`)
  before it exits. One that goes first leaves the session locked.
- **The sleep inhibitor is released once the lock is confirmed**, and only if
  the machine waits to sleep.
- **logind's `session/auto` is for calls only.** Signals come from the session's
  real object, and a process of the systemd user manager is in no session. So
  the session is looked up by `XDG_SESSION_ID`, by process, then as the user's
  graphical one.
- **Password and fingerprint need two PAM services.** A login stack set up for
  fingerprints waits for the reader before it looks at a password. Without the
  files in `data/pam/` gniri uses the distribution's `password-auth` and
  `fingerprint-auth`, then `login`.
- **The keyring is unlocked through PAM**, not over the session bus, where any
  of the user's programs could read the password. `pam_oo7` passes it on when a
  session opens, so the locker opens one, but only of gniri's own service: any
  other's is a whole login.
- **A layer-shell function must not be asked about a lock window.**
  `gtk_layer_is_layer_window` says yes, and `gtk_layer_get_namespace` then
  crashes.
- **Dialogs have a surface of their own**, which covers the panel and takes
  every click. The stage leaves the panel free.
- **A dialog's shade** is a radial gradient of black from alpha 0.7 in the
  middle to 0.91 in the corners: GNOME's lightbox over blur-my-shell's dimmed
  blur.
- **The lock screen asks the shell for the notifications.** It sends what it
  shows, and the shell answers once there is something else.
- **Only a debug build takes a scene** (`gniri lock --fixture`), and a scene's
  lock screen never asks PAM.

## The overview

- GNOME's layout is arithmetic, and `overview/layout.rs` is the same arithmetic:
  each of the thirty icons of the captured grid has its captured place.
- The overview's state keeps the result the keys chose, not its place, so it
  stays chosen as answers come in. It is shown with a class; the text field
  keeps the focus. Rows that show the same are kept, and a press on one with
  them.
- The search never waits for one provider. Each question is a task, and a new
  search drops the old one's. A provider may be a program the bus has to start
  first.

## Motion

- `Eased` follows Clutter's `ease_property`. libadwaita skips to the end while
  the widget is not mapped or GTK's animations are off, so a scene shows only
  ends and nothing hidden animates.
- What leaves a list stays in its place until it has shrunk away.

## Indicators

- gniri is the `org.kde.StatusNotifierWatcher`. Where another program has the
  name, gniri registers as a host with it and takes over when it goes.
- An indicator is named by its application, not by its id: every Electron
  program's is `chrome_status_icon_1`. niri's application id, the systemd unit
  and the command of its process are tried in that order.
- Whether an item can be activated is only in its introspection:
  libappindicator's items have no `Activate`. The XML has a DOCTYPE, which
  roxmltree has to be told to allow.
- The "⋯" menu is on the stage and the bar on another surface. A drag between
  them is followed by the stage, which covers the bar. There is no Wayland drag
  and drop.
- The bar is laid out from its end, so making room moves what is before the
  stand-in. The place under the pointer is kept while the pointer is on the
  stand-in, or it swings between two.

## Keeping the user's GTK styling out

GTK loads `~/.config/gtk-4.0/gtk.css` into every process at a priority above the
application's. A theme script that had written one there gave the quick settings
square purple toggles. gniri takes that stylesheet out again
(`crates/shell/src/outside_css.rs`).

- A higher priority for gniri's theme wins only where that says something. The
  other theme's shadows and margins would come through everywhere else.
- Another `XDG_CONFIG_HOME` would lose the user's dconf settings, and the
  programs gniri starts would inherit it.
- GTK does not hand out the provider, so an emission hook on
  `gtk-private-changed` collects the stylesheets loaded between GTK's start and
  libadwaita's. glib-rs has no safe wrapper for hooks, so this takes `unsafe`.
  If a later GTK drops the signal, gniri says so on stderr.
- `GTK_THEME` makes libadwaita leave out its own styles. The systemd unit unsets
  it. Started in another way, gniri does not guard against it.

## Caffeine: holding niri's idle time still

- It uses `org.freedesktop.ScreenSaver.Inhibit`, not the Wayland protocol. That
  one belongs to a surface and counts only while the surface is on a screen, and
  the bar is under fullscreen windows. niri drops the inhibitor when gniri
  leaves the bus.
- A timer is the time it ends at, read against the clock every second. So it is
  right after a sleep and can be saved as it is.
- niri has no flag for fullscreen windows. Their tile is as large as the output,
  where a maximized one leaves the bar its room. On an output without a bar the
  two look alike.

## Media control

- The cover and its ring are kept as a picture. GTK draws strokes with cairo and
  did so for every frame in which the words beside them moved, over a third of
  what the control cost. The picture is made anew about every 0.7 seconds, as
  the ring takes a step.
- What is left is the number of frames: 30 a second while words light up, and as
  many as the screen shows while a line scrolls or gives way. Nothing is drawn
  while the player is paused.

## Lyrics

- **Providers.** Asked for 16 well-known songs in December 2026, LRCLIB had
  timed lyrics for 15 (6 with a time for each word), NetEase 14 (8), LyricsPlus
  13 (12), Better Lyrics 10 (9) and Unison 2 (2). NetEase was left out: its API
  is undocumented and eight times slower. LyricsPlus often times out or answers
  503, so nothing waits for it.
- **Titles.** Asking with "- Remastered 2009" and the like finds some songs, and
  asking without finds others. LyricsPlus and Better Lyrics are asked with it
  first, then without.
- **Agreement.** Providers' times for the same line mostly differ by less than
  0.5 seconds, at most by 0.8. One song's were 1.1 off on every line: hence the
  limit of a second. Lines that come more than once are left out of the
  comparison.
- **LRCLIB's times for words** are only in its `lyricsfile` field, which is
  YAML.
- **ureq, on threads.** The services crate has no GLib, which libsoup needs,
  and no HTTP client that runs on zbus's runtime. A provider gets a thread for
  each song.

## Covers on the web

GIO hands web addresses to GVfs, which has a mount for them in a process of its
own. Once that mount went away while the process ran on, and every new cover
failed with "Object does not exist at path /org/gtk/vfs/mount/5" until gniri was
restarted. What ends the mount is not known. So gniri asks for covers itself
(`crates/services/src/web.rs`). Addresses that are neither on the web nor files
still go to GIO.

## Claude Code

- **The registry is the ground truth.** Every session writes
  `~/.claude/sessions/<pid>.json` with its name, folder and status, and rewrites
  it the moment a question shows. A record outlives a process that was killed,
  so a session counts only while its pid lives with the start time in the
  record. A session that was stopped (Ctrl+Z), or has lost its terminal, is left
  out.
- **Questions are answered by racing the terminal.** The plugin's
  `PermissionRequest` hook hands each question to gniri and waits, while Claude
  Code shows its own dialog. Whichever answers first counts. When the record
  leaves `waiting`, gniri closes the hook's connection without a decision.
- **A question's answers** go back as `updatedInput.answers`, by question text,
  with the labels of a multiple choice joined by ", ". A plan is allowed with no
  `updatedInput`, and kept with a `deny` whose message is the feedback.
- **Replies go through the plugin's module**, as no hook can start a turn. It
  keeps `gniri claude bridge` open beside the session.
- **A session's window is found by its title**, which Claude Code sets to the
  session's name. Ghostty runs every window in one process, so the process tree
  does not tell. Where the title does not either, gniri asks Ghostty to present
  the session's surface (`GHOSTTY_SURFACE_ID`) with an activation token made
  without input. niri then marks the window urgent instead of focusing it, which
  names it.
- **A background session is found by its title alone.** It runs under Claude
  Code's daemon, which keeps the `GHOSTTY_SURFACE_ID` and process tree of the
  terminal that started it, not of the one attached to it. Only when no window
  has its title does gniri run `claude attach` in a new terminal.
- **A session that wants the user marks its window urgent.** niri clears that as
  the window takes the focus, which is also when gniri counts a turn as seen. An
  urgent window is no longer named by the token above, but its title changes to
  the session's name as the tab comes to front.
- **The arrows to another screen follow niri's `focus-monitor-left` and its
  like**: sideways between screens that share a height, up or down between those
  that share a width.
- **niri reports no focused window while a layer surface has the keyboard**,
  then the same one again. Only a change to another window counts as the user
  going to a terminal.
- **The card never takes the keyboard on its own**, only with Super+G or a
  click.

## The test harness

docs/TESTING.md says how to use it. These are the reasons for how it works.

### S8: a nested niri needs a host that draws

Behind GNOME's lock screen a nested niri stops: no frames, no IPC, and it
ignores SIGTERM. So the harness refuses to start on a locked GNOME session,
inhibits idle during a run, and stops the session's process group with SIGKILL
at the timeout. Behind gniri's it goes on slowly, and the harness waits five
times as long. Covered by other windows a nested niri works.

### A test host off the screen

`cargo xtask --headless` puts the nested sessions in a headless mutter instead
of windows on the screen.

- mutter gives its virtual monitor scale 1 and has no option for another, so
  xtask sets 1.25 over `org.gnome.Mutter.DisplayConfig`, on a bus of the host's
  own.
- The monitor is larger than twice the nested window. mutter maximizes a new
  window that nearly fills it.
- mutter runs with GSettings in memory and a config directory of its own.
- A Ctrl-C stops mutter with xtask, and the nested niri ends with its host.

### A runtime directory for each test session

A private session bus was not enough: the document portal it starts mounts its
files at `$XDG_RUNTIME_DIR/doc`, and the user's own portal lost its mount. After
a run their Flatpak applications could open no files. So each nested session has
an `XDG_RUNTIME_DIR` of its own (`crates/xtask/src/runtime.rs`).

- It is inside the user's, which is a tmpfs and a path short enough for a
  socket's 108 bytes.
- The host's display is given as a path, as a name would be looked for in the
  new directory.
- It is not removed with `fs::remove_dir_all`. Behind the portal's mount are the
  user's real files, so what is mounted is unmounted first.

### S15: the capture of GNOME

`tools/gnome-ref/capture.py` drives a real GNOME Shell through `Eval` and the
Screenshot interface, and `extract.py` cuts the committed references out of it.

- The raw set is not committed, as it shows notifications, search results and
  the desktop. The user's applications, name and Wi-Fi network are blacked out
  of what is committed, and the text of fully transparent actors is replaced.
- Menus open and screenshots succeed over the lock screen, so the script checks
  before each picture that the screen is not locked. One run happened behind it
  by accident. Those pictures, over the real wallpaper only, are the reference
  for the lock screen's clock and prompt.
- GNOME was captured with no media player running and never in its light style.

### Other lessons

- A private copy of everything the sessions would share with the user: GTK's
  stylesheet, the state file, Claude Code's directory (`GNIRI_CLAUDE_DIR`).
- A nested niri counts idle time by the input to its own window, so the test
  configuration turns the idle chain off. It would dim the real backlight.
- niri does nothing over IPC for a locked session. Pictures of the lock screen
  come from a preview on an ordinary surface.
- `gniri msg debug sync` answers once every mapped surface has painted. A widget
  dump before that can have old positions.
- The host's pointer leaks into the nested window, so pictures are taken with
  `--no-pointer`.
- `wlrctl` moves the pointer by an offset, cannot drag, and each call is a
  client of its own. The harness has a virtual pointer (`pointer.rs`).
- A key sent to a surface that was just mapped can arrive before the compositor
  has moved the keyboard there.
- The nested output cannot be unplugged. `gniri msg debug unplug` enters the
  shell where GTK's report would.
- Vulkan and GL draw the same and start equally fast. The harness sets
  `GSK_RENDERER=vulkan` so that runs are comparable; the shell leaves it to GTK.
- Without an accessibility bus GTK warns, so the harness sets `GTK_A11Y=none`.
- Nested niri is never started with `--session`.

## Building

- `libgtk4-layer-shell` has to be loaded before libwayland. In the cargo build
  it is first in the binary's NEEDED list. Never enable gdk4-wayland's
  `wayland_crate` feature, which changes that. gjs needs `LD_PRELOAD`.
- Every source file names its licence in the SPDX form. A copyright line is the
  owner's to add.
