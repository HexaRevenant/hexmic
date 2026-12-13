# hexmic: consolidar CLI y generador de íconos en Rust

Un solo crate, un solo build, sin bash ni python en el camino de instalación.

## Specs

- **S1.** «Consolidar todo en Rust (CLI + generador, un solo crate, un solo build).»
- **S2.** La extensión sigue en JavaScript: GNOME Shell solo corre JS. No se mueve.
- **S3.** La CLI conserva la superficie actual, sin cambios de comportamiento observable:
  - `hexmic` (sin argumentos) → lanza `hexmic-gui`; si falta, error claro y exit 1.
  - `hexmic --list` → una línea por micrófono: marca `*` del actual, descripción, pcm, `ganancia N%` si se puede leer.
  - `hexmic --gain <mic> <pct>` → 0–150; clampea al techo del PCM y avisa; si `set_gain` falla, exit 1 sin eco de éxito.
  - `hexmic --max-gain <mic>` → imprime el techo del PCM (100 si no está en la tabla).
  - `hexmic <mic>` → escribe el setting, reinicia Hex, verifica; si el reinicio falla restaura el anterior o dice qué quedó guardado.
  - `hexmic --help` → solo el bloque de uso.
  - Códigos de salida: 0 ok, 1 fallo de operación, 2 uso o micrófono desconocido.
- **S4.** Techo de ganancia: `hyperx_mic` = 67; el resto 100. El HyperX satura por encima de 67 % (piso de ruido −24 dBFS a ganancia de hardware 15/15).
- **S5.** Lectura de `~/.asoundrc`: bloques `pcm.<nombre> { device "..."; hint { description "..." } }`. Se ignoran líneas comentadas y bloques sin `device`. Un bloque con descripción y sin device no hereda el anterior.
- **S6.** La ganancia se lee con `pactl get-source-volume <fuente>` y el primer `[0-9]+%`; nunca interpolando el nombre en un programa `sed`, y sin depender de la locale.
- **S7.** Los íconos son assets versionados: `assets/*.svg` la fuente editable y `build/icons/*.png` (16–96 tray, 32–512 app) versionados en git. La instalación no rasteriza: el sistema no tiene loader SVG en `gdk-pixbuf` y el instalador no depende de `python3`.
- **S8.** `install.sh` compila con `cargo build --release` e instala `hexmic` (CLI), `hexmic-gui` y `hexmic-tray`; si falta el toolchain, un binario o un PNG, falla explicando qué falta **antes** de escribir nada en `$HOME`.
- **S9.** El lanzador de escritorio se escribe solo si la GUI quedó instalada.
- **S10.** El ícono del panel no puede depender solo del escaneo de GNOME: además de la extensión existe un tray en Rust (`src/bin/hexmic-tray.rs`) que exporta `org.kde.StatusNotifierItem` por D-Bus, para que `ubuntu-appindicators` lo dibuje sin reiniciar el shell. Se lanza a mano y **nunca** convive con la extensión: dos proveedores = dos íconos. El ítem expone además un menú (`com.canonical.dbusmenu`) que reusa la CLI: micrófono actual, lista de micrófonos para elegir, ganancia y «Abrir ventana»; se rearma al abrirse el menú.

## Tasks

| ID | Specs | Qué | Commit |
|---|---|---|---|
| T1 | S3–S6 | CLI en Rust como segundo binario del crate, con tests de la superficie y del parser | — |
| T2 | — | *descartada en L4:* los PNG se generan una vez y se versionan; no se porta el generador a Rust | — |
| T3 | S8–S9 | `install.sh` compila e instala CLI y GUI; se retiran `cli/hexmic` y `tools/make-icon.py` | — |
| T4 | S1, S2 | README actualizado: piezas, requisitos y build único | — |
| T5 | S10 | Tray Rust (`StatusNotifierItem` + `dbusmenu`) como vía sin reinicio; instalado **con** autostart y guarda mutua (si la extensión está habilitada, el tray sale sin dibujar) | — |

## Log

