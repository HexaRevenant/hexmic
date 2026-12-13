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

// El icono se carga por ruta con FileIcon: el lookup por nombre del tema no lo
// resolvia y quedaba el microfono generico. PNG y no SVG porque este sistema no
// tiene loader SVG en gdk-pixbuf. El PNG blanco se ve sobre la barra oscura.
const ICON_PATH = `${HOME}/.local/share/icons/hicolor/48x48/apps/hexmic-tray.png`;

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

/** Ejecuta un comando sin bloquear el hilo principal del Shell. */
function spawnAsync(argv) {
    return new Promise(resolve => {
        try {
            const proc = Gio.Subprocess.new(argv,
                Gio.SubprocessFlags.STDOUT_PIPE | Gio.SubprocessFlags.STDERR_SILENCE);
            proc.communicate_utf8_async(null, null, (p, res) => {
                try {
                    const [, out] = p.communicate_utf8_finish(res);
                    resolve((out ?? '').trim());
                } catch (e) {
                    resolve('');
                }
            });
        } catch (e) {
            resolve('');
        }
    });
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


const HexmicIndicator = GObject.registerClass(
class HexmicIndicator extends PanelMenu.Button {
    _init() {
        super._init(0.0, 'Micrófono de Hex', false);

        const icon = new St.Icon({ style_class: 'system-status-icon' });
        if (GLib.file_test(ICON_PATH, GLib.FileTest.EXISTS))
            icon.set_gicon(Gio.FileIcon.new(Gio.File.new_for_path(ICON_PATH)));
        else
            icon.icon_name = 'audio-input-microphone-symbolic';
        this.add_child(icon);

        this._renderToken = 0;
        this.menu.connect('open-state-changed', (_menu, isOpen) => {
            if (isOpen)
                this._render().catch(e => logError(e, 'hexmic: render'));
        });

        this._render().catch(e => logError(e, 'hexmic: render'));
    }

    async _render() {
        const token = ++this._renderToken;

        const current = await spawnAsync(['hex', 'settings', 'get', 'microphone']);
        const sourceList = await spawnAsync(['pactl', 'list', 'short', 'sources']);
        // Comparacion exacta: includes() sobre todo el texto daba falsos positivos.
        const sources = new Set(sourceList.split('\n')
            .map(line => line.split('\t')[1])
            .filter(Boolean));
        const devices = readDevices();
        const active = devices.find(d => d.desc === current);
        const ceilingText = active
            ? await spawnAsync([HEXMIC, '--max-gain', active.desc])
            : '';

        // Si otro render arranco mientras esperabamos, este resultado ya no vale.
        if (token !== this._renderToken)
            return;

        this.menu.removeAll();

        const header = new PopupMenu.PopupMenuItem(
            current ? `Hex: ${current}` : 'Hex: sin micrófono',
            {reactive: false});
        this.menu.addMenuItem(header);
        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());

        for (const device of devices) {
            const available = sources.has(device.source);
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
        if (active) {
            const ceiling = Number(ceilingText) || 100;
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
        openItem.connect('activate', () => {
            // La ventana vive hasta que la cierres: no se espera su salida.
            if (spawn([`${HOME}/.local/bin/hexmic-gui`]))
                Main.notify('Micrófono de Hex', 'Abriendo la ventana…');
            else
                Main.notify('Micrófono de Hex', 'No pude abrir la ventana');
        });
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
