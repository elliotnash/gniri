# Where gniri differs from GNOME Shell

gniri started as a close copy of GNOME Shell 51 with blur-my-shell v78 at
default settings, and what is not listed here is still much the same. Copying
it is no longer the goal: where something else looks or works better, gniri
does that. This file records the differences and the reasons for them. It is
not a list of things to fix.

Where it says that something is compared, its theme values, layout and pixels
are tested against a capture of GNOME's dark style (docs/TESTING.md). See
"Light style" for the other.

## Blur

- **Kernel.** niri's blur and blur-my-shell's are both dual-Kawase but tuned
  differently. With `passes 3`, `offset 1.3` no pixel of the panel over the
  Fedora wallpaper is more than 2% off (docs/DECISIONS.md, S5). Fitted at
  output scale 1.25 only.
- **Dither.** blur-my-shell adds a dither of at most one 8-bit level to its
  blur. gniri does not.
- **Fades.** niri blurs at full strength wherever a surface says, from
  its first frame to its last; blur-my-shell fades the blur with what it
  is behind. So a menu, a banner, the OSD or a dialog fades in over blur
  that is there at once. Fading out, each is a picture of the screen
  taken as it starts to close, and the blur in the picture fades with it:
  what is behind stands still for those 100 to 200 ms, and the fade
  starts as late as the picture takes, about 5 ms, or 30 ms for a dialog
  (docs/DECISIONS.md, "Closing what is blurred").

## Panel

- **Overview, around the clock.** niri's overview stacks workspaces
  vertically, so the workspace above the active one shows through the
  transparent bar. GNOME's overview has only its background there.
- **Edges at fractional scale.** St snaps boxes to whole physical pixels; GTK
  antialiases them where they fall. At scale 1.25 an edge that falls between
  two pixels is a soft line in gniri and a hard one in GNOME. This holds for
  every surface, and the pixel comparison allows for it.
- **The workspace dots can be clicked.** A click on one goes to its
  workspace, or to a Claude Code session that wants you there. The one
  under the pointer is lighter and larger. GNOME's whole button opens the
  overview; here the active workspace's dot and the padding around the dots
  do.
- **The bar slides over.** Whatever comes or goes in the bar grows in or
  shrinks away over a quarter of a second, and what is beside it moves over
  meanwhile, as it does for a workspace's dot and for text that gets wider
  or narrower. In GNOME the bar makes room at once.
- **Keyboard focus.** GNOME's panel can be reached with Ctrl+Alt+Tab. gniri's
  takes none.
- **The clock's text is centred in its pill**, a pixel lower than GNOME
  draws it. GNOME's sits about a pixel above the middle of the pill that
  shows on hover and while the date menu is open, and looked wrong there.
- **The battery percentage is centred beside the battery icon**, a pixel
  and a half lower than GNOME draws it. GNOME's digits sit above the
  icon's middle and looked too high.
- **Menus.** Clicking the keyboard-layout indicator switches to the next
  layout instead of opening a menu.

## Text

- **The text cursor blinks**, and stops ten seconds after the last key, as in
  GTK applications. GNOME Shell's stands still.
- **Optical size.** GNOME Shell sets Adwaita Sans tighter than GTK does by
  default. The theme asks for the optical size that reproduces GNOME's
  widths, fitted for the default font (Adwaita Sans 11) at scale 1.25; with
  another font or size the spacing may be slightly off.
- **Line height.** St lays a line of 11pt text out 19px tall, Pango under
  GTK 18px. Labels whose height matters get the pixel back as padding.
- **Glyph shapes** differ slightly: St hints text to the pixel grid at
  fractional scales and GTK does not.

## Quick settings

- **Opening.** GNOME's menus grow from 96% while they fade in. A blurred
  widget cannot be scaled (the compositor would blur the wrong region), so
  gniri's only fade and slide.