- **L1.** «1» — en respuesta a: «1. Consolidar todo en Rust (CLI + generador, un solo crate, un solo build). 2. Dejarlo como está y solo documentar en el README que el instalador usa python3 y que la CLI es bash.»
- **L2.** Contexto: `cli/hexmic` es bash (venía de `~/.local/bin` antes del repo); `tools/make-icon.py` es python3 porque el sistema no tiene renderizador SVG (`gdk-pixbuf svg loader: False`, sin rsvg-convert/inkscape/ImageMagick) y escribe PNG con `zlib`. El review marcó que `install.sh` depende de `python3` sin declararlo.
- **L3.** Estado de partida: review aprobado sobre `f66747a`; ese commit queda sin pushear porque esta tarea lo reemplaza.
- **L4.** «nada de python todo rust dije» — el usuario fija la dirección: nada de python en el camino de instalación. Decisión: los PNG de `build/icons/` se generan una vez y se versionan; `install.sh` los copia sin invocar `python3`. Se descarta T2 (portar el generador a Rust): el generador se retira junto con `cli/hexmic` y `tools/make-icon.py`. Costo aceptado: cambiar el mark exige re-generar los PNG fuera del repo (los SVG quedan como fuente editable).
- **L5.** Contexto del panel: el ícono duplicado no era la extensión registrando dos veces (GNOME Shell rechaza el rol repetido), sino un `AppIndicator` de python (`~/.local/bin/hexmic-tray`, autostart del 12/12) dibujando el mismo `hexmic-tray.png` junto a la extensión. Se detuvo el proceso, se borraron autostart y script. `hexmic-tray` no se reemplaza en Rust: la extensión es la única superficie del panel.
- **L6.** Evidencia de T3/T4 (todas observadas): `sh -n install.sh` ok y sintaxis POSIX; sin `cargo` → exit 1 y `$HOME` con 0 escrituras; sin un PNG → exit 1 y 0 escrituras; con el `pkg-config` de Homebrew → exit 1 con mensaje y 0 escrituras; instalación completa en `$HOME` enjaulado con un `python3` envenenado que aborta con 99 → exit 0, 21 archivos, CLI y ventana de 394/435 KB, `python3` nunca invocado; `cargo test` → 25/25. Trampa del entorno: `/home/linuxbrew/.linuxbrew/bin` va antes que `/usr/bin` en el `PATH`, así que el `pkgconf` de brew no ve `gtk4` (su `pc_path` solo tiene directorios de brew) y, forzando `PKG_CONFIG_PATH=/usr/lib/x86_64-linux-gnu/pkgconfig`, el link muere contra el `libharfbuzz` viejo de brew. Con `PATH=/usr/bin:/bin:$HOME/.cargo/bin` compila y pasa todo; el README lo documenta y `install.sh` lo detecta en el preflight de `gtk4`.
- **L7.** Verificación independiente (`gentle-ai-verify`, Risk item 5) sobre T3/T4: PASS en POSIX shell (`dash -n`, `checkbashisms`), iconos y ausencia de python, preflight antes de escribir (7 rutas de falla, `git rm` incluidas, todas con `$HOME` en 0 entradas), binarios y README. Tres defectos señalados y corregidos acá: el remedio impreso por el preflight de `gtk4` (`PKG_CONFIG_PATH=…`) no funcionaba —daba exit 101 contra el harfbuzz de brew— y ahora imprime el `PATH` del README; «Four pieces» seguía encabezando una tabla de cinco filas; y L6 decía 23 archivos cuando la instalación limpia deja 21. Pendiente del commit: los 13 PNG de `build/icons/` siguen sin trackear, así que un clon nuevo fallaría el preflight hasta que se agreguen.
- **L8.** «no se debe porque reiniciar por instalar esto» — requisito del usuario: instalar no debe exigir cerrar sesión. Lo que pasó: el shell vivo cargó la extensión a las 12:52 y la olvidó cuando se desinstaló para matar el duplicado; copiar los archivos de vuelta no la registra. Vías descartadas con evidencia: `ReloadExtension` no implementado, `Eval` deshabilitado (`(false, '')`), apagar/prender `disable-user-extensions` no reescanea, `InstallRemoteExtension` sólo baja de extensions.gnome.org, shell anidado falla con `EBUSY: Failed to take control of the session`. Decisión: `install.sh` recarga la extensión con `disable`+`enable` cuando el uuid ya es conocido (una actualización nunca más pide logout) y, para el alta nueva, se escribe el tray en Rust de S10, que se dibuja al instante porque `ubuntu-appindicators` ya está cargado.
