//! `devicemesh-view`: the viewer window (ADR 0026, Decision 3).
//!
//! First screen: the add code for `/viewer add` with its fingerprint, a field for the link from
//! the bot, and the pinned bot key with Forget. Confirm screen: every link, pasted or from the
//! OS, shows the device name and the mode and dials only after Connect; the first link from a bot
//! also shows its bot key to compare with `/viewer` (threat T31). On macOS a link comes as an
//! Apple Event, also to a viewer that is already running (`devicemesh-macurl`). Session screen:
//! the remote screen scaled to the window, the mode, pickers for the session and the monitor, and
//! Disconnect; a bar under them shows a note, such as why a link refused during the session did
//! nothing, until the owner dismisses it.
//! In `control` mode the pointer, the buttons, the wheel and the keys go to the device.
//!
//! Usage: `devicemesh-view [--config DIR] [LINK]`.

#![cfg_attr(windows, windows_subsystem = "windows")]

mod clipboard;

use devicemesh_protocol::{Button, DesktopMode, SigningKey, ToAgent, fingerprint};
use devicemesh_view::config::{
    AddCode, add_code, default_dir, forget_controller, load_or_create, pinned_controller,
};
use devicemesh_view::keymap::hid_usage;
use devicemesh_view::note::{self, Note};
use devicemesh_view::session::{Session, Status, monitor_label, target_label};
use devicemesh_view::trust::{Checked, check_link, confirm, now_ms, shown_name};
use eframe::egui::{
    self, Color32, ColorImage, Event, EventFilter, Key, MouseWheelUnit, PointerButton, Pos2, Rect,
    RichText, Sense, TextureHandle, TextureOptions, Vec2,
};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, OnceLock, mpsc};

/// Wheel points that make one notch, for touchpads that report points.
const POINTS_PER_NOTCH: f32 = 50.0;

/// The DeviceMesh icon (docs/BRANDING.md) for the title bar, the taskbar and the Dock.
const ICON_PNG: &[u8] = include_bytes!("../../../assets/brand/devicemesh-256.png");

