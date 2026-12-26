//! The real consent dialog and indicator: small always-on-top windows drawn with egui (`eframe`,
//! the same stack as the viewer; no system package at build time). Linux and macOS draw with
//! OpenGL through `glow`, Windows with `wgpu` on Direct3D 12, so a PC without a GPU draws on the
//! CPU everywhere ([`renderer`]).
//!
//! All windows of a process share one event loop, and on macOS it must run on the main thread.
//! So the helper runs [`UiLoop::run`] on its main thread and the agent connection on another
//! thread. Each dialog or indicator is one `eframe::run_native` call; eframe keeps the event
//! loop between calls. Jobs run one after the other.
//!
//! The dialog: the question, a countdown, Deny and Allow. Closing it is Deny. At the deadline it
//! closes without an answer, so the stream reports `NotAnswered`.
//! The indicator: who and which mode, and Stop. Closing it is Stop. It cannot be minimized.
//! There is no tray or menu bar icon and no screen-edge border yet (ADR 0026, Plan step 4).

use crate::consent::{
    ASK_WAIT, Answer, AnswerFuture, ConsentDialog, Indicator, ShowFuture, Showing, indicator_text,
    question,
};
use crate::log;
use devicemesh_protocol::DesktopMode;
use eframe::egui;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use tokio::sync::oneshot::error::TryRecvError;

/// How often an open window checks whether the stream still wants it.
const POLL: Duration = Duration::from_millis(200);

/// The DeviceMesh icon (docs/BRANDING.md) for the title bar, the taskbar and the Dock.
const ICON_PNG: &[u8] = include_bytes!("../../../assets/brand/devicemesh-256.png");

/// The window icon, decoded with eframe's own PNG reader. `None` keeps eframe's default.
fn icon() -> Option<egui::IconData> {
    eframe::icon_data::from_png_bytes(ICON_PNG).ok()
}

enum Job {
    Ask {
        /// The question in the dialog's heading, and the window title.
        text: String,
        title: &'static str,
        deadline: Instant,
        answer: oneshot::Sender<Result<Answer, String>>,
    },
    /// A short note with OK that closes by itself at `until`.
    Notice { text: String, until: Instant },
    Indicate {
        mode: DesktopMode,
        shown: oneshot::Sender<()>,
        stop: oneshot::Sender<()>,
        hide: oneshot::Receiver<()>,
    },
}

/// The handle the streams use; it sends jobs to the window thread.
#[derive(Clone)]
pub struct Windows {
    tx: mpsc::Sender<Job>,
}

/// The window thread's side. Run it on the main thread.
pub struct UiLoop {
    rx: mpsc::Receiver<Job>,
}

/// A handle for the streams and the loop for the main thread.
pub fn windows() -> (Windows, UiLoop) {
    let (tx, rx) = mpsc::channel();
    (Windows { tx }, UiLoop { rx })
}

impl ConsentDialog for Windows {
    fn ask(&self, mode: DesktopMode) -> AnswerFuture {
        self.job(
            question(mode).to_owned(),
            "DeviceMesh: remote desktop request",
        )
    }

    fn ask_text(&self, text: String) -> AnswerFuture {
        self.job(text, "DeviceMesh: a file from the owner")
    }

    fn notify(&self, text: String) {
        let job = Job::Notice {
            text,
            until: Instant::now() + NOTICE_TIME,
        };
        if self.tx.send(job).is_err() {
            log("notice: the window thread is gone");
        }
    }
}

/// A notice closes by itself after this.
const NOTICE_TIME: Duration = Duration::from_secs(15);

impl Windows {
    fn job(&self, text: String, title: &'static str) -> AnswerFuture {
        let (tx, rx) = oneshot::channel();
        let job = Job::Ask {
            text,
            title,
            deadline: Instant::now() + ASK_WAIT,
            answer: tx,
        };
        let sent = self.tx.send(job).is_ok();
        Box::pin(async move {
            if !sent {
                return Err("the window thread is gone".into());
            }
            rx.await
                .unwrap_or_else(|_| Err("the dialog closed without an answer".into()))
        })
    }
}

