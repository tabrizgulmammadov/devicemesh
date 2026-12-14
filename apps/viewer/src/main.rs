//! `devicemesh-view`: the viewer window (ADR 0026, Decision 3).
//!
//! First screen: the add code for `/viewer add` with its fingerprint, and a field for the link
//! from the bot. Session screen: the remote screen scaled to the window, the mode, pickers for the
//! session and the monitor, and Disconnect.
//! In `control` mode the pointer, the buttons, the wheel and the keys go to the device.
//!
//! Usage: `devicemesh-view [--config DIR] [LINK]`.

#![cfg_attr(windows, windows_subsystem = "windows")]

mod clipboard;

use devicemesh_protocol::{Button, DesktopMode, SigningKey, ToAgent};
use devicemesh_view::config::{AddCode, add_code, default_dir, load_or_create};
use devicemesh_view::keymap::hid_usage;
use devicemesh_view::session::{Session, Status, monitor_label, parse_link, target_label};
use eframe::egui::{
    self, Color32, ColorImage, Event, EventFilter, Key, MouseWheelUnit, PointerButton, Pos2, Rect,
    RichText, Sense, TextureHandle, TextureOptions, Vec2,
};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::ExitCode;

/// Wheel points that make one notch, for touchpads that report points.
const POINTS_PER_NOTCH: f32 = 50.0;

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let dir = match args.iter().position(|a| a == "--config") {
        Some(i) if i + 1 < args.len() => {
            let dir = PathBuf::from(args.remove(i + 1));
            args.remove(i);
            dir
        }
        _ => default_dir(),
    };
    let link = args.into_iter().next();
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("devicemesh-view: {e}");
            return ExitCode::FAILURE;
        }
    };
    let key = load_or_create(&dir);
    if let Ok(key) = &key {
        // The add code is public. On a terminal it is easy to copy from here too.
        let add = add_code(key);
        println!("Add code: /viewer add {}", add.code);
        println!("Fingerprint: {}", add.fingerprint);
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("DeviceMesh viewer")
            .with_inner_size([960.0, 640.0]),
        ..Default::default()
    };
    let result = eframe::run_native(
        "devicemesh-view",
        options,
        Box::new(move |cc| {
            let mut app = App::new(rt, key);
            if let Some(link) = link {
                app.link_text = link;
                app.connect(&cc.egui_ctx);
            }
            Ok(Box::new(app))
        }),
    );
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("devicemesh-view: {e}");
            ExitCode::FAILURE
        }
    }
}

struct App {
    rt: tokio::runtime::Runtime,
    /// The viewer key, or why it could not be read.
    key: Result<(SigningKey, AddCode), String>,
    link_text: String,
    /// A sentence under the link field; `true` for an error.
    note: Option<(String, bool)>,
    running: Option<Running>,
}

struct Running {
    session: Session,
    device: String,
    texture: Option<TextureHandle>,
    version: u64,
    input: Input,
}

impl App {
    fn new(rt: tokio::runtime::Runtime, key: Result<SigningKey, String>) -> Self {
        Self {
            rt,
            key: key.map(|k| {
                let add = add_code(&k);
                (k, add)
            }),
            link_text: String::new(),
            note: None,
            running: None,
        }
    }

    fn connect(&mut self, ctx: &egui::Context) {
        let Ok((key, _)) = &self.key else {
            return;
        };
        let link = match parse_link(&self.link_text) {
            Ok(link) => link,
            Err(e) => {
                self.note = Some((e, true));
                return;
            }
        };
        let repaint = ctx.clone();
        let session = Session::start(self.rt.handle(), key, &link, move || {
            repaint.request_repaint();
        });
        self.note = None;
        self.running = Some(Running {
            session,
            device: link.device_id.to_string(),
            texture: None,
            version: 0,
            input: Input::default(),
        });
    }