- **Submenus** unfold a little more steeply (GTK's revealer, cubic where
  Clutter's default is quadratic).
- **Power button.** "Log Out…" ends the session by asking niri to quit.
  "Switch User…" is not there. See "Dialogs" for the dialog that asks first.
- **Settings.** Entries such as "Power Settings" start GNOME Settings
  (`gnome-control-center`, configurable). Much of it expects
  gnome-settings-daemon and will not work under niri.
- **Wi-Fi.** A network name is listed once even when its access points
  differ in security. Choosing the network in use leaves it, where GNOME
  joins it again. The menu shows no spinner while it scans. Hotspot, modem
  and Bluetooth-tether toggles are not there. See "Network passwords" for
  the dialog that asks for one.
- **VPN.** The toggle, its menu and the VPN icon in the bar are GNOME's,
  for VPN and WireGuard connections. They differ in this:
  - A row's switch only shows whether its VPN is on: it cannot be dragged,
    and it moves without sliding. It never shows the on and off shapes of
    the "show status shapes" accessibility setting.
  - When a VPN is connected or disconnected, gniri reads the time it was
    last used from NetworkManager again. NetworkManager changes that time
    without saying so, and GNOME keeps the one it read first, so its toggle
    can pick an older VPN.
  - A VPN that fails to connect shows no "Connection failed"
    notification, as for Wi-Fi.
  - A VPN that asks for a password needs another agent: see "No VPN
    passwords".
- **Bluetooth.** A device that is connecting shows text where GNOME shows a
  spinner, and a device's battery level shows after its name, where GNOME
  shows none. As in GNOME, the menu lists the devices that are set up and does
  not look for new ones: see "Bluetooth pairing".
- **Airplane mode** reads and writes `/dev/rfkill` itself, where GNOME asks
  gnome-settings-daemon. A modem's WWAN switch does not count, the kernel
  handles the airplane mode key, an rfkill module that loads late is not
  waited for, and Bluetooth is not unblocked a second time for machines whose
  platform switch brings back an adapter that is still blocked.
- **Sound.** The slider ends at 100%; GNOME's over-amplification setting is
  not supported. Volume Up leaves a volume above 100%, which another mixer
  can set, where it is; GNOME lowers it to 100%. While the sound is muted,
  the first Volume Down only unmutes, as Volume Up does; GNOME's lowers the
  volume and stays muted. The level meter of any mixer does not count as
  recording, where GNOME skips only its own settings and pavucontrol. A sink
  whose card has no ports of its own, as under PipeWire's Pro Audio profile,
  is a device of its own; GNOME files it under another port of the card.
- **Night Light** is on while its toggle is, at one colour temperature from
  the config file. GNOME's follows a schedule and fades in. Whether it is
  on is kept in gniri's state file (see "Settings").
- **Do Not Disturb** is kept in the state file too; GNOME keeps it in a
  setting.
- **Caffeine** is not GNOME's but the extension's of that name. Its
  toggle, menu, icons and indicator are ported, and its settings are in
  the config file (`[caffeine]`). It differs in this:
  - A click on the toggle always switches it on until it is switched off.
    The extension starts the timer that was last chosen.
  - A timer that runs out while a window is fullscreen leaves the screen
    awake for the window. The extension lets it blank.
  - The on-screen display shows what the user switched, over a fullscreen
    window too, and nothing when such a window comes or goes.
  - Behind the lock screen it rests: the screen turns off as it does
    without Caffeine. The toggle and a timer go on, and it holds again
    after unlocking. The extension stays on there.
  - A timer's time includes the time the machine sleeps.
  - Switching it on for chosen applications or while media plays, pausing
    Night Light, and scrolling on the indicator are not there.
- **Brightness** follows what gniri sets and what the kernel reports when
  the menu opens; a change made by another program while the menu is open is
  not shown until it is reopened.
- **Not ported:** the keyboard backlight item, screen recording and the
  accessibility, location, Thunderbolt and auto-rotate items.
- **No background apps.** GNOME lists them from the portal's background
  monitor, which knows an application runs without a window by asking
  GNOME Shell's `org.gnome.Shell.Introspect` which applications have
  windows. Under niri that name is niri's, and niri answers only the
  window list screencasts need, so the monitor never lists anything.
  Taking the name over would take that list from niri.

## Network passwords

gniri is NetworkManager's secret agent, as GNOME Shell is: when a
connection needs a password NetworkManager does not have, gniri's dialog
asks for it.

- **Not compared.** GNOME's dialog was not captured. gniri's is a port of
  its source, built from the parts of the authentication dialog, which is
  compared.
- **At once.** When NetworkManager asks on its own account (a saved
  password stopped working), GNOME shows a notification first and opens
  the dialog on a click. gniri opens the dialog.
- **One at a time.** Requests for several connections are asked one after
  the other; GNOME opens a dialog for each.
- **The keyring.** NetworkManager stores a Wi-Fi password itself unless a
  connection says "for this user only", which leaves it to the agent. As
  GNOME's, gniri's agent keeps such a password in the keyring, looks there
  before asking, and forgets it with the connection. The items are
  GNOME's (and nm-applet's), so a password either of them kept is found.
  The secrets cross the session bus unencrypted (the Secret Service's
  "plain" session); libsecret encrypts them. With no default keyring
  (gnome-keyring started without one, as outside GDM), the first password
  kept makes one, as libsecret does: gnome-keyring asks for its password in
  gcr's own window, since gniri is no keyring prompter (GNOME Shell shows
  those questions as its own dialogs).
- **No VPN passwords.** GNOME hands a VPN's questions to a program the
  VPN's plugin brings. gniri answers that it has none; NetworkManager then
  asks another agent if one runs (`nm-applet`, say).
- **Enterprise networks** (a user name, a certificate) that are not set up
  yet open the settings application, as in GNOME, but on its Wi-Fi page
  rather than on a dialog for that network.
- **While locked** GNOME has no agent, and a connection that needs a
  password fails. gniri's agent stays and answers that nobody answered,
  which comes to the same.

## Bluetooth pairing

GNOME Shell takes no part in pairing: GNOME Settings does it all, and
answers BlueZ's questions only while its Bluetooth panel is open. gniri is
BlueZ's agent all the time.

