# gniri

> [!NOTE]
> This is a personal project, made to be a desktop shell that works exactly the
> way I want. It is written almost entirely by LLMs, with little human oversight.
> Bug reports and pull requests are still welcome.

gniri is a desktop shell for the [niri](https://github.com/YaLTeR/niri)
compositor, written in Rust with GTK 4 and libadwaita. It started as a close
copy of GNOME Shell 51 with the blur-my-shell extension, and is growing a style
of its own.

![Quick settings open over a terminal and Files](docs/images/desktop.svg)

## Features

- Top bar, wallpaper and a blurred overview background
- Quick settings for sound, networks, VPNs, Bluetooth, power, brightness, dark
  style, night light and Caffeine (which keeps the screen awake)
- Notifications, calendar, world clocks and media controls
- What's playing, beside the clock, with its lyrics
- Search, dash and app grid in niri's overview
- Quick search that opens over whatever you're doing
- Lock screen, with automatic dimming and locking
- Dialogs for passwords, Bluetooth pairing, logging out and powering off
- Claude Code sessions in the bar, so you can see when one needs you and answer
  it from there

You don't need GNOME Shell or gnome-settings-daemon. gniri talks directly to
PipeWire or PulseAudio, NetworkManager, BlueZ, UPower, logind and a
power-profiles daemon. If you don't have one of these, its controls are hidden.

I use gniri on one laptop, with Fedora 45, niri 26.04 and a screen scale of
1.25. Expect rough edges on anything else. Translations come from GNOME Shell,
so you only get them if it's installed.

## Install

You need GTK 4.24, libadwaita 1.10, niri 26.04 and Rust 1.93 or later. Other
versions of niri may not work.

On Fedora, install the dependencies and then gniri:

```
sudo dnf install rust cargo gtk4-devel libadwaita-devel gtk4-layer-shell-devel \
    glib2-devel pulseaudio-libs-devel pam-devel
cargo xtask install
```

This installs to `~/.local`. To install for the whole system instead, including
the lock screen's PAM files:

```
cargo xtask install --prefix /usr --destdir target/stage
sudo cp -a target/stage/. /
```

To uninstall, run `cargo xtask uninstall` with the same options.

## Setup

### 1. Include gniri's niri config

Add this to `~/.config/niri/config.kdl`, after your own `binds`. The installer
prints the right path for you.

```kdl
include "/home/you/.local/share/gniri/gniri.kdl"
```

This adds gniri's key binds and blur settings, and makes room for the dash in
the overview. If you want to change a bind, set the same key again after the
`include` line.

### 2. Start gniri with niri

The systemd service is the best way, because it restarts gniri if it crashes or
freezes:

```
systemctl --user daemon-reload
systemctl --user add-wants niri.service gniri.service
```

If you'd rather not use systemd, add
`spawn-at-startup "/home/you/.local/bin/gniri"` to your niri config instead.

### 3. Turn off anything gniri replaces

- other bars, such as waybar
- notification daemons, such as mako, dunst or swaync
- idle and lock programs, such as swayidle and swaylock
- other polkit agents
- `nm-applet`, if you want gniri to ask for Wi-Fi passwords

### 4. Start the keyring (Fedora only)

Fedora keeps your saved passwords in a service called oo7, which niri doesn't
start. Without it, apps start gnome-keyring instead, and that can't see your
saved passwords. To fix this, run the following from the repository, then log
out and back in:

```
systemctl --user add-wants niri.service oo7-daemon.service
mkdir -p ~/.local/share/dbus-1/services
cp data/dbus/org.freedesktop.secrets.service ~/.local/share/dbus-1/services/
```

Skip this if your login screen already starts gnome-keyring
(`pam_gnome_keyring`).

### 5. Add the Claude Code plugin (optional)

gniri shows your Claude Code sessions without the plugin. Adding it lets you
answer questions and send replies from the bar, and see how much of your plan's
limits you've used. The installer prints the right path here too.

```
claude plugin marketplace add /home/you/.local/share/gniri/claude
claude plugin install gniri@gniri
```

Restart any sessions that were already running.

## Settings

gniri reads its settings from `~/.config/gniri/config.toml`. Copy
[`data/config.example.toml`](data/config.example.toml) to get started, and see
[`docs/CONFIG.md`](docs/CONFIG.md) for what each setting does. You'll want to
set a wallpaper first, as there isn't one by default.

Changes apply as soon as you save. If you make a mistake, gniri tells you in a
notification and keeps using the old settings.

## Usage

| Key | Action |
|---|---|
| Super+Space | Open quick search |
| Super+A | Show all applications |
| Super+G | Answer Claude, or go to the session that has waited longest |
| Super+Shift+G | Open the Claude menu |
| Super+Alt+L | Lock the screen |
| Ctrl+Alt+Delete | Open the power-off dialog |

The volume and brightness keys work too. You can also do all of this from a
terminal or script: see `gniri msg --help`.

### Top bar

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/images/menus.svg">
  <source type="image/avif" srcset="docs/images/menus.avif">
  <img alt="Choosing a Wi-Fi network, switching to the light style, and opening the calendar after a notification" src="docs/images/menus.svg">
</picture>

Click the icons on the right for quick settings, or the clock for your calendar,
notifications and music.

**Music:** while something plays, its cover and title sit left of the clock, and
the ring around the cover fills as the song goes on. Point at it for the
buttons, click the cover to pause, or click the title to open the player. It
changes width to fit the words, but keeps still while you point at it or the
clock. To hide all of this, set `media = false` under `[panel]`.

**Lyrics:** the title gives way to each line as it's sung. Where the lyrics have
a time for every word, the words light up one by one. To find them, gniri sends
the song's title, artist, album and length to [LRCLIB](https://lrclib.net),
[LyricsPlus](https://github.com/ibratabian17/lyricsplus) and
[Better Lyrics](https://betterlyrics.org), and nothing about you beyond what any
website sees. It never looks up what a web browser plays. To turn lyrics off,
set `enabled = false` under `[lyrics]`.

Every monitor gets a bar. To choose which ones do, set `outputs` under `[panel]`.

**Wi-Fi:** click a network to join it, and gniri asks for the password if it
needs one. If a network needs a user name or certificate, set it up in another
settings app first.

**Bluetooth:** the menu connects devices you've already paired. Pair new ones in
GNOME Settings or with `bluetoothctl`.

### Overview

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/images/overview.svg">
  <source type="image/avif" srcset="docs/images/overview.avif">
  <img alt="Opening the overview, going to another workspace, and opening a folder in the app grid" src="docs/images/overview.svg">
</picture>

Open niri's overview as you normally would, or click the left end of the bar.
Windows behave as they always do in niri. Start typing to search, or open an app
from the dash.

You can drag apps to rearrange the dash and the app grid, or to make folders.
Right-click an app to see its windows and other actions.

### Quick search

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/images/search.svg">
  <source type="image/avif" srcset="docs/images/search.avif">
  <img alt="Looking up a word, doing a sum, and writing a task for Claude in the quick search" src="docs/images/search.svg">
</picture>

Press Super+Space and type. You can:

- open apps, switch to open windows, and search inside other apps such as Files
- do calculations
- run system actions, such as "lock" or "restart"
- search the web
- paste a path starting with `/`, `~` or `file://` to open it. If it doesn't
  exist, you get the nearest folder that does.
- find a Claude Code session by name or folder. Running sessions open in their
  own terminal, and old ones resume in a new one.
- start a new Claude Code session by typing three or more words. You can pick
  from the last three folders you used, and naming one puts it first.

| Key | Action |
|---|---|
| Arrows | Choose a result |
| Enter | Open it |
| Ctrl+Enter | Show a file or folder in Files, or open a calculation in Calculator |
| Ctrl+1 to Ctrl+9 | Open an app by number |
| Ctrl+Up, Ctrl+Down | Move between sections |
| Tab | Show one section at a time |
| Escape | Go back a step, then close |

Searching in the overview supports the arrows, Enter, Escape and Ctrl+number.

Both searches learn which app you open for what you type, and rank it higher
next time. To turn this off, set `learn = false` under `[search]`.

### Lock screen

> [!IMPORTANT]
> Before you lock the screen for the first time, read
> [Testing in a real session](docs/TESTING.md#testing-in-a-real-session). It
> explains how to get back in if the lock screen fails.

gniri locks the screen when your computer goes to sleep, and after five minutes
without input. You can change these in the settings, or turn on Caffeine to keep
the screen awake.

You can unlock with your password or fingerprint, which gniri checks through
PAM. If you installed to `~/.local`, you need to copy the PAM files yourself:

```
sudo cp data/pam/gniri data/pam/gniri-fingerprint /etc/pam.d/
```

They're written for Fedora, with comments on what to change for other systems.
Without them gniri falls back to the system's PAM services, and some of those
make you wait for the fingerprint reader before you can use your password.

Unlocking with your password also unlocks your keyring if it's still locked, as
it is after an automatic login. This needs the PAM files too, and a fingerprint
can't do it.

### Claude Code

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/images/claude.svg">
  <source type="image/avif" srcset="docs/images/claude.avif">
  <img alt="Answering a question from Claude on another workspace, then going to the session when it is done" src="docs/images/claude.svg">
</picture>

An asterisk appears in the bar while Claude Code is running. To read Claude's
answers and reply from the bar, you need
[the plugin](#5-add-the-claude-code-plugin-optional).

**Finding the session that needs you.** The workspace dots change colour to show
where it is:

| Dot | Meaning |
|---|---|
| Orange, bouncing | A session is waiting for you |
| Accent colour, slowly pulsing | A session finished and you haven't looked yet |

Click the dot to go there, or press Super+G to go to the session that has waited
longest, and again for the next one. If the session is on another monitor, an
arrow next to the dots points to it. If gniri can't find its terminal, the
asterisk changes colour instead.

The terminal's window is also marked as urgent in niri, so you can highlight it
by setting `urgent-color` on your niri `border`.

**Answering questions.** When Claude asks a question, wants permission or has a
plan to approve, a card opens under the asterisk. Click an answer, or press
Super+G and then its number. Choose "Other…" or "No…" to type a reply, and press
Escape to give the keyboard back to your window. The card never takes the
keyboard by itself, and you won't see one for the terminal you're already in.
You can still answer in the terminal, and whichever answer comes first counts.

**Finished turns.** When a session finishes while you're somewhere else, the
start of its answer pops up for ten seconds, or for as long as your pointer is
on it. Click it to read the rest and reply. Nothing pops up during Do Not
Disturb, and the answer is left out while you're sharing your screen.

Claude Code sends its own "waiting for your input" notification a minute later.
To turn it off, open `/config` in Claude Code and set notifications to
`notifications_disabled`.

**Sessions menu.** Click the asterisk to see all your sessions and your plan's
limits. Click a session to go to its terminal, or the arrow beside it to read
its last answer and reply. Enter sends the reply. Ctrl+Enter takes it to the
terminal so you can finish it there.

**Plan limits.** With the plugin, a ring round the asterisk shows how much of
your plan's limits you've used, clockwise from the top: the 5-hour limit in your
accent colour and the weekly one in a paler shade, with a small break where the
shorter one ends. A limit turns amber at 80% and red at 95%, in the ring and in
the menu. `usage_warning` and `usage_critical` in the config file change those
points, and `usage_ring = false` turns the ring off. To see a number beside the
asterisk as well, set `usage_percent` to `"five_hour"`, `"weekly"` or
`"higher"`, whichever limit is fuller.

**Computer use.** While Claude controls your desktop through
`niri-computer-use`, an orange pill in the bar shows what it's doing. The pill
is outlined when Claude is waiting for your permission. To stop it, click the
pill and choose "Take Back the Desktop".

## Documentation

- [Configuration](docs/CONFIG.md): every setting
- [Differences from GNOME Shell](docs/FIDELITY.md), and the reasons for them
- [Testing](docs/TESTING.md): how to test gniri
- [Design decisions](docs/DECISIONS.md), and what was measured to make them

## Licence

gniri is licensed under GPL-3.0-or-later; see [`COPYING`](COPYING).

The theme is ported from gnome-shell (GPL-2.0-or-later) and follows
blur-my-shell (GPL-3.0). Files copied unchanged from gnome-shell are in
`crates/theme/scss/upstream` and `crates/shell/resources/icons`.

The pictures in `docs/images` show the wallpaper
[Progressive Trout](https://gitlab.gnome.org/GNOME/gnome-backgrounds) by Jakub
Steiner and are under its licence,
[CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/).
