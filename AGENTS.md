# AGENTS.md

## Git

- Start a branch for each piece of work and commit as you go. Merge, push
  and install only when asked.
- One logical change per commit, with its tests and docs.
- Write Conventional Commits with a single-line subject and no body:
  `type(scope): summary`, imperative, lowercase, at most 72 characters. For
  example, `fix(tray): align submenu labels`. Don't copy the long sentences
  in the older history.

## Before calling a change done

- Run `cargo fmt`, `cargo clippy --workspace --all-targets` and
  `cargo test --workspace`.
- If behaviour changed, run the check for that part, such as
  `cargo xtask --headless check quick-search`. `docs/TESTING.md` covers the
  rest.

## Design

- Match GNOME Shell's look and behaviour unless asked otherwise. Record
  deliberate differences in `docs/FIDELITY.md`.

## Style

- Comment as little as possible: rely on names and types, and comment only
  what would otherwise look like a mistake. Older code has far more comments;
  don't copy that.
- Keep docs and replies plain and brief. Describe what exists now, without
  filler.
- When behaviour or a setting changes, update `README.md`, `docs/CONFIG.md`
  and `data/config.example.toml` where they mention it.
