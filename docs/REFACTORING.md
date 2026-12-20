# Bugs and refactoring to do

Found while profiling every part of gniri in December 2026, and not done there.
Most of it was found by reading the code and not seen happen; "suspected" marks
what was not followed to the end. Delete an entry once it is done.

Paths are below `crates/`; `shell/` and `services/` leave out their `src/`.

## Bugs

### What was typed

- **A Bluetooth PIN is written to the command log**, which
  `gniri msg debug commands` prints: `services/bluetooth/agent.rs` derives
  `Debug` for `Command`. The polkit and network agents hide theirs.
- **Closed dialogs keep what was typed.** Closures in
  `shell/widgets/password_entry.rs` and `shell/dialogs/{auth,network,pairing}.rs`
  own the entry they are connected to, so it is never freed. For polkit that is
  until the session ends. Capture it weakly and clear it as the dialog closes.

### Things that stop working

- **The polkit agent is gone after polkitd restarts**, and for the session if
  it cannot register the first time: `services/polkit/backend.rs` registers
  once, and `shell/app.rs` starts the process once. The other two agents follow
  the name's owner.
- **A state file that cannot be read is written over.** `services/state.rs`
  `load` sets aside only what is not TOML, not what gives an I/O error or is not
  UTF-8. It also sets aside the whole file of a newer gniri.
- **One player that hangs stops all of them**: the calls in
  `services/mpris/backend.rs` have no time limit. Nor have those in `events`.
- **A player without `Position` starts over every 5 s**, as a missing position
  is read as 0 (`services/mpris/backend.rs`).
- **Night Light stays away** after another program had the gamma control, until
  an output appears (`services/night_light/backend.rs`, after `Failed`).
- **The locker gives up too soon** after it has given up once: `failures` in
  `services/session/backend.rs` goes back to 0 only with a lock that worked.
- **A picture's size from the bus can overflow**: `width * channels` is worked
  out as `i32` in `services/notifications/backend.rs` and
  `services/search/backend.rs`, so a picture without bytes can pass the checks.
- **A lasting error makes the Claude socket's thread spin**
  (`else { continue }` in `services/claude/backend.rs`).

### Things that show

- **What Enter opens can change under the fingers.** The selection in both
  searches is an index, so an answer from an earlier provider moves it to
  something else. The list also jumps to its top, and a button pressed but not
  yet let go loses its click. Keep the chosen target and the rows.
- **The lock's clock can be a minute behind after waking**, as the panel's:
  `Ticker` in `shell/services.rs` should start again on logind's
  `PrepareForSleep(false)`.
- **The Wi-Fi menu is scanned for once**, as it opens. GNOME asks again every
  15 s; `WIFI_SCAN_INTERVAL` is there and unused.
- **`[claude] enabled = false` does not stop Claude's service**, which goes on
  reading sessions and marking terminals urgent (`shell/claude/mod.rs`).
- **A waiting Claude card always says "now"**: the age is only written when
  something changes (`shell/claude/card.rs`).
- **The card's field folds without its animation**, hidden as it is told to
  fold, and its step pill jumps, as the dots are built anew.
- **An icon the theme does not have is a broken picture on the lock screen**
  (`shell/lock/notifications.rs`).
- **"3 more" is never translated** (`shell/overview/search_results.rs`); GNOME
  has the text.
- **The gap in the dash closes under an icon held still** when anything in the
  dash changes: `sync` in `shell/overview/dash.rs` takes it away first.
- **A window without a desktop entry leaves and comes back in the dash with each
  new title**, since items are matched by name too.
- **A dragged folder loses icons that are files** (`shell/overview/icon.rs`),
  and an icon can be picked up while it still glides back
  (`shell/overview/drag.rs`).
- **A row dragged in the tray's "⋯" menu is opaque**: the rule in `_tray.scss`
  beats the one in `_bms-popup.scss`.
- **A card or a finished turn that closes at once opens again** (rare): the idle
  callbacks in `shell/claude/{card,peek}.rs` don't ask whether it has closed.

### Things that go unnoticed

- **Sliders and the quick search's card are never freed**: closures on the
  widget own it (`shell/widgets/slider.rs`, `stage` in
  `shell/surfaces/quick_search.rs`).
- **A search provider installed while gniri runs** is not asked until a restart.
- **A config file behind a link** that is pointed elsewhere is read, but later
  edits of the new file are not noticed (`shell/app.rs`).
- **`collate` breaks ties the opposite way** in `services/network.rs` and
  `services/bluetooth.rs`. One of them is wrong.
- Each password dialog adds a style provider that stays (`add_rule`, from
  `shell/widgets/avatar.rs`).

