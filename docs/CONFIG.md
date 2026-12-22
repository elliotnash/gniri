# Configuring gniri

gniri has one file of settings:

```
~/.config/gniri/config.toml        ($XDG_CONFIG_HOME/gniri/config.toml)
```

Every setting is optional, and without the file gniri uses the defaults
given below. `data/config.example.toml` (installed as
`share/doc/gniri/config.example.toml`) has every setting commented out,
ready to copy:

```
mkdir -p ~/.config/gniri
cp data/config.example.toml ~/.config/gniri/config.toml
```

`gniri --config FILE` reads another file instead.

## Changes take effect at once

gniri watches the file. Save it and the change is there, with nothing to
restart: the clock, the wallpaper, the dash, the idle times and the rest
all follow. A menu that is open when its settings change closes.

A file with a mistake in it changes nothing. gniri keeps the settings it
had and says what is wrong in a notification, and on its standard error
(`journalctl --user -u gniri` when it runs as a service):

- a key gniri does not know is a mistake, not ignored, so a misspelt
  setting is reported instead of silently doing nothing;
- so is a value that makes no sense, such as a colour that is none.

At start, a file with a mistake means all defaults.

Two things are read only when a process starts. The lock screen is a
process of its own, started for each lock: it has the settings as they
are then. A wallpaper given on the command line (`--wallpaper`) wins over
the file's for as long as that gniri runs.

If the file is a symbolic link (as dotfile managers make them), gniri
notices changes of the file it points to, and when it points to another.

## Settings

### `[appearance]`

| Setting | Default | |
|---|---|---|
| `style` | `"prefer-light"` | The style of the shell itself: `"dark"`, `"light"`, `"prefer-light"` (light, and dark while the Dark Style switch is on) or `"prefer-dark"` (GNOME's rule: dark, unless the desktop's colour scheme is "prefer light", which no switch sets). |

With `"prefer-light"` the shell follows the Dark Style switch in the quick
settings, as applications do. GNOME Shell stays dark whatever it says;
`docs/FIDELITY.md` says what the light style is and is not.

### `[wallpaper]`

| Key | Default | |
|---|---|---|
| `image` | none | An image file, scaled to cover each output, as GNOME's "zoom" does. `~/` is your home directory. Any format GTK reads, JPEG XL among them. |
| `color` | none | A flat colour, `"#rgb"` or `"#rrggbb"`, used when there is no image. |

With neither, gniri draws no wallpaper: use that if another program
draws yours. The overview's blurred background and the lock screen's are
made from gniri's wallpaper, so with none they are one flat, dark colour.

### `[clock]`

The clock in the middle of the top bar.

| Key | Default | |
|---|---|---|
| `format` | `"24h"` | Or `"12h"`. The lock screen's clock follows it. |
| `show_date` | `true` | The date before the time. |
| `show_weekday` | `false` | The day of the week before that. |
| `show_seconds` | `false` | |

### `[panel]`

| Key | Default | |
|---|---|---|
| `show_battery_percentage` | `false` | The charge as a number beside the battery icon. |
| `media` | `true` | What is playing, left of the clock. |
| `outputs` | every output | The outputs that get a top bar, by connector name: `["eDP-1"]`. `niri msg outputs` lists the names. |

The search entry and the dash in the overview belong with the bar: an
output without one shows niri's overview as it is.

### `[lyrics]`

The lyrics of what is playing, in place of its title beside the clock.

| Key | Default | |
|---|---|---|
| `enabled` | `true` | Look lyrics up on the internet. |
| `providers` | all three | Who is asked: `"lrclib"`, `"lyricsplus"` and `"better-lyrics"`. All of them at once, so their order says nothing. |

Each provider is sent the title, the first artist, the album and the length
of a song once it has played for a moment, and that it is gniri that asks.
Songs without an artist or a length are not looked up, nor is anything a web
browser plays. With `media = false` under `[panel]` nothing is.

What is found is kept in `~/.cache/gniri/lyrics`, a file for each song, so that
it is asked for once. A song without lyrics, or without a time for each word,
is asked for again after two weeks, and one that has not played for half a year
is forgotten. The files say what you have listened to: delete the directory
whenever you like.

### `[date_menu]`

The menu under the clock.

| Key | Default | |
|---|---|---|
| `week_start` | the locale's | The day a week starts on in the calendar: `"sunday"`, `"monday"` or `"saturday"`. Unset, it is the day the locale starts a week on. |
| `world_clocks` | `true` | The world clocks card: the places GNOME Clocks keeps clocks for, their times, or "Add World Clocks…" without any. A click starts GNOME Clocks; the card is hidden when that is not installed. |
| `weather` | `true` | The "Select Weather Location…" card, likewise for GNOME Weather. |

### `[night_light]`

| Key | Default | |
|---|---|---|
| `temperature` | `2700` | The colour temperature of the screen while Night Light is on, in kelvin, from 1700 to 4700. Lower is warmer. |

Night Light is on while its toggle in the quick settings is; there is no
schedule.

### `[caffeine]`

The Caffeine toggle in the quick settings, which keeps the screen awake:
it neither dims, turns off nor locks by itself. It rests on the lock
screen, which turns off as usual, and goes on once you unlock.

| Key | Default | |
|---|---|---|
| `durations` | `[15, 30, 60]` | The times its menu offers beside "Infinite", in minutes, up to a week. |
| `fullscreen` | `true` | Stay awake while a fullscreen window is in view, too. |
| `popup` | `true` | Show "Caffeine enabled" or "Caffeine disabled" on the on-screen display when it is switched, or when its time is up. |
| `restore` | `false` | Switch it on again when gniri starts, if it was on when gniri last ended. A timer goes on with what is left of it. |

