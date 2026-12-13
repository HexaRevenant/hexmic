#!/bin/sh
# Instala hexmic en el home del usuario: extensión de GNOME Shell, íconos y
# entrada de escritorio. Idempotente: se puede volver a correr.
#
# Uso: ./install.sh

set -eu

ROOT=$(cd "$(dirname "$0")" && pwd)
ICONS="$HOME/.local/share/icons/hicolor"
APPS="$HOME/.local/share/applications"
UUID=$(sed -n 's/.*"uuid"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$ROOT/extension/metadata.json")

[ -n "$UUID" ] || { echo "no pude leer el uuid desde extension/metadata.json" >&2; exit 1; }

echo "== iconos"
# Generar e instalar van juntos: si no hay python3 no se generan los PNG y los
# bucles de abajo fallarian con set -eu, abortando antes del CLI y la extension.
if command -v python3 >/dev/null 2>&1; then
    python3 "$ROOT/tools/make-icon.py"

    for s in 16 22 24 32 48 64 96; do
        install -Dm644 "$ROOT/build/icons/hexmic-tray-$s.png" "$ICONS/${s}x${s}/apps/hexmic-tray.png"
    done
    for s in 32 48 64 128 256 512; do
        install -Dm644 "$ROOT/build/icons/hexmic-$s.png" "$ICONS/${s}x${s}/apps/hexmic.png"
    done
    install -Dm644 "$ROOT/assets/hexmic-tray.svg" "$ICONS/scalable/apps/hexmic-tray.svg"
    install -Dm644 "$ROOT/assets/hexmic-tray-symbolic.svg" "$ICONS/scalable/status/hexmic-tray-symbolic.svg"
    gtk-update-icon-cache -f -t "$ICONS" >/dev/null 2>&1 || true
else
    echo "   omitidos: falta python3 (se conservan los iconos ya instalados)"
fi

echo "== extensión"
EXT="$HOME/.local/share/gnome-shell/extensions/$UUID"
install -Dm644 "$ROOT/extension/extension.js" "$EXT/extension.js"
install -Dm644 "$ROOT/extension/metadata.json" "$EXT/metadata.json"
echo "   $EXT"

echo "== CLI"
install -Dm755 "$ROOT/cli/hexmic" "$HOME/.local/bin/hexmic"
echo "   $HOME/.local/bin/hexmic"

GUI_OK=0
if [ -x "$ROOT/target/release/hexmic" ]; then
    echo "== ventana"
    install -Dm755 "$ROOT/target/release/hexmic" "$HOME/.local/bin/hexmic-gui"
    echo "   $HOME/.local/bin/hexmic-gui"
    GUI_OK=1
else
    echo "== ventana: omitida (compilá antes con: cargo build --release)"
fi

# Sin ventana instalada no se escribe el lanzador: apuntaria a un binario ausente.
if [ "$GUI_OK" = 1 ]; then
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
else
    echo "== entrada de escritorio: omitida (no hay ventana instalada)"
fi

echo
echo "Listo. Para activar la extensión:"
echo "  gnome-extensions enable $UUID"
echo "  (si el ícono no aparece, cerrá sesión y volvé a entrar)"
