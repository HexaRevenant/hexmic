//! Pruebas de la CLI `hexmic` (S3-S6) contra el binario compilado.
//!
//! Cada prueba corre en un `HOME` temporal con `pactl`, `hex` y `arecord` de
//! mentira en el `PATH`: nada toca la ganancia real ni reinicia Hex.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_hexmic");

/// Tres micrófonos como los reales, con bloques `ctl.` en medio y comentarios.
const ASOUNDRC: &str = r#"# DJI Wireless Mic Rx como PCM capturable.
# pcm.fake_mic {
#     device "alsa_input.fake"
#     hint { description "Fake" }
# }

pcm.dji_mic {
    type pulse
    device "alsa_input.dji"
    hint {
        show on
        description "DJI Mic Rx"
    }
}

ctl.dji_mic {
    type pulse
}

pcm.au05_mic {
    type pulse
    device "alsa_input.au05"
    hint {
        show on
        description "AU05 Mic"
    }
}

pcm.hyperx_mic {
    type pulse
    device "alsa_input.hyperx"
    hint {
        show on
        description "HyperX QuadCast"
    }
}
"#;

/// `pactl` de mentira: registra la llamada y simula el volumen de la fuente.
const PACTL_SHIM: &str = r#"#!/bin/sh
printf 'pactl %s\n' "$*" >> "$CALLS"
case "$1" in
  get-source-volume)
    gain=100%
    if [ -s "$PACTL_STATE" ]; then IFS= read -r gain < "$PACTL_STATE"; fi
    if [ -n "${PACTL_STUCK:-}" ]; then gain=100%; fi
    printf 'Volume: front-left: 65536 / %s / 0,00 dB,   front-right: 65536 / %s / 0,00 dB\n' "$gain" "$gain"
    ;;
  set-source-volume)
    if [ -n "${PACTL_SET_FAIL:-}" ]; then exit 1; fi
    printf '%s\n' "$3" > "$PACTL_STATE"
    ;;
esac
exit 0
"#;

/// `hex` de mentira: guarda el micrófono en `$HEX_STATE` como haría Hex.
const HEX_SHIM: &str = r#"#!/bin/sh
printf 'hex %s\n' "$*" >> "$CALLS"
case "$1" in
  settings)
    case "$2" in
      get)
        current=
        if [ -s "$HEX_STATE" ]; then IFS= read -r current < "$HEX_STATE"; fi
        if [ -n "$current" ]; then printf '%s\n' "$current"; fi
        ;;
      set)
        if [ -n "${HEX_SET_FAIL:-}" ]; then exit 1; fi
        if [ -z "${HEX_SET_SILENT:-}" ]; then printf '%s\n' "$4" > "$HEX_STATE"; fi
        ;;
    esac
    ;;
  restart)
    if [ -n "${HEX_RESTART_FAIL:-}" ]; then exit 1; fi
    ;;
esac
exit 0
"#;

