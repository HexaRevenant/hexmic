//! hexmic-tray — el ícono del panel exportado como StatusNotifierItem (SNI).
//!
//! Es el tercer binario del crate. No dibuja nada: pide un nombre en el bus de
//! sesión, exporta `org.kde.StatusNotifierItem` con su menú
//! (`com.canonical.dbusmenu`) y deja que `ubuntu-appindicators` —ya cargado en
//! GNOME Shell— dibuje el ícono y el menú.
//!
//! Por qué existe: GNOME Shell escanea extensiones de usuario solo al iniciar
//! sesión. La extensión `hexmic` sigue siendo la superficie normal del panel;
//! este tray sirve para una sesión donde el ícono todavía no apareció.
//!
//! ```text
//!   hexmic-tray              # ícono en el panel; Ctrl-C o SIGTERM para sacarlo
//!   hexmic-tray --autostart  # como lo lanza install.sh: si la extensión ya
//!                            # está habilitada, sale sin dibujar nada
//! ```
//!
//! El menú replica el de la extensión y no reimplementa la lógica: lee el
//! estado con `hexmic --list` / `hexmic --max-gain` y actúa con `hexmic`.
//!
//! Extensión y tray dibujan el mismo ícono: el flag de autostart y la guarda de
//! `should_retire` evitan que convivan; a mano, el tray dibuja hasta que la
//! extensión aparece, y en el siguiente rearmado del menú se retira.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::rc::Rc;
use std::time::Duration;

use gtk4::gio::prelude::*;
use gtk4::{gio, glib};

const ITEM_PATH: &str = "/StatusNotifierItem";
const ITEM_IFACE: &str = "org.kde.StatusNotifierItem";
const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const WATCHER_IFACE: &str = "org.kde.StatusNotifierWatcher";
const ITEM_ID: &str = "hexmic-tray";
const TITLE: &str = "Micrófono de Hex";
const STATUS: &str = "Active";
const CATEGORY: &str = "Hardware";
/// El menú vive en su propio objeto, como pide `com.canonical.dbusmenu`.
const MENU_PATH: &str = "/Menu";
const MENU_IFACE: &str = "com.canonical.dbusmenu";
/// Respaldo del tema de íconos si la instalación todavía no copió el PNG.
const FALLBACK_ICON: &str = "audio-input-microphone-symbolic";
/// Techo por defecto si `hexmic --max-gain` falla o no contesta un número.
const DEFAULT_CEILING: u32 = 100;
/// Pasos de ganancia que ofrece el menú, recortados al techo del PCM (S4).
/// HyperX satura por encima de 67 %, así que ahí queda sólo el 50 %.
const GAIN_STEPS: [u32; 3] = [50, 75, 100];
/// Extensión que dibuja el mismo ícono; si está habilitada, el tray se corre.
const EXTENSION_UUID: &str = "hexmic@hexarevenant.github.io";
/// `DBUS_NAME_FLAG_DO_NOT_QUEUE`: si otro tray ya tomó el nombre, no se hace
/// cola por él; se reintenta, porque puede ser la instancia anterior muriendo.
const NAME_FLAG_DO_NOT_QUEUE: u32 = 4;
/// `DBUS_REQUEST_NAME_REPLY_PRIMARY_OWNER`.
const NAME_REPLY_PRIMARY_OWNER: u32 = 1;
/// Backoff entre reintentos de `RequestName` (3 intentos en total).
const NAME_RETRY_DELAYS: [u64; 2] = [200, 500];
/// Backoff entre reintentos de registración en el watcher (1 intento + 3).
const REGISTER_RETRY_DELAYS: [u64; 3] = [200, 500, 1000];

/// Ids del menú. Son fijos para que el host pueda cachear entre rearmados.
const ID_HEADER: i32 = 1;
const ID_TOP_SEPARATOR: i32 = 2;
const ID_CHOOSE: i32 = 3;
const ID_GAIN: i32 = 4;
const ID_BOTTOM_SEPARATOR: i32 = 5;
const ID_OPEN: i32 = 6;
/// Casilla («checkmark») «Iniciar con la sesión»: escribe o borra la entrada
/// de autostart.
const ID_AUTOSTART: i32 = 7;
/// Los ítems variables (micrófonos y pasos de ganancia) arrancan acá: por encima
/// de todos los ids fijos (1..=ID_AUTOSTART).
const ID_HASH_BASE: i32 = 8;
/// Entrada de autostart: el texto es el mismo heredoc de `install.sh`, así que
/// el archivo que escribe el menú y el que escribe el instalador son iguales.
const AUTOSTART_RELATIVE: &str = ".config/autostart/hexmic-tray.desktop";
const AUTOSTART_LABEL: &str = "Iniciar con la sesión";
const AUTOSTART_COMMENT: &str = "Ícono en la barra para elegir el micrófono de Hex";
/// Ancho del rango de hashes, para que el id entre cómodo en un `i` de D-Bus.
const ID_HASH_SPAN: u32 = 1_000_000;

const SNI_INTROSPECTION: &str = r#"<node>
  <interface name="org.kde.StatusNotifierItem">
    <property name="Category" type="s" access="read"/>
    <property name="Id" type="s" access="read"/>
    <property name="Title" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="IconName" type="s" access="read"/>
    <property name="IconPixmap" type="a(iiay)" access="read"/>
    <property name="Menu" type="o" access="read"/>
    <property name="ItemIsMenu" type="b" access="read"/>
    <property name="WindowId" type="i" access="read"/>
    <method name="Activate">
      <arg name="x" type="i" direction="in"/>
      <arg name="y" type="i" direction="in"/>
    </method>
    <method name="SecondaryActivate">
      <arg name="x" type="i" direction="in"/>
      <arg name="y" type="i" direction="in"/>
    </method>
    <method name="ContextMenu">
      <arg name="x" type="i" direction="in"/>
      <arg name="y" type="i" direction="in"/>
    </method>
    <method name="Scroll">
      <arg name="delta" type="i" direction="in"/>
      <arg name="orientation" type="s" direction="in"/>
    </method>
  </interface>
</node>"#;

const MENU_INTROSPECTION: &str = r#"<node>
  <interface name="com.canonical.dbusmenu">
    <property name="Version" type="u" access="read"/>
    <property name="TextDirection" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="IconThemePath" type="as" access="read"/>
    <method name="GetLayout">
      <arg name="parentId" type="i" direction="in"/>
      <arg name="recursionDepth" type="i" direction="in"/>
      <arg name="propertyNames" type="as" direction="in"/>
      <arg name="revision" type="u" direction="out"/>
      <arg name="layout" type="(ia{sv}av)" direction="out"/>
    </method>
    <method name="GetGroupProperties">
      <arg name="ids" type="ai" direction="in"/>
      <arg name="propertyNames" type="as" direction="in"/>
      <arg name="properties" type="a(ia{sv})" direction="out"/>
    </method>
    <method name="GetProperty">
      <arg name="id" type="i" direction="in"/>
      <arg name="name" type="s" direction="in"/>
      <arg name="value" type="v" direction="out"/>
    </method>
    <method name="Event">
      <arg name="id" type="i" direction="in"/>
      <arg name="eventId" type="s" direction="in"/>
      <arg name="data" type="v" direction="in"/>
      <arg name="timestamp" type="u" direction="in"/>
    </method>
    <method name="AboutToShow">
      <arg name="id" type="i" direction="in"/>
      <arg name="needUpdate" type="b" direction="out"/>
    </method>
    <method name="AboutToShowGroup">
      <arg name="ids" type="ai" direction="in"/>
      <arg name="updatesNeeded" type="ai" direction="out"/>
      <arg name="idErrors" type="ai" direction="out"/>
    </method>
    <!-- Declarada por compatibilidad con el protocolo; este servidor no la
         emite: el layout sólo cambia cuando el host consulta, y la respuesta ya
         lleva el estado nuevo. Emitirla durante la consulta hace que el host
         rearme el popup y cierre el submenú abierto. -->
    <signal name="LayoutUpdated">
      <arg name="revision" type="u"/>
      <arg name="parent" type="i"/>
    </signal>
  </interface>
