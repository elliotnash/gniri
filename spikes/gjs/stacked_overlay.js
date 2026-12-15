// SPDX-License-Identifier: GPL-3.0-or-later

// Spike: two overlay-layer surfaces that both take the keyboard
// exclusively, as the quick search and the stage would when a menu opens
// over the quick search (docs/DECISIONS.md, "Quick search").
//
//   search on|off   map/unmap a full-screen overlay surface with an entry
//                   (the quick search, `gniri-quick-search`).
//   search yield|ondemand|take
//                   give the first surface's keyboard mode up (none, or on
//                   demand), or take it exclusively again.
//   stage on|off    map/unmap a full-screen overlay surface with a bubble
//                   (the stage, `gniri-stage`), mapped after the first.
//   quit
//
// Every key either surface sees is printed with the surface's name, and
// so is every change of the entry's text and of which surface is active.
//
// Run inside nested niri:
//   LD_PRELOAD=/usr/lib64/libgtk4-layer-shell.so.0 gjs -m spikes/gjs/stacked_overlay.js < fifo

import Gdk from 'gi://Gdk?version=4.0';
import Gio from 'gi://Gio';
import GioUnix from 'gi://GioUnix';
import GLib from 'gi://GLib';
import Gtk from 'gi://Gtk?version=4.0';
import LayerShell from 'gi://Gtk4LayerShell?version=1.0';

const CSS = `
window.layer { background: transparent; }
window.wallpaper { background: #3584e4; }
.card {
    min-width: 400px;
    min-height: 60px;
    border-radius: 18px;
    backdrop-filter: blur(10px);
    background-color: rgba(30, 30, 33, 0.5);
    color: white;
}
.bubble {
    min-width: 200px;
    min-height: 100px;
    border-radius: 12px;
    backdrop-filter: blur(10px);
    background-color: rgba(30, 30, 33, 0.5);
    color: white;
}
`;

function log(...parts) {
    print(parts.join(' '));
}

function layerWindow(app, namespace, layer) {
    const win = new Gtk.ApplicationWindow({application: app, css_classes: ['layer']});
    LayerShell.init_for_window(win);
    LayerShell.set_namespace(win, namespace);
    LayerShell.set_layer(win, layer);
    for (const edge of [LayerShell.Edge.TOP, LayerShell.Edge.BOTTOM,
        LayerShell.Edge.LEFT, LayerShell.Edge.RIGHT])
        LayerShell.set_anchor(win, edge, true);
    LayerShell.set_exclusive_zone(win, -1);
    return win;
}

function reportKeys(win, name) {
    const keys = new Gtk.EventControllerKey();
    keys.set_propagation_phase(Gtk.PropagationPhase.CAPTURE);
    keys.connect('key-pressed', (_c, keyval) => {
        log('KEY', name, Gdk.keyval_name(keyval));
        return false;
    });
    win.add_controller(keys);
    win.connect('notify::is-active', () => log('ACTIVE', name, win.is_active));
}

const app = new Gtk.Application({application_id: 'dev.gniri.spike.stacked'});

app.connect('activate', () => {
    const provider = new Gtk.CssProvider();
    provider.load_from_string(CSS);
    Gtk.StyleContext.add_provider_for_display(Gdk.Display.get_default(), provider,
        Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION);

    const wallpaper = layerWindow(app, 'gniri-wallpaper', LayerShell.Layer.BACKGROUND);
    wallpaper.add_css_class('wallpaper');
    wallpaper.present();

    const search = layerWindow(app, 'gniri-quick-search', LayerShell.Layer.OVERLAY);
    LayerShell.set_keyboard_mode(search, LayerShell.KeyboardMode.EXCLUSIVE);
    const entry = new Gtk.Text({
        css_classes: ['card'], halign: Gtk.Align.CENTER, valign: Gtk.Align.START,
        margin_top: 150,
    });
    entry.connect('changed', () => log('TEXT search', JSON.stringify(entry.get_text())));
    search.set_child(entry);
    reportKeys(search, 'search');

    const stage = layerWindow(app, 'gniri-stage', LayerShell.Layer.OVERLAY);
    LayerShell.set_keyboard_mode(stage, LayerShell.KeyboardMode.EXCLUSIVE);
    const bubble = new Gtk.Button({
        label: 'menu item', css_classes: ['bubble'],
        halign: Gtk.Align.CENTER, valign: Gtk.Align.START, margin_top: 240,
    });
    stage.set_child(bubble);
    reportKeys(stage, 'stage');

    const commands = {
        'search on': () => {
            search.present();
            entry.grab_focus();
        },
        'search off': () => search.set_visible(false),
        'search yield': () => LayerShell.set_keyboard_mode(search, LayerShell.KeyboardMode.NONE),
        'search ondemand': () => LayerShell.set_keyboard_mode(search, LayerShell.KeyboardMode.ON_DEMAND),
        'search take': () => {
            LayerShell.set_keyboard_mode(search, LayerShell.KeyboardMode.EXCLUSIVE);
            entry.grab_focus();
        },
        'stage on': () => stage.present(),
        'stage off': () => stage.set_visible(false),
        'quit': () => app.quit(),
    };

    const stdin = new Gio.DataInputStream({
        base_stream: new GioUnix.InputStream({fd: 0, close_fd: false}),
    });
    const readNext = () => {
        stdin.read_line_async(GLib.PRIORITY_DEFAULT, null, (stream, result) => {
            const [line] = stream.read_line_finish_utf8(result);
            if (line === null) {
                app.quit();
                return;
            }
            const command = commands[line.trim()];
            log('CMD', line.trim(), command ? 'ok' : 'unknown');
            command?.();
            readNext();
        });
    };
    readNext();
    log('READY');
});

app.run([]);