struct Sandbox {
    root: PathBuf,
    home: PathBuf,
    bin: PathBuf,
    tmp: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Sandbox {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "hexmic-test-{}-{name}-{seq}",
            std::process::id()
        ));
        if root.exists() {
            fs::remove_dir_all(&root).expect("limpiar un sandbox de una corrida anterior");
        }
        let sandbox = Sandbox {
            home: root.join("home"),
            bin: root.join("bin"),
            tmp: root.join("tmp"),
            root,
        };
        for dir in [&sandbox.home, &sandbox.bin, &sandbox.tmp] {
            fs::create_dir_all(dir).expect("crear el sandbox");
        }
        sandbox
    }

    fn asoundrc(&self, body: &str) -> &Sandbox {
        fs::write(self.home.join(".asoundrc"), body).expect("escribir .asoundrc");
        self
    }

    /// Instala `pactl` y `hex` de mentira, y deja el volumen en `100%`.
    fn system(&self) -> &Sandbox {
        self.shim("pactl", PACTL_SHIM).shim("hex", HEX_SHIM);
        fs::write(self.path("pactl.state"), "100%\n").expect("volumen inicial");
        self
    }

    /// Escribe un comando de mentira en el `PATH` del sandbox.
    fn shim(&self, name: &str, body: &str) -> &Sandbox {
        let path = self.bin.join(name);
        fs::write(&path, body).expect("escribir el shim");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("hacerlo ejecutable");
        self
    }

    /// `arecord` de mentira que deja un WAV con esas muestras.
    fn recorder(&self, samples: &[i16]) -> &Sandbox {
        self.shim("arecord", &arecord_shim(samples))
    }

    /// Instala la ventana en el home del sandbox.
    fn gui(&self, body: &str) -> &Sandbox {
        let path = self.home.join(".local/bin/hexmic-gui");
        fs::create_dir_all(path.parent().expect("padre de hexmic-gui")).expect("crear bin del home");
        fs::write(&path, body).expect("escribir hexmic-gui");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("hacerlo ejecutable");
        self
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// Setting guardado por Hex (el que devuelve `hex settings get microphone`).
    fn saved_mic(&self) -> String {
        read_trimmed(&self.path("hex.state"))
    }

    /// Llamadas externas, en orden: `pactl ...`, `hex ...`, `arecord ...`.
    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.path("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_env(args, &[])
    }

    fn run_env(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut command = Command::new(BIN);
        command
            .args(args)
            .current_dir(&self.root)
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", &self.bin)
            .env("TMPDIR", &self.tmp)
            .env("CALLS", self.path("calls.log"))
            .env("HEX_STATE", self.path("hex.state"))
            .env("PACTL_STATE", self.path("pactl.state"));
        for (key, value) in env {
            command.env(key, value);
        }
        command.output().expect("correr hexmic")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn read_trimmed(path: &Path) -> String {
    fs::read_to_string(path)
        .unwrap_or_default()
        .trim_end_matches('\n')
        .to_string()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Línea de `--list`: `printf "%s %-20s %-14s %s\n"`.
fn list_line(mark: char, desc: &str, pcm: &str, gain: &str) -> String {
    format!("{mark} {desc:<20} {pcm:<14} {gain}\n")
}

// --- WAV para el shim de arecord ----------------------------------------------

/// WAV PCM 16 bits estéreo 48 kHz con esas muestras.
fn wav(samples: &[i16]) -> Vec<u8> {
    let size = (samples.len() * 2) as u32;
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + size).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&2u16.to_le_bytes()); // estéreo
    out.extend_from_slice(&48_000u32.to_le_bytes());
    out.extend_from_slice(&192_000u32.to_le_bytes()); // bytes por segundo
    out.extend_from_slice(&4u16.to_le_bytes()); // bytes por frame
    out.extend_from_slice(&16u16.to_le_bytes()); // bits por muestra
    out.extend_from_slice(b"data");
    out.extend_from_slice(&size.to_le_bytes());
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

/// `arecord` de mentira: escribe ese WAV en el último argumento (solo builtins).
fn arecord_shim(samples: &[i16]) -> String {
    let mut body = String::from(
        "#!/bin/sh\nprintf 'arecord %s\\n' \"$*\" >> \"$CALLS\"\nlast=\n\
         for arg in \"$@\"; do last=$arg; done\nprintf '%b' '",
    );
    for byte in wav(samples) {
        body.push_str(&format!("\\0{byte:03o}"));
    }
    body.push_str("' > \"$last\"\n");
    body
}

// --- --list -------------------------------------------------------------------

#[test]
fn list_prints_one_line_per_mic_with_the_current_one_marked() {
    let sandbox = Sandbox::new("list");
    sandbox.asoundrc(ASOUNDRC).system();
    fs::write(sandbox.path("hex.state"), "AU05 Mic\n").expect("micrófono guardado");

    let output = sandbox.run(&["--list"]);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        stdout(&output),
        list_line(' ', "DJI Mic Rx", "dji_mic", "ganancia 100%")
            + &list_line('*', "AU05 Mic", "au05_mic", "ganancia 100%")
            + &list_line(' ', "HyperX QuadCast", "hyperx_mic", "ganancia 100%")
    );
    assert_eq!(stderr(&output), "");
    assert_eq!(
        sandbox.calls(),
        [
            "hex settings get microphone",
            "pactl get-source-volume alsa_input.dji",
            "pactl get-source-volume alsa_input.au05",
            "pactl get-source-volume alsa_input.hyperx",
        ]
    );
}

#[test]
fn list_ignores_commented_lines_and_blocks_without_device() {
    let sandbox = Sandbox::new("list-sin-device");
    sandbox
        .asoundrc(
            r#"# pcm.commented_mic {
#     device "alsa_input.commented"
#     hint { description "Comentado" }
# }

pcm.sin_device_mic {
    type pulse
    hint {
        show on
        description "Sin Device"
    }
}

pcm.ok_mic {
    type pulse
    device "alsa_input.ok"
    hint { description "OK Mic" }
}

pcm.sin_desc_mic {
    type pulse
    device "alsa_input.sin_desc"
}
"#,
        )
        .system();

    let output = sandbox.run(&["--list"]);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        stdout(&output),
        list_line(' ', "OK Mic", "ok_mic", "ganancia 100%")
    );
}