### Checks and tools

- `check app-menus`, "Quit asks an application…", can't pass: the command it
  looks for has had two more fields since 46b837a.
- `every_translated_text_is_one_of_gnomes` fails where gnome-bluetooth's
  catalogs are missing. "Connecting…" is suspected to be in them.
- `check notifications` fails without `wlrctl`: the other branch leaves a
  notification behind.
- `check agents` waits for a first key to show with a condition that is always
  true.
- Two sessions write over each other's `target/visual/check.png` and other fixed
  names, and two `shot look` over everything.
- An interrupted `check`, `diff` or `shot` is suspected to leave its niri
  running; only `nest` catches the signal.
- `bench` lets a harmless "Broken pipe" through as it ends a session.

## Refactoring, what is worth most

1. **Opening and fading out** is written seven times, each a little different:
   `surfaces/{stage,osd,banner,tooltip,quick_search}.rs`, `dialogs/mod.rs`,
   `claude/card.rs`. Put "present, then open if still wanted" and "picture,
   close, then unmap" on `Frosted`, with the generation counter inside.
2. **Whether animations are on** is asked in 16 places, two of them functions.
   One `animated()` in `widgets/motion.rs`.
3. **One way to show an icon that is a name or a file.** `overview/icon.rs` (now
   with a cache), `widgets/picture.rs`, `lock/notifications.rs` and
   `tray/mod.rs` differ in their fallbacks and share nothing;
   `"application-x-executable"` is written in four files. Reading files on a
   thread would go there too.
4. **`set_class` lives in `overview/icon.rs`**, is wrapped in `folder.rs`, and is
   written out as an `if` in some 16 places. Move it to `widgets/`.
5. **D-Bus helpers in `services/bus.rs`**: the owner of a name and its changes,
   `GetAll`, process ids, time limits, and the queue that drops repeats, which
   the tray and mpris now each have. Every backend has its own, and what one
   learned (limits, registering again) the others lack. It settles several bugs
   above. `bus::within` takes a thread for each call; zbus's `method_timeout`
   needs none.
6. **The three agents** (polkit, network, Bluetooth) are one skeleton.
7. **`shell/services.rs`** (1,519 lines): `start` fills the same 40 fields once
   for a scene and once live, so each service is added twice. Split off the
   ticker, the saving, launching, and the scene's search.
8. **`xtask/src/check.rs`** (7,419 lines): a file per part, with one way to start
   and finish a part instead of 27.
9. **The two searches** (`surfaces/quick_search.rs`, `overview/search_results.rs`)
   share rows, numbers, "chosen or first" and the rebuilding: one keyed list.
10. **Outputs are watched in four ways**: `outputs.rs`, `dialogs/mod.rs`,
    `surfaces/quick_search.rs`, `caffeine.rs`. Only the first waits until the
    compositor has described a monitor. Let the others follow it.
11. **`menus::Open`** is a menu and five options of which the menu decides which
    are set. An enum would do, and shorten `show` in `surfaces/stage.rs`.
12. **One store for where Claude's sessions are.** `claude/{place,mod,card}.rs`
    each work it out, `place::follow` twice for each panel.

## Refactoring, by area

**Windows and surfaces**

- Layer windows built by hand beside `layer::window`: `osd.rs`, `tooltip.rs`,
  `banner.rs`, `claude/card.rs`. It lacks their anchors.
- The input region after a layout, in the same files and the stage's and the
  overview's.
- `surfaces/overview.rs`, `surfaces/quick_search.rs`, `claude/card.rs` and
  `activate` in `app.rs` do several things: keys, rows, the questions' view and
  each service's subscriptions could have files of their own.
- Timers: generation counters, `take().remove()` and the time to the next second
  are written out in `app.rs`, `claude/mod.rs`, `caffeine.rs`, `services.rs`,
  `lock/screen.rs` and others. One timer that ends with its owner, one debounce.
- "The focused output, else the first with a panel", five times.

**Overview and bar**

- Animations by hand where `motion::Eased` does it: `overview/app_grid.rs`,
  `overview/drag.rs`.
- "Is this point on that widget", five times; an icon's place during a move,
  twice; how much of the output is above the surface, three times.
- The folder repeats the theme's time, shades, size and radius.
- Names on hover, three times: the dash, the tray and `surfaces/tips.rs`.
- Press-to-drag, twice: `panel/tray.rs` and `tray/menu.rs`.
- The header of Claude's card and of a finished turn; the click that opens
  Claude's menu; the clamp and box of the application, tray and Claude menus.
- Callers of `show_icon` set `symbolic` themselves.
- The cover in the media control keeps a picture of itself by hand.
  `widgets/still.rs` does that.