    fn first_screen(&mut self, ui: &mut egui::Ui) {
        ui.heading("DeviceMesh viewer");
        ui.add_space(8.0);
        let add = match &self.key {
            Ok((_, add)) => add,
            Err(e) => {
                ui.colored_label(
                    Color32::RED,
                    format!("The viewer key could not be read: {e}"),
                );
                return;
            }
        };
        let command = format!("/viewer add {}", add.code);
        ui.label("Add this viewer once. Send this to your DeviceMesh bot in Telegram:");
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(RichText::new(&command).monospace()).selectable(true));
            if ui.button("Copy").clicked() {
                self.note = Some(match clipboard::copy(&command) {
                    Ok(()) => ("Copied.".into(), false),
                    Err(e) => (e, true),
                });
            }
        });
        ui.label(format!(
            "Fingerprint: {}. The bot shows a fingerprint: press Yes only if it is the same.",
            add.fingerprint
        ));
        ui.add_space(16.0);
        ui.separator();
        ui.label("To open a session, send /desktop NAME to the bot and paste its link here:");
        let mut go = false;
        ui.horizontal(|ui| {
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.link_text)
                    .hint_text("devicemesh-view://connect?…")
                    .desired_width(480.0),
            );
            if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                go = true;
            }
            if ui.button("Paste").clicked() {
                match clipboard::paste() {
                    Ok(text) => self.link_text = text,
                    Err(e) => self.note = Some((e, true)),
                }
            }
            if ui.button("Connect").clicked() {
                go = true;
            }
        });
        if go {
            self.connect(ui.ctx());
        }
        if let Some((text, bad)) = &self.note {
            let color = if *bad {
                Color32::RED
            } else {
                ui.visuals().text_color()
            };
            ui.colored_label(color, text);
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut back = false;
        if let Some(running) = &mut self.running {
            back = session_screen(ui, running);
        } else {
            egui::CentralPanel::default().show(ui, |ui| self.first_screen(ui));
        }
        if back {
            self.running = None;
        }
    }
}

/// Draw a session. Returns `true` when the owner goes back to the first screen.
fn session_screen(ui: &mut egui::Ui, running: &mut Running) -> bool {
    let status = running.session.status();
    let mode = running.session.mode();
    let mut back = false;
    egui::Panel::top("session").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("Device {}", running.device)).monospace());
            ui.separator();
            ui.label(match mode {
                DesktopMode::View => "View only",
                DesktopMode::Control => "Control",
            });
            ui.separator();
            ui.label(match &status {
                Status::Connecting => "Connecting…",
                Status::Connected => "Connected",
                Status::Ended(_) => "Ended",
            });
            if !matches!(status, Status::Ended(_)) {
                picker(ui, running);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if matches!(status, Status::Ended(_)) {
                    back = ui.button("Back").clicked();
                } else if ui.button("Disconnect").clicked() {
                    running.session.disconnect();
                }
            });
        });
        if let Status::Ended(ended) = &status {
            ui.add(egui::Label::new(RichText::new(ended.message()).color(Color32::RED)).wrap());
        }
    });
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(Color32::BLACK))
        .show(ui, |ui| {
            update_texture(ui.ctx(), running);
            let Some(texture) = &running.texture else {
                ui.centered_and_justified(|ui| {
                    if status == Status::Connected {
                        ui.colored_label(Color32::GRAY, "Waiting for the screen…");
                    }
                });
                return;
            };
            let size = texture.resolution_vec2();
            let screen = [
                texture.resolution()[0] as u16,
                texture.resolution()[1] as u16,
            ];
            let area = ui.available_rect_before_wrap();
            let scale = (area.width() / size.x).min(area.height() / size.y);
            let rect = Rect::from_center_size(area.center(), size * scale);
            ui.painter().image(
                texture.id(),
                rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
            if mode.allows_input() && !matches!(status, Status::Ended(_)) {
                control(ui, rect, screen, running);
            } else {
                running.input.release_all(&running.session);
            }
        });
    back
}