- **The dialog** is gniri's own. Its texts are those of gnome-bluetooth's
  pairing dialog, which GNOME Settings shows as a window; here they are in
  the shell's dialog. The count of digits typed so far on a keyboard is
  not shown.
- **Finding devices.** gniri does not search for new devices or start a
  pairing. That is done where GNOME does it, in GNOME Settings, or with
  `bluetoothctl`. Both bring an agent of their own, which BlueZ asks about
  a pairing they start. gniri's answers when a device starts the pairing
  (unless one of those has since made itself the agent to ask), and for a
  pairing started by a program that has no agent.
- **A device that connects by itself.** One that is paired is let in
  without a question; one that is not is asked about. gnome-bluetooth's
  agent lets in only an input device that is paired or trusted, and turns
  every other away.

## Date menu

- **Events** come from GNOME Shell's own calendar server, as in GNOME. A
  click on the card starts GNOME Calendar, where GNOME starts whichever
  application opens calendar files. There are no week numbers.
- **World clocks** are GNOME Clocks' places. GNOME Shell asks
  libgweather for each place's time zone; gniri takes the zone whose
  principal city is nearest the place, from the time zone database,
  which for the cities clocks are kept for is their own. Their names are
  shown as GNOME Clocks stored them, in English: their translations are
  libgweather's, by a context the stored place does not carry.
- **Weather** is not there: the card only starts GNOME Weather, as
  GNOME's does before a place is chosen. A forecast would have to be
  fetched from a weather service, which libgweather does for GNOME.
- **First day of the week** is the locale's, as in GNOME, unless the config
  file names one.
- **Opening.** As for quick settings: it fades and slides, and does not
  grow.

## Notifications

- **Banner movement.** GNOME's banner grows from 90% and overshoots a
  little as it slides in. A blurred widget cannot be scaled, so gniri's
  slides and fades, without the overshoot.
- **Banner timing.** A banner stays four seconds, as in GNOME, but GNOME
  starts counting only once the user is active, and holds a banner longer
  while the pointer moves towards it. gniri does neither. A banner that
  appears under the pointer opens at once;
  GNOME waits for the pointer to leave and come back.
- **Fullscreen.** GNOME holds back all but critical banners while a
  fullscreen window is shown; gniri shows them.
- **Which screen.** Banners appear on the output with the focused
  workspace; GNOME uses its primary monitor, which niri does not have.
- **Sound.** A notification's sound plays when its banner shows, as in
  GNOME: a sound of the desktop's sound theme by name, or a file, unless
  event sounds are turned off. `canberra-gtk-play` plays it, or with it
  missing `pw-play` or `paplay` a file of the theme.
- **Per-application settings.** GNOME Settings can silence one application,
  keep its banners away or always show them in full. gniri treats all
  alike.
- **Which application.** GNOME can tell which application a notification is
  from by the windows of the process that sent it. gniri goes by the
  Flatpak that process runs in, then by the desktop entry or the name the
  notification gives; one that gives neither is listed under the name it
  does give, one group per process.
- **GTK's own interface.** GNOME Shell also serves `org.gtk.Notifications`.
  gniri does not; GTK applications then use the standard interface, which
  cannot say "high priority", only normal or critical.
- **Animations in the list.** As in GNOME, an application's group or a
  player's card grows in when it comes and shrinks away when it goes,
  Clear slides the groups out one after another first, and a group's cards
  move apart under its heading as it opens and together as it closes. A
  notification that joins or leaves a group that is already there does so
  at once, and a group that moves up the list jumps there; GNOME shrinks
  and grows those. While a group is open GNOME fades the rest of the list
  by distance from it; gniri dims the rest evenly.
- **Links.** GNOME underlines web addresses in a notification's text and
  opens them on a click. gniri shows them as plain text.
- **Long text.** A title is cut to 150 characters and a body to 850 as the
  notification arrives, so the lock screen shows no more either. GNOME keeps
  the whole text, cuts it only in banners and the list, and counts what
  reads as one letter (a letter with its accents, an emoji sequence) where
  gniri counts characters.
- **Keyboard.** A banner cannot be given the keyboard focus (GNOME:
  Super+N).
- **Activation.** After a click on a notification gniri hands the
  application a token to raise its window with. Whether niri honours it
  depends on its focus-stealing rules.

## Media players

- **Not compared.** The reference capture was taken with no player running,
  so the media card is built from GNOME's stylesheet and source alone and
  has not been measured against GNOME.
- **Cover art** on the web is downloaded by gniri itself, where GNOME leaves it
  to GVfs. A cover that cannot be read shows the music note of a player without
  one, where GNOME goes on showing the cover before it. It is asked for again
  after 10 seconds at the earliest, then after twice as long each time, up to
  10 minutes.
- **Which application.** GNOME goes by the desktop entry the player
  names. gniri first goes by the Flatpak the player runs in, since a
  Flatpak often names the entry it would have outside one, such as
  `spotify` for `com.spotify.Client`.