impl Indicator for Windows {
    fn show(&self, mode: DesktopMode) -> ShowFuture {
        let (shown_tx, shown_rx) = oneshot::channel();
        let (stop_tx, stop_rx) = oneshot::channel();
        let (hide_tx, hide_rx) = oneshot::channel::<()>();
        let job = Job::Indicate {
            mode,
            shown: shown_tx,
            stop: stop_tx,
            hide: hide_rx,
        };
        let sent = self.tx.send(job).is_ok();
        Box::pin(async move {
            if !sent {
                return Err("the window thread is gone".into());
            }
            shown_rx
                .await
                .map_err(|_| "the indicator window did not open".to_owned())?;
            Ok(Showing::new(stop_rx, Box::new(hide_tx)))
        })
    }
}

impl UiLoop {
    /// Show dialogs and indicators until every [`Windows`] handle is gone.
    pub fn run(self) {
        let mut next: Option<Job> = None;
        loop {
            let job = match next.take() {
                Some(job) => job,
                None => match self.rx.recv() {
                    Ok(job) => job,
                    Err(_) => break,
                },
            };
            let result = match job {
                // The stream stopped waiting while the job was queued.
                Job::Ask { answer, .. } if answer.is_closed() => continue,
                Job::Ask {
                    text,
                    title,
                    deadline,
                    answer,
                } => {
                    let app = Dialog {
                        text,
                        deadline,
                        answer: Some(answer),
                    };
                    open(options([440.0, 170.0], title, true), Box::new(app))
                }
                Job::Notice { text, until } => open(
                    options([440.0, 120.0], "DeviceMesh: a file from the owner", true),
                    Box::new(Notice { text, until }),
                ),
                Job::Indicate {
                    mode,
                    shown,
                    stop,
                    mut hide,
                } => {
                    if matches!(hide.try_recv(), Err(TryRecvError::Closed)) {
                        continue;
                    }
                    let app = Panel {
                        mode,
                        shown: Some(shown),
                        stop: Some(stop),
                        hide,
                    };
                    open(
                        options([520.0, 64.0], "DeviceMesh: remote session", false),
                        Box::new(app),
                    )
                }
            };
            // The job's channels are dropped with the app: the stream sees that the window
            // did not open and ends without a frame.
            if let Err(e) = result {
                log(&format!("window: {e}"));
            }
            // macOS closes a window only when its event loop runs again. While the thread
            // waits for the next job, the last window would stay on the screen and hang
            // (seen with the note after 5 files). So with no job waiting, the loop runs once
            // more with a 1-pixel window that closes at once.
            if cfg!(target_os = "macos") {
                match self.rx.try_recv() {
                    Ok(job) => next = Some(job),
                    Err(_) => {
                        if let Err(e) = open(flush_options(), Box::new(Flush)) {
                            log(&format!("window: {e}"));
                        }
                    }
                }
            }
        }
    }
}

/// A transparent 1-pixel window that closes on its first frame: running it lets macOS finish
/// closing the window before it.
struct Flush;

impl eframe::App for Flush {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

fn flush_options() -> eframe::NativeOptions {
    let viewport = egui::ViewportBuilder::default()
        .with_title("DeviceMesh")
        .with_inner_size([1.0, 1.0])
        .with_position([0.0, 0.0])
        .with_decorations(false)
        .with_transparent(true)
        .with_mouse_passthrough(true)
        .with_taskbar(false)
        .with_active(false);
    eframe::NativeOptions {
        viewport,
        renderer: renderer(),
        event_loop_builder: accessory(),
        ..Default::default()
    }
}

/// macOS: run as an accessory app, so the helper puts no icon in the Dock while a window shows
/// and none stays there after. Used when the event loop is made, at the first window.
fn accessory() -> Option<eframe::EventLoopBuilderHook> {
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        Some(Box::new(|builder| {
            builder.with_activation_policy(ActivationPolicy::Accessory);
        }))
    }
    #[cfg(not(target_os = "macos"))]
    None
}

/// Run one window until it closes. A missing OS library makes winit panic (for example
/// `libxkbcommon-x11` on Linux); that fails this window, not the helper.
fn open(options: eframe::NativeOptions, app: Box<dyn eframe::App>) -> Result<(), String> {
    let run = std::panic::AssertUnwindSafe(move || {
        eframe::run_native("devicemesh-desktop", options, Box::new(|_| Ok(app)))
    });
    match std::panic::catch_unwind(run) {
        Ok(result) => result.map_err(|e| e.to_string()),
        Err(_) => Err("the window system failed (see the message above)".into()),
    }
}

fn options(size: [f32; 2], title: &str, centered: bool) -> eframe::NativeOptions {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(size)
        .with_resizable(false)
        .with_minimize_button(false)
        .with_maximize_button(false)
        .with_always_on_top()
        .with_active(true);
    if let Some(icon) = icon() {
        viewport = viewport.with_icon(icon);
    }
    eframe::NativeOptions {
        viewport,
        centered,
        renderer: renderer(),
        event_loop_builder: accessory(),
        ..Default::default()
    }
}

