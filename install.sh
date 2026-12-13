#!/bin/sh
# Instala hexmic en el home del usuario: extensión de GNOME Shell, íconos, CLI,
# ventana y tray. Idempotente: se puede volver a correr.
#
# Uso: ./install.sh [--no-autostart]
#
# Todo lo que puede fallar (toolchain, assets, build) se verifica ANTES de
# escribir nada en el home. Un instalador que aborta a mitad deja la extensión
# nueva apuntando a binarios que nunca se copiaron.
#
# El tray (`hexmic-tray`) se instala con entrada de autostart, pero esa entrada
# arranca el tray con `--autostart`: en ese modo comprueba `gnome-extensions
# list --enabled` y, si la extensión ya está habilitada, sale sin registrar nada.
# Así el ícono lo dibuja uno u otro, nunca los dos. `--no-autostart` omite la
# entrada y deja el tray para lanzarlo a mano (`hexmic-tray &`).

set -eu

# --- opciones: se parsean antes de escribir nada -----------------------------

AUTOSTART=1

usage() {
    cat <<'EOF'
Uso: ./install.sh [--no-autostart]

Instala hexmic en el home: extensión de GNOME Shell, íconos, CLI, ventana y
tray. Idempotente: se puede volver a correr.

Opciones:
  --no-autostart   no escribe ~/.config/autostart/hexmic-tray.desktop
  -h, --help       muestra esta ayuda y no escribe nada
EOF
}

while [ $# -gt 0 ]; do
    case "$1" in
        --no-autostart) AUTOSTART=0 ;;
        -h|--help) usage; exit 0 ;;
        *)
            echo "opción desconocida: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
    shift
done

