//! hexmic — elegir el micrófono de Hex y su ganancia.
//!
//! Por qué existe: Hex 3.8.1 ignora el selector de su propia ventana. Guarda el
//! nombre de PipeWire, pero resuelve contra los hints ALSA de `~/.asoundrc`;
//! cuando los dos nombres no coinciden cae al default del sistema y parece que
//! el micrófono "desapareció". Esta app escribe el valor correcto, ajusta la
//! ganancia y reinicia Hex, que es lo único que funciona.

use std::cell::RefCell;
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Duration;

use gtk4 as gtk;
use gtk::prelude::*;
use gtk::{glib, Application, ApplicationWindow, CheckButton, Orientation, Scale};

const APP_ID: &str = "io.github.hexa.hexmic";

/// Techo de ganancia segura por PCM. El HyperX satura al máximo de hardware:
/// 15/15 deja el piso de ruido en -24 dBFS, 10/15 (≈67 %) queda en -35 dBFS.
fn ceiling_for(pcm: &str) -> f64 {
    match pcm {
        "hyperx_mic" => 67.0,
        _ => 100.0,
    }
}

#[derive(Clone, Debug)]
struct Device {
    pcm: String,
    desc: String,
    source: String,
}

#[derive(Debug)]
enum Outcome {
    Ok { desc: String, gain: u32 },
    GainFailed,
    MicFailed(String),
}

fn home_path(rel: &str) -> PathBuf {
    let mut p = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/home".into()));
    p.push(rel);
    p
}

fn command_output(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Micrófonos definidos en ~/.asoundrc: `pcm.<nombre>` con `device` y `hint description`.
fn read_devices() -> Vec<Device> {
    let mut path = home_path(".asoundrc");
    if !path.exists() {
        return Vec::new();
    }
    let text = std::fs::read_to_string(&mut path).unwrap_or_default();
    let mut devices = Vec::new();
    let mut current: Option<(String, String, String)> = None;

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("pcm.") && trimmed.contains('{') {
            let name = trimmed
                .trim_start_matches("pcm.")
                .split(['{', ' ', '\t'])
                .next()
                .unwrap_or("")
                .to_string();
            current = Some((name, String::new(), String::new()));
            continue;
        }
        let Some((_, desc, source)) = current.as_mut() else {
            continue;
        };
        if let Some(rest) = trimmed.strip_prefix("device ") {
            *source = rest.trim().trim_matches('"').to_string();
        } else if trimmed.contains("description") {
            if let Some(start) = trimmed.find('"') {
                let rest = &trimmed[start + 1..];
                if let Some(end) = rest.find('"') {
                    *desc = rest[..end].to_string();
                }
            }
        } else if trimmed == "}" && !desc.is_empty() && !source.is_empty() {
            let (pcm, desc, source) = current.take().unwrap();
            devices.push(Device { pcm, desc, source });
        }
    }
    devices
}

