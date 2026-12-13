//! hexmic — CLI: elige el micrófono que usa Hex y su ganancia.
//!
//! Es el segundo binario del crate (la ventana es `hexmic-gui`, en `src/main.rs`).
//! Conserva la superficie y los mensajes de la CLI bash que reemplaza:
//!
//! ```text
//!   hexmic                          ventana: elegir micrófono y ganancia
//!   hexmic --list                   lista micrófonos con su ganancia actual
//!   hexmic au05|dji|hyperx          aplica ese micrófono (sin ventana)
//!   hexmic --gain au05 120          cambia solo la ganancia (0-150 %)
//! ```
//!
//! Por qué existe: Hex 3.8.1 ignora el selector de su propia ventana (guarda el
//! nombre de PipeWire, pero resuelve contra los hints ALSA de `~/.asoundrc`).
//! Esta CLI escribe el valor correcto, ajusta la ganancia y reinicia Hex.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// Bloque de ayuda: exactamente el encabezado que imprimía el bash.
const HELP: &str = "\
hexmic — elige el micrófono que usa Hex y su ganancia.

Por qué existe: Hex 3.8.1 ignora el selector de su propia ventana (guarda el
nombre de PipeWire, pero resuelve contra los hints ALSA de ~/.asoundrc), así
que elegir desde la lista de Hex manda el micrófono al default del sistema.
Esta app escribe el valor correcto, ajusta la ganancia y reinicia Hex.

Uso:
  hexmic                          ventana: elegir micrófono y ganancia
  hexmic --list                   lista micrófonos con su ganancia actual
  hexmic au05|dji|hyperx          aplica ese micrófono (sin ventana)
  hexmic --gain au05 120          cambia solo la ganancia (0-150 %)
";

const GAIN_USAGE: &str = "uso: hexmic --gain au05 120   (0-150 %)";

/// Máximo aceptado por `--gain`; el techo real por PCM puede ser menor.
const GAIN_LIMIT: u64 = 150;

/// Setting de Hex con el nombre (hint ALSA) del micrófono elegido.
const MIC_SETTING: &str = "microphone";

/// Rutas dentro del home: el archivo de ALSA y la ventana instalada.
const ASOUNDRC: &str = ".asoundrc";
const GUI_RELATIVE: &str = ".local/bin/hexmic-gui";

/// Un micrófono de `~/.asoundrc`: PCM de ALSA, descripción del hint y fuente
/// PipeWire que hay detrás del `device`.
#[derive(Debug)]
struct Device {
    pcm: String,
    desc: String,
    source: String,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = dispatch(&args);
    std::process::exit(code);
}

fn dispatch(args: &[String]) -> i32 {
    let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or("");
    match arg(0) {
        "--list" | "-l" => list(),
        "--max-gain" => max_gain(arg(1)),
        "--gain" | "-g" => gain(arg(1), arg(2)),
        "-h" | "--help" => {
            print!("{HELP}");
            0
        }
        "" => launch_gui(),
        mic => apply(mic),
    }
}

// --- comandos -----------------------------------------------------------------

/// Una línea por micrófono: marca del actual, descripción, pcm y ganancia.
fn list() -> i32 {
    let devices = match devices_or_exit() {
        Ok(devices) => devices,
        Err(code) => return code,
    };
    let current = current_mic();
    for device in &devices {
        let gain = source_gain(&device.source);
        let mark = if device.desc == current { '*' } else { ' ' };
        let gain_text = match gain {
            Some(gain) => format!("ganancia {gain}%"),
            None => String::new(),
        };
        println!(
            "{} {} {} {}",
            mark,
            pad(&device.desc, 20),
            pad(&device.pcm, 14),
            gain_text
        );
    }
    0
}

/// Techo de ganancia del PCM, en `%`.
fn max_gain(want: &str) -> i32 {
    let devices = match devices_or_exit() {
        Ok(devices) => devices,
        Err(code) => return code,
    };
    let Some(device) = resolve(&devices, want) else {
        eprintln!("hexmic: micrófono desconocido «{want}»");
        return 2;
    };
    println!("{}", ceiling(&device.pcm));
    0
}