/// The session and monitor pickers (ADR 0027, Decision 5). A pick is sent as `Select`; the
/// device answers with the new screen.
fn picker(ui: &mut egui::Ui, running: &mut Running) {
    let (targets, selected) = running.session.view(|v| (v.targets.clone(), v.selected));
    if targets.is_empty() {
        return;
    }
    ui.separator();
    let current = selected.and_then(|(s, _)| targets.iter().find(|t| t.session == s));
    let mut pick = None;
    egui::ComboBox::from_id_salt("session")
        .selected_text(current.map_or_else(|| "Session".to_owned(), target_label))
        .show_ui(ui, |ui| {
            for t in &targets {
                let on = current.is_some_and(|c| c.session == t.session);
                let first = t
                    .monitors
                    .iter()
                    .find(|m| m.primary)
                    .or_else(|| t.monitors.first());
                let clicked = ui.selectable_label(on, target_label(t)).clicked();
                if let (true, false, Some(m)) = (clicked, on, first) {
                    pick = Some((t.session, m.id));
                }
            }
        });
    if let Some(t) = current {
        let shown = selected.map(|(_, m)| m);
        let monitor = t.monitors.iter().find(|m| Some(m.id) == shown);
        egui::ComboBox::from_id_salt("monitor")
            .selected_text(monitor.map_or_else(|| "Monitor".to_owned(), monitor_label))
            .show_ui(ui, |ui| {
                for m in &t.monitors {
                    let on = Some(m.id) == shown;
                    if ui.selectable_label(on, monitor_label(m)).clicked() && !on {
                        pick = Some((t.session, m.id));
                    }
                }
            });
    }
    if let Some((session, monitor)) = pick {
        // Nothing stays pressed on the screen that is left.
        running.input.release_all(&running.session);
        running.session.select(session, monitor);
    }
}

/// Upload the screen to the texture when it changed.
fn update_texture(ctx: &egui::Context, running: &mut Running) {
    let seen = running.version;
    let image = running.session.view(|v| {
        if v.screen_version == seen {
            return None;
        }
        let screen = v.screen.as_ref()?;
        Some((
            v.screen_version,
            ColorImage::from_rgba_unmultiplied(
                [usize::from(screen.width()), usize::from(screen.height())],
                screen.rgba(),
            ),
        ))
    });
    let Some((version, image)) = image else {
        return;
    };
    running.version = version;
    match &mut running.texture {
        Some(t) => t.set(image, TextureOptions::LINEAR),
        None => {
            running.texture = Some(ctx.load_texture("screen", image, TextureOptions::LINEAR));
        }
    }
}

/// Input state of a control session: what is down on the device, so nothing stays stuck.
#[derive(Default)]
struct Input {
    last_pos: Option<(u16, u16)>,
    buttons: BTreeSet<u8>,
    keys: BTreeSet<u16>,
    wheel: Vec2,
    focused_once: bool,
}

fn button_of(b: PointerButton) -> Option<(Button, u8)> {
    match b {
        PointerButton::Primary => Some((Button::Left, 0)),
        PointerButton::Secondary => Some((Button::Right, 1)),
        PointerButton::Middle => Some((Button::Middle, 2)),
        _ => None,
    }
}

fn button_from(id: u8) -> Button {
    match id {
        0 => Button::Left,
        1 => Button::Right,
        _ => Button::Middle,
    }
}

impl Input {
    fn key(&mut self, s: &Session, code: u16, down: bool) {
        if down {
            if self.keys.insert(code) {
                s.send(ToAgent::Key { code, down: true });
            }
        } else {
            // Some presses never reach egui (Ctrl+V without a clipboard): press before the release.
            if !self.keys.remove(&code) {
                s.send(ToAgent::Key { code, down: true });
            }
            s.send(ToAgent::Key { code, down: false });
        }
    }

    /// Let go of every key and button the device thinks is down.
    fn release_all(&mut self, s: &Session) {
        for code in std::mem::take(&mut self.keys) {
            s.send(ToAgent::Key { code, down: false });
        }
        for id in std::mem::take(&mut self.buttons) {
            s.send(ToAgent::Button {
                button: button_from(id),
                down: false,
            });
        }
    }