- **Raising the player.** As in GNOME, a click starts the player's
  application again, which normally brings its window up; whether it gets
  the focus is niri's decision.

### Beside the clock

GNOME shows what is playing only in the date menu. gniri also shows it in the
bar, and `[panel] media = false` leaves it out.

- **Where it is.** Left of the clock, which slides over for it and is no longer
  in the middle of the bar. The date menu still opens in the middle.
- **Which player.** The one it showed before, for as long as that plays, then
  another that does. Paused, a player stays, dimmed; stopped, or if it has not
  played since gniri started, it does not show.
- **The ring** around the cover closes as the song goes on, in the cover's
  strongest colour, made light or dark enough for the bar. A grey cover leaves
  it in the bar's text colour, and a stream without an end leaves it empty.
- **The words** are the line that is sung, or the song's title where nothing
  is for a few seconds. A line comes 0.3 seconds early, dimmed. Its words light
  up as they are sung, or all at once if only the line has a time. What does
  not fit in 200px scrolls: a line with the singer, a title back and forth.
  Without animations nothing scrolls or lights up.
- **The lyrics** come from three providers, asked at once
  (`crates/services/src/lyrics/providers.rs`). The first to answer is shown.
  Lyrics with a time for each word take its place at the next line, unless
  their lines are more than a second off: those are of another recording.
- **Its width** is the words', from 92 to 200px, so the clock moves a little
  from line to line. With the pointer on either, both keep still until it
  leaves.
- **Its buttons** fade in under the pointer over the end of the words. A click
  on the cover plays or pauses, and one on the words does what one on the
  player's card does.

## On-screen display

- Only the volume and brightness keys and Caffeine show it. GNOME also uses
  it for things gniri does not have (display switching, tablets).

## Dialogs

- **Border.** A dialog's one-pixel border is the one edge where the
  difference between St's pixel snapping and GTK's antialiasing shows in
  the pixel comparison: it is brighter against its surroundings than any
  other edge (tests/visual/map/polkit-dialog.toml).
- **One output.** The dialog opens on the output with the focus, and only
  that output is dimmed. GNOME dims every monitor. If that output is
  unplugged, a password or pairing dialog opens again on another (what was
  typed is gone), and the end-session dialog starts its minute over; with
  no output left it is taken as cancelled.
- **Opening.** The blur behind the dialog and its shade does not fade in
  with them (see "Blur").
- **End-session dialog: not compared.** GNOME's was not captured. It is
  built from the same parts as the authentication dialog, which is
  compared, and from GNOME's source.
- **End-session dialog: contents.** GNOME lists the applications that
  would lose work and the other users who are logged in, offers to install
  pending updates, warns about a low battery before updating and offers
  the boot menu while Alt is held. gniri's dialog has the question, the
  countdown and the two buttons.
- **Who acts.** In GNOME gnome-session ends the session, giving
  applications time to object. gniri asks logind to restart or power off,
  and ends the session by having niri quit; applications are not asked.

## Authentication (polkit)

- **One user.** As in GNOME, the dialog asks for one user's password: the
  user's own if polkit accepts it, else root's.
- **While locked.** GNOME holds a request back until the screen is
  unlocked. gniri's dialog opens at once and is under the lock screen
  until then, which comes to the same.
- **The helper.** Passwords are checked by polkit's own helper. gniri
  starts the setuid helper, or uses the socket systemd offers for it where
  the distribution enables that; the second way has not been tried on a
  system that has it.

## Lock screen

- **No panel.** GNOME's lock screen keeps the right end of the panel
  (network, sound, battery, with a reduced quick settings menu). gniri's
  shows the clock and the prompt alone: the volume and brightness keys
  still work, but nothing shows the battery.
- **Notifications.** As in GNOME: at the foot of the screen, the media
  players' cards, then each application with notifications nobody has seen,
  as its icon, its name and a count; notifications about the system
  (`x-gnome-privacy-scope` "system") in full. No banner shows while the
  session is locked, and a new notification turns screens that went off
  back on, unless Do Not Disturb is on. Every application is listed: GNOME
  Settings' per-application "Lock Screen Notifications" switches are not
  read. The list does not grow in or shrink away; it changes at once. A
  player's controls work there, and a click on its card does nothing, as in
  GNOME.
- **Changing between clock and prompt.** As in GNOME, the clock rises,
  shrinks and fades as the prompt comes up from below and grows, and the
  room they take changes from the one's height to the other's, so the
  notifications have room under the clock and give way to the prompt.
  GNOME also follows a swipe on a touch screen, and reacts to scrolling.
- **Unlocking** happens at once. GNOME slides the shield away; under the
  compositor's session lock nothing but the lock screen is drawn until it
  is gone, so there is nothing to slide it away from.
- **Every output asks.** Each output has the clock and, after a key press
  or click there, its own prompt. GNOME has the prompt on one monitor.
- **Fingerprint.** A finger is waited for while a prompt shows, through
  PAM, and what the fingerprint module says is shown under the entry as it
  comes. GNOME has its own wording and a menu of the ways to unlock.
  Smart cards, web login and the other GDM mechanisms are not supported.
