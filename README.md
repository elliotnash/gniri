# gniri

> [!NOTE]
> This is a personal project, made to be a desktop shell that works exactly the 
> way I want. It is written almost entirely by LLMs, with little human oversight. 
> Bug reports and pull requests are still welcome.

gniri is a desktop shell for the [niri](https://github.com/YaLTeR/niri)
compositor. It looks like GNOME Shell 51 with the blur-my-shell extension,
and is written in Rust with GTK 4 and libadwaita.

![Quick settings open over a terminal and Files](docs/images/desktop.svg)

It provides:

- a top bar, wallpaper and blurred overview backdrop
- quick settings for sound, networks, VPNs, Bluetooth, power, brightness,
  dark style, night light and Caffeine, which keeps the screen awake
- notifications, a calendar, world clocks and media controls
- a search entry, dash and app grid in niri's overview
- a quick search that opens over the desktop
- a lock screen, with dimming and locking when idle
- dialogs for passwords, Bluetooth pairing, logging out and powering off

It doesn't need GNOME Shell or gnome-settings-daemon. It talks directly to
PipeWire or PulseAudio, NetworkManager, BlueZ, UPower, a power-profiles
daemon and logind, and hides the controls for any that are missing.

**Status:** built for and used on one laptop, with Fedora 45, niri 26.04 and
a screen scale of 1.25. Expect rough edges elsewhere. Translations come from
GNOME Shell, if you have them installed.

## Install

You need GTK 4.24, libadwaita 1.10, niri 26.04 and Rust 1.93 or later. Other
niri versions may not work. On Fedora:

```
sudo dnf install rust cargo gtk4-devel libadwaita-devel gtk4-layer-shell-devel \
    glib2-devel pulseaudio-libs-devel pam-devel
cargo xtask install
```

This installs gniri under `~/.local`. To install it for the whole system,
including the lock screen's PAM files:

```
cargo xtask install --prefix /usr --destdir target/stage
sudo cp -a target/stage/. /
```

To remove it, run `cargo xtask uninstall` with the same options.

## Set up

**1. Include gniri's niri config.** Add this to `~/.config/niri/config.kdl`,
after your own `binds`, with the path the installer printed:

```kdl
include "/home/you/.local/share/gniri/gniri.kdl"
```

It adds gniri's key binds, makes room for the dash in the overview, and sets
the blur for every app to match blur-my-shell. To change a bind, set the same
key after the `include` line.

**2. Start gniri with niri.** Use the systemd service, which restarts gniri
if it fails or freezes:

```
systemctl --user daemon-reload
systemctl --user add-wants niri.service gniri.service
```

Or add `spawn-at-startup "/home/you/.local/bin/gniri"` to niri's config.

**3. Turn off what gniri replaces:**

- other bars, such as waybar
- notification daemons, such as mako, dunst or swaync
- idle and lock programs, such as swayidle and swaylock
- other polkit agents
- `nm-applet`, if you want gniri to ask for Wi-Fi passwords

**4. On Fedora, start the keyring too.** niri doesn't start oo7, Fedora's
keyring service. Without it, apps start gnome-keyring instead, which can't
see your saved passwords. Run this from the repository, then log out and in:

```
systemctl --user add-wants niri.service oo7-daemon.service
mkdir -p ~/.local/share/dbus-1/services
cp data/dbus/org.freedesktop.secrets.service ~/.local/share/dbus-1/services/
```

Skip this step if your login screen starts gnome-keyring itself
(`pam_gnome_keyring`).

**5. If you use Claude Code, add gniri's plugin.** gniri sees your running
sessions without it. With it, you can answer Claude's questions and reply
from the bar, and see your plan's limits. Use the path the installer
printed:

```
claude plugin marketplace add /home/you/.local/share/gniri/claude
claude plugin install gniri@gniri
```

Sessions started before this pick it up when they restart.

## Settings

Settings go in `~/.config/gniri/config.toml`. Start from
`data/config.example.toml`, and see `docs/CONFIG.md` for every setting. gniri
draws no wallpaper until you set one.

Changes apply as soon as you save. If the file has a mistake, gniri keeps the
old settings and shows a notification.

## Using it

| Key | Opens |
|---|---|
| Super+Space | Quick search |
| Super+A | All applications |
| Super+G | Claude's question, to answer with the keyboard; else the Claude Code session that has waited longest for you, and again for the next |
| Super+Shift+G | The Claude menu |
| Super+Alt+L | Lock screen |
| Ctrl+Alt+Delete | Power-off dialog |

The volume and brightness keys work too. `gniri msg --help` lists the same
actions as commands.

### The bar

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/images/menus.svg">
  <source type="image/avif" srcset="docs/images/menus.avif">
  <img alt="Choosing a Wi-Fi network, switching to the light style, and opening the calendar after a notification" src="docs/images/menus.svg">
</picture>

Click the icons on the right for quick settings, and the clock for the
calendar, notifications and music.

### The overview

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/images/overview.svg">
  <source type="image/avif" srcset="docs/images/overview.avif">
  <img alt="Opening the overview, going to another workspace, and opening a folder in the app grid" src="docs/images/overview.svg">
</picture>

Open niri's overview as usual, or click the left end of the bar. Windows work
as they do in niri. Type to search, or use the dash to open applications.

Drag applications to rearrange the dash and the app grid, or to make folders.
Right-click one for its windows and other actions.

### The quick search

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/images/search.svg">
  <source type="image/avif" srcset="docs/images/search.avif">
  <img alt="Looking up a word, doing a sum, and writing a task for Claude in the quick search" src="docs/images/search.svg">
</picture>

The quick search finds applications, open windows and results from other apps,
such as Files. It also does calculations, runs system actions such as "lock"
or "restart", and searches the web.

Paste a path to open the file or folder there. It has to start with `/`, `~`
or `file://`. If it doesn't exist, you get the nearest folder that does.

It also finds Claude Code sessions by name or folder: a running one takes you
to its terminal, and an old one resumes in a new terminal. Type a sentence of
three words or more to start a new session on it, in one of the last three
folders you used Claude Code in. If your sentence names one of them, that one
comes first.

| Key | Action |
|---|---|
| Arrows | Choose a result |
| Enter | Open it |
| Ctrl+Enter | Show a file or folder in Files, or open a calculation in Calculator |
| Ctrl+1 to Ctrl+9 | Open an application by number |
| Ctrl+Up, Ctrl+Down | Move between sections |
| Tab | Show one section at a time |
| Escape | Go back a step, then close |

The arrows, Enter, Escape and Ctrl+number also work when you search in the
overview.

Both searches remember which application you open for what you type, and rank
it higher next time. To turn this off, set `learn = false` under `[search]`.

### Locking, idleness and passwords

> [!IMPORTANT]
> Before you first lock the screen, read "The real session" in
> `docs/TESTING.md`. It explains how to get back in if the lock screen fails.

gniri locks the screen before the machine sleeps and after five minutes
without input. You can change the delays in the settings, or turn on Caffeine
to keep the screen awake.

The lock screen checks your password or fingerprint through PAM. If you
installed under `~/.local`, copy its PAM files from the repository:

```
sudo cp data/pam/gniri data/pam/gniri-fingerprint /etc/pam.d/
```

They are written for Fedora, and say what to change elsewhere. Without them,
gniri uses the system's own PAM services, which on some systems wait for a
fingerprint before checking a password.

### Wi-Fi and Bluetooth

Click a Wi-Fi network to join it, and gniri asks for the password if it needs
one. Set up networks that need a user name or certificate in another settings
application first.

The Bluetooth menu connects devices you have already paired. Pair new ones in
GNOME Settings or with `bluetoothctl`.

### Claude Code

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/images/claude.svg">
  <source type="image/avif" srcset="docs/images/claude.avif">
  <img alt="Answering a question from Claude on another workspace, then going to the session when it is done" src="docs/images/claude.svg">
</picture>

While Claude Code runs, an asterisk shows after the workspace dots. The
dots say where a session wants you. While one waits for you, the dot of the
workspace its terminal is on turns orange and bounces; after a turn you
haven't seen, it takes the accent colour, bounces once and breathes. For a
terminal on another screen, an arrow beside the dots points to that screen,
in the same colours. The asterisk itself turns that colour only for a
session whose terminal gniri can't find. Click a marked dot or an arrow to
go to the session, any other dot to go to its workspace, and the current
workspace's dot to open the overview.

The terminal's window is urgent in niri too, which a niri `border` with an
`urgent-color` shows: until you go there after a finished turn, and whenever
you are elsewhere while the session waits.

Click the asterisk for a menu that lists the sessions by what they need:
click one to go to its terminal, on whatever workspace or screen it is. With the
plugin (set-up step 5), the arrow beside a session shows its last answer and
takes a short reply: Enter sends it, Ctrl+Enter puts it in the session's
prompt and takes you there to finish it. The menu also shows how much of your
plan's limits you have used.

When Claude asks a question, wants to go ahead with a plan or asks
permission, a card pops up under the asterisk. Click an answer, or press
Super+G and then its number. "Other…" and "No…" let you type instead, Escape
gives the keyboard back, and the terminal button takes you to the session.
The card leaves the keyboard alone until you ask, and doesn't pop up for a
session whose terminal you're in. Whatever you answer first, there or in the
terminal, counts.

When a session finishes a turn while you're elsewhere, its name, folder and
the start of its answer pop up under the asterisk for ten seconds, or for as
long as the pointer rests on them. Turns that finish meanwhile stack on top,
up to four. Click the answer to open the menu with that session unfolded,
ready for a reply. They stay away during Do Not Disturb, and while the screen
is shared they show no answer. Claude Code's own "waiting for your input"
notification then says less, a minute later: turn it off in Claude Code's
`/config` by setting its notifications to `notifications_disabled`.

While a session drives the desktop through `niri-computer-use`, an orange
pill beside the system indicators says what it is doing; it is outlined
while it waits for you to allow it. Its menu names the session,
goes to it, and has "Take Back the Desktop", which runs
`niri-computer-use stop`.

### More than one screen

Every screen gets a bar, unless you choose which ones with `outputs` under
`[panel]`. You can plug screens in and out while gniri runs.

## Documentation

- `docs/CONFIG.md`: every setting
- `docs/FIDELITY.md`: where gniri differs from GNOME Shell, and why
- `docs/TESTING.md`: how to test gniri
- `docs/DECISIONS.md`: design decisions and the experiments behind them

## Licence

GPL-3.0-or-later; see `COPYING`. The theme is ported from gnome-shell
(GPL-2.0-or-later) and follows blur-my-shell (GPL-3.0). Files copied unchanged
from gnome-shell are in `crates/theme/scss/upstream` and
`crates/shell/resources/icons`.

The pictures in `docs/images` show the wallpaper
[Progressive Trout](https://gitlab.gnome.org/GNOME/gnome-backgrounds) by Jakub
Steiner, cropped and resized, and are under its licence,
[CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/).
