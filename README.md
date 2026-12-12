# hexmic

A small GTK4 app to choose **which microphone Hex dictation uses** — and its gain —
without fighting Hex's own device selector.

![GTK4](https://img.shields.io/badge/GTK-4-green) ![Rust](https://img.shields.io/badge/Rust-2021-orange)

## Why this exists

Hex 3.8.1 has two mismatched device namespaces:

1. Its **list** of microphones comes from `pactl -f json list sources`, so it shows
   PipeWire names like `AU05 Analog Stereo`.
2. Its **`microphone` setting** is resolved against the ALSA hint descriptions in
   `~/.asoundrc`, like `AU05 Mic`.

Pick a device from Hex's own selector and it stores `AU05 Analog Stereo`, a name it
cannot resolve. Hex then silently falls back to the **system default** source — so
the microphone you chose appears to "disappear" and dictation records the wrong
device. On top of that, Hex caches the device at startup, so changing the setting
only takes effect after a restart.

`hexmic` writes the value Hex can actually resolve, sets the gain, and restarts Hex.

## Requirements

- GTK 4 and `pkg-config` (`libgtk-4-dev` on Debian/Ubuntu)
- `hex` in `PATH` (Anomaly's dictation app)
- `pactl` (PipeWire or PulseAudio)

## What's in here

Four pieces, one per surface:

| Piece | Lives in | What it does |
|---|---|---|
| `hexmic-gui` | `src/main.rs` (Rust + GTK4) | The window: pick a microphone and its gain |
| GNOME Shell extension | `extension/` | Panel icon with the same actions |
| Icon generator | `tools/make-icon.py` | Draws the mark (Hex's hexagons + a microphone) as SVG and PNG |
| Installer | `install.sh` | Copies extension, icons and desktop entry into `$HOME` |

Progress stays in the tray because Hex caches the device at startup: the extension
and the window both write the setting and restart Hex, no window switching.

## Install

```sh
cargo build --release   # the window
./install.sh            # extension, icons, desktop entry

gnome-extensions enable hexmic@hexarevenant.github.io
```

`install.sh` is idempotent and skips the window if `target/release/hexmic` is missing.
If the panel icon does not show up after enabling, log out and back in: GNOME Shell
only scans user extensions at session start.

> User extensions must be enabled globally (`gsettings get org.gnome.shell
> disable-user-extensions` must be `false`). With that switch off, **no** user
extension loads and GNOME reports them as `DISABLED` with an empty error.

## Icons

`assets/` holds the generated SVG sources; `build/icons/` the PNGs. Regenerate with:

```sh
python3 tools/make-icon.py --preview   # also writes build/icons/preview.png
```

The generator has no dependencies: it rasterises by supersampling and writes PNG by
hand, because this system has no SVG loader in `gdk-pixbuf` and the panel icon is
loaded from a PNG path. The tray variant keeps a single hexagon ring: at 16–22 px two
rings plus a microphone turn into a smudge. The app icon keeps both.

## Define the microphones

Each pickable microphone needs its own ALSA PCM with a unique hint description in
`~/.asoundrc`. Routing through the `pulse` plugin keeps format conversion inside
PipeWire and coexists with it holding the device:

```
pcm.au05_mic {
    type pulse
    device "alsa_input.usb-AU05_AU05_202609081030-00.analog-stereo"
    hint {
        show on
        description "AU05 Mic"
    }
}

ctl.au05_mic {
    type pulse
}
```

`device` is the **PipeWire source name** (from `pactl list short sources`), not the
ALSA card name, so it survives card renumbering.

`hexmic` parses `~/.asoundrc` at startup, so adding a microphone means adding a
block like the one above — no code change.

## Gain

The slider drives the PipeWire source volume, 0–100 %. Hardware capture gain stays
where the device was calibrated; `hyperx_mic` is capped at 67 % because above that
the QuadCast's noise floor climbs to −24 dBFS and it clips on speech.

## Known upstream issues

Reported behaviour, all reproduced on Hex 3.8.1 with PipeWire 1.6.8:

- **The device selector stores an unusable value.** `hex settings set microphone`
  accepts any string; a PipeWire description resolves to nothing and Hex falls back
  to the default source while still logging `"device": "<what you chose>"`.
- **`hex devices` prints `(null)`** for every microphone whose PipeWire description
  contains non-ASCII bytes (e.g. Spanish `Estéreo analógico`). `pactl -f json` cannot
  escape them, writes `Invalid non-ASCII character: 0xffffffc3` to stderr and
  substitutes `"(null)"`. Working around it requires forcing an ASCII locale for
  `wireplumber` only.
- **Renaming nodes to match does not help.** Making `node.description` equal the ALSA
  hint (`AU05 Mic`) makes every pin fall back to the default, so the two namespaces
  are best left apart.

## License

MIT — see [LICENSE](LICENSE).