- **Messages.** A wrong password gets GNOME's sentence; anything else is
  PAM's own text. The hint under the clock always says "Click or press a
  key".
- **No paste.** Nothing can be pasted into the password entry, by keys,
  its menu or the middle button: the eye would show whoever sits down what
  was copied before the screen locked. GNOME pastes there.
- **Not there:** "Switch User…", the on-screen keyboard, the
  screen-time-limit shield.
- **Compared over the real wallpaper only.** GNOME's lock screen was
  captured once, by accident, so there are no flat-wallpaper pixels to
  compare with. The blurred background is the overview's (see "Blur").

## Overview

The overview is niri's. gniri adds GNOME's search entry, dash, app grid and
search results to it and takes none of niri's own away.

- **The workspaces.** They are a column, one above the other, each with
  its windows in a row that scrolls; GNOME has them side by side. A
  workspace has no rounded corners, windows carry no title or close
  button, and the neighbours of the workspace in the middle show at the
  top and the bottom of the screen: behind the bar, and beside the dash.
- **Size.** niri zooms out to at most three quarters; `gniri.kdl` asks for
  0.7, which keeps the middle workspace clear of the entry and the dash
  on screens 800 pixels high and more. GNOME's is about 0.8 and fits the
  screen exactly.
- **Above the app grid** GNOME shows the workspaces as a strip of small
  pictures. niri's cannot be drawn there. The grid is where GNOME has it
  and the strip's place stays empty.
- **Behind the app grid and a search** GNOME has shrunk or hidden the
  workspaces. niri's stay, so gniri draws the overview's background once
  more in front of them, behind the bar too, where a workspace would
  otherwise still show.
- **Behind the search entry and the dash** a neighbouring workspace can
  pass: the one above behind the entry, the one below behind the dash.
  They blur it, windows and all, and while one is there their tint is
  darker, as a menu's is over windows (the backdrop is dimmed and a
  workspace is not). In GNOME only the overview's background is ever
  behind them.
- **Opening and closing.** The dash slides up from the screen edge as in
  GNOME, and the entry slides out from under the bar where GNOME fades it
  in (see "Blur": a fading blurred widget is blurred at full strength
  throughout). The app grid rises from below the screen and goes back
  down over a quarter of a second, as GNOME's; where GNOME's workspaces
  shrink into a strip, niri's stay, and the overview's background fades in
  over them instead. The search results and what they replace cross-fade.
  None of it follows the fingers of a touchpad swipe.
- **Keys.** While the overview is open gniri has the keyboard, so that
  typing searches. Escape, Enter and the arrow keys do what niri's do
  when nothing is typed; anything else niri handles in its overview
  without a key binding does not reach it. Keys bound in niri's config
  work as always.
- **More than one output.** The entry and the dash are on every output
  that has a bar, and all show the same search. GNOME has them on the
  primary monitor only.

## Dash

- **Favourites** are the config file's list until something is dragged to,
  within or out of the dash, or pinned or unpinned from its menu; from
  then on they are the state file's, until the config file is given
  another list.
- **Dragging** works as in GNOME: to the dash to pin, within it, onto the
  apps button to unpin ("Unpin"). Applications cannot be dragged from
  the search results, nor onto a workspace to open there. The room made
  for a dragged item opens at once, and an item that changes places jumps
  there; GNOME's grow and shrink.
- **A click** on an application that runs goes to the window of its that
  was used last. GNOME shows all its windows when there are several, and
  starts a new one on a middle click or with Ctrl held.
- **Which application a window belongs to** goes by the window's
  application id and the desktop entries' names and `StartupWMClass`,
  then by the Flatpak its process runs in, as in GNOME. GNOME also goes
  by the process's other windows and by a Snap's sandbox, so an oddly
  named window finds its icon there and can show as an item of its own
  here, under its window's title and a plain icon.
- **The order of the running applications** that are no favourites is the
  order their first windows opened in.
- **A starting application** shows no spinner on its icon, and the icon does
  not zoom out.
- **The name over an item** is built from GNOME's stylesheet and source;
  the capture has none to compare with.

## App menus

A right click on an application's icon, holding the icon down, or the
Menu key (or Shift+F10) with the keyboard on it, opens GNOME's menu for
it: in the dash, in the app grid, in a folder and among what a search
found. It lists the application's windows, "New Window", the actions its
desktop entry has, "Pin to Dash" or "Unpin", "App Details" and "Quit",
each where GNOME shows it.

- **The look** is built from GNOME's and blur-my-shell's stylesheets and
  from `boxpointer.js`'s arithmetic; no capture was taken with a menu
  open. The menu's parts are those of the quick settings' menus, which
  are compared.
- **It is blurred as the panel's menus are**, by the compositor, and
  shows what is behind it: the windows, the app grid, the dash.
- **Opening and closing**: it fades and slides in from its icon's side as
  GNOME's does, and does not grow from 96% of its size (see "Blur").