</node>"#;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Dos proveedores del mismo ícono = dos íconos (S10): si la extensión está
    // habilitada, el tray no se registra, venga por autostart o lanzado a mano.
    // `--autostart` se sigue aceptando (lo escribe el `.desktop`) pero ya no
    // cambia la decisión: la exclusión es siempre.
    let _requested_by_autostart = autostart_requested(&args);
    if should_retire(&enabled_extensions()) {
        return ExitCode::SUCCESS;
    }

    let connection = match session_bus() {
        Ok(connection) => connection,
        Err(problem) => return fail(&problem),
    };

    // Candado compartido: el nombre SNI lleva el pid, así que sin esto dos
    // procesos (autostart y además lanzado a mano) tomarían nombres distintos y
    // los dos se registrarían → dos íconos iguales. Se toma antes de exportar
    // nada: si ya hay otro tray vivo, no hay nada que hacer.
    match take_lock(&connection) {
        Ok(Lock::Ours) => {}
        Ok(Lock::Taken) => {
            eprintln!("hexmic-tray: ya hay otro hexmic-tray corriendo ({LOCK_NAME}); me retiro");
            return ExitCode::SUCCESS;
        }
        Err(problem) => return fail(&problem),
    }

    // Modelo compartido entre el objeto SNI y el del menú: se rearma en cada
    // `AboutToShow`/`GetLayout`, que es donde el host lee el estado fresco.
    let menu = Rc::new(RefCell::new(build_menu()));

    // El nombre de bus lleva el pid, igual que los demás ítems de la sesión
    // (`org.kde.StatusNotifierItem-<pid>-<n>`): `ubuntu-appindicators` cachea el
    // indicador por nombre de bus, así que con un nombre fijo reusaba el widget
    // viejo con el menú viejo al reiniciar el tray. Con el pid, cada arranque
    // estrena indicador y menú.
    let bus_name = bus_name();

    // Los registros de los objetos D-Bus se retienen lo que vive el proceso:
    // soltarlos es lo que los desregistraría si gio los atara al `Drop`.
    let _item_registration = match export_item(&connection) {
        Ok(registration) => registration,
        Err(problem) => return fail(&problem),
    };
    let _menu_registration = match export_menu(&connection, &menu) {
        Ok(registration) => registration,
        Err(problem) => return fail(&problem),
    };
    if let Err(problem) = own_bus_name(&connection, &bus_name) {
        return fail(&problem);
    }
    // Aviso en vivo: si la extensión se habilita con el tray corriendo, se
    // retira en el acto. Sin schema de gsettings queda la guarda de `refresh`.
    let _enabled_extensions = watch_enabled_extensions();
    // La suscripción se instala ANTES de registrarse y se queda viva todo el
    // proceso (por eso se guarda acá): si el watcher todavía no está, su
    // aparición dispara el registro; si se reinicia, el re-registro.
    let _watcher_subscription = watch_watcher(&connection, &bus_name);
    // Sin watcher no es terminal: se avisa, se queda vivo y se registra cuando
    // aparezca. Matar el proceso acá dejaría la sesión sin ícono.
    if let Err(problem) = register_with_watcher(&connection, &bus_name) {
        eprintln!("hexmic-tray: {problem}; esperando a {WATCHER_NAME}…");
        if watcher_absent_is_fatal() {
            return fail(&problem);
        }
    }

    // SIGTERM y SIGINT cortan el loop con el comportamiento por defecto del
    // proceso: no hace falta instalar handlers para lo que pide el tray.
    glib::MainLoop::new(None, false).run();
    ExitCode::SUCCESS
}

/// Una sola línea en stderr y exit 1: el que lanza el tray ve por qué no hay ícono.
fn fail(problem: &str) -> ExitCode {
    eprintln!("hexmic-tray: {problem}");
    ExitCode::FAILURE
}

/// ¿Quedarse sin watcher al arrancar es terminal?
///
/// No: con autostart el tray puede arrancar antes que GNOME Shell, así que el
/// estado «watcher ausente» se espera y se registra cuando aparece. Solo
/// quedarse sin nombre de bus es terminal: sin nombre no hay tray.
fn watcher_absent_is_fatal() -> bool {
    false
}

fn session_bus() -> Result<gio::DBusConnection, String> {
    gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>)
        .map_err(|error| format!("no pude conectar al bus de sesión: {error}"))
}

// --- aviso en vivo de la extensión -------------------------------------------

const SHELL_SCHEMA: &str = "org.gnome.shell";
const SHELL_ENABLED_KEY: &str = "enabled-extensions";

/// Veredicto para la lista que llega de gsettings: misma semántica que
/// `should_retire`, sin la salida de `gnome-extensions`.
fn extensions_say_retire(enabled: &[String]) -> bool {
    enabled.iter().any(|uuid| uuid == EXTENSION_UUID)
}

/// El schema del shell, si está instalado. Sin él no hay aviso en vivo y el
/// tray sigue con la guarda de `refresh`: no es un error.
fn shell_schema(source: Option<gio::SettingsSchemaSource>) -> Option<gio::SettingsSchema> {
    source?.lookup(SHELL_SCHEMA, true)
}

/// ¿Retirarse cuando cambia el setting? Hace falta el uuid en el setting **y**
/// que `gnome-extensions list --enabled` lo liste (`None` = no se pudo consultar).
fn retire_on_settings_change(settings_list: &[String], listed: Option<&str>) -> bool {
    extensions_say_retire(settings_list) && listed.is_some_and(should_retire)
}

/// Se suscribe a `enabled-extensions` del shell: si la extensión se habilita con
/// el tray corriendo, se retira en el acto en vez de esperar al rearmado.
///
/// El `Settings` que se devuelve tiene que vivir lo que vive el proceso: es el
/// que mantiene viva la watch. El `SignalHandlerId` sólo sirve para desconectar
/// y no es un guard de vida. `None` si el schema no está.
fn watch_enabled_extensions() -> Option<(gio::Settings, glib::SignalHandlerId)> {
    let schema = shell_schema(gio::SettingsSchemaSource::default())?;
    let settings = gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None);
    let handler = settings.connect_changed(Some(SHELL_ENABLED_KEY), |settings, _key| {
        let enabled: Vec<String> = settings
            .strv(SHELL_ENABLED_KEY)
            .iter()
            .map(|uuid| uuid.to_string())
            .collect();
        if !extensions_say_retire(&enabled) {
            return;
        }
        // El setting solo no alcanza: puede tener el uuid con las extensiones de
        // usuario apagadas o con la extensión que no cargó, y ahí el ícono
        // todavía tiene que ser del tray. Mismo predicado que la guarda de
        // arranque; si la consulta falla, no se retira.
        if retire_on_settings_change(&enabled, enabled_extensions_or_none().as_deref()) {
            // Sin préstamos vivos: el proceso se va en el acto.
            std::process::exit(0);
        }
    });
    Some((settings, handler))
}

// --- guarda contra la extensión ---------------------------------------------

/// El flag `--autostart` lo escribe el `.desktop`; se acepta por compatibilidad.
/// La guarda contra la extensión ya no depende de él: aplica siempre.
fn autostart_requested(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "--autostart") || autostart_env()
}

fn autostart_env() -> bool {
    std::env::var("HEXMIC_TRAY_AUTOSTART")
        .map(|value| value == "1")
        .unwrap_or(false)
}

/// Decisión pura: ¿el tray tiene que retirarse porque la extensión ya dibuja?
///
/// La entrada es exactamente la salida de `gnome-extensions list --enabled`.
/// Se usa en los dos puntos que importan: el arranque y cada rearmado del menú
/// (si la extensión se habilita con el tray corriendo, el host rearma al abrir
/// el menú y ahí se detecta).
fn should_retire(enabled: &str) -> bool {
    enabled.lines().any(|line| line.trim() == EXTENSION_UUID)
}

/// Salida de `gnome-extensions list --enabled`. Si la herramienta falta o
/// falla, se devuelve vacío y se sigue: el caso normal es que el tray dibuje.
fn enabled_extensions() -> String {
    enabled_extensions_or_none().unwrap_or_default()
}

