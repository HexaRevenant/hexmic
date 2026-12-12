// hexmic — icono en la barra superior para elegir el micrófono de Hex.
//
// Hex 3.8.1 ignora su propio selector: guarda el nombre de PipeWire pero
// resuelve contra los hints ALSA de ~/.asoundrc. Esta extensión llama al CLI
// `hexmic`, que escribe el valor correcto y reinicia Hex.

import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import St from 'gi://St';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';

const HOME = GLib.get_home_dir();
const HEXMIC = `${HOME}/.local/bin/hexmic`;
const ASOUNDRC = `${HOME}/.asoundrc`;

// El PNG se carga por ruta absoluta: no depende del lookup del tema ni del
// cache de iconos, que es lo que falla cuando el icono "no aparece".
const ICON_CANDIDATES = [
    `${HOME}/.local/share/icons/hicolor/48x48/apps/hexmic-tray.png`,
    `${HOME}/.local/share/icons/hicolor/22x22/apps/hexmic-tray.png`,
];

function trayIcon() {
    for (const path of ICON_CANDIDATES) {
        if (GLib.file_test(path, GLib.FileTest.EXISTS))
            return Gio.icon_new_for_string(path);
    }
    return Gio.ThemedIcon.new('hexmic-tray');
}

function spawn(argv) {
    try {
        Gio.Subprocess.new(argv, Gio.SubprocessFlags.NONE);
        return true;
    } catch (e) {
        logError(e, `hexmic: no pude ejecutar ${argv.join(' ')}`);
        return false;
    }
}

function apply(argv, okText) {
    const done = ok => Main.notify('Micrófono de Hex', ok ? okText : `Falló: ${okText}`);
    try {
        Gio.Subprocess.new(argv, Gio.SubprocessFlags.NONE).wait_check_async(null, (p, res) => {
            let ok = false;
            try { ok = p.wait_check_finish(res); } catch (e) { ok = false; }
            done(ok);
        });
    } catch (e) {
        logError(e, `hexmic: no pude ejecutar ${argv.join(' ')}`);
        done(false);
    }
}

function spawnSync(argv) {
    try {
        const proc = Gio.Subprocess.new(argv,
            Gio.SubprocessFlags.STDOUT_PIPE | Gio.SubprocessFlags.STDERR_SILENCE);
        const [, out] = proc.communicate_utf8(null, null);
        return (out ?? '').trim();
    } catch (e) {
        return '';
    }
}

/** Micrófonos definidos en ~/.asoundrc: pcm.<nombre> con device y hint description. */
function readDevices() {
    const devices = [];
    let text;
    try {
        [, text] = GLib.file_get_contents(ASOUNDRC);
        text = new TextDecoder().decode(text);
    } catch (e) {
        return devices;
    }

    const re = /^pcm\.([A-Za-z0-9_]+)\s*\{/gm;
    let match;
    while ((match = re.exec(text)) !== null) {
        const name = match[1];
        let depth = 1;
        let pos = re.lastIndex;
        while (pos < text.length && depth > 0) {
            if (text[pos] === '{') depth++;
            else if (text[pos] === '}') depth--;
            pos++;
        }
        const body = text.slice(re.lastIndex, pos);
        const desc = body.match(/description\s+"([^"]+)"/);
        const dev = body.match(/^\s*device\s+"([^"]+)"/m);
        if (desc && dev)
            devices.push({pcm: name, desc: desc[1], source: dev[1]});
    }
    return devices;
}

function sourceAvailable(source) {
    const out = spawnSync(['pactl', 'list', 'short', 'sources']);
    return out.includes(source);
}

const HexmicIndicator = GObject.registerClass(
class HexmicIndicator extends PanelMenu.Button {
    _init() {
        super._init(0.0, 'Micrófono de Hex', false);

        this.add_child(new St.Icon({
            gicon: trayIcon(),
            style_class: 'system-status-icon',
        }));

        this.menu.connect('open-state-changed', (_menu, isOpen) => {
            if (isOpen)
                this._render();
        });

        this._render();
    }

    _render() {
        this.menu.removeAll();

        const current = spawnSync(['hex', 'settings', 'get', 'microphone']);
        const devices = readDevices();

        const header = new PopupMenu.PopupMenuItem(
            current ? `Hex: ${current}` : 'Hex: sin micrófono',
            {reactive: false});
        this.menu.addMenuItem(header);
        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());

        for (const device of devices) {
            const available = sourceAvailable(device.source);
            const item = new PopupMenu.PopupMenuItem(
                available ? device.desc : `${device.desc} (no conectado)`);

            if (!available) {
                item.setSensitive(false);
            } else {
                if (device.desc === current)
                    item.setOrnament(PopupMenu.Ornament.CHECK);
                item.connect('activate', () => apply([HEXMIC, device.desc], `Aplicando ${device.desc}…`));
            }
            this.menu.addMenuItem(item);
        }

        const gainItem = new PopupMenu.PopupSubMenuMenuItem('Ganancia');
        const active = devices.find(d => d.desc === current);
        if (active) {
            const ceiling = Number(spawnSync([HEXMIC, '--max-gain', active.desc])) || 100;
            const steps = [50, 75, 100].filter(p => p <= ceiling);
            if (!steps.includes(ceiling))
                steps.push(ceiling);
            for (const pct of steps) {
                const g = new PopupMenu.PopupMenuItem(`${pct} %`);
                g.connect('activate', () => apply([HEXMIC, '--gain', active.desc, String(pct)], `Ganancia ${pct} % en ${active.desc}`));
                gainItem.menu.addMenuItem(g);
            }
        } else {
            gainItem.setSensitive(false);
        }
        this.menu.addMenuItem(gainItem);

        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());

        const openItem = new PopupMenu.PopupMenuItem('Abrir ventana…');
        openItem.connect('activate', () => spawn([`${HOME}/.local/bin/hexmic-gui`]));
        this.menu.addMenuItem(openItem);
    }
});

export default class HexmicExtension extends Extension {
    enable() {
        this._indicator = new HexmicIndicator();
        Main.panel.addToStatusArea(this.uuid, this._indicator);
    }

    disable() {
        this._indicator?.destroy();
        this._indicator = null;
    }
}