- **What the menu holds is settled as it opens.** GNOME's follows the
  application while the menu is up: a window that opens meanwhile joins
  the list. Here the menu shows what was so when it opened.
- **"New Window" and "Quit"** go by what the application offers on the
  session bus, as in GNOME: an application that is the only instance of
  itself and has no new-window action is not offered one, and one with a
  quit action is asked to quit and otherwise has its windows closed.
  GNOME learns an application's name on the bus from its windows, over a
  protocol of GTK's that niri does not speak; gniri looks for the
  application under the application id of its windows, which is where a
  GTK application is. One that is on the bus under another name is taken
  for not being there: it is offered "New Window", which starts it once
  more, and "Quit" closes its windows.
- **An entry's action** runs the command the entry gives it, as the
  application itself is started; one without a command, in an entry that
  is `DBusActivatable`, is asked for over the bus. GNOME asks every
  `DBusActivatable` entry over the bus.
- **"App Details"** shows only for an application with a desktop entry;
  GNOME offers it for a window without one too, where it leads nowhere.
- **Not there:** "Launch using Discrete Graphics Card", and the windows
  section's titles following a window that is renamed while the menu
  shows.
- **A folder** has no menu, as in GNOME.

## App grid

- **Order and folders** are GNOME's to start with: its default order and
  its two folders, "Utilities" and "System". Dragging rearranges them as
  in GNOME (a place in the grid, onto another application to make a
  folder, into a folder, out of one, a page turned at the grid's edge),
  and the arrangement is kept in gniri's state file, not in GNOME's
  settings: an arrangement made in GNOME does not carry over.
- **Pages are always full.** GNOME keeps an icon on the page it was put
  on, and a page can end before it is full; here the icons flow from one
  page to the next.
- **A folder's dialog** grows out of the folder's icon and back into it,
  as GNOME's, while the icon fades out and in. The blur behind it is
  drawn with the dialog, so it shrinks with it. The blur is gniri's own: the
  compositor cannot blur what is on gniri's surface under another part of
  it, so the dialog draws the overview again behind itself, blurred and
  dimmed as blur-my-shell's blur would have it.
- **A new folder** is called by the category its applications share if
  a desktop directory file names it, else "Unnamed Folder", as in GNOME;
  its id is a number where GNOME's is random.
- **A long name** is cut short. GNOME shows all of it, on two lines,
  while the pointer is on the icon.
- **Turning the page** by its arrows, by scrolling, by a click on a page's
  dot and by Page Up and Page Down. There is no touchpad or touch-screen
  swipe, and no strip at the screen's side that shows the next page while
  something is dragged.
- **Applications that want a terminal** run in `xdg-terminal-exec` if it
  is installed, else in the first of a short list of terminals that is.
- **What is listed.** Entries with `OnlyShowIn=GNOME` are listed, since
  gniri stands in for GNOME Shell: Settings is one. Some of those expect
  more of GNOME than gniri provides.

## Search

- **Applications** are found as GLib finds them: by the words of their
  name, their program's name, their keywords, generic name and comment,
  best match first. Of equal matches GNOME puts first the applications
  that have had the focus longest lately; gniri counts how often each was
  started or switched to from the shell, a count that halves after a
  week, and then goes by name.
- **What was opened before** is first, even before a better match: gniri
  remembers which application was opened for what was typed, in either
  search, counted as use is. The most chosen for exactly what is typed
  comes first, then the most chosen for the beginning of it or for
  something it is the beginning of. GNOME has no such thing; `learn` in
  `[search]` turns it off.
- **Not found** in the overview: GNOME's own results for "power off",
  "lock" and the like, and its offer to search GNOME Software or the web
  when nothing matches. The quick search, below, finds the actions.
- **Providers.** The applications asked are those that install a search
  provider for GNOME Shell, in GNOME's default order; which are asked is
  in gniri's config file, not in GNOME Settings. A provider that GNOME
  only asks once the user has turned it on there is never asked. One that
  has not answered after ten seconds is given up on for that search.
- **Every letter starts a search.** GNOME waits 150 ms after the first
  for the typing to pause, and narrows a provider's previous results
  where it can; gniri asks afresh each time, and drops the answers to
  what was typed before.
- **Pictures.** A result's picture is shown if the provider names an icon
  or a file or sends pixels; one sent as an encoded image is left out.
- **Keys.** Right at the end of the text goes to the second application,
  as in GNOME; Left from the first goes back into the text, where GNOME's
  stays. Down from the applications goes to the first result under them,
  wherever the selection was in the row; Tab does nothing.
- **Numbers.** While Ctrl is held the applications have numbers, and Ctrl
  with one opens it, as in the quick search. GNOME has no such thing.
- **Hidden sections.** A section hidden from the quick search's ⋮ menu is
  not asked in the overview either; GNOME has no such menu, and turns
  providers off in GNOME Settings.
- **While searching** the status text has no spinner beside it.

## Quick search

GNOME Shell has no quick search: it is gniri's own, after GNOME's design
mockups for search (`os-mockups/search/shell-search.svg`, with ideas from
`command-search/`), in blur-my-shell's popup style. So there is nothing to
compare it with; its texts are GNOME's where GNOME has them (the system
actions, their keywords, the section names, "No results") and English
otherwise ("Show All", "Hide Search Category", "Search the web for").