/// Igual que `enabled_extensions`, pero distingue «la consulta falló» (`None`)
/// de «no hay ninguna habilitada» (cadena vacía).
fn enabled_extensions_or_none() -> Option<String> {
    let output = Command::new("gnome-extensions")
        .args(["list", "--enabled"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

// --- ítem del panel ----------------------------------------------------------

/// Exporta `/StatusNotifierItem` con `org.kde.StatusNotifierItem`.
fn export_item(connection: &gio::DBusConnection) -> Result<gio::RegistrationId, String> {
    let node = gio::DBusNodeInfo::for_xml(SNI_INTROSPECTION)
        .map_err(|error| format!("introspección SNI inválida: {error}"))?;
    let interface = node
        .lookup_interface(ITEM_IFACE)
        .ok_or_else(|| format!("la introspección no declara {ITEM_IFACE}"))?;

    let icon = icon_name();
    connection
        .register_object(ITEM_PATH, &interface)
        .method_call(move |_conn, _sender, _path, _iface, method, _params, invocation| {
            // Solo Activate hace algo; el resto responde éxito sin scroll.
            if method == "Activate" {
                activate();
            }
            invocation.return_value(None);
        })
        .property(move |_conn, _sender, _path, _iface, name| property(name, &icon))
        .build()
        .map_err(|error| format!("no pude exportar {ITEM_PATH}: {error}"))
}

/// Lee una propiedad del ítem. GDBus solo pide las que la introspección declara.
fn property(name: &str, icon: &str) -> glib::Variant {
    match name {
        "Category" => CATEGORY.to_variant(),
        "Id" => ITEM_ID.to_variant(),
        "Title" => TITLE.to_variant(),
        "Status" => STATUS.to_variant(),
        "IconName" => icon.to_variant(),
        // `a(iiay)` vacío: el ícono viaja por nombre o ruta, no por pixmap, pero
        // varias versiones del host leen la propiedad igual y esperan el tipo.
        "IconPixmap" => glib::Variant::array_from_iter_with_type(
            glib::VariantTy::new("(iiay)").expect("(iiay) es un tipo válido"),
            std::iter::empty::<glib::Variant>(),
        ),
        "Menu" => glib::variant::ObjectPath::try_from(MENU_PATH)
            .expect("/Menu es una ruta válida")
            .to_variant(),
        "ItemIsMenu" => false.to_variant(),
        "WindowId" => 0i32.to_variant(),
        other => unreachable!("GDBus solo pide propiedades declaradas, no {other}"),
    }
}

/// Activa el ítem: abre la ventana. Si `hexmic-gui` no está instalada, no hace
/// nada y no imprime nada — el ícono sigue ahí, simplemente no abre ventana.
fn activate() {
    if let Some(gui) = gui_path() {
        spawn_detached(&gui, &[]);
    }
}

fn gui_path() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("HOME")?).join(".local/bin/hexmic-gui");
    path.is_file().then_some(path)
}

/// Sin stdio heredado y sin bloquear el loop del bus. El hilo solo cosecha el
/// proceso cuando termina, para no dejar un zombi.
fn spawn_detached(program: &Path, args: &[&str]) {
    if let Ok(mut child) = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

/// `IconName`: el PNG instalado si existe, el nombre simbólico del tema si no.
fn icon_name() -> String {
    let installed = std::env::var_os("HOME").map(|home| {
        PathBuf::from(home).join(".local/share/icons/hicolor/48x48/apps/hexmic-tray.png")
    });
    match installed {
        Some(path) if path.is_file() => path.to_string_lossy().into_owned(),
        _ => FALLBACK_ICON.to_string(),
    }
}

// --- menú: estado leído de la CLI --------------------------------------------

/// Un micrófono tal como lo imprime `hexmic --list`:
/// `%s %-20s %-14s %s` → marca, descripción, pcm, `ganancia N%`.
#[derive(Clone, Debug)]
struct Listed {
    current: bool,
    desc: String,
    gain: Option<String>,
}

/// Estado del sistema en el momento de armar el menú.
#[derive(Clone, Debug, Default)]
struct SystemState {
    /// El micrófono marcado con `*` en `hexmic --list`, si hay uno.
    current: Option<Listed>,
    /// Todos los micrófonos que lista la CLI, en ese orden.
    mics: Vec<Listed>,
}

/// La CLI: la instalada en el home, o el binario hermano de este ejecutable.
fn cli_path() -> Option<PathBuf> {
    let installed = std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join(".local/bin/hexmic"))
        .filter(|path| path.is_file());
    if installed.is_some() {
        return installed;
    }
    let sibling = std::env::current_exe().ok()?.parent()?.join("hexmic");
    sibling.is_file().then_some(sibling)
}

fn run_cli(cli: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new(cli)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Relee el estado con la CLI. Si la CLI falta o falla, `None`: el menú queda
/// con `Hex: sin micrófono` y «Abrir ventana», sin romper el ícono.
fn read_state(cli: &Path) -> Option<SystemState> {
    let text = run_cli(cli, &["--list"])?;
    let mut state = SystemState::default();
    for line in text.lines() {
        let Some(listed) = parse_listed(line) else {
            continue;
        };
        if listed.current && state.current.is_none() {
            state.current = Some(listed.clone());
        }
        state.mics.push(listed);
    }
    Some(state)
}

/// Techo de ganancia del micrófono activo, según la CLI (`--max-gain`, S4).
/// El techo por PCM lo decide la CLI; acá no se duplica la tabla.
fn ceiling(cli: &Path, mic: &Listed) -> u32 {
    run_cli(cli, &["--max-gain", &mic.desc])
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(DEFAULT_CEILING)
}

/// Pasos de ganancia que se ofrecen para ese techo (67 % → sólo el 50).
fn gain_steps(top: u32) -> Vec<u32> {
    GAIN_STEPS.iter().copied().filter(|pct| *pct <= top).collect()
}

/// Una línea de `hexmic --list` (`printf "%s %-20s %-14s %s"`).
///
/// Se parsea desde la derecha —ganancia, pcm— y la descripción se recorta por
/// posición para no comerse espacios internos: la columna del pcm se ensancha
/// cuando la descripción pasa de 20 caracteres.
fn parse_listed(line: &str) -> Option<Listed> {
    let (body, gain) = split_gain(line);
    let body = body.trim_end();
    let pcm_start = body.rfind([' ', '\t']).map(|at| at + 1)?;
    let pcm = &body[pcm_start..];
    if pcm.is_empty() {
        return None;
    }
    // La marca (`*` o espacio) ocupa un byte y el que le sigue es el separador:
    // la descripción arranca en el byte 2, como en `printf "%s %-20s ..."`.
    let desc = body.get(2..pcm_start).unwrap_or("").trim();
    Some(Listed {
        current: line.starts_with('*'),
        desc: if desc.is_empty() { pcm.to_string() } else { desc.to_string() },
        gain,
    })
}

/// Separa el sufijo `ganancia N%` de una línea de `--list`.
fn split_gain(line: &str) -> (&str, Option<String>) {
    const TAG: &str = "ganancia ";
    let Some(at) = line.rfind(TAG) else {
        return (line, None);
    };
    let tail = line[at + TAG.len()..].trim();
    match tail.strip_suffix('%') {
        Some(digits) if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) => {
            (&line[..at], Some(digits.to_string()))
        }
        _ => (line, None),
    }
}

// --- menú: ids estables ------------------------------------------------------

/// Clave estable de un micrófono: no depende de su posición en `--list`.
fn mic_key(desc: &str) -> String {
    format!("mic:{desc}")
}

/// Clave estable de un paso de ganancia.
fn gain_key(pct: u32) -> String {
    format!("gain:{pct}")
}

/// Parámetros de FNV-1a de 32 bits.
const FNV_OFFSET: u32 = 0x811c_9dc5;
const FNV_PRIME: u32 = 0x0100_0193;

/// Un paso de FNV-1a sobre `text`, siguiendo desde `hash`.
fn fnv_step(hash: u32, text: &str) -> u32 {
    let mut hash = hash;
    for byte in text.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// FNV-1a de 32 bits: hash chico, sin dependencias, con buena dispersión.
fn fnv1a(text: &str) -> u32 {
    fnv_step(FNV_OFFSET, text)
}

/// Id de una clave dentro de un rango que no toca los ids fijos (1..6).
fn stable_id(key: &str) -> i32 {
    ID_HASH_BASE + (fnv1a(key) % ID_HASH_SPAN) as i32
}

/// Mapa clave→id del menú, derivado del hash y no de la posición.
///
/// Antes los ids salían de la posición (`base + índice`): con el layout
/// cacheado en el host, un click podía actuar sobre otro micrófono si
/// `--list` cambiaba de orden entre el refresh y el `Event` (reproducido: el
/// host mostraba «DJI Mic Rx» y la CLI aplicaba «Nueva Mic»). Con hash, el id
/// depende sólo de la clave; una colisión entre dos claves se resuelve
/// recorriendo ids hacia arriba sobre las claves ordenadas, así la asignación
/// depende del conjunto de claves y no del orden en que `--list` las devuelve:
/// un id cacheado nunca puede resolver a otro micrófono o porcentaje.
fn assign_ids(keys: &[String]) -> BTreeMap<String, i32> {
    assign_ids_with(keys, stable_id)
}

fn assign_ids_with(keys: &[String], id_of: fn(&str) -> i32) -> BTreeMap<String, i32> {
    let mut sorted: Vec<&String> = keys.iter().collect();
    sorted.sort();
    sorted.dedup();
    let mut used = BTreeSet::new();
    let mut ids = BTreeMap::new();
    for key in sorted {
        let mut id = id_of(key);
        while !used.insert(id) {
            id += 1;
        }
        ids.insert(key.clone(), id);
    }
    ids
}

// --- menú: modelo ------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Standard,
    Separator,
    Submenu,
}

impl Kind {
    /// Nombre estable para el hash de revisión (el `type` del protocolo).
    fn code(self) -> &'static str {
        match self {
            Kind::Standard => "standard",
            Kind::Separator => "separator",
            Kind::Submenu => "submenu",
        }
    }
}

/// Tipo de ornamento: los micrófonos son `radio` (uno solo es el actual), el
/// autostart es un `checkmark` que se prende y se apaga.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ToggleKind {
    Radio,
    Checkmark,
}