ROOT=$(cd "$(dirname "$0")" && pwd)
ICONS="$HOME/.local/share/icons/hicolor"
APPS="$HOME/.local/share/applications"
UUID=$(sed -n 's/.*"uuid"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$ROOT/extension/metadata.json" 2>/dev/null || true)

[ -n "$UUID" ] || { echo "no pude leer el uuid desde extension/metadata.json" >&2; exit 1; }

TRAY_SIZES="16 22 24 32 48 64 96"
APP_SIZES="32 48 64 128 256 512"

# --- preflight: nada se escribe hasta que todo lo demás está resuelto ---------

command -v cargo >/dev/null 2>&1 || {
    echo "falta cargo: instalá el toolchain de Rust (https://rustup.rs) y volvé a correr esto" >&2
    exit 1
}

# GTK4 es dependencia del crate entero, no solo de la ventana: sin ella no
# compila ni la CLI. Se avisa acá y no en un volcado de ld a mitad del build.
command -v pkg-config >/dev/null 2>&1 || {
    echo "falta pkg-config: instalá libgtk-4-dev (Debian/Ubuntu) y volvé a correr esto" >&2
    exit 1
}
pkg-config --exists gtk4 2>/dev/null || {
    echo "pkg-config no encuentra gtk4: falta libgtk-4-dev" >&2
    echo "si el pkg-config del PATH es el de Homebrew, tapa las librerías del sistema y el" >&2
    echo "link además choca con su harfbuzz viejo; compilá con el toolchain del sistema:" >&2
    echo "  PATH=/usr/bin:/bin:$HOME/.cargo/bin ./install.sh" >&2
    exit 1
}

MISSING=""
for s in $TRAY_SIZES; do
    f="$ROOT/build/icons/hexmic-tray-$s.png"
    [ -f "$f" ] || MISSING="$MISSING build/icons/hexmic-tray-$s.png"
done
for s in $APP_SIZES; do
    f="$ROOT/build/icons/hexmic-$s.png"
    [ -f "$f" ] || MISSING="$MISSING build/icons/hexmic-$s.png"
done
for f in "$ROOT/assets/hexmic-tray.svg" "$ROOT/assets/hexmic-tray-symbolic.svg"; do
    [ -f "$f" ] || MISSING="$MISSING ${f#"$ROOT"/}"
done
[ -z "$MISSING" ] || {
    echo "faltan assets:$MISSING" >&2
    echo "los PNG de build/icons se versionan en el repo; si falta alguno, regenerá los assets." >&2
    exit 1
}

# --- build -------------------------------------------------------------------

echo "== build"
cargo build --release --manifest-path "$ROOT/Cargo.toml"

CLI="$ROOT/target/release/hexmic"
GUI="$ROOT/target/release/hexmic-gui"
TRAY="$ROOT/target/release/hexmic-tray"
for f in "$CLI" "$GUI" "$TRAY"; do
    [ -x "$f" ] || { echo "el build no produjo ${f#"$ROOT"/}" >&2; exit 1; }
done

# --- instalación -------------------------------------------------------------

echo "== iconos"
for s in $TRAY_SIZES; do
    install -Dm644 "$ROOT/build/icons/hexmic-tray-$s.png" "$ICONS/${s}x${s}/apps/hexmic-tray.png"
done
for s in $APP_SIZES; do
    install -Dm644 "$ROOT/build/icons/hexmic-$s.png" "$ICONS/${s}x${s}/apps/hexmic.png"
done
install -Dm644 "$ROOT/assets/hexmic-tray.svg" "$ICONS/scalable/apps/hexmic-tray.svg"
install -Dm644 "$ROOT/assets/hexmic-tray-symbolic.svg" "$ICONS/scalable/status/hexmic-tray-symbolic.svg"
gtk-update-icon-cache -f -t "$ICONS" >/dev/null 2>&1 || true

echo "== extensión"
EXT="$HOME/.local/share/gnome-shell/extensions/$UUID"
install -Dm644 "$ROOT/extension/extension.js" "$EXT/extension.js"
install -Dm644 "$ROOT/extension/metadata.json" "$EXT/metadata.json"
echo "   $EXT"

echo "== CLI"
install -Dm755 "$CLI" "$HOME/.local/bin/hexmic"
echo "   $HOME/.local/bin/hexmic"

echo "== ventana"
install -Dm755 "$GUI" "$HOME/.local/bin/hexmic-gui"
echo "   $HOME/.local/bin/hexmic-gui"

echo "== tray"
install -Dm755 "$TRAY" "$HOME/.local/bin/hexmic-tray"
echo "   $HOME/.local/bin/hexmic-tray"

if [ "$AUTOSTART" = 1 ]; then
    echo "== autostart"
    mkdir -p "$HOME/.config/autostart"
    cat > "$HOME/.config/autostart/hexmic-tray.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Micrófono de Hex (tray)
Comment=Ícono en la barra para elegir el micrófono de Hex
Exec=$HOME/.local/bin/hexmic-tray --autostart
Icon=hexmic
Terminal=false
X-GNOME-Autostart-enabled=true
EOF
    echo "   $HOME/.config/autostart/hexmic-tray.desktop"
fi

echo "== entrada de escritorio"
mkdir -p "$APPS"
cat > "$APPS/hexmic.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Micrófono de Hex
Comment=Elegir qué micrófono usa Hex y reiniciarlo
Exec=$HOME/.local/bin/hexmic-gui
Icon=hexmic
Terminal=false
Categories=Utility;
Keywords=hex;hexmic;microfono;micrófono;dictado;dictacion;dictación;audio;
StartupNotify=true
EOF

# GNOME Shell escanea extensiones nuevas solo al iniciar sesión, pero recarga una
# que ya conoce: si el uuid está en su lista, alcanza con deshabilitar y habilitar
# para que tome el código recién instalado, sin cerrar sesión.
RELOADED=0
if command -v gnome-extensions >/dev/null 2>&1 && gnome-extensions list 2>/dev/null | grep -qx "$UUID"; then
    gnome-extensions disable "$UUID" >/dev/null 2>&1 || true
    if gnome-extensions enable "$UUID" >/dev/null 2>&1; then
        RELOADED=1
        echo "== recarga"
        echo "   $UUID recargada en la sesión actual"
    fi
fi

echo
if [ "$RELOADED" = 1 ]; then
    echo "Listo. La extensión quedó recargada, sin cerrar sesión."
else
    echo "Listo. Esta extensión todavía no la conoce tu GNOME Shell:"
    echo "  cerrá sesión y volvé a entrar una vez; después se recarga sola en cada instalación."
fi