fn current_mic() -> String {
    command_output("hex", &["settings", "get", "microphone"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// Ganancia de la fuente, o `None` si el dispositivo no está conectado ahora.
fn source_gain(source: &str) -> Option<u32> {
    let listing = command_output("pactl", &["list", "sources"])?;
    let mut in_block = false;
    let mut seen = false;
    for line in listing.lines() {
        let t = line.trim();
        if t.starts_with("Nombre:") || t.starts_with("Name:") {
            in_block = t.split_once(':').map(|(_, v)| v.trim() == source).unwrap_or(false);
            seen |= in_block;
        } else if in_block && (t.contains("Volumen:") || t.contains("Volume:")) {
            if let Some(pct) = t
                .split_whitespace()
                .find(|w| w.ends_with('%'))
                .and_then(|w| w.trim_end_matches('%').parse::<u32>().ok())
            {
                return Some(pct);
            }
        }
    }
    if seen {
        Some(100)
    } else {
        None
    }
}

fn set_gain(source: &str, pct: u32) -> bool {
    Command::new("pactl")
        .args(["set-source-volume", source, &format!("{pct}%")])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn apply(desc: &str, source: &str, gain: u32) -> Outcome {
    if !set_gain(source, gain) {
        return Outcome::GainFailed;
    }
    let ok = Command::new("hex")
        .args(["settings", "set", "microphone", desc])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        return Outcome::MicFailed("No pude guardar el micrófono.".into());
    }
    let _ = Command::new("hex").arg("restart").status();
    for _ in 0..15 {
        std::thread::sleep(Duration::from_millis(300));
        if current_mic() == desc {
            return Outcome::Ok {
                desc: desc.to_string(),
                gain,
            };
        }
    }
    Outcome::MicFailed("Hex no quedó en ese micrófono.".into())
}

struct Row {
    device: Device,
    check: CheckButton,
    scale: Scale,
    connected: bool,
}

fn build_ui(app: &Application) {
    let window = ApplicationWindow::builder()
        .application(app)
        .title("Micrófono de Hex")
        .default_width(640)
        .default_height(420)
        .build();

    let header = gtk::HeaderBar::new();
    let apply_button = gtk::Button::with_label("Aplicar");
    apply_button.add_css_class("suggested-action");
    header.pack_end(&apply_button);
    window.set_titlebar(Some(&header));

    let status = gtk::Label::builder()
        .label("Elegí el micrófono que usa Hex y su ganancia.")
        .xalign(0.0)
        .wrap(true)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(12)
        .margin_end(12)
        .build();
    status.add_css_class("dim-label");

    let banner = gtk::Label::builder()
        .label("Hex ignora su propio selector: elegí acá, no en la ventana de Hex.")
        .xalign(0.0)
        .wrap(true)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(12)
        .margin_end(12)
        .build();
    banner.add_css_class("dim-label");

    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .margin_start(12)
        .margin_end(12)
        .build();
    list.add_css_class("boxed-list");

    let current = current_mic();
    let rows: Rc<RefCell<Vec<Rc<Row>>>> = Rc::new(RefCell::new(Vec::new()));

    for device in read_devices() {
        let row_box = gtk::Box::new(Orientation::Horizontal, 12);
        row_box.set_margin_top(8);
        row_box.set_margin_bottom(8);
        row_box.set_margin_start(6);
        row_box.set_margin_end(6);

        let gain = source_gain(&device.source);
        let connected = gain.is_some();

        let check = CheckButton::new();
        check.set_valign(gtk::Align::Center);
        check.set_active(device.desc == current && connected);
        check.set_sensitive(connected);

        let text = gtk::Box::new(Orientation::Vertical, 0);
        text.set_hexpand(true);
        let title = gtk::Label::builder()
            .label(&device.desc)
            .xalign(0.0)
            .css_classes(["heading"])
            .build();
        let subtitle_text = match gain {
            Some(g) => format!("{} · {} %", device.pcm, g),
            None => format!("{} · no conectado", device.pcm),
        };
        let subtitle = gtk::Label::builder()
            .label(subtitle_text)
            .xalign(0.0)
            .css_classes(["dim-label", "caption"])
            .build();
        text.append(&title);
        text.append(&subtitle);

        let scale = Scale::with_range(Orientation::Horizontal, 0.0, ceiling_for(&device.pcm), 1.0);
        scale.set_size_request(200, -1);
        scale.set_draw_value(true);
        scale.set_valign(gtk::Align::Center);
        scale.set_value(gain.unwrap_or(100) as f64);
        scale.set_sensitive(connected);
        scale.set_tooltip_text(Some("Ganancia de captura"));

        row_box.append(&check);
        row_box.append(&text);
        row_box.append(&scale);
        list.append(&row_box);

        let entry = Rc::new(Row {
            device,
            check: check.clone(),
            scale: scale.clone(),
            connected,
        });
        rows.borrow_mut().push(entry);

        // Un solo micro puede quedar marcado.
        {
            let rows_c = rows.clone();
            check.connect_toggled(move |btn| {
                if !btn.is_active() {
                    return;
                }
                for other in rows_c.borrow().iter() {
                    if !other.check.eq(btn) && other.check.is_active() {
                        other.check.set_active(false);
                    }
                }
            });
        }
    }

    let content = gtk::Box::new(Orientation::Vertical, 0);
    content.append(&banner);
    content.append(&status);
    content.append(&list);
    window.set_child(Some(&content));

    // Trabajo en hilo aparte: reiniciar Hex tarda segundos y no debe congelar la ventana.
    let (tx, rx): (Sender<Outcome>, Receiver<Outcome>) = channel();
    {
        let rows_c = rows.clone();
        let status_c = status.clone();
        let apply_c = apply_button.clone();
        apply_button.connect_clicked(move |_| {
            let chosen = rows_c
                .borrow()
                .iter()
                .find(|r| r.check.is_active())
                .cloned();
            let Some(chosen) = chosen else {
                status_c.set_text("Elegí un micrófono primero.");
                return;
            };
            if !chosen.connected {
                status_c.set_text("❌ Ese micrófono no está conectado.");
                return;
            }
            let desc = chosen.device.desc.clone();
            let source = chosen.device.source.clone();
            let gain = chosen.scale.value() as u32;
            status_c.set_text("Aplicando…");
            apply_c.set_sensitive(false);
            let tx = tx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(apply(&desc, &source, gain));
            });
        });
    }

    {
        let status_c = status.clone();
        let apply_c = apply_button.clone();
        glib::timeout_add_local(Duration::from_millis(150), move || {
            if let Ok(outcome) = rx.try_recv() {
                apply_c.set_sensitive(true);
                match outcome {
                    Outcome::Ok { desc, gain } => {
                        status_c.set_text(&format!("✅ {desc} · ganancia {gain} % · Hex reiniciado"))
                    }
                    Outcome::GainFailed => status_c.set_text("❌ No pude cambiar la ganancia."),
                    Outcome::MicFailed(err) => status_c.set_text(&format!("❌ {err}")),
                }
            }
            glib::ControlFlow::Continue
        });
    }

    window.present();
}

fn main() -> glib::ExitCode {
    let app = Application::builder().application_id(APP_ID).build();
    app.connect_activate(build_ui);
    app.run()
}