impl ToggleKind {
    fn code(self) -> &'static str {
        match self {
            ToggleKind::Radio => "radio",
            ToggleKind::Checkmark => "checkmark",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Toggle {
    kind: ToggleKind,
    state: i32,
}

impl Toggle {
    fn radio(on: bool) -> Self {
        Toggle {
            kind: ToggleKind::Radio,
            state: i32::from(on),
        }
    }

    fn checkmark(on: bool) -> Self {
        Toggle {
            kind: ToggleKind::Checkmark,
            state: i32::from(on),
        }
    }

    /// Representación estable para el hash de revisión.
    fn signature(self) -> String {
        format!("{}:{}", self.kind.code(), self.state)
    }
}

/// Qué hace el ítem cuando el host manda `clicked`.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Action {
    None,
    /// `hexmic <descripción>`.
    Mic(String),
    /// `hexmic --gain <descripción del actual> <pct>`.
    Gain(String, u32),
    /// Prende o apaga `~/.config/autostart/hexmic-tray.desktop`.
    ToggleAutostart,
    /// `hexmic-gui`.
    OpenWindow,
}

#[derive(Clone)]
struct Item {
    id: i32,
    /// Clave estable (`mic:<desc>` / `gain:<pct>`); vacía en los ítems fijos.
    /// La usan los tests para comprobar que el id sigue a la clave y no al
    /// índice, así que en el binario no se lee.
    #[allow(dead_code)]
    key: String,
    label: String,
    enabled: bool,
    kind: Kind,
    parent: i32,
    children: Vec<i32>,
    /// Ornamento del ítem, si es seleccionable: radio del micrófono actual o
    /// casilla de autostart.
    toggle: Option<Toggle>,
    action: Action,
}

#[derive(Clone)]
struct Menu {
    revision: u32,
    items: Vec<Item>,
}

/// Revisión del menú: hash del contenido, no un contador de rearmados.
///
/// El host compara la revisión al abrir un submenú: si cambia en cada consulta,
/// rearma el popup y el submenú se cierra solo (bug reproducido: tres consultas
/// con contenido idéntico dieron 13, 14 y 15). Por eso sale del contenido y no
/// de cuántas veces se rearmó: mismas propiedades, mismos ids y mismo árbol →
/// misma revisión, se consulte las veces que se consulte.
///
/// El orden de los ítems **no** entra en el hash y es una decisión explícita:
/// los ids salen del hash de la clave (`mic:<desc>`), así que reordenar
/// `--list` no cambia quién es quién ni qué hace cada id, y el orden visible
/// viaja igual en cada respuesta de `GetLayout`. Reordenar el mismo conjunto no
/// es un cambio de menú. `visible` tampoco se hashea porque en este menú
/// siempre es `true`: no hay ítems ocultos.
fn revision_of(menu: &Menu) -> u32 {
    let mut items: Vec<&Item> = menu.items.iter().collect();
    items.sort_by_key(|item| item.id);
    let mut hash = FNV_OFFSET;
    for item in items {
        let mut children = item.children.clone();
        children.sort_unstable();
        let signature = format!(
            "{}|{}|{}|{}|{}|{}|{children:?}",
            item.id,
            item.parent,
            item.kind.code(),
            item.label,
            item.enabled,
            item.toggle.map(Toggle::signature).unwrap_or_default(),
        );
        hash = fnv_step(hash, &signature);
    }
    hash
}

impl Menu {
    fn item(&self, id: i32) -> Option<&Item> {
        self.items.iter().find(|item| item.id == id)
    }

    fn child_ids(&self, id: i32) -> Vec<i32> {
        if id == 0 {
            self.items
                .iter()
                .filter(|item| item.parent == 0)
                .map(|item| item.id)
                .collect()
        } else {
            self.item(id).map(|item| item.children.clone()).unwrap_or_default()
        }
    }
}

fn separator(id: i32, parent: i32) -> Item {
    Item {
        id,
        key: String::new(),
        label: String::new(),
        enabled: false,
        kind: Kind::Separator,
        parent,
        children: Vec::new(),
        toggle: None,
        action: Action::None,
    }
}

fn submenu(id: i32, label: &str) -> Item {
    Item {
        id,
        key: String::new(),
        label: label.to_string(),
        enabled: true,
        kind: Kind::Submenu,
        parent: 0,
        children: Vec::new(),
        toggle: None,
        action: Action::None,
    }
}

/// Rearma el menú leyendo el estado.
fn build_menu() -> Menu {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let autostart_on = home
        .as_deref()
        .is_some_and(|home| autostart_enabled(&autostart_path(home)));
    match cli_path() {
        Some(cli) => {
            let state = read_state(&cli).unwrap_or_default();
            let top = state.current.as_ref().map(|mic| ceiling(&cli, mic));
            menu_from_state(&state, top, autostart_on)
        }
        None => menu_from_state(&SystemState::default(), None, autostart_on),
    }
}

/// Arma el menú a partir de un estado ya leído: header, micrófonos, ganancia,
/// autostart y ventana. Sin micrófonos el submenú de elegir no aparece; sin
/// micrófono activo tampoco el de ganancia. Una CLI ausente o rota deja el
/// header «Hex: sin micrófono», la casilla de autostart y «Abrir ventana».
fn menu_from_state(state: &SystemState, ceiling: Option<u32>, autostart_on: bool) -> Menu {
    let steps = ceiling.map(gain_steps).unwrap_or_default();

    let mut keys: Vec<String> = state.mics.iter().map(|mic| mic_key(&mic.desc)).collect();
    keys.extend(steps.iter().map(|pct| gain_key(*pct)));
    let ids = assign_ids(&keys);

    let mut items = Vec::new();

    let header = match &state.current {
        Some(mic) => match &mic.gain {
            Some(gain) => format!("Hex: {} · {gain}%", mic.desc),
            None => format!("Hex: {}", mic.desc),
        },
        None => "Hex: sin micrófono".to_string(),
    };
    items.push(Item {
        id: ID_HEADER,
        key: String::new(),
        label: header,
        enabled: false,
        kind: Kind::Standard,
        parent: 0,
        children: Vec::new(),
        toggle: None,
        action: Action::None,
    });

    if !state.mics.is_empty() {
        items.push(separator(ID_TOP_SEPARATOR, 0));
        items.push(submenu(ID_CHOOSE, "Elegir micrófono"));
        let mut children = Vec::new();
        for mic in &state.mics {
            let key = mic_key(&mic.desc);
            let Some(id) = ids.get(&key).copied() else {
                continue;
            };
            let current = state.current.as_ref().is_some_and(|now| now.desc == mic.desc);
            children.push(id);
            items.push(Item {
                id,
                key,
                label: mic.desc.clone(),
                enabled: true,
                kind: Kind::Standard,
                parent: ID_CHOOSE,
                children: Vec::new(),
                toggle: Some(Toggle::radio(current)),
                action: Action::Mic(mic.desc.clone()),
            });
        }
        if let Some(item) = items.iter_mut().find(|item| item.id == ID_CHOOSE) {
            item.children = children;
        }
    }

    if let (Some(mic), true) = (state.current.as_ref(), !steps.is_empty()) {
        items.push(submenu(ID_GAIN, "Ganancia"));
        let mut children = Vec::new();
        for pct in &steps {
            let key = gain_key(*pct);
            let Some(id) = ids.get(&key).copied() else {
                continue;
            };
            children.push(id);
            items.push(Item {
                id,
                key,
                label: format!("{pct}%"),
                enabled: true,
                kind: Kind::Standard,
                parent: ID_GAIN,
                children: Vec::new(),
                toggle: None,
                action: Action::Gain(mic.desc.clone(), *pct),
            });
        }
        if let Some(item) = items.iter_mut().find(|item| item.id == ID_GAIN) {
            item.children = children;
        }
    }

    items.push(separator(ID_BOTTOM_SEPARATOR, 0));
    items.push(Item {
        id: ID_AUTOSTART,
        key: String::new(),
        label: AUTOSTART_LABEL.to_string(),
        enabled: true,
        kind: Kind::Standard,
        parent: 0,
        children: Vec::new(),
        toggle: Some(Toggle::checkmark(autostart_on)),
        action: Action::ToggleAutostart,
    });
    items.push(Item {
        id: ID_OPEN,
        key: String::new(),
        label: "Abrir ventana".to_string(),
        enabled: true,
        kind: Kind::Standard,
        parent: 0,
        children: Vec::new(),
        toggle: None,
        action: Action::OpenWindow,
    });

    let mut menu = Menu {
        revision: 0,
        items,
    };
    menu.revision = revision_of(&menu);
    menu
}

/// Ejecuta la acción del ítem: siempre a través de la CLI, sin reimplementar
/// nada. `Hex` tarda en reiniciar, así que va todo desprendido.
fn perform(action: &Action) {
    match action {
        Action::None => {}
        Action::Mic(desc) => {
            if let Some(cli) = cli_path() {
                spawn_detached(&cli, &[desc.as_str()]);
            }
        }
        Action::Gain(mic, pct) => {
            if let Some(cli) = cli_path() {
                spawn_detached(&cli, &["--gain", mic.as_str(), &pct.to_string()]);
            }
        }
        Action::OpenWindow => {
            if let Some(gui) = gui_path() {
                spawn_detached(&gui, &[]);
            }
        }
        Action::ToggleAutostart => toggle_autostart(),
    }
}

// --- autostart desde el menú -------------------------------------------------

fn autostart_path(home: &Path) -> PathBuf {
    home.join(AUTOSTART_RELATIVE)
}

/// La casilla refleja la existencia del archivo, no un estado guardado aparte.
fn autostart_enabled(path: &Path) -> bool {
    path.is_file()
}

/// Ruta del ejecutable en ejecución. `/proc/self/exe` ya resuelve symlinks; si
/// no se puede leer, se cae al binario instalado en el home.
fn own_executable(home: &Path) -> PathBuf {
    std::fs::read_link("/proc/self/exe")
        .ok()
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".local/bin/hexmic-tray"))
}