/// Windows: wgpu on Direct3D 12, which uses WARP (the CPU) when there is no GPU driver; Windows
/// then offers only OpenGL 1.1 and glow needs 2.0. Elsewhere glow: Mesa's llvmpipe on Linux and
/// macOS draw OpenGL without a GPU too.
fn renderer() -> eframe::Renderer {
    #[cfg(windows)]
    return eframe::Renderer::Wgpu;
    #[cfg(not(windows))]
    return eframe::Renderer::Glow;
}

/// Open a window like the consent dialog, draw `frames` frames and close it: whether this PC can
/// show the helper's windows at all (CI runs it on Windows runners, which have no GPU). Returns
/// the frames drawn. Call it on the main thread.
pub fn check_window(frames: u32) -> Result<u32, String> {
    let drawn = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let app = Check {
        frames,
        drawn: drawn.clone(),
    };
    open(
        options([440.0, 170.0], "DeviceMesh: window check", true),
        Box::new(app),
    )?;
    Ok(drawn.load(std::sync::atomic::Ordering::Relaxed))
}

struct Check {
    frames: u32,
    drawn: std::sync::Arc<std::sync::atomic::AtomicU32>,
}

impl eframe::App for Check {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        ui.label("DeviceMesh window check");
        let n = self
            .drawn
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        if n >= self.frames {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            ui.ctx().request_repaint();
        }
    }
}

/// What the dialog does after a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DialogStep {
    Wait,
    Answer(Answer),
    /// Close without an answer: the stream stopped waiting, or the time is up.
    Close,
}

fn dialog_step(
    now: Instant,
    deadline: Instant,
    cancelled: bool,
    clicked: Option<Answer>,
    close_requested: bool,
) -> DialogStep {
    if cancelled {
        return DialogStep::Close;
    }
    if let Some(answer) = clicked {
        return DialogStep::Answer(answer);
    }
    if close_requested {
        return DialogStep::Answer(Answer::Deny);
    }
    // At the deadline the stream answers `NotAnswered` itself; the dialog only closes.
    if now >= deadline {
        return DialogStep::Close;
    }
    DialogStep::Wait
}

/// Whole seconds left, rounded up, for the countdown.
fn seconds_left(now: Instant, deadline: Instant) -> u64 {
    let left = deadline.saturating_duration_since(now);
    left.as_secs() + u64::from(left.subsec_nanos() > 0)
}

/// What the indicator does after a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PanelStep {
    Keep,
    /// The person pressed Stop or closed the window.
    Stop,
    /// The stream ended.
    Close,
}

fn panel_step(hidden: bool, stop_clicked: bool, close_requested: bool) -> PanelStep {
    if hidden {
        PanelStep::Close
    } else if stop_clicked || close_requested {
        PanelStep::Stop
    } else {
        PanelStep::Keep
    }
}

struct Dialog {
    text: String,
    deadline: Instant,
    answer: Option<oneshot::Sender<Result<Answer, String>>>,
}

impl eframe::App for Dialog {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let now = Instant::now();
        let mut clicked = None;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(8.0);
                ui.heading(self.text.as_str());
                ui.add_space(4.0);
                ui.label(format!(
                    "Denied in {} s if nobody answers.",
                    seconds_left(now, self.deadline)
                ));
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.add_space((ui.available_width() / 2.0 - 130.0).max(0.0));
                    if ui
                        .add_sized([120.0, 32.0], egui::Button::new("Deny"))
                        .clicked()
                    {
                        clicked = Some(Answer::Deny);
                    }
                    ui.add_space(12.0);
                    if ui
                        .add_sized([120.0, 32.0], egui::Button::new("Allow"))
                        .clicked()
                    {
                        clicked = Some(Answer::Allow);
                    }
                });
            });
        });
        let cancelled = self.answer.as_ref().is_none_or(|a| a.is_closed());
        let close_requested = ctx.input(|i| i.viewport().close_requested());
        match dialog_step(now, self.deadline, cancelled, clicked, close_requested) {
            DialogStep::Wait => ctx.request_repaint_after(POLL),
            DialogStep::Answer(answer) => {
                if let Some(tx) = self.answer.take() {
                    let _ = tx.send(Ok(answer));
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            DialogStep::Close => {
                self.answer = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }
}

struct Notice {
    text: String,
    until: Instant,
}

impl eframe::App for Notice {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let mut ok = false;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(8.0);
                ui.label(egui::RichText::new(self.text.as_str()).strong());
                ui.add_space(12.0);
                ok = ui
                    .add_sized([120.0, 32.0], egui::Button::new("OK"))
                    .clicked();
            });
        });
        if ok || Instant::now() >= self.until {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            ctx.request_repaint_after(POLL);
        }
    }
}