/// Cambia solo la ganancia de la fuente del micrófono.
fn gain(mic: &str, pct: &str) -> i32 {
    let Some(requested) = parse_gain(mic, pct) else {
        eprintln!("{GAIN_USAGE}");
        return 2;
    };
    let devices = match devices_or_exit() {
        Ok(devices) => devices,
        Err(code) => return code,
    };
    let Some(device) = resolve(&devices, mic) else {
        eprintln!("hexmic: micrófono desconocido «{mic}»");
        return 2;
    };
    let mut pct = pct.to_string();
    let ceiling = ceiling(&device.pcm);
    if requested > u64::from(ceiling) {
        eprintln!(
            "hexmic: {} satura por encima de {ceiling}%. Ajustado a {ceiling}%.",
            device.desc
        );
        pct = ceiling.to_string();
    }
    if !set_gain(&device.source, &pct) {
        eprintln!("hexmic: no pude aplicar {pct}% a {}", device.desc);
        return 1;
    }
    println!("hexmic: {} → ganancia {pct}%", device.desc);
    level_warning(&device.pcm);
    0
}

/// `--gain` acepta dígitos y 0-150 %; el resto es error de uso (exit 2).
fn parse_gain(mic: &str, pct: &str) -> Option<u64> {
    if mic.is_empty() || pct.is_empty() || !pct.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let value: u64 = pct.parse().ok()?;
    (value <= GAIN_LIMIT).then_some(value)
}

/// Escribe el setting y reinicia Hex, que cachea el dispositivo al arrancar.
fn apply(mic: &str) -> i32 {
    let devices = match devices_or_exit() {
        Ok(devices) => devices,
        Err(code) => return code,
    };
    let Some(device) = resolve(&devices, mic) else {
        eprintln!("hexmic: micrófono desconocido «{mic}». Probá: hexmic --list");
        return 2;
    };
    apply_desc(&device.desc)
}

fn apply_desc(desc: &str) -> i32 {
    let previous = current_mic();
    if !command_ok("hex", &["settings", "set", MIC_SETTING, desc]) {
        eprintln!("hexmic: no pude guardar el micrófono «{desc}»");
        return 1;
    }
    if !command_ok("hex", &["restart"]) {
        // El valor ya quedó guardado: se revierte solo si había uno anterior y
        // se puede volver a escribir. Si no, se dice la verdad: quedó el nuevo.
        if !previous.is_empty()
            && command_ok("hex", &["settings", "set", MIC_SETTING, &previous])
        {
            eprintln!("hexmic: no pude reiniciar Hex; restauré «{previous}»");
        } else {
            eprintln!("hexmic: no pude reiniciar Hex; quedó guardado «{desc}»");
        }
        return 1;
    }
    std::thread::sleep(Duration::from_secs(3));
    if current_mic() == desc {
        println!("hexmic: micrófono aplicado → {desc}");
        0
    } else {
        eprintln!("hexmic: no quedó aplicado {desc}");
        1
    }
}

/// Sin argumentos abre la ventana; si no está instalada, lo dice y falla.
fn launch_gui() -> i32 {
    let gui = home().join(GUI_RELATIVE);
    if is_executable(&gui) {
        use std::os::unix::process::CommandExt;
        let error = Command::new(&gui).exec();
        eprintln!("hexmic: no pude lanzar {}: {error}", gui.display());
        return 1;
    }
    eprintln!(
        "hexmic: falta {} (compilá con: cargo build --release)",
        gui.display()
    );
    1
}

// --- estado del sistema -------------------------------------------------------

/// Micrófonos definidos en `~/.asoundrc`, en orden de aparición.
fn read_devices() -> Result<Vec<Device>, String> {
    read_devices_at(&home().join(ASOUNDRC))
}

/// Igual que `read_devices` pero sobre un archivo dado.
///
/// Que `~/.asoundrc` no exista es legítimo: «sin micrófonos». Que exista y no
/// se pueda leer (permisos, bytes que no son UTF-8) es un error que se informa:
/// inventar una lista vacía hace que `--list` salga 0 y que `--gain` diga
/// «micrófono desconocido», escondiendo la causa real.
fn read_devices_at(path: &std::path::Path) -> Result<Vec<Device>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(parse_devices(&text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(format!("hexmic: no pude leer {}: {error}", path.display())),
    }
}