/// Texto exacto de la entrada de autostart: el mismo heredoc de `install.sh`,
/// sin `NoDisplay` para que GNOME la muestre en «Aplicaciones al inicio». Si el
/// heredoc cambia, cambia esto y `autostart_desktop_text_matches_install_sh`.
fn autostart_desktop_text(exec: &Path) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Micrófono de Hex (tray)\n\
         Comment={comment}\n\
         Exec={exec} --autostart\n\
         Icon=hexmic\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n",
        comment = AUTOSTART_COMMENT,
        exec = exec.display(),
    )
}

/// Alterna la entrada de autostart. Devuelve si quedó habilitada.
fn toggle_autostart_at(path: &Path, exec: &Path) -> bool {
    if path.is_file() {
        let _ = std::fs::remove_file(path);
        return false;
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, autostart_desktop_text(exec));
    path.is_file()
}

/// Lo que hace el ítem del menú: sin HOME no hay archivo que tocar.
fn toggle_autostart() {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let home = PathBuf::from(home);
    toggle_autostart_at(&autostart_path(&home), &own_executable(&home));
}

// --- menú: objeto D-Bus ------------------------------------------------------

fn export_menu(
    connection: &gio::DBusConnection,
    menu: &Rc<RefCell<Menu>>,
) -> Result<gio::RegistrationId, String> {
    let node = gio::DBusNodeInfo::for_xml(MENU_INTROSPECTION)
        .map_err(|error| format!("introspección dbusmenu inválida: {error}"))?;
    let interface = node
        .lookup_interface(MENU_IFACE)
        .ok_or_else(|| format!("la introspección no declara {MENU_IFACE}"))?;

    let shared = Rc::clone(menu);
    let props = Rc::clone(menu);
    connection
        .register_object(MENU_PATH, &interface)
        .method_call(move |_conn, _sender, _path, _iface, method, params, invocation| {
            handle_menu_call(&shared, method, &params, invocation);
        })
        .property(move |_conn, _sender, _path, _iface, name| menu_property(name, &props))
        .build()
        .map_err(|error| format!("no pude exportar {MENU_PATH}: {error}"))
}

fn menu_property(name: &str, _menu: &Rc<RefCell<Menu>>) -> glib::Variant {
    match name {
        "Version" => 3u32.to_variant(),
        "TextDirection" => "ltr".to_variant(),
        "Status" => "normal".to_variant(),
        "IconThemePath" => glib::Variant::array_from_iter_with_type(
            glib::VariantTy::new("s").expect("s es un tipo válido"),
            std::iter::empty::<glib::Variant>(),
        ),
        other => unreachable!("GDBus solo pide propiedades declaradas, no {other}"),
    }
}

/// Todos los pedidos del host se responden con el estado fresco y **sin**
/// emitir `LayoutUpdated`: la señal hace que el host rearme el popup y el
/// submenú abierto se cierra (bug reproducido abriendo «Elegir micrófono»).
/// La revisión sube igual, para que el host vea que el árbol es nuevo.
fn handle_menu_call(
    menu: &Rc<RefCell<Menu>>,
    method: &str,
    params: &glib::Variant,
    invocation: gio::DBusMethodInvocation,
) {
    match method {
        "GetLayout" => {
            let parent_id: i32 = params.child_value(0).get().unwrap_or(0);
            let depth: i32 = params.child_value(1).get().unwrap_or(-1);
            // El host lee el menú justo antes de dibujarlo: es el mejor momento
            // para releer el estado real.
            let revision = refresh(menu);
            let layout = {
                let model = menu.borrow();
                layout_node(&model, parent_id, depth)
            };
            let body = glib::Variant::tuple_from_iter([revision.to_variant(), layout]);
            invocation.return_result(Ok(Some(body)));
        }
        "GetGroupProperties" => {
            let ids: Vec<i32> = params.child_value(0).get().unwrap_or_default();
            let model = menu.borrow();
            let wanted: Vec<i32> = if ids.is_empty() {
                model.items.iter().map(|item| item.id).collect()
            } else {
                ids
            };
            let entries: Vec<glib::Variant> = wanted
                .iter()
                .filter_map(|id| model.item(*id))
                .map(|item| {
                    glib::Variant::tuple_from_iter([item.id.to_variant(), properties(item)])
                })
                .collect();
            let body = glib::Variant::array_from_iter_with_type(
                glib::VariantTy::new("(ia{sv})").expect("(ia{sv}) es un tipo válido"),
                entries,
            );
            invocation.return_result(Ok(Some(body)));
        }
        "GetProperty" => {
            let id: i32 = params.child_value(0).get().unwrap_or(0);
            let name: String = params.child_value(1).get().unwrap_or_default();
            let value = menu
                .borrow()
                .item(id)
                .and_then(|item| property_value(item, &name));
            match value {
                // La firma de salida es `v`: el valor va envuelto en una variante.
                Some(value) => invocation
                    .return_result(Ok(Some(glib::Variant::from_variant(&value)))),
                None => invocation.return_dbus_error(
                    "org.freedesktop.DBus.Error.InvalidArgs",
                    &format!("sin propiedad «{name}» en el ítem {id}"),
                ),
            }
        }
        "Event" => {
            let id: i32 = params.child_value(0).get().unwrap_or(0);
            let event: String = params.child_value(1).get().unwrap_or_default();
            match event.as_str() {
                "clicked" => {
                    // La acción sale del modelo del último rebuild: si el id ya
                    // no existe (p. ej. el host tiene un layout viejo), no se
                    // hace nada y el método responde igual.
                    let action = menu
                        .borrow()
                        .item(id)
                        .map(|item| item.action.clone())
                        .unwrap_or(Action::None);
                    perform(&action);
                }
                // Algunos hosts avisan por evento en vez de por método; el
                // estado se relee igual, en silencio y sin prometer nada.
                "AboutToShow" => {
                    refresh(menu);
                }
                _ => {}
            }
            invocation.return_value(None);
        }
        "AboutToShow" => {
            refresh(menu);
            invocation.return_result(Ok(Some(about_to_show_reply())));
        }
        "AboutToShowGroup" => {
            refresh(menu);
            invocation.return_result(Ok(Some(about_to_show_group_reply())));
        }
        other => invocation.return_dbus_error(
            "org.freedesktop.DBus.Error.UnknownMethod",
            &format!("método desconocido: {other}"),
        ),
    }
}

fn ints(values: &[i32]) -> glib::Variant {
    glib::Variant::array_from_iter::<i32>(values.iter().map(|value| value.to_variant()))
}

/// Respuesta de `AboutToShow`: `false`, o sea «no hace falta que rearmes».
///
/// Si devolviéramos `true`, el host rearma el menú completo al abrir un
/// submenú y lo destruye en el acto (reproducido: `Event(3,"opened")`,
/// `AboutToShow(3)`, `GetLayout(0,-1)`, `Event(3,"closed")` 54 ms después). El
/// layout fresco viaja igual en el `GetLayout` que el host hace en cada
/// apertura del menú.
fn about_to_show_reply() -> glib::Variant {
    false.to_variant()
}

/// Respuesta de `AboutToShowGroup`: `updatesNeeded` vacío, por la misma razón
/// que `about_to_show_reply`.
fn about_to_show_group_reply() -> glib::Variant {
    glib::Variant::tuple_from_iter([ints(&[]), ints(&[])])
}