- **System actions** are GNOME's (`systemActions.js`): the same names, the
  same keywords, matched as GNOME matches them, every word the start of a
  keyword. Power Off, Restart and Log Out ask first in the end-session
  dialog, as GNOME's do. Switch User and Lock Screen Rotation are not
  offered.
- **Calculations** are the Calculator provider's results that give a text
  to copy, shown apart from its section; its other results ("Open in
  Calculator") are left out, since Ctrl+Enter does that.
- **Paths** are read as in GNOME's run dialog, quotes, backslashes and
  `file://` addresses besides, except that one that starts with neither `/`
  nor `~` is a search. GNOME takes it from the home folder. What a path
  leads to is the first row of the Files section, which then comes first.
  A file that no application opens is shown in Files.
- **Windows** are niri's, last focused first.
- **Tooltips.** Resting on a button that is only an icon shows what it does,
  in a bubble blurred as the menus are.
- **The card's blur** is of what is behind it, as the menus' is; the
  desktop around it is neither blurred nor dimmed.

## App indicators

GNOME Shell has no tray. Applications' indicators (KDE's
StatusNotifierItem, with DBusMenu menus) are shown as GNOME's
AppIndicator extension (v66, compact mode, its default) shows them, in
blur-my-shell's popup style; the extension is followed where the
protocols leave a choice.

- **Where they are.** Left of the screen-sharing indicator, the keyboard
  layout and the system status, on every output's bar. The extension
  puts them in the same box and lets the user pick a place; gniri does
  not.
- **Spacing.** Each indicator's button is 28px wide, the pitch of the
  system status icons, with a round highlight; the extension pads its
  buttons by 10px, 36px apart. The gap before the keyboard layout and
  system status stays as wide as the extension leaves it.
- **How many.** At most `[tray] max_icons` (four unless the config says
  otherwise) are in the bar; the others are in the menu of a "⋯" button,
  which the extension does not have. That menu has a row for each, which
  unfolds the indicator's own menu or, for one with none, activates it.
- **Arranging.** An indicator can be dragged along the bar, onto "⋯", and
  out of "⋯"'s menu onto the bar or to another place in it; where each
  goes is kept in the state file by its application's id. The limit is
  firm: one dragged onto a full bar sends the bar's last other indicator
  to the head of the overflow. The extension has no arranging.
- **Icons.** An icon of the theme is drawn in its symbolic form where the
  theme has one, so that it takes the bar's colour; otherwise, and for a
  picture an application sends, in its own colours. The extension draws
  the icon the application names (it may be set to recolour it). The
  overlay icon an indicator may send is not drawn.
- **Tooltips.** Resting on an indicator shows its tooltip (or its name)
  under the bar, in a bubble blurred as the menus are; the extension shows
  none.
- **Clicks** are the extension's: a click activates, or opens the menu
  where the indicator is only a menu or cannot be activated (also when it
  turns out to refuse); a secondary click opens the menu; a middle click
  is the secondary activation; the wheel scrolls. A double click is not
  told apart.
- **Menus** are GNOME's menus as the extension makes them: the check mark
  or radio dot before the label, an unset radio showing nothing, the
  entry's icon at the end, submenus unfolding in place one at a time.
  Shortcuts an application shows beside an entry are not drawn.
- **Not shown:** XEmbed icons (the extension shows them through X11's
  tray; there is no X11 here), and passive indicators, as in the
  extension. Indicators are not shown on the lock screen.

## Idle and power

- **Dimming** sets the backlight to 30% at once, as
  gnome-settings-daemon's default does over a short fade, and only where
  there is a backlight gniri can set.
- **No automatic suspend.** GNOME suspends an idle laptop after 15
  minutes on battery. gniri turns the screens off and locks; logind
  suspends on a closed lid.
- **What holds idleness off.** niri counts the idle time, and stops while
  a program asks it to over the Wayland idle-inhibit protocol (video
  players, Firefox) or over D-Bus (`org.freedesktop.ScreenSaver`, whose
  name niri owns). Programs that only ask GNOME's session manager are not
  heard. While something holds it off the screen neither dims, turns off
  nor locks by itself. A locked screen still turns off 15 seconds after
  the last input: gniri asks niri for that timer in a form that counts
  only input (`ext-idle-notify` version 2). The Caffeine toggle is such a
  request of gniri's own, given back while the screen is locked.
- **Settings** are in gniri's config file (`[idle]`, `[lock]`), not in
  GNOME Settings.

## Light style

GNOME Shell has a light stylesheet, and shows it in one case only: the
desktop's colour scheme is "prefer light", which no switch in GNOME sets
(the Dark Style switch changes between "prefer dark" and no preference,
and the shell is dark for both). gniri has a setting for the four rules
GNOME knows (`[appearance] style`).