/// Los micrófonos, o el código de salida con el error ya impreso en stderr.
fn devices_or_exit() -> Result<Vec<Device>, i32> {
    read_devices().map_err(|problem| {
        eprintln!("{problem}");
        1
    })
}

/// Micrófono que Hex tiene guardado ahora (`hex settings get microphone`).
fn current_mic() -> String {
    command_stdout("hex", &["settings", "get", MIC_SETTING])
        .map(|stdout| stdout.split('\n').next().unwrap_or("").to_string())
        .unwrap_or_default()
}

/// Ganancia (%) de la fuente PipeWire.
///
/// S6: el nombre de la fuente va como argumento de `pactl`, no interpolado en
/// ningún programa (nada de `sed`), y el porcentaje se toma del primer
/// `[0-9]+%` de la salida, así que no depende de la locale.
fn source_gain(source: &str) -> Option<String> {
    let stdout = command_stdout("pactl", &["get-source-volume", source])?;
    first_percent(&stdout)
}

/// Aplica la ganancia y la vuelve a leer: solo cuenta si quedó puesta.
fn set_gain(source: &str, pct: &str) -> bool {
    let volume = format!("{pct}%");
    command_ok("pactl", &["set-source-volume", source, &volume])
        && source_gain(source).as_deref() == Some(pct)
}

/// Primer `[0-9]+%` del texto, sin el `%` (como `grep -oE` + `head -1` + `tr`).
fn first_percent(text: &str) -> Option<String> {
    for line in text.split('\n') {
        let bytes = line.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_digit() {
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'%' {
                    return Some(line[start..i].to_string());
                }
            } else {
                i += 1;
            }
        }
    }
    None
}

/// Busca un micrófono por pcm, por pcm sin `_mic` o por descripción, sin
/// distinguir mayúsculas.
fn resolve<'a>(devices: &'a [Device], want: &str) -> Option<&'a Device> {
    let want = want.to_lowercase();
    devices.iter().find(|device| {
        let short = device.pcm.strip_suffix("_mic").unwrap_or(&device.pcm);
        want == device.pcm.to_lowercase()
            || want == short.to_lowercase()
            || want == device.desc.to_lowercase()
    })
}