/// Relee el estado y rearma el árbol. Devuelve la revisión del modelo nuevo,
/// que es un hash del contenido: si nada cambió, es la misma de antes.
///
/// No emite `LayoutUpdated` a propósito: ver `handle_menu_call`.
fn refresh(menu: &Rc<RefCell<Menu>>) -> u32 {
    // La guarda no es sólo de arranque: si la extensión se habilita con el tray
    // corriendo, quedarían dos proveedores del mismo ícono. El host rearma el
    // menú en cada apertura, así que éste es el disparador para retirarse.
    //
    // Antes de tocar el `RefCell`: `exit` no vuelve y no debe correr con un
    // préstamo vivo.
    if should_retire(&enabled_extensions()) {
        std::process::exit(0);
    }
    let rebuilt = build_menu();
    let revision = rebuilt.revision;
    *menu.borrow_mut() = rebuilt;
    revision
}

/// Nodo de layout: `(i a{sv} av)`, con los hijos envueltos en variantes.
fn layout_node(menu: &Menu, id: i32, depth: i32) -> glib::Variant {
    let item = menu.item(id).cloned().unwrap_or_else(|| synthetic(id));
    let children = if depth == 0 {
        Vec::new()
    } else {
        menu.child_ids(id)
    };
    let next = if depth < 0 { depth } else { depth - 1 };
    let kids: Vec<glib::Variant> = children
        .iter()
        .map(|child| glib::Variant::from_variant(&layout_node(menu, *child, next)))
        .collect();
    let array = glib::Variant::array_from_iter_with_type(
        glib::VariantTy::new("v").expect("v es un tipo válido"),
        kids,
    );
    glib::Variant::tuple_from_iter([item.id.to_variant(), properties(&item), array])
}

/// Ítem que no está en el modelo: la raíz (id 0) o un id que ya no existe.
fn synthetic(id: i32) -> Item {
    Item {
        id,
        key: String::new(),
        label: String::new(),
        enabled: id == 0,
        kind: if id == 0 { Kind::Submenu } else { Kind::Standard },
        parent: 0,
        children: Vec::new(),
        toggle: None,
        action: Action::None,
    }
}

/// Propiedades de un ítem dbusmenu, con la firma que pide el protocolo.
fn item_properties(item: &Item) -> Vec<(&'static str, glib::Variant)> {
    let mut props: Vec<(&'static str, glib::Variant)> =
        vec![("label", item.label.to_variant()), ("visible", true.to_variant())];
    if item.kind == Kind::Separator {
        props.push(("type", "separator".to_variant()));
        return props;
    }
    props.push(("type", "standard".to_variant()));
    props.push(("enabled", item.enabled.to_variant()));
    if item.kind == Kind::Submenu {
        props.push(("children-display", "submenu".to_variant()));
    }
    if let Some(toggle) = item.toggle {
        props.push(("toggle-type", toggle.kind.code().to_variant()));
        props.push(("toggle-state", toggle.state.to_variant()));
    }
    props
}

fn properties(item: &Item) -> glib::Variant {
    let dict = glib::VariantDict::new(None);
    for (key, value) in item_properties(item) {
        dict.insert(key, value);
    }
    dict.end()
}

fn property_value(item: &Item, name: &str) -> Option<glib::Variant> {
    item_properties(item)
        .into_iter()
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value)
}

// --- nombre y watcher --------------------------------------------------------

/// Nombre compartido que sirve de candado entre procesos. No se le pasa al
/// watcher: el ítem SNI usa el nombre con pid, que es el que el host cachea.
const LOCK_NAME: &str = "io.github.hexarevenant.hexmic.tray-lock";

/// El nombre del ítem SNI vive en el namespace reservado y lleva el pid.
const SNI_PREFIX: &str = "org.kde.StatusNotifierItem-hexmic";