- **The shell follows the Dark Style switch.** The default is GNOME
  Classic's rule, light unless the switch says dark, so that one switch
  changes the shell and the applications together. `"prefer-dark"` is
  GNOME's own.
- **Not compared.** GNOME was never captured in its light style. gniri's
  is the same theme compiled for the other variant, as GNOME's own is,
  and blur-my-shell's light styles ported from its source; the theme's
  base colours are checked against GNOME's compiled light stylesheet.
- **The blur is the dark style's.** blur-my-shell keeps its blur, dimmed
  to 60%, and lays light tints on it; it has a brighter blur for the
  light style which is off by default, and gniri does not have it. So the
  overview's background is as dark as ever.
- **What lies on that background is white**: the names of applications in
  the app grid and among the results, and "No results". The extension
  writes them in black, which is hard to read there.
- **The lock screen, the on-screen display's bar and the overview's own
  texts** are dark in both, as in GNOME.
- **A changed `style` setting** reaches the shell at once, and the lock
  screen and the polkit agent when they next start; all three follow the
  desktop's colour scheme as it changes.

## Language

gniri has no translations of its own. Its texts are GNOME's, word for
word, and it looks them up in the catalogs GNOME installs: GNOME Shell's,
gnome-desktop's (the clock), gnome-bluetooth's (the pairing dialog) and
NetworkManager's (the names of the kinds of network). Where those are
installed for the user's language, gniri is in that language.

- **gniri's own texts stay English**: the few GNOME has no text for, such
  as "Disconnecting…" beside a Bluetooth device (GNOME shows a spinner)
  and what the lock screen says when PAM cannot be asked.
- **Which language.** Texts and the formats dates are written in follow
  `LC_MESSAGES` (and `LANGUAGE`); the names of months and weekdays follow
  `LC_TIME`. GNOME translates a date's format in the language of
  `LC_TIME`, so with two different languages set there a date can come
  out in the one's order with the other's names.
- **Applications' names** are in the user's language where their desktop
  entries have them, and a search finds an application by its English
  name too. Entries that leave their translation to a catalog of their
  own (`X-GNOME-Gettext-Domain` and the like) show in English.
- **Right-to-left languages** have their texts; the layout is not
  mirrored.
- **Not compared.** The reference was captured in English.

## Settings

- **What the shell itself changes** (how the applications are arranged,
  Do Not Disturb and Night Light) is kept in a state file,
  `~/.local/state/gniri/state.toml`, which is the shell's to write. One
  that cannot be read is set aside and the shell starts afresh.
- **One file.** What GNOME keeps in GSettings and shows in GNOME Settings
  is, as far as gniri has it, in `~/.config/gniri/config.toml`
  (docs/CONFIG.md). A change to the file takes effect at once. GNOME
  Settings' own pages for the same things (the dash's favourites, the
  search providers, blank-screen delay, night light) change nothing in
  gniri.
- **The one exception** is the dark style, which is the setting
  applications read.

## Claude Code

GNOME has nothing like it. Super+G goes to the Claude Code session that
has waited longest for you, and on to the next each time.

- **The indicator** sits after the workspace dots, where GNOME has
  nothing, in a narrow button like the tray's, drawn in towards the dots.
  It takes the dots' colours only for a session whose terminal gniri can't
  find.
- **Its menu** opens below it like an application's indicator menu. Its
  rows go to the session's terminal. The arrow at a row's end unfolds the
  last answer and a reply field under it, drawn as an open submenu; no
  GNOME menu has a reply field.
- **Workspace dots** turn orange and bounce while a session on their
  workspace waits for you, and take the accent colour, bounce once and
  then breathe while one has a turn you haven't seen. GNOME's dots only
  show which workspace is active.
- **Arrows beside the dots** point at the screens where a session wants
  you, in the dots' colours: the one to the left before the dots, the
  others after them. They bounce and breathe as the dots do, and the one
  under the pointer is lighter and larger too. The dots and the indicator
  slide over to make room for them.
- **The terminal** of a session with a turn you haven't seen is marked
  urgent in niri until you focus it, and that of a session that waits
  whenever you are elsewhere. GNOME marks no window for this.
- **The card** for Claude's questions looks and moves like a menu, but
  opens by itself, like a notification banner. Unlike either, it never
  takes the keyboard on its own.
- **Finished turns** pop up as smaller cards under the indicator, not as
  banners at the top centre, and stack instead of queueing. A banner goes
  after 4 seconds; these stay for 10. As over a banner, the pointer keeps
  them, and they go 200 ms after it leaves.
- **The computer-use pill** looks like the screen-sharing indicator, with
  the name of the tool Claude runs. GNOME's stops the sharing when clicked;
  this one opens the Claude menu, which can take the desktop back.

## Compositor-owned

- **Hiding the panel.** niri draws fullscreen windows above the top layer,
  which hides the panel as GNOME does, but without GNOME's slide animation.
- **Power button and lid.** niri and logind handle them. GNOME's own
  handling (asking, suspending, ignoring) is not reproduced.