    fn move_to(&mut self, s: &Session, pos: (u16, u16)) {
        if self.last_pos != Some(pos) {
            self.last_pos = Some(pos);
            s.send(ToAgent::MouseMove { x: pos.0, y: pos.1 });
        }
    }
}

/// Map the window's input to the device. `rect` is where the screen is drawn.
fn control(ui: &mut egui::Ui, rect: Rect, screen: [u16; 2], running: &mut Running) {
    let response = ui.interact(rect, ui.scope_id().with("screen"), Sense::click_and_drag());
    if response.clicked() || !running.input.focused_once {
        response.request_focus();
        running.input.focused_once = true;
    }
    let focused = response.has_focus();
    if focused {
        // Tab, arrows and Escape go to the device, not to egui's focus moves.
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                response.id,
                EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            );
        });
    }
    let to_device = |p: Pos2| -> (u16, u16) {
        let fx = ((p.x - rect.min.x) / rect.width()).clamp(0.0, 1.0);
        let fy = ((p.y - rect.min.y) / rect.height()).clamp(0.0, 1.0);
        let x = (fx * f32::from(screen[0])).min(f32::from(screen[0]) - 1.0);
        let y = (fy * f32::from(screen[1])).min(f32::from(screen[1]) - 1.0);
        (x as u16, y as u16)
    };
    let (events, window_focused) = ui.input(|i| (i.events.clone(), i.viewport().focused));
    let s = &running.session;
    let input = &mut running.input;
    for event in events {
        match event {
            Event::PointerMoved(p) if rect.contains(p) || !input.buttons.is_empty() => {
                input.move_to(s, to_device(p));
            }
            Event::PointerButton {
                pos,
                button,
                pressed,
                ..
            } => {
                let Some((button, id)) = button_of(button) else {
                    continue;
                };
                if pressed && rect.contains(pos) {
                    input.move_to(s, to_device(pos));
                    if input.buttons.insert(id) {
                        s.send(ToAgent::Button { button, down: true });
                    }
                } else if !pressed && input.buttons.remove(&id) {
                    input.move_to(s, to_device(pos));
                    s.send(ToAgent::Button {
                        button,
                        down: false,
                    });
                }
            }
            Event::MouseWheel { unit, delta, .. } if response.hovered() => {
                // Notches; positive dy turns the wheel away from the person (content moves down),
                // the same sign as egui.
                let notches = match unit {
                    MouseWheelUnit::Line => delta,
                    MouseWheelUnit::Point => delta / POINTS_PER_NOTCH,
                    MouseWheelUnit::Page => delta * 3.0,
                };
                input.wheel += notches;
                let (dx, dy) = (input.wheel.x.trunc(), input.wheel.y.trunc());
                if dx != 0.0 || dy != 0.0 {
                    input.wheel -= Vec2::new(dx, dy);
                    s.send(ToAgent::Wheel {
                        dx: dx as i16,
                        dy: dy as i16,
                    });
                }
            }
            Event::Key {
                key,
                physical_key,
                pressed,
                repeat,
                ..
            } if focused => {
                // The device repeats a held key itself.
                if repeat {
                    continue;
                }
                if let Some(code) = hid_usage(physical_key.unwrap_or(key)) {
                    input.key(s, code, pressed);
                }
            }
            // egui turns Ctrl+C, Ctrl+X and Ctrl+V into these; the release comes as a key event.
            Event::Copy | Event::Cut | Event::Paste(_) if focused => {
                let key = match event {
                    Event::Copy => Key::C,
                    Event::Cut => Key::X,
                    _ => Key::V,
                };
                if let Some(code) = hid_usage(key) {
                    input.key(s, code, true);
                }
            }
            _ => {}
        }
    }
    if !focused || window_focused == Some(false) {
        input.release_all(s);
    }
}