struct Panel {
    mode: DesktopMode,
    shown: Option<oneshot::Sender<()>>,
    stop: Option<oneshot::Sender<()>>,
    hide: oneshot::Receiver<()>,
}

impl eframe::App for Panel {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if let Some(shown) = self.shown.take() {
            let _ = shown.send(());
        }
        let mut stop_clicked = false;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.label(egui::RichText::new(indicator_text(self.mode)).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    stop_clicked = ui
                        .add_sized([80.0, 28.0], egui::Button::new("Stop"))
                        .on_hover_text("End the remote session now")
                        .clicked();
                });
            });
        });
        // A value is never sent on `hide`: dropping it (the stream ended) hides the panel.
        let hidden = !matches!(self.hide.try_recv(), Err(TryRecvError::Empty));
        let close_requested = ctx.input(|i| i.viewport().close_requested());
        match panel_step(hidden, stop_clicked, close_requested) {
            PanelStep::Keep => ctx.request_repaint_after(POLL),
            PanelStep::Stop => {
                if let Some(stop) = self.stop.take() {
                    let _ = stop.send(());
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            PanelStep::Close => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        }
    }
}

/// The "Send with DeviceMesh" window ([`crate::send`]). Returns when it closes.
pub fn send_window(
    view: crate::send::Shared,
    picks: tokio::sync::mpsc::UnboundedSender<crate::send::Pick>,
) {
    let app = SendApp {
        view,
        picks,
        chosen: None,
    };
    if let Err(e) = open(
        options([460.0, 360.0], "Send with DeviceMesh", true),
        Box::new(app),
    ) {
        log(&format!("send window: {e}"));
    }
}

struct SendApp {
    view: crate::send::Shared,
    picks: tokio::sync::mpsc::UnboundedSender<crate::send::Pick>,
    chosen: Option<devicemesh_protocol::DeviceId>,
}