#[test]
fn list_does_not_inherit_the_device_of_the_previous_block() {
    let sandbox = Sandbox::new("list-herencia");
    sandbox
        .asoundrc(
            r#"pcm.dji_mic {
    type pulse
    device "alsa_input.dji"
    hint { description "DJI Mic Rx" }
}

pcm.sin_device_mic {
    type pulse
    hint { description "Sin Device" }
}

pcm.hyperx_mic {
    type pulse
    device "alsa_input.hyperx"
    hint { description "HyperX QuadCast" }
}
"#,
        )
        .system();

    let output = sandbox.run(&["--list"]);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let listing = stdout(&output);
    assert_eq!(
        listing,
        list_line(' ', "DJI Mic Rx", "dji_mic", "ganancia 100%")
            + &list_line(' ', "HyperX QuadCast", "hyperx_mic", "ganancia 100%")
    );
    assert!(
        !listing.contains("Sin Device"),
        "un bloque sin device no debe aparecer: {listing}"
    );
}

#[test]
fn list_leaves_the_gain_empty_when_pactl_cannot_read_it() {
    let sandbox = Sandbox::new("list-sin-pactl");
    sandbox.asoundrc(ASOUNDRC);

    let output = sandbox.run(&["--list"]);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        stdout(&output),
        list_line(' ', "DJI Mic Rx", "dji_mic", "")
            + &list_line(' ', "AU05 Mic", "au05_mic", "")
            + &list_line(' ', "HyperX QuadCast", "hyperx_mic", "")
    );
    assert_eq!(stderr(&output), "");
}

// --- --max-gain y techo -------------------------------------------------------

#[test]
fn max_gain_is_67_for_hyperx_and_100_for_the_rest() {
    let sandbox = Sandbox::new("techo");
    sandbox.asoundrc(ASOUNDRC).system();

    for (wanted, expected) in [
        ("hyperx", "67"),
        ("hyperx_mic", "67"),
        ("HyperX", "67"),
        ("HyperX QuadCast", "67"),
        ("au05", "100"),
        ("dji_mic", "100"),
        ("DJI Mic Rx", "100"),
    ] {
        let output = sandbox.run(&["--max-gain", wanted]);
        assert_eq!(
            output.status.code(),
            Some(0),
            "--max-gain {wanted} stderr: {}",
            stderr(&output)
        );
        assert_eq!(stdout(&output), format!("{expected}\n"), "--max-gain {wanted}");
        assert_eq!(stderr(&output), "");
    }
}