/// Techo de ganancia segura por PCM (S4). El HyperX satura por encima de 67 %:
/// con ganancia de hardware 15/15 el piso de ruido queda en -24 dBFS.
fn ceiling(pcm: &str) -> u32 {
    match pcm {
        "hyperx_mic" => 67,
        _ => 100,
    }
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/home".into()))
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .map(|meta| meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// Ejecuta sin heredar los flujos y devuelve solo si terminó bien.
fn command_ok(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// Captura la salida estándar sin mirar el estado de salida (como el bash).
fn command_stdout(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

// --- parser de ~/.asoundrc (S5) -----------------------------------------------

/// Parser del bash (`awk`), una pasada y estado por bloque:
///
/// - solo abren bloque las líneas `pcm.<nombre> {` al principio de línea;
/// - dentro de un bloque se ignoran las líneas comentadas, si no un
///   `# description "..."` contaría como descripción;
/// - descripción y device arrancan vacíos en cada bloque: uno con descripción y
///   sin `device` no hereda el device del anterior;
/// - se emiten al cerrar con `}` los bloques que tienen descripción y device.
fn parse_devices(text: &str) -> Vec<Device> {
    let mut devices = Vec::new();
    let mut block: Option<(String, String, String)> = None; // pcm, desc, source

    for line in text.lines() {
        if let Some(pcm) = block_start(line) {
            block = Some((pcm, String::new(), String::new()));
            continue;
        }
        let Some((_, desc, source)) = block.as_mut() else {
            continue;
        };
        if line.trim_start_matches([' ', '\t']).starts_with('#') {
            continue;
        }
        // Los tres patrones se evalúan por separado, igual que el bash viejo:
        // un comentario `# description` al final de `device "x"` no convierte
        // la línea en descripción, y `} # description` sigue cerrando el
        // bloque. Con `else if` el primero que aparecía se comía a los otros.
        if line.contains("description") {
            if let Some(value) = description_value(line) {
                *desc = value;
            }
        }
        if let Some(value) = device_value(line) {
            *source = value;
        }
        if line.starts_with('}') {
            if let Some((pcm, desc, source)) = block.take() {
                if !desc.is_empty() && !source.is_empty() {
                    devices.push(Device { pcm, desc, source });
                }
            }
        }
    }
    devices
}

/// Nombre de `pcm.<nombre> {` (con `{` en la misma línea).
fn block_start(line: &str) -> Option<String> {
    let rest = line.strip_prefix("pcm.")?;
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if name.is_empty() {
        return None;
    }
    let tail = &rest[name.len()..];
    if !tail.trim_start_matches([' ', '\t']).starts_with('{') {
        return None;
    }
    Some(name)
}

/// Valor de una línea `device "..."`.
fn device_value(line: &str) -> Option<String> {
    let rest = line
        .trim_start_matches([' ', '\t'])
        .strip_prefix("device")?;
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let rest = rest.trim_start_matches([' ', '\t']).strip_prefix('"')?;
    Some(rest.split('"').next().unwrap_or("").to_string())
}

/// Valor entrecomillado que sigue a `description`.
///
/// La palabra puede estar al principio (`description "X"`) o dentro de un
/// `hint { description "X" }` en la misma línea; y puede aparecer también
/// dentro del propio valor (`description "my description mic"`). Por eso se
/// toma la primera aparición que va seguida de espacios y de una comilla, en
/// lugar de la última de la línea (que caía dentro del valor).
fn description_value(line: &str) -> Option<String> {
    let keyword = "description";
    let mut from = 0;
    while let Some(offset) = line[from..].find(keyword) {
        let at = from + offset;
        let after = &line[at + keyword.len()..];
        let rest = after.trim_start_matches([' ', '\t']);
        if rest.len() != after.len() {
            if let Some(quoted) = rest.strip_prefix('"') {
                return Some(quoted.split('"').next().unwrap_or("").to_string());
            }
        }
        from = at + keyword.len();
    }
    None
}

// --- medición del nivel -------------------------------------------------------

/// Mide 2 s del PCM y avisa si el nivel está en riesgo de saturar.
///
/// Igual que el bash: si no hay `arecord`, si el WAV no se puede leer o si no
/// trae muestras, no se informa nada (el bash imprimía una línea vacía).
fn level_warning(pcm: &str) {
    let Some(path) = temp_wav() else {
        println!();
        return;
    };
    let _ = Command::new("arecord")
        .args([
            "-D", pcm, "-f", "S16_LE", "-r", "48000", "-c", "2", "-d", "2", "-t", "wav",
        ])
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let samples = wav_samples(&path);
    let _ = std::fs::remove_file(&path);

    let Some(samples) = samples else {
        println!();
        return;
    };
    let peak = samples
        .iter()
        .map(|sample| i32::from(*sample).abs())
        .max()
        .unwrap_or(0) as f64;
    let sum: f64 = samples
        .iter()
        .map(|sample| f64::from(*sample) * f64::from(*sample))
        .sum();
    let rms = (sum / samples.len() as f64).sqrt() / 32768.0;
    let peak_db = if peak > 0.0 {
        20.0 * (peak / 32768.0).log10()
    } else {
        -999.0
    };
    let floor_db = if rms > 0.0 { 20.0 * rms.log10() } else { -999.0 };

    if peak_db > -3.0 {
        println!("⚠ Nivel muy alto: pico {peak_db:.1} dBFS. Va a saturar; bajá la ganancia.");
    } else if peak_db > -12.0 {
        println!("Pico {peak_db:.1} dBFS — bien, con margen. Piso {floor_db:.1} dBFS.");
    } else {
        println!(
            "Pico {peak_db:.1} dBFS. Si te escucha bajo, subí la ganancia. Piso {floor_db:.1} dBFS."
        );
    }
}

/// Ruta única en el directorio temporal del sistema, ya creada con modo 0600.
///
/// `arecord` escribe sobre un archivo existente; creándolo nosotros antes de
/// invocarlo, la grabación de prueba nunca queda legible para otros usuarios del
/// sistema (el `mktemp` del bash hacía esto mismo con su modo 600 por defecto).
fn temp_wav() -> Option<PathBuf> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::atomic::{AtomicU32, Ordering};
    static SEQ: AtomicU32 = AtomicU32::new(0);
    for _ in 0..8 {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "hexmic-{}-{seq}-{nanos}.wav",
            std::process::id()
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(_) => return Some(path),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    None
}

/// Muestras del chunk `data` de un WAV PCM de 16 bits (lo que leía `array('h')`).
fn wav_samples(path: &Path) -> Option<Vec<i16>> {
    let data = std::fs::read(path).ok()?;
    if data.len() < 12 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return None;
    }
    let mut offset = 12;
    while offset + 8 <= data.len() {
        let id = &data[offset..offset + 4];
        let size = u32::from_le_bytes(data[offset + 4..offset + 8].try_into().ok()?) as usize;
        let body = offset + 8;
        if id == b"data" {
            let end = body.checked_add(size)?.min(data.len());
            let bytes = &data[body..end];
            if bytes.len() % 2 != 0 {
                return None;
            }
            let samples: Vec<i16> = bytes
                .chunks_exact(2)
                .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            return (!samples.is_empty()).then_some(samples);
        }
        // Los chunks de tamaño impar llevan un byte de relleno.
        offset = body.checked_add(size + size % 2)?;
    }
    None
}

/// `% -20s` de `printf`: rellena a la derecha por bytes y no trunca.
fn pad(text: &str, width: usize) -> String {
    let mut out = String::with_capacity(text.len().max(width));
    out.push_str(text);
    for _ in text.len()..width {
        out.push(' ');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un `# description` al final de una línea `device` es comentario: la
    /// línea tiene que seguir siendo `device` (antes el `else if` la tomaba
    /// como descripción y el bloque quedaba sin device, o sea descartado).
    #[test]
    fn device_line_with_description_comment_is_still_a_device() {
        let text = "pcm.au05_mic {\n    device \"alsa_input.au05\" # description \"comentario\"\n    hint {\n        description \"AU05 Mic\"\n    }\n}\n";
        let devices = parse_devices(text);
        assert_eq!(devices.len(), 1, "el bloque sigue siendo un micrófono");
        assert_eq!(devices[0].pcm, "au05_mic");
        assert_eq!(devices[0].source, "alsa_input.au05");
        assert_eq!(devices[0].desc, "AU05 Mic");
    }

    /// `} # description` sigue cerrando el bloque, con o sin comillas.
    #[test]
    fn closing_brace_with_description_comment_closes_the_block() {
        for comment in ["# description fin", "# description \"fin\""] {
            let text = format!(
                "pcm.dji_mic {{\n    device \"alsa_input.dji\"\n    hint {{\n        description \"DJI Mic Rx\"\n    }}\n}} {comment}\n"
            );
            let devices = parse_devices(&text);
            assert_eq!(devices.len(), 1, "el bloque cierra con: {comment}");
            assert_eq!(devices[0].source, "alsa_input.dji");
        }
    }

    /// `~/.asoundrc`: inexistente es «sin micrófonos»; existente pero ilegible
    /// (permisos o bytes que no son UTF-8) es un error que nombra el archivo.
    /// Antes se devolvía lista vacía y `--list` salía 0.
    #[test]
    fn read_devices_reports_only_real_errors() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("hexmic-test-asoundrc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir de prueba");
        let path = dir.join(".asoundrc");

        assert!(read_devices_at(&path)
            .expect("que falte el archivo no es error")
            .is_empty());

        std::fs::write(&path, "pcm.au05_mic {\n    device \"alsa_input.au05\"\n}\n")
            .expect("archivo de prueba");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).expect("chmod 000");
        let error = read_devices_at(&path).expect_err("un archivo ilegible es un error");
        assert!(error.contains(".asoundrc"), "nombra el archivo: {error}");

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod 600");
        std::fs::write(&path, [0xff, 0xfe]).expect("bytes inválidos");
        let error = read_devices_at(&path).expect_err("no UTF-8 es un error");
        assert!(error.contains(".asoundrc"), "nombra el archivo: {error}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Una descripción con `# device` en la misma línea no se vuelve device.
    #[test]
    fn description_line_with_device_comment_is_not_a_device() {
        let text = "pcm.au05_mic {\n    device \"alsa_input.au05\"\n    hint {\n        description \"AU05 Mic\" # device \"alsa_input.falsa\"\n    }\n}\n";
        let devices = parse_devices(text);
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].desc, "AU05 Mic");
        assert_eq!(devices[0].source, "alsa_input.au05");
    }
}