impl eframe::App for SendApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        use crate::send::{Pick, View, size_text};
        let ctx = ui.ctx().clone();
        let view = self.view.lock().map(|v| v.clone()).unwrap_or(View::Quit);
        let mut close = false;
        egui::CentralPanel::default().show(ui, |ui| match &view {
            View::Connecting => {
                ui.add_space(8.0);
                ui.label("Asking for your devices…");
                ui.spinner();
            }
            View::Picking {
                items,
                skipped,
                devices,
            } => {
                let total: u64 = items.iter().map(|i| i.size).sum();
                ui.heading(match items.len() {
                    1 => format!("1 file, {}", size_text(total)),
                    n => format!("{n} files, {}", size_text(total)),
                });
                egui::ScrollArea::vertical()
                    .id_salt("files")
                    .max_height(90.0)
                    .show(ui, |ui| {
                        for i in items {
                            ui.label(format!("{} · {}", i.name, size_text(i.size)));
                        }
                        for s in skipped {
                            ui.weak(s.as_str());
                        }
                    });
                ui.separator();
                if devices.is_empty() {
                    ui.label(
                        "No other device can take files now. It needs DeviceMesh 1.1.18 or \
                         newer with remote desktop on.",
                    );
                    ui.add_space(8.0);
                    close = ui.button("Close").clicked();
                } else {
                    ui.label("Send to:");
                    egui::ScrollArea::vertical()
                        .id_salt("devices")
                        .max_height(120.0)
                        .show(ui, |ui| {
                            for d in devices {
                                let text = if d.os.is_empty() {
                                    d.name.clone()
                                } else {
                                    format!("{} · {}", d.name, d.os)
                                };
                                ui.radio_value(&mut self.chosen, Some(d.id), text);
                            }
                        });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add_sized([120.0, 32.0], egui::Button::new("Cancel"))
                            .clicked()
                        {
                            close = true;
                        }
                        let send = ui.add_enabled(
                            self.chosen.is_some(),
                            egui::Button::new("Send").min_size(egui::vec2(120.0, 32.0)),
                        );
                        if send.clicked()
                            && let Some(id) = self.chosen
                        {
                            let _ = self.picks.send(Pick::Send(id));
                        }
                    });
                }
            }
            View::Sending {
                index,
                count,
                name,
                sent,
                size,
            } => {
                ui.heading(format!("{} / {count}: {name}", index + 1));
                let p = if *size == 0 {
                    1.0
                } else {
                    *sent as f32 / *size as f32
                };
                ui.add(egui::ProgressBar::new(p).show_percentage());
                ui.label(format!("{} of {}", size_text(*sent), size_text(*size)));
                ui.add_space(8.0);
                close = ui.button("Stop").clicked();
            }
            View::Done(lines) => {
                ui.heading("Done");
                egui::ScrollArea::vertical()
                    .max_height(240.0)
                    .show(ui, |ui| {
                        for l in lines {
                            ui.label(l.as_str());
                        }
                    });
                ui.add_space(8.0);
                close = ui.button("Close").clicked();
            }
            View::Error(why) => {
                ui.heading("Not sent");
                ui.label(why.as_str());
                ui.add_space(8.0);
                close = ui.button("Close").clicked();
            }
            View::Quit => close = true,
        });
        if close || ctx.input(|i| i.viewport().close_requested()) {
            let _ = self.picks.send(Pick::Cancel);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            ctx.request_repaint_after(POLL);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn the_dialog_answers_once_and_closes_without_an_answer_at_the_deadline() {
        let t0 = Instant::now();
        let deadline = t0 + ASK_WAIT;
        assert_eq!(
            dialog_step(t0, deadline, false, None, false),
            DialogStep::Wait
        );
        assert_eq!(
            dialog_step(t0, deadline, false, Some(Answer::Allow), false),
            DialogStep::Answer(Answer::Allow)
        );
        assert_eq!(
            dialog_step(t0, deadline, false, Some(Answer::Deny), false),
            DialogStep::Answer(Answer::Deny)
        );
        // Closing the window is Deny.
        assert_eq!(
            dialog_step(t0, deadline, false, None, true),
            DialogStep::Answer(Answer::Deny)
        );
        // At the deadline the dialog closes; the stream reports that nobody answered.
        assert_eq!(
            dialog_step(deadline, deadline, false, None, false),
            DialogStep::Close
        );
        // The stream stopped waiting: a late click is not an answer.
        assert_eq!(
            dialog_step(t0, deadline, true, Some(Answer::Allow), false),
            DialogStep::Close
        );
    }

    #[test]
    fn the_windows_have_the_brand_icon() {
        let icon = options([440.0, 170.0], "test", true).viewport.icon.unwrap();
        assert_eq!((icon.width, icon.height), (256, 256));
        assert_eq!(icon.rgba.len(), 256 * 256 * 4);
        assert!(icon.rgba.chunks(4).any(|p| p[3] == 255));
    }

    #[test]
    fn the_countdown_rounds_up() {
        let t0 = Instant::now();
        assert_eq!(seconds_left(t0, t0 + ASK_WAIT), 30);
        assert_eq!(seconds_left(t0, t0 + Duration::from_millis(29_100)), 30);
        assert_eq!(seconds_left(t0, t0 + Duration::from_millis(100)), 1);
        assert_eq!(seconds_left(t0 + ASK_WAIT, t0), 0);
    }

    #[test]
    fn the_panel_stops_on_stop_or_close_and_hides_when_the_stream_ends() {
        assert_eq!(panel_step(false, false, false), PanelStep::Keep);
        assert_eq!(panel_step(false, true, false), PanelStep::Stop);
        assert_eq!(panel_step(false, false, true), PanelStep::Stop);
        assert_eq!(panel_step(true, true, true), PanelStep::Close);
    }

    #[tokio::test]
    async fn a_handle_without_the_window_thread_fails_closed() {
        let (windows, ui_loop) = windows();
        drop(ui_loop);
        assert!(windows.ask(DesktopMode::View).await.is_err());
        assert!(windows.show(DesktopMode::View).await.is_err());
    }

    #[tokio::test]
    async fn a_window_that_does_not_open_fails_the_request() {
        // The window thread drops each job, as when eframe cannot open a window.
        let (windows, ui_loop) = windows();
        let thread = std::thread::spawn(move || while ui_loop.rx.recv().is_ok() {});
        assert!(windows.ask(DesktopMode::Control).await.is_err());
        assert!(windows.show(DesktopMode::Control).await.is_err());
        drop(windows);
        thread.join().unwrap();
    }
}