#[test]
fn max_gain_rejects_an_unknown_mic_with_exit_2() {
    let sandbox = Sandbox::new("techo-desconocido");
    sandbox.asoundrc(ASOUNDRC).system();

    let output = sandbox.run(&["--max-gain", "nope"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stderr(&output), "hexmic: micrófono desconocido «nope»\n");
    assert_eq!(stdout(&output), "");

    let missing = sandbox.run(&["--max-gain"]);
    assert_eq!(missing.status.code(), Some(2));
    assert_eq!(stderr(&missing), "hexmic: micrófono desconocido «»\n");
    assert_eq!(sandbox.calls(), Vec::<String>::new());
}

// --- --gain -------------------------------------------------------------------

#[test]
fn gain_without_arguments_is_a_usage_error() {
    let sandbox = Sandbox::new("gain-sin-args");
    sandbox.asoundrc(ASOUNDRC).system();

    for args in [vec!["--gain"], vec!["--gain", "au05"]] {
        let output = sandbox.run(&args);
        assert_eq!(output.status.code(), Some(2), "args: {args:?}");
        assert_eq!(stderr(&output), "uso: hexmic --gain au05 120   (0-150 %)\n");
        assert_eq!(stdout(&output), "");
    }
    assert_eq!(sandbox.calls(), Vec::<String>::new());
}

#[test]
fn gain_above_150_is_a_usage_error_and_touches_nothing() {
    let sandbox = Sandbox::new("gain-200");
    sandbox.asoundrc(ASOUNDRC).system();

    let output = sandbox.run(&["--gain", "au05", "200"]);

    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stderr(&output), "uso: hexmic --gain au05 120   (0-150 %)\n");
    assert_eq!(stdout(&output), "");
    assert_eq!(sandbox.calls(), Vec::<String>::new());
}

#[test]
fn gain_non_numeric_is_a_usage_error() {
    let sandbox = Sandbox::new("gain-no-numerico");
    sandbox.asoundrc(ASOUNDRC).system();

    for pct in ["abc", "-5", "12.5", ""] {
        let output = sandbox.run(&["--gain", "au05", pct]);
        assert_eq!(output.status.code(), Some(2), "pct: {pct:?}");
        assert_eq!(stderr(&output), "uso: hexmic --gain au05 120   (0-150 %)\n");
    }
    assert_eq!(sandbox.calls(), Vec::<String>::new());
}

#[test]
fn gain_rejects_an_unknown_mic_with_exit_2() {
    let sandbox = Sandbox::new("gain-desconocido");
    sandbox.asoundrc(ASOUNDRC).system();

    let output = sandbox.run(&["--gain", "nope", "50"]);

    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stderr(&output), "hexmic: micrófono desconocido «nope»\n");
    assert_eq!(stdout(&output), "");
    assert_eq!(sandbox.calls(), Vec::<String>::new());
}

#[test]
fn gain_applies_the_percentage_and_reports_the_level() {
    let sandbox = Sandbox::new("gain-ok");
    sandbox
        .asoundrc(ASOUNDRC)
        .system()
        .recorder(&[0, 16_384, 0, 16_384]);

    let output = sandbox.run(&["--gain", "au05", "100"]);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "hexmic: AU05 Mic → ganancia 100%\n\
         Pico -6.0 dBFS — bien, con margen. Piso -9.0 dBFS.\n"
    );
    assert_eq!(stderr(&output), "");
    assert_eq!(
        sandbox.calls()[..2],
        [
            "pactl set-source-volume alsa_input.au05 100%",
            "pactl get-source-volume alsa_input.au05",
        ]
    );
    assert!(
        sandbox.calls()[2].starts_with("arecord -D au05_mic -f S16_LE"),
        "calls: {:?}",
        sandbox.calls()
    );
    assert_eq!(
        fs::read_dir(&sandbox.tmp).expect("tmp del sandbox").count(),
        0,
        "el WAV temporal de la medición debe borrarse"
    );
}

