# Bugs and refactoring to do

What the cleanup of December 2026 left. Most of it was found by reading the
code and not seen happen; "suspected" marks what was not followed to the end.
Delete an entry once it is done.

Paths are below `crates/`; `shell/` and `services/` leave out their `src/`.

## Bugs

### Things that stop working

- **A NetworkManager or BlueZ that never answers `GetManagedObjects` stops its
  worker**: the call has no time limit (`services/object_manager.rs`). A limit
  alone would leave the menu empty, with nothing to ask again.
- **The network service hears of nothing while a command waits**:
  `services/network/backend.rs` awaits each command in its loop, and
  `ActivateConnection` can wait on a polkit dialog. Signals are queued, so
  nothing is lost. Bluetooth makes its calls beside the loop.

### Things that show

- **A field's text cursor first shows about 0.3 s after its window takes the
  keyboard**, when the blink first fades it: GTK starts the blink without
  drawing the field. Scenes redraw it (`draw_cursors_on_activation` in
  `shell/app.rs`). Seen in scenes; on the desktop an opening animation may draw
  it sooner.
- **The Wi-Fi menu stays open when a hardware switch turns the radio off** under
  it. The toggle goes insensitive, but only a hidden item closes its menu
  (`follow_submenu` in `shell/quick_settings/mod.rs`).
- **Compose pressed on the lock's clock only brings the prompt up**, so the
  keys after it type without it: `types` in `shell/lock/screen.rs` passes dead
  keys on to the entry, but not `Multi_key`.

### Things that go unnoticed

- **Lyrics: an earlier search for a song counts towards a later one for the
  same song.** Answers are matched by song (`services/lyrics/backend.rs`), so
  after A → B → A the first search's answers count down the third's
  `waiting`, and the cache can be marked complete before every provider has
  answered.
- **A tray item whose application restarts under the same well-known name can be
  dropped** (suspected): its new registration, if handled before the old
  owner's `NameOwnerChanged`, only refreshes the old item, which that signal
  then removes (`Work::Owner` in `services/tray/backend.rs`).
- **`%i` in an `Exec` line is dropped** (`split_exec` in
  `services/desktop_entry.rs`); GLib passes `--icon` and the entry's icon.

### Checks and tools

- Two runs of the same check part, or two `shot`s of the same name, write over
  each other's pictures and logs in `target/visual/`.
- A session quit while its lock screen holds it times out ("niri did not exit
  after quit"); the lock checks unlock first.
- A running scene's clock can't be moved, so nothing checks what the date menu
  does at midnight.

## Refactoring

- **Where Claude's sessions are** is worked out twice for each bar:
  `claude::place::follow` in `shell/panel/activities.rs` and
  `shell/panel/claude.rs`. One store would do it once.
- **`shell/surfaces/overview.rs`** (about 1,000 lines): the keys (`arrow`,
  `activate`, `search_key`, `key_pressed`, the popup menu) could have a file of
  their own.
- **The toggles with a menu** (Wi-Fi, VPN, Bluetooth, power, Caffeine) repeat
  one pattern in `shell/quick_settings/mod.rs`.
- **Names on hover**: the bar, the tray and the quick search use
  `shell/surfaces/tips.rs`. The dash has its own, and Claude's card, peek and
  menu use GTK's tooltips (`shell/claude/popup.rs`, `shell/claude/menu.rs`).
  For the card and the peek, `Tips` would first have to add the surface's
  offset. Whether Claude's should change is still open.
- **The card looks for Claude's indicator** every 100 ms, up to 20 times, after
  a bar is built (`wait_for_indicator` in `shell/claude/card.rs`).
  `shell/outputs.rs` could say when the bar has placed it.
- **Pictures in files are read on the main thread** (`read_file` in
  `shell/widgets/picture.rs`).
- **`icon-data` is decoded byte by byte into variants** for search and dbusmenu
  (`values::bytes`, from `services/search/read.rs` and `services/tray/read.rs`).
  Notifications read theirs in one piece (`services/notifications/hints.rs`).
- **The world clocks build a `LocalTime` by hand** (`shell/date_menu/mod.rs`);
  `local_time` in `shell/services/clock.rs` does the same.
- **The folder's animation time** is a constant in `shell/overview/folder.rs`
  beside `$app_folder_animation_time` in `theme/scss/widgets/_app-grid.scss`,
  which is not a token.

## To try again

- `docs/DECISIONS.md`, S3: "Never scale a blurred widget" was measured with GTK
  4.24.1 and is worth another try with a newer GTK.