A click on the toggle switches it on until it is switched off. `gniri msg
caffeine` does the same, for a key: `gniri msg caffeine on`, `off`, and
`--for 45` for that many minutes.

### `[idle]`

What happens when nobody touches the machine. A video or a call that asks
the compositor to stay awake holds all of it off, except that a locked
screen still turns off 15 seconds after the last input.

| Key | Default | |
|---|---|---|
| `blank_after` | `300` | Seconds without input after which the screens fade to black and turn off, ten seconds later (GNOME's "Blank Screen Delay"). Input while they fade brings everything back. `0` for never. |
| `dim` | `true` | Dim the screen for the last fifth of that time. |

### `[lock]`

| Key | Default | |
|---|---|---|
| `automatic` | `true` | Lock when the screens turn off for idleness. |
| `delay` | `0` | Seconds between the screens starting to fade and the lock; never less than the ten seconds of the fade, as in GNOME. |
| `on_suspend` | `true` | Lock before the machine sleeps. |

`gniri msg lock`, the lock button in the quick settings and
`loginctl lock-session` lock whatever these say.

### `[dash]`

| Key | Default | |
|---|---|---|
| `favorites` | GNOME's | The applications that are always in the dash, in order, by desktop entry: the name of a file in `/usr/share/applications` or `~/.local/share/applications`, with or without `.desktop`. One that is not installed is left out. Dragging applications to and from the dash changes the list the dash shows (kept in the state file, below) until this setting is changed. |
| `icon_size` | as large as fits | The size of the dash's icons: 16, 22, 24, 32, 48 or 64. |

GNOME's favourites are Firefox, Calendar, Files, Software, Text Editor and
Calculator.

### `[search]`

| Key | Default | |
|---|---|---|
| `providers` | `true` | Ask the applications that offer search results (Files, Calculator, Characters, Software and so on) beside finding applications by name. |
| `disabled` | none | Applications that are not asked, by desktop entry: `["org.gnome.Software"]`. Those hidden from a search's ⋮ menu are left out too; they are kept in the state file, below. |
| `learn` | `true` | Remember which application was opened for what was typed, in the overview's search and the quick search, and put it first the next time (kept in the state file, below). `false` goes by how well each matches and how much it is used, and forgets what was remembered. |

### `[quick_search]`

| Key | Default | |
|---|---|---|
| `web_search` | `"https://www.google.com/search?q={}"` | The address the quick search's last row opens, with what was typed in place of `{}`: `"https://duckduckgo.com/?q={}"`. `""` leaves the row out. |

### `[tray]`

The applications' indicators: the icons applications such as chat clients
and device managers put in the bar.

| Key | Default | |
|---|---|---|
| `max_icons` | `4` | How many of them the bar shows, left of the system status icons. The others are in the menu of the "⋯" button beside them. `0` puts them all there. Which ones are on the bar, and in what order, is changed by dragging them (kept in the state file, below). |

### `[claude]`

Claude Code's sessions: see "Claude Code" in the README.

| Key | Default | |
|---|---|---|
| `enabled` | `true` | Follow the sessions that run, and show them. |
| `cards` | `true` | Pop Claude's questions, plans and permission prompts up on a card under the bar, to answer there. Needs gniri's plugin. Off, they are answered from the menu or the terminal. |
| `finished` | `true` | Pop a turn that finishes while its terminal is not in front up under the bar for ten seconds, with the start of its answer when the plugin runs. |
| `terminal` | the first found | What opens a new terminal window running a command, the command after it: `["ghostty", "-e"]`. Used to resume and attach to sessions. Without it, the first terminal found, as for applications that run in one. |
| `usage_ring` | `true` | Draw a ring round the indicator's icon for how much of the plan's limits is used: the 5-hour limit in the accent colour, the weekly one paler. Needs gniri's plugin. |
| `usage_percent` | `"none"` | Show a percentage beside the indicator's icon: `"five_hour"`, `"weekly"`, or `"higher"` for whichever limit is fuller. Needs gniri's plugin. |
| `usage_warning` | `80` | The percentage of a plan limit from which the ring and the menu draw it in amber. |
| `usage_critical` | `95` | The percentage from which they draw it in red. At most 100, and not below `usage_warning`. |

### `[commands]`

| Key | Default | |
|---|---|---|
| `settings` | `"gnome-control-center"` | The settings application, started as `<settings> <panel>` by entries such as "Power Settings" (the panels are `power`, `wifi`, `network`, `bluetooth` and `sound`). `""` hides those entries, as does a program that is not installed. |

## What the shell keeps itself

`~/.local/state/gniri/state.toml` (`$XDG_STATE_HOME/gniri/`) is the
shell's own: the arrangement of the app grid and its folders, the dash's
favourites once something has been dragged to or from it, whether Do Not
Disturb and Night Light are on (and Caffeine, with `restore`), how much
each application is used (for the quick search's recent applications and
the order of a search's), what was typed to open an application from a
search (unless `learn` is off), the search sections hidden from their ⋮
menu, and where the applications' indicators were dragged. Delete it to
start again from GNOME's arrangement and the config file's favourites.

## What is not in this file

- **Keys.** The volume, brightness, lock, app-grid and quick-search keys
  are binds in niri's config. `gniri.kdl`, the fragment niri's config
  includes, has them; a bind of the same key after the `include` line replaces one.
- **Blur and the overview's zoom** are niri's too, and are in the same
  fragment.
- **Dark style** is the desktop-wide `color-scheme` setting that
  applications read (`gsettings get org.gnome.desktop.interface
  color-scheme`); the toggle in the quick settings sets it.
- **Do Not Disturb and Night Light** are toggles of the quick settings. gniri
  starts with them as they were (kept in the state file, above).
- **The lock screen's password check** is PAM's: see "Lock screen" in the
  README.