#[test]
fn gain_reports_a_saturating_level() {
    let sandbox = Sandbox::new("gain-satura");
    sandbox
        .asoundrc(ASOUNDRC)
        .system()
        .recorder(&[32_000, 32_000]);

    let output = sandbox.run(&["--gain", "au05", "80"]);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "hexmic: AU05 Mic → ganancia 80%\n\
         ⚠ Nivel muy alto: pico -0.2 dBFS. Va a saturar; bajá la ganancia.\n"
    );
}

#[test]
fn gain_suggests_raising_a_low_level() {
    let sandbox = Sandbox::new("gain-bajo");
    sandbox
        .asoundrc(ASOUNDRC)
        .system()
        .recorder(&[100, 100]);

    let output = sandbox.run(&["--gain", "au05", "40"]);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "hexmic: AU05 Mic → ganancia 40%\n\
         Pico -50.3 dBFS. Si te escucha bajo, subí la ganancia. Piso -50.3 dBFS.\n"
    );
}

#[test]
fn gain_clamps_to_the_ceiling_of_the_pcm() {
    let sandbox = Sandbox::new("gain-techo");
    sandbox.asoundrc(ASOUNDRC).system().recorder(&[0, 0]);

    let output = sandbox.run(&["--gain", "hyperx", "100"]);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(
        stderr(&output),
        "hexmic: HyperX QuadCast satura por encima de 67%. Ajustado a 67%.\n"
    );
    assert_eq!(
        stdout(&output),
        "hexmic: HyperX QuadCast → ganancia 67%\nPico -999.0 dBFS. Si te escucha bajo, subí la ganancia. Piso -999.0 dBFS.\n"
    );
    assert_eq!(
        sandbox.calls()[..2],
        [
            "pactl set-source-volume alsa_input.hyperx 67%",
            "pactl get-source-volume alsa_input.hyperx",
        ]
    );
}

#[test]
fn gain_fails_without_success_echo_when_pactl_fails() {
    let sandbox = Sandbox::new("gain-falla");
    sandbox.asoundrc(ASOUNDRC).system();

    let output = sandbox.run_env(&["--gain", "au05", "90"], &[("PACTL_SET_FAIL", "1")]);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stderr(&output), "hexmic: no pude aplicar 90% a AU05 Mic\n");
    assert_eq!(stdout(&output), "");
    assert_eq!(
        sandbox.calls(),
        ["pactl set-source-volume alsa_input.au05 90%"]
    );
}

#[test]
fn gain_fails_when_the_volume_does_not_stick() {
    let sandbox = Sandbox::new("gain-no-queda");
    sandbox.asoundrc(ASOUNDRC).system();

    let output = sandbox.run_env(&["--gain", "au05", "90"], &[("PACTL_STUCK", "1")]);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stderr(&output), "hexmic: no pude aplicar 90% a AU05 Mic\n");
    assert_eq!(stdout(&output), "");
}

// --- hexmic <mic> -------------------------------------------------------------

#[test]
fn apply_saves_restarts_and_verifies() {
    let sandbox = Sandbox::new("apply");
    sandbox.asoundrc(ASOUNDRC).system();
    fs::write(sandbox.path("hex.state"), "DJI Mic Rx\n").expect("micrófono guardado");

    let output = sandbox.run(&["au05"]);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output), "hexmic: micrófono aplicado → AU05 Mic\n");
    assert_eq!(stderr(&output), "");
    assert_eq!(sandbox.saved_mic(), "AU05 Mic");
    assert_eq!(
        sandbox.calls(),
        [
            "hex settings get microphone",
            "hex settings set microphone AU05 Mic",
            "hex restart",
            "hex settings get microphone",
        ]
    );
}

#[test]
fn apply_rejects_an_unknown_mic_with_exit_2() {
    let sandbox = Sandbox::new("apply-desconocido");
    sandbox.asoundrc(ASOUNDRC).system();

    let output = sandbox.run(&["nope"]);

    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        stderr(&output),
        "hexmic: micrófono desconocido «nope». Probá: hexmic --list\n"
    );
    assert_eq!(stdout(&output), "");
    assert_eq!(sandbox.calls(), Vec::<String>::new());
}

