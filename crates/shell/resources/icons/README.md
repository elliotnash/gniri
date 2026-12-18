# Bundled icons

Icons GNOME Shell ships in its own resources rather than in the Adwaita icon
theme, copied unmodified from gnome-shell 51.1 (`data/icons/`, GPL-2.0-or-later).
Everything else gniri shows comes from the system icon theme.

Caffeine's (`my-caffeine-*`, `caffeine-*-timer` and `stopwatch`) are copied
unmodified from the GNOME extension of that name, commit 3c558cd
(<https://github.com/eonpatapon/gnome-shell-extension-caffeine>,
GPL-2.0-or-later).

`claude-symbolic`, an eight-spoked asterisk for Claude Code's sessions, is
gniri's own.

Add a file here, list it in `../gniri.gresource.xml`, and it is available by
name to `gtk::Image`.