- The tray works out each indicator's application for each bar.

**Quick settings, dates, messages, lock**

- The toggles with a menu (Wi-Fi, VPN, Bluetooth, power, Caffeine) repeat one
  pattern in `quick_settings/mod.rs`.
- `LocalTime` from a `glib::DateTime`, three times; the weekday's sum, twice; a
  race of two futures, twice (`futures_lite::future::or`).
- A length from a token: `style::pixels`, and by hand in `banner.rs`,
  `messages/list.rs`, `widgets/scroll_fade.rs`. A missing one is 0 in the one and
  a hidden default in the others. `pixels` always reads the dark theme.
- The dimmed wallpaper's colour, twice in `surfaces/wallpaper.rs`.
- Four wrappers in `dialogs/` with only `close(self)`.

**Services**

- Pictures: `hint_pixels` (notifications) and `icon_pixels` (search) are the same
  function, decoding into a variant for each byte. mpris and search use the
  notifications' type. A module of its own.
- Four readers of key files, `bare_id` twice, `on_path` five times, base
  directories four times, write-then-rename three times.
- `App` is `DesktopEntry` field by field.
- Following BlueZ's and NetworkManager's objects, written twice; only the
  network's gathers changes. Readers of D-Bus values, five times.
- Wayland clients: connecting, the thread and the file without a name in
  `night_light`, `idle`, `capture` and `activation`.
- Some 28 copies of "start a named thread, or say why not".
- `Service::send` clones the state for commands that predict nothing.
- Large files: `network/system.rs`, `bluetooth/backend.rs`, `search/backend.rs`,
  `tray/backend.rs`.

**Theme**

- Colours that `_bms*.scss` always overrides are still set in `_popovers.scss`,
  `_osd.scss`, `_message-list.scss`, `_dialogs.scss` and `_panel.scss`.
- The card's round button, three times; `999px` beside `$forced_circular_radius`;
  `title_1` defined and written out.
- The theme's tests copy `lengths`, `assert_colour` and `top_right`.

**Dead code**

- Nothing uses `DEFAULT_TEMPERATURE` and `TEMPERATURE_RANGE`
  (`services/night_light.rs`), `shown_children` (`services/tray.rs`),
  `toggle_overview` (`services/niri.rs`), `claude::Command::Dismiss`,
  `Clock::ticks`.
- Only tests use `has_output_menu`, `has_input_menu`, `has_profile_menu`,
  `Image::is_symbolic`, `USER_REQUESTED`, `max_dash_height` in
  `overview/layout.rs`, and `accessible_name` (`services/bluetooth.rs`), which may
  have been meant for screen readers.
- `Wifi.scanning`, `Wifi.hardware_enabled` and `Device.battery` are kept up and
  not shown.
- Styles without a widget: `.screen-recording-indicator`,
  `.quick-toggle-menu .header .subtitle`, the empty `.quick-search-keys`. 37
  tokens are named in no Rust file.

## Comments and docs that are off

- `docs/CONFIG.md`: Do Not Disturb and Night Light "are off again when gniri
  starts". Both are restored, as the same file says further up.
- `lock.delay` in `data/config.example.toml` and `config/src/lib.rs`: it counts
  from the start of the fade, not from the screens turning off.
- `docs/DECISIONS.md`: "Do Not Disturb lives in memory", and "Nothing is kept in
  the keyring", taken back in M7. S3's "never scale a blurred widget" was found
  with GTK 4.24.1 and is worth another try.
- `docs/TESTING.md` and the usage of `services/examples/watch.rs` leave out
  `claude` and `lyrics`. The help of `xtask check` names 12 of its 22 parts.
- `shell/style.rs`: the comment of `token` is on `pixels`. In the same way in
  `xtask/src/check.rs` (`sent`) and `xtask/src/session.rs` (`client_command`).
- Milestones that have passed: `panel/keyboard.rs` ("Until menus exist"),
  `panel/mod.rs` ("no keyboard focus yet"), `overview/app_grid.rs` ("without the
  icons' menus"), `_bms-popup.scss` ("(later) dialogs").
- `panel/media/mod.rs`: "half the frames that scrolling does" is from the reverted
  limit.
- `services/claude.rs`: `needs_you` and `open_ask` say more than they do.
  `quick_search/mod.rs` names `results::targets`, which is not there.
- `services/Cargo.toml` and the workspace's call zbus's runtime async-io.
- The trees of widgets in `_quick-search.scss` and `_login-lock.scss` no longer
  match.
- `reads_every_key` in `config/src/lib.rs` leaves out `quick_search`, `tray` and
  `claude`.