/// The window icon, decoded with eframe's own PNG reader. `None` keeps eframe's default.
fn icon() -> Option<egui::IconData> {
    eframe::icon_data::from_png_bytes(ICON_PNG).ok()
}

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
    // Older macOS adds `-psn_…` when it starts an app from the Finder.
    let link = args.into_iter().find(|a| !a.starts_with("-psn_"));
    let repaint: Arc<OnceLock<egui::Context>> = Arc::default();
    let os_links = os_links(repaint.clone());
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
    let config_dir = dir.clone();
    if let Ok(key) = &key {
        // The add code is public. On a terminal it is easy to copy from here too.
        let add = add_code(key);
        println!("Add code: /viewer add {}", add.code);
        println!("Fingerprint: {}", add.fingerprint);
    }
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("DeviceMesh viewer")
        .with_inner_size([960.0, 640.0]);
    if let Some(icon) = icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: devicemesh_view::renderer(),
        ..Default::default()
    };
    let result = eframe::run_native(
        "devicemesh-view",
        options,
        Box::new(move |cc| {
            let _ = repaint.set(cc.egui_ctx.clone());
            let mut app = App::new(rt, key, config_dir, os_links);
            // A link from the OS never dials by itself: it opens the confirm screen (T31).
            if let Some(link) = link {
                app.link_text = link;
                app.open_link();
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

/// Links that the OS hands to the running viewer. On macOS they come as Apple Events, also to a
/// viewer that is already open; elsewhere the OS starts a viewer with the link in `argv`.
fn os_links(repaint: Arc<OnceLock<egui::Context>>) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    #[cfg(target_os = "macos")]
    devicemesh_macurl::install(move |link| {
        // Not the link itself: it is a grant. The release install test looks for this line.
        eprintln!("devicemesh-view: a link from macOS");
        let _ = tx.send(link);
        if let Some(ctx) = repaint.get() {
            ctx.request_repaint();
        }
    });
    #[cfg(not(target_os = "macos"))]
    drop((tx, repaint));
    rx
}

struct App {
    rt: tokio::runtime::Runtime,
    /// The viewer key, or why it could not be read.
    key: Result<(SigningKey, AddCode), String>,
    link_text: String,
    /// A sentence for the owner: under the link field, or in the bar of the session screen.
    note: Option<Note>,
    /// The config directory, with the pinned bot key.
    dir: PathBuf,
    /// A checked link on the confirm screen, waiting for Connect.
    pending: Option<Checked>,
    running: Option<Running>,
    /// Links from the OS while the viewer runs.
    os_links: mpsc::Receiver<String>,
}

struct Running {
    session: Session,
    device: String,
    texture: Option<TextureHandle>,
    version: u64,
    input: Input,
}

impl App {
    fn new(
        rt: tokio::runtime::Runtime,
        key: Result<SigningKey, String>,
        dir: PathBuf,
        os_links: mpsc::Receiver<String>,
    ) -> Self {
        Self {
            rt,
            key: key.map(|k| {
                let add = add_code(&k);
                (k, add)
            }),
            link_text: String::new(),
            note: None,
            dir,
            pending: None,
            running: None,
            os_links,
        }
    }

    /// A link from the OS while the viewer runs: the same confirm screen, also over a session.
    fn open_os_link(&mut self, link: String, ctx: &egui::Context) {
        if let Some(running) = &mut self.running {
            // Nothing stays pressed on the device while the confirm screen is shown.
            running.input.release_all(&running.session);
        }
        self.link_text = link;
        self.open_link();
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    /// Check the link and show the confirm screen. Nothing is dialed here.
    fn open_link(&mut self) {
        match check_link(&self.dir, &self.link_text, now_ms()) {
            Ok(checked) => {
                self.note = None;
                self.pending = Some(checked);
            }
            Err(e) => self.note = Some(Note::error(e)),
        }
    }

    /// The owner pressed Connect on the confirm screen: check again, pin on first use, dial.
    fn connect(&mut self, ctx: &egui::Context) {
        let Some(checked) = self.pending.take() else {
            return;
        };
        let Ok((key, _)) = &self.key else {
            return;
        };
        if let Err(e) = confirm(&self.dir, &checked, now_ms()) {
            self.note = Some(Note::error(e));
            return;
        }
        let link = &checked.link.link;
        let repaint = ctx.clone();
        let session = Session::start(self.rt.handle(), key, link, move || {
            repaint.request_repaint();
        });
        self.note = None;
        self.running = Some(Running {
            session,
            device: format!("{} ({})", shown_name(&link.name), link.device_id),
            texture: None,
            version: 0,
            input: Input::default(),
        });
    }

    /// Name the device and the mode before any dial (T31). On the first link from a bot, show its
    /// key to compare with the bot's `/viewer` answer.
    fn confirm_screen(&mut self, ui: &mut egui::Ui) {
        let Some(checked) = &self.pending else {
            return;
        };
        let link = &checked.link.link;
        ui.heading(format!("Connect to {}?", shown_name(&link.name)));
        ui.add_space(8.0);
        ui.label(RichText::new(format!("Device ID: {}", link.device_id)).monospace());
        ui.label(match link.mode {
            DesktopMode::View => "Mode: view only. You see the screen of this device.",
            DesktopMode::Control => {
                "Mode: control. Your mouse and keyboard go to this device, also what you type."
            }
        });
        let minutes = link.expires_at.saturating_sub(now_ms()).div_ceil(60_000);
        ui.label(format!("The link works for about {minutes} more minutes."));
        if let Some(running) = &self.running {
            ui.label(format!("Connect ends the session with {}.", running.device));
        }
        ui.add_space(12.0);
        let bot_key = checked.bot_key();
        let yes = if checked.first_use {
            ui.label(
                RichText::new(format!("Bot key: {bot_key}"))
                    .monospace()
                    .strong(),
            );
            ui.add(
                egui::Label::new(
                    "This is the first link this viewer opens. Send /viewer to your DeviceMesh \
                     bot and compare this bot key with the one it shows. Press Trust and connect \
                     only if they are the same: a link made by someone else would show you their \
                     computer and send them what you type. The viewer then remembers this bot \
                     key and opens only links that it signed.",
                )
                .wrap(),
            );
            "Trust and connect"
        } else {
            ui.label(format!("Signed by your bot (bot key {bot_key})."));
            "Connect"
        };
        ui.add_space(12.0);
        let (mut go, mut cancel) = (false, false);
        ui.horizontal(|ui| {
            go = ui.button(yes).clicked();
            cancel = ui.button("Cancel").clicked();
        });
        if go {
            self.connect(ui.ctx());
        } else if cancel {
            self.pending = None;
            self.note = Some(Note::info("Cancelled. Nothing was dialed."));
        }
    }

    /// The pinned bot key and Forget, for a controller key change (ADR 0019).
    fn bot_key_row(&mut self, ui: &mut egui::Ui) {
        match pinned_controller(&self.dir) {
            Ok(Some(key)) => {
                ui.horizontal(|ui| {
                    ui.label(format!(
                        "Bot key: {}. Links signed by another key are refused.",
                        fingerprint(&key)
                    ));
                    if ui.button("Forget bot key").clicked() {
                        self.note = Some(note::of_result(
                            forget_controller(&self.dir),
                            "Forgotten. The next link shows its bot key to compare.",
                        ));
                    }
                });
            }
            Ok(None) => {
                ui.label(
                    "No bot key yet: the first link shows the bot key, to compare with /viewer.",
                );
            }
            Err(e) => {
                ui.colored_label(Color32::RED, e);
            }
        }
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
                self.note = Some(note::of_result(clipboard::copy(&command), "Copied."));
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
                    Err(e) => self.note = Some(Note::error(e)),
                }
            }
            if ui.button("Open link").clicked() {
                go = true;
            }
        });
        if go {
            self.open_link();
        }
        self.bot_key_row(ui);
        if let Some(note) = &self.note {
            note_label(ui, note);
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        while let Ok(link) = self.os_links.try_recv() {
            self.open_os_link(link, ui.ctx());
        }
        let mut back = false;
        if self.pending.is_some() {
            egui::CentralPanel::default().show(ui, |ui| {
                self.confirm_screen(ui);
                if let Some(note) = &self.note {
                    note_label(ui, note);
                }
            });
        } else if let Some(running) = &mut self.running {
            back = session_screen(ui, running, &mut self.note);
        } else {
            egui::CentralPanel::default().show(ui, |ui| self.first_screen(ui));
        }
        if back {
            self.running = None;
        }
    }
}

/// A note in red for an error, else in the text color. It wraps.
fn note_label(ui: &mut egui::Ui, note: &Note) {
    let color = if note.error {
        Color32::RED
    } else {
        ui.visuals().text_color()
    };
    ui.add(egui::Label::new(RichText::new(&note.text).color(color)).wrap());
}

/// Draw a session. Returns `true` when the owner goes back to the first screen.
///
/// A note, for example why a link from the OS was refused during the session, shows in a bar under
/// the toolbar until the owner dismisses it. The bar is part of the top panel, so the screen is
/// drawn in the space below it and the pointer maps to the device as before.
fn session_screen(ui: &mut egui::Ui, running: &mut Running, note: &mut Option<Note>) -> bool {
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
        if let Some(shown) = note.as_ref() {
            ui.separator();
            let mut dismiss = false;
            ui.horizontal(|ui| {
                dismiss = ui.small_button("Dismiss").clicked();
                note_label(ui, shown);
            });
            if dismiss {
                *note = None;
                // The click took the keyboard from the screen: give it back.
                running.input.focused_once = false;
            }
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use devicemesh_protocol::{DeviceId, GRANT_TTL_MS, Uuid, ViewerLink};
    use devicemesh_view::config::pin_controller;

    fn temp_dir() -> PathBuf {
        std::env::temp_dir().join(format!(
            "dm-view-note-{}-{}",
            std::process::id(),
            Uuid::new_v4()
        ))
    }

    fn app(dir: &std::path::Path) -> App {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let (_tx, rx) = mpsc::channel();
        App::new(rt, Err("no key in this test".into()), dir.to_owned(), rx)
    }

    fn url(signer: &SigningKey, expires_at: u64) -> String {
        ViewerLink {
            device_id: DeviceId(Uuid::from_u128(1)),
            device_key: SigningKey::from_bytes(&[2; 32]).verifying_key(),
            session_id: Uuid::from_u128(3),
            mode: DesktopMode::Control,
            addrs: vec!["127.0.0.1:47100".parse().unwrap()],
            relay: None,
            name: "OFFICE-PC".into(),
            expires_at,
        }
        .sign(signer)
        .to_url()
    }

    #[test]
    fn the_window_icon_is_the_brand_icon() {
        let icon = icon().unwrap();
        assert_eq!((icon.width, icon.height), (256, 256));
        assert_eq!(icon.rgba.len(), 256 * 256 * 4);
        // Not blank: the corners are transparent, the center is drawn.
        assert!(icon.rgba.chunks(4).any(|p| p[3] == 0));
        assert!(icon.rgba.chunks(4).any(|p| p[3] == 255));
    }

    #[test]
    fn a_refused_link_from_the_os_leaves_a_note_and_dials_nothing() {
        let dir = temp_dir();
        let bot = SigningKey::from_bytes(&[4; 32]);
        pin_controller(&dir, &bot.verifying_key(), now_ms()).unwrap();
        let good = url(&bot, now_ms() + GRANT_TTL_MS);
        let refused = [
            (
                good.replace("a=127.0.0.1:47100", "a=203.0.113.9:47100"),
                "signature does not hold",
            ),
            (
                url(&SigningKey::from_bytes(&[7; 32]), now_ms() + GRANT_TTL_MS),
                "not made by your DeviceMesh bot",
            ),
            (url(&bot, now_ms() - 2 * GRANT_TTL_MS), "expired"),
        ];
        let ctx = egui::Context::default();
        let mut app = app(&dir);
        for (link, why) in refused {
            app.open_os_link(link, &ctx);
            assert!(app.pending.is_none());
            let note = app.note.clone().unwrap();
            assert!(note.error, "{note:?}");
            assert!(note.text.contains(why), "{note:?}");
            assert!(note.text.contains("Nothing was dialed"), "{note:?}");
        }
        // A good link replaces the old note with the confirm screen.
        app.open_os_link(good, &ctx);
        assert!(app.note.is_none());
        assert!(app.pending.is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