#[test]
fn apply_reports_a_failed_setting() {
    let sandbox = Sandbox::new("apply-sin-guardar");
    sandbox.asoundrc(ASOUNDRC).system();

    let output = sandbox.run_env(&["au05"], &[("HEX_SET_FAIL", "1")]);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stderr(&output), "hexmic: no pude guardar el micrófono «AU05 Mic»\n");
    assert_eq!(stdout(&output), "");
    assert_eq!(
        sandbox.calls(),
        [
            "hex settings get microphone",
            "hex settings set microphone AU05 Mic",
        ]
    );
}

#[test]
fn apply_restores_the_previous_mic_when_restart_fails() {
    let sandbox = Sandbox::new("apply-rollback");
    sandbox.asoundrc(ASOUNDRC).system();
    fs::write(sandbox.path("hex.state"), "DJI Mic Rx\n").expect("micrófono guardado");

    let output = sandbox.run_env(&["au05"], &[("HEX_RESTART_FAIL", "1")]);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr(&output),
        "hexmic: no pude reiniciar Hex; restauré «DJI Mic Rx»\n"
    );
    assert_eq!(stdout(&output), "");
    assert_eq!(sandbox.saved_mic(), "DJI Mic Rx");
    assert_eq!(
        sandbox.calls(),
        [
            "hex settings get microphone",
            "hex settings set microphone AU05 Mic",
            "hex restart",
            "hex settings set microphone DJI Mic Rx",
        ]
    );
}

#[test]
fn apply_says_what_stayed_saved_when_there_was_no_previous_mic() {
    let sandbox = Sandbox::new("apply-sin-anterior");
    sandbox.asoundrc(ASOUNDRC).system();

    let output = sandbox.run_env(&["au05"], &[("HEX_RESTART_FAIL", "1")]);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr(&output),
        "hexmic: no pude reiniciar Hex; quedó guardado «AU05 Mic»\n"
    );
    assert_eq!(stdout(&output), "");
    assert_eq!(sandbox.saved_mic(), "AU05 Mic");
}

// --- sin argumentos y --help --------------------------------------------------

#[test]
fn no_arguments_without_the_gui_exits_1() {
    let sandbox = Sandbox::new("sin-gui");

    let output = sandbox.run(&[]);

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr(&output),
        format!(
            "hexmic: falta {} (compilá con: cargo build --release)\n",
            sandbox.home.join(".local/bin/hexmic-gui").display()
        )
    );
    assert_eq!(stdout(&output), "");
}

#[test]
fn no_arguments_launches_the_gui() {
    let sandbox = Sandbox::new("con-gui");
    sandbox.gui("#!/bin/sh\nprintf 'ventana abierta\\n'\n");

    let output = sandbox.run(&[]);

    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output), "ventana abierta\n");
    assert_eq!(stderr(&output), "");
}

#[test]
fn help_prints_the_usage_block() {
    let sandbox = Sandbox::new("help");

    let output = sandbox.run(&["--help"]);

    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        stdout(&output),
        "\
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
"
    );
    assert_eq!(stderr(&output), "");
    assert_eq!(sandbox.calls(), Vec::<String>::new());
}

#[test]
fn short_flags_are_aliases() {
    let sandbox = Sandbox::new("alias");
    sandbox.asoundrc(ASOUNDRC).system();

    let long = sandbox.run(&["--list"]);
    let short = sandbox.run(&["-l"]);
    assert_eq!(short.status.code(), Some(0));
    assert_eq!(stdout(&short), stdout(&long));

    let help_long = sandbox.run(&["--help"]);
    let help_short = sandbox.run(&["-h"]);
    assert_eq!(stdout(&help_short), stdout(&help_long));

    let gain = sandbox.run(&["-g"]);
    assert_eq!(gain.status.code(), Some(2));
    assert_eq!(stderr(&gain), "uso: hexmic --gain au05 120   (0-150 %)\n");
}