/// Nombre de bus para un pid dado: `org.kde.StatusNotifierItem-hexmic-<pid>`.
fn bus_name_for(pid: u32) -> String {
    format!("{SNI_PREFIX}-{pid}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lock {
    Ours,
    Taken,
}

/// Decisión pura desde el código de `RequestName`: PRIMARY_OWNER es nuestro;
/// IN_QUEUE (2) y EXISTS (3) significan que otro proceso tiene el candado.
fn lock_decision(code: u32) -> Lock {
    if code == NAME_REPLY_PRIMARY_OWNER {
        Lock::Ours
    } else {
        Lock::Taken
    }
}

/// Toma el candado compartido. Sin flags a propósito: si ya está tomado el bus
/// contesta IN_QUEUE (con `DO_NOT_QUEUE` contestaría EXISTS) y en los dos casos
/// hay otro tray vivo.
fn take_lock(connection: &gio::DBusConnection) -> Result<Lock, String> {
    request_name(connection, LOCK_NAME, 0).map(lock_decision)
}

fn bus_name() -> String {
    bus_name_for(std::process::id())
}

/// ¿El watcher lista exactamente este nombre? Nada de prefijos: con el pid en
/// el medio, comparar por prefijo aceptaría el nombre de otro arranque.
fn listed_with(items: &[String], name: &str) -> bool {
    items.iter().any(|item| item == name)
}

/// Toma el nombre de bus en la sesión.
///
/// Si el nombre está tomado se reintenta: lo más probable es que sea la
/// instancia anterior terminando, y salir al primer intento deja al panel sin
/// ícono hasta el siguiente arranque.
fn own_bus_name(connection: &gio::DBusConnection, name: &str) -> Result<(), String> {
    let mut last = String::new();
    for attempt in 0..=NAME_RETRY_DELAYS.len() {
        match request_name(connection, name, NAME_FLAG_DO_NOT_QUEUE) {
            Ok(NAME_REPLY_PRIMARY_OWNER) => return Ok(()),
            Ok(_) => {
                last = format!("el nombre {name} ya está tomado: ¿hay otro hexmic-tray corriendo?")
            }
            Err(problem) => last = problem,
        }
        if let Some(delay) = NAME_RETRY_DELAYS.get(attempt) {
            std::thread::sleep(Duration::from_millis(*delay));
        }
    }
    Err(last)
}

/// `RequestName` y devuelve el código de respuesta del bus (1 = dueño).
fn request_name(connection: &gio::DBusConnection, name: &str, flags: u32) -> Result<u32, String> {
    let reply = connection
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            Some(&(name, flags).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            None::<&gio::Cancellable>,
        )
        .map_err(|error| format!("no pude pedir el nombre {name}: {error}"))?;
    let (code,): (u32,) = reply
        .get()
        .ok_or_else(|| format!("respuesta inesperada al pedir el nombre {name}"))?;
    Ok(code)
}

/// Avisa al watcher de la sesión y confirma que nos listó.
///
/// La llamada puede decir OK y el ítem no quedar listado (carrera al arrancar
/// mientras muere la instancia anterior): el proceso queda vivo, invisible.
/// Por eso se relee la propiedad y se reintenta con backoff.
fn register_with_watcher(connection: &gio::DBusConnection, name: &str) -> Result<(), String> {
    let mut last = String::new();
    for attempt in 0..=REGISTER_RETRY_DELAYS.len() {
        match register_once(connection, name) {
            Ok(()) => return Ok(()),
            Err(problem) => last = problem,
        }
        if let Some(delay) = REGISTER_RETRY_DELAYS.get(attempt) {
            std::thread::sleep(Duration::from_millis(*delay));
        }
    }
    Err(last)
}

fn register_once(connection: &gio::DBusConnection, name: &str) -> Result<(), String> {
    connection
        .call_sync(
            Some(WATCHER_NAME),
            WATCHER_PATH,
            WATCHER_IFACE,
            "RegisterStatusNotifierItem",
            Some(&(name,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            None::<&gio::Cancellable>,
        )
        .map_err(|error| format!("{WATCHER_NAME} rechazó el ítem: {error}"))?;
    let items = watcher_items(connection)?;
    if listed_with(&items, name) {
        Ok(())
    } else {
        Err(format!(
            "{WATCHER_NAME} no listó {name} después de registrarlo"
        ))
    }
}

/// `RegisteredStatusNotifierItems` del watcher: la lista de ítems dibujados.
fn watcher_items(connection: &gio::DBusConnection) -> Result<Vec<String>, String> {
    let reply = connection
        .call_sync(
            Some(WATCHER_NAME),
            WATCHER_PATH,
            "org.freedesktop.DBus.Properties",
            "Get",
            Some(&(WATCHER_IFACE, "RegisteredStatusNotifierItems").to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            None::<&gio::Cancellable>,
        )
        .map_err(|error| {
            format!("no pude leer {WATCHER_IFACE}.RegisteredStatusNotifierItems: {error}")
        })?;
    let value = reply.child_value(0).get::<glib::Variant>();
    Ok(value
        .and_then(|value| value.get::<Vec<String>>())
        .unwrap_or_default())
}

/// Si el watcher se reinicia, el ítem queda vivo pero sin dibujar: al ver de
/// nuevo al dueño del nombre se vuelve a registrar, sin reiniciar el proceso.
/// ¿Este `NameOwnerChanged` del watcher pide re-registrarse?
///
/// Sí cuando el nombre pasó a tener dueño (apareció, o se reinició y cambió de
/// dueño). No cuando se fue: no hay a quién avisarle.
fn watcher_reappeared(name: &str, old_owner: &str, new_owner: &str) -> bool {
    name == WATCHER_NAME && !new_owner.is_empty() && old_owner != new_owner
}

/// Si el watcher se reinicia, el ítem queda vivo pero sin dibujar: al ver de
/// nuevo al dueño del nombre se vuelve a registrar, sin reiniciar el proceso.
///
/// Devuelve la suscripción para que quien llama la mantenga viva mientras viva
/// el loop: el handler no debe quedar colgado de una variable local.
fn watch_watcher(
    connection: &gio::DBusConnection,
    name: &str,
) -> gio::SignalSubscriptionId {
    let subscription = connection.clone();
    let for_calls = connection.clone();
    let bus_name = name.to_string();
    subscription.signal_subscribe(
        Some("org.freedesktop.DBus"),
        Some("org.freedesktop.DBus"),
        Some("NameOwnerChanged"),
        Some("/org/freedesktop/DBus"),
        Some(WATCHER_NAME),
        gio::DBusSignalFlags::NONE,
        move |_conn, _sender, _path, _iface, _signal, params| {
            let name: String = params.child_value(0).get().unwrap_or_default();
            let old_owner: String = params.child_value(1).get().unwrap_or_default();
            let new_owner: String = params.child_value(2).get().unwrap_or_default();
            if !watcher_reappeared(&name, &old_owner, &new_owner) {
                return;
            }
            // Fuera del dispatch de la señal: acá adentro no conviene llamar
            // en sincrónico al mismo bus.
            let connection = for_calls.clone();
            let bus_name = bus_name.clone();
            glib::idle_add_local_once(move || {
                if let Err(problem) = register_with_watcher(&connection, &bus_name) {
                    eprintln!("hexmic-tray: {problem}");
                }
            });
        },
    )
}

// --- tests -------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(current: bool, desc: &str, gain: Option<&str>) -> Listed {
        Listed {
            current,
            desc: desc.to_string(),
            gain: gain.map(str::to_string),
        }
    }

    fn item_with_key<'a>(menu: &'a Menu, key: &str) -> &'a Item {
        menu.items
            .iter()
            .find(|item| item.key == key)
            .unwrap_or_else(|| panic!("falta la clave {key} en el menú"))
    }

    #[test]
    fn parse_listed_reads_the_marked_line() {
        let line = format!("* {:<20} {:<14} {}", "AU05 Mic", "au05_mic", "ganancia 100%");
        let parsed = parse_listed(&line).expect("la línea marcada se parsea");
        assert!(parsed.current);
        assert_eq!(parsed.desc, "AU05 Mic");
        assert_eq!(parsed.gain.as_deref(), Some("100"));
    }

    #[test]
    fn parse_listed_keeps_long_descriptions_without_gain() {
        let desc = "Estéreo analógico de la placa madre";
        let line = format!("  {desc:<20} {:<14} {}", "au05_mic", "");
        let parsed = parse_listed(&line).expect("la línea sin ganancia se parsea");
        assert!(!parsed.current);
        assert_eq!(parsed.desc, desc, "la descripción larga no se corta");
        assert_eq!(parsed.gain, None);
    }

    #[test]
    fn parse_listed_ignores_empty_lines() {
        assert!(parse_listed("").is_none());
        assert!(parse_listed("    ").is_none());
    }

    #[test]
    fn gain_steps_stop_at_the_ceiling() {
        assert_eq!(gain_steps(67), vec![50], "HyperX: sólo el 50 %");
        assert_eq!(gain_steps(100), vec![50, 75, 100]);
    }

    #[test]
    fn settings_list_says_retire_like_the_rebuild_guard() {
        let uuid = EXTENSION_UUID.to_string();
        assert!(extensions_say_retire(&[uuid.clone()]));
        assert!(extensions_say_retire(&["otro@bar".to_string(), uuid.clone()]));
        assert!(!extensions_say_retire(&[]));
        assert!(!extensions_say_retire(&["otro@bar".to_string()]));
        // Misma semántica que la salida de `gnome-extensions list --enabled`.
        assert!(should_retire(&format!("{uuid}\n")));
        assert!(!should_retire(""));
    }

    #[test]
    fn shell_schema_is_absent_without_the_schema() {
        // Sólo afirma esto: sin schema no hay suscripción. El camino de respaldo
        // (la guarda de `refresh`) no se testea acá.
        assert!(shell_schema(None).is_none());
    }

    #[test]
    fn retire_on_settings_needs_the_setting_and_gnome_extensions() {
        let uuid = EXTENSION_UUID.to_string();
        let listed = format!("{uuid}\n");
        // (a) el setting lo tiene y `--enabled` lo lista: retirar.
        assert!(retire_on_settings_change(&[uuid.clone()], Some(&listed)));
        // (b) el setting lo tiene pero `--enabled` no: no retirar, el ícono
        // sigue siendo del tray.
        assert!(!retire_on_settings_change(&[uuid.clone()], Some("")));
        assert!(!retire_on_settings_change(&[uuid.clone()], Some("otro@bar\n")));
        // (c) la consulta falló: no retirar.
        assert!(!retire_on_settings_change(&[uuid.clone()], None));
        // Sin el uuid en el setting no hay nada que hacer.
        assert!(!retire_on_settings_change(&["otro@bar".to_string()], Some(&listed)));
    }

    #[test]
    fn should_retire_reads_gnome_extensions_output() {
        assert!(should_retire("foo@bar\nhexmic@hexarevenant.github.io\n"));
        assert!(!should_retire("foo@bar\n"));
        assert!(!should_retire(""));
        assert!(!should_retire("\n\n"));
    }

    #[test]
    fn ids_follow_the_key_across_reorderings() {
        let au05 = listed(true, "AU05 Mic", Some("80"));
        let dji = listed(false, "DJI Mic Rx", Some("100"));
        let first = SystemState {
            current: Some(au05.clone()),
            mics: vec![au05.clone(), dji.clone()],
        };
        let second = SystemState {
            current: Some(au05),
            mics: vec![dji, listed(true, "AU05 Mic", Some("80"))],
        };
        let before = menu_from_state(&first, Some(100), false);
        let after = menu_from_state(&second, Some(100), false);

        let key = mic_key("AU05 Mic");
        let cached = item_with_key(&before, &key).id;
        assert_eq!(
            cached,
            item_with_key(&after, &key).id,
            "el id de una clave no depende del orden de --list"
        );
        // Con el layout viejo en el host, ese id resuelve a la misma acción.
        assert_eq!(
            item_with_key(&after, &key).action,
            Action::Mic("AU05 Mic".to_string())
        );
        assert_eq!(
            item_with_key(&after, &key).label,
            "AU05 Mic",
            "la acción y la etiqueta del id cacheado son la misma"
        );

        // Nunca comparte id con otro micrófono, con otro paso ni con los fijos.
        let other = item_with_key(&before, &mic_key("DJI Mic Rx")).id;
        assert_ne!(cached, other);
        assert!(cached >= ID_HASH_BASE && other >= ID_HASH_BASE);
        let gain = item_with_key(&before, &gain_key(50)).id;
        assert!(gain >= ID_HASH_BASE);
        assert_ne!(gain, cached);

        let mut ids: Vec<i32> = before.items.iter().map(|item| item.id).collect();
        let total = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), total, "no hay ids repetidos en el menú");
    }

    #[test]
    fn about_to_show_promises_no_update() {
        // `false` es deliberado: con `true` el host rearma el menú y el
        // submenú recién abierto se cierra; el layout fresco lo entrega el
        // `GetLayout` que el host hace igual en cada apertura.
        assert_eq!(about_to_show_reply().get::<bool>(), Some(false));
    }

    #[test]
    fn about_to_show_group_needs_no_updates() {
        // Misma razón que `about_to_show_promises_no_update`: nada que rearmar.
        let (updates, errors): (Vec<i32>, Vec<i32>) = about_to_show_group_reply()
            .get()
            .expect("la respuesta es (ai, ai)");
        assert!(updates.is_empty(), "updatesNeeded vacío");
        assert!(errors.is_empty(), "idErrors vacío");
    }

    #[test]
    fn revision_only_changes_with_the_content() {
        let au05 = listed(true, "AU05 Mic", Some("80"));
        let dji = listed(false, "DJI Mic Rx", Some("100"));
        let state = SystemState {
            current: Some(au05.clone()),
            mics: vec![au05.clone(), dji.clone()],
        };

        // (a) dos reconstrucciones del mismo estado dan la misma revisión:
        // rearmar no es cambiar.
        let first = menu_from_state(&state, Some(100), false);
        let second = menu_from_state(&state, Some(100), false);
        assert_eq!(first.revision, second.revision);

        // (b) cambia la lista de micrófonos → cambia la revisión.
        let mut grown = state.clone();
        grown.mics.push(listed(false, "Nueva Mic", Some("60")));
        assert_ne!(first.revision, menu_from_state(&grown, Some(100), false).revision);

        // Un techo distinto cambia los pasos de ganancia → cambia la revisión.
        assert_ne!(first.revision, menu_from_state(&state, Some(67), false).revision);

        // (c) reordenar sin cambiar el conjunto no la cambia. Decisión explícita:
        // el orden de los ítems no es contenido del menú, porque los ids salen
        // del hash de la clave (`mic:<desc>`) y el orden visible viaja en cada
        // respuesta de `GetLayout`.
        let reordered = SystemState {
            current: Some(au05),
            mics: vec![dji, listed(true, "AU05 Mic", Some("80"))],
        };
        assert_eq!(
            first.revision,
            menu_from_state(&reordered, Some(100), false).revision
        );
    }

    #[test]
    fn colliding_hashes_still_get_unique_stable_ids() {
        let keys = vec!["mic:a".to_string(), "mic:b".to_string()];
        let ids = assign_ids_with(&keys, |_| ID_HASH_BASE);
        assert_eq!(ids.len(), 2, "dos claves y dos ids distintos");
        assert!(ids.values().all(|id| *id >= ID_HASH_BASE));

        let reordered = vec!["mic:b".to_string(), "mic:a".to_string()];
        assert_eq!(
            assign_ids_with(&reordered, |_| ID_HASH_BASE),
            ids,
            "la colisión se resuelve igual sin importar el orden de entrada"
        );
    }

    #[test]
    fn bus_name_carries_the_pid() {
        // Mismo patrón que los demás ítems de la sesión: el host cachea el
        // indicador por nombre de bus, así que cada arranque estrena uno.
        assert_eq!(bus_name_for(4242), "org.kde.StatusNotifierItem-hexmic-4242");
        assert_eq!(
            bus_name(),
            format!("org.kde.StatusNotifierItem-hexmic-{}", std::process::id())
        );
    }

    #[test]
    fn watcher_check_requires_the_exact_name() {
        let name = bus_name_for(1234);
        let bare = "org.kde.StatusNotifierItem-hexmic".to_string();
        assert!(listed_with(&[bare.clone(), name.clone()], &name));
        assert!(
            !listed_with(&[bare], &name),
            "el nombre sin pid no cuenta como listado"
        );
        assert!(!listed_with(&[], &name));
        assert!(!listed_with(&[bus_name_for(999)], &name), "otro pid tampoco");
    }

    #[test]
    fn lock_decision_retires_when_the_name_is_taken() {
        // 1 = PRIMARY_OWNER; 2 = IN_QUEUE (lo que contesta el bus sin
        // DO_NOT_QUEUE); 3 = EXISTS (con DO_NOT_QUEUE). Los dos últimos
        // significan que ya hay otro tray vivo.
        assert_eq!(lock_decision(1), Lock::Ours);
        assert_eq!(lock_decision(2), Lock::Taken);
        assert_eq!(lock_decision(3), Lock::Taken);
    }

    #[test]
    fn replies_keep_their_dbus_signatures() {
        // R3-001 fue un falso positivo: D-Bus manda toda respuesta como tupla,
        // así que `(b)`, `(aiai)` y `(v)` se ven así en el cable y el host las
        // consume. Este test pinea las firmas que devuelven los helpers.
        assert!(about_to_show_reply().is_type(glib::VariantTy::BOOLEAN));
        assert!(about_to_show_group_reply()
            .is_type(glib::VariantTy::new("(aiai)").expect("(aiai) es un tipo válido")));
        assert!(glib::Variant::from_variant(&"x".to_variant())
            .is_type(glib::VariantTy::VARIANT));
    }

    #[test]
    fn watcher_reappearance_triggers_a_reregistration() {
        // Aparece por primera vez.
        assert!(watcher_reappeared(
            "org.kde.StatusNotifierWatcher",
            "",
            ":1.5"
        ));
        // Se reinició: cambió de dueño.
        assert!(watcher_reappeared(
            "org.kde.StatusNotifierWatcher",
            ":1.5",
            ":1.9"
        ));
        // Se fue: no hay a quién avisarle.
        assert!(!watcher_reappeared(
            "org.kde.StatusNotifierWatcher",
            ":1.5",
            ""
        ));
        // Otro nombre que pase por el filtro no cuenta.
        assert!(!watcher_reappeared(
            "org.kde.StatusNotifierItem-otro",
            "",
            ":1.5"
        ));
    }

    #[test]
    fn missing_watcher_is_not_terminal() {
        // Con autostart el tray arranca antes que el shell: quedarse esperando
        // es lo correcto; salir con 1 deja la sesión sin ícono.
        assert!(!watcher_absent_is_fatal());
    }

    #[test]
    fn autostart_item_shows_the_current_state() {
        let au05 = listed(true, "AU05 Mic", Some("80"));
        let state = SystemState {
            current: Some(au05.clone()),
            mics: vec![au05],
        };

        for (file_exists, expected) in [(false, 0i32), (true, 1i32)] {
            let menu = menu_from_state(&state, Some(100), file_exists);
            let item = menu.item(ID_AUTOSTART).expect("ítem de autostart");
            assert_eq!(item.id, 7, "id fijo");
            assert_eq!(item.label, "Iniciar con la sesión");
            assert_eq!(item.action, Action::ToggleAutostart);
            let toggle_type =
                property_value(item, "toggle-type").and_then(|value| value.get::<String>());
            // El protocolo sólo define `checkmark` y `radio`: con otro texto el
            // host descarta el ornamento y la casilla no se dibuja.
            assert_eq!(toggle_type.as_deref(), Some("checkmark"));
            assert_ne!(
                toggle_type.as_deref(),
                Some("checkbox"),
                "`checkbox` no es un toggle-type válido de dbusmenu"
            );
            assert_eq!(
                property_value(item, "toggle-state").and_then(|value| value.get::<i32>()),
                Some(expected),
                "la casilla sigue la existencia del archivo"
            );
        }

        // Va entre el separador y «Abrir ventana».
        let menu = menu_from_state(&state, Some(100), true);
        let top = menu.child_ids(0);
        assert_eq!(
            &top[top.len() - 3..],
            &[ID_BOTTOM_SEPARATOR, ID_AUTOSTART, ID_OPEN]
        );

        // Y su estado es contenido: prendido o apagado cambia la revisión.
        assert_ne!(
            menu_from_state(&state, Some(100), false).revision,
            menu_from_state(&state, Some(100), true).revision
        );
    }

    /// El `install.sh` del repo, para comparar contra lo que instala de verdad
    /// y no contra otra copia a mano.
    const INSTALL_SH: &str = include_str!("../../install.sh");

    /// Cuerpo del heredoc que `install.sh` escribe en
    /// `~/.config/autostart/hexmic-tray.desktop`, con `$HOME` sustituido.
    fn install_sh_autostart_text(home: &str) -> String {
        let marker = r#"cat > "$HOME/.config/autostart/hexmic-tray.desktop" <<EOF"#;
        let mut body: Vec<&str> = Vec::new();
        let mut inside = false;
        for line in INSTALL_SH.lines() {
            if !inside {
                if line.trim() == marker {
                    inside = true;
                }
                continue;
            }
            if line == "EOF" {
                break;
            }
            body.push(line);
        }
        assert!(inside, "install.sh no tiene el heredoc del autostart");
        assert!(!body.is_empty(), "el heredoc del autostart está vacío");
        format!("{}\n", body.join("\n")).replace("$HOME", home)
    }

    #[test]
    fn autostart_desktop_text_matches_install_sh() {
        // Byte a byte contra el heredoc real de `install.sh`: si alguien cambia
        // uno de los dos, este test lo dice. Sin `NoDisplay`, para que GNOME lo
        // muestre en «Aplicaciones al inicio».
        let home = "/home/tester";
        let exec = Path::new("/home/tester/.local/bin/hexmic-tray");
        let expected = install_sh_autostart_text(home);
        assert_eq!(autostart_desktop_text(exec), expected);
    }

    #[test]
    fn autostart_toggle_creates_and_removes_the_entry() {
        let dir = std::env::temp_dir().join(format!(
            "hexmic-tray-test-autostart-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let path = autostart_path(&dir);
        let exec = Path::new("/home/tester/.local/bin/hexmic-tray");

        // Sin archivo: el click lo crea con el texto exacto.
        assert!(!autostart_enabled(&path));
        assert!(toggle_autostart_at(&path, exec), "el toggle lo prendió");
        assert_eq!(
            std::fs::read_to_string(&path).expect("archivo escrito"),
            autostart_desktop_text(exec)
        );

        // Con archivo: el click lo borra.
        assert!(!toggle_autostart_at(&path, exec), "el toggle lo apagó");
        assert!(!autostart_enabled(&path));

        // Y lo vuelve a crear.
        assert!(toggle_autostart_at(&path, exec));
        assert!(autostart_enabled(&path));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
