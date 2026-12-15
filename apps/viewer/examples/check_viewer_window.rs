//! Whether this PC can show the viewer's window with its renderer ([`devicemesh_view::renderer`]):
//! opens a window, draws 5 frames and closes it. Exit code 0 when the frames were drawn. CI runs
//! it on Windows, Linux (Xvfb) and macOS runners, none with a GPU (docs/TESTING.md).

use eframe::egui;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

const FRAMES: u32 = 5;

struct Check(Arc<AtomicU32>);

impl eframe::App for Check {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        ui.label("DeviceMesh viewer window check");
        if self.0.fetch_add(1, Ordering::Relaxed) + 1 >= FRAMES {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            ui.ctx().request_repaint();
        }
    }
}

fn main() -> Result<(), String> {
    let drawn = Arc::new(AtomicU32::new(0));
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("DeviceMesh viewer: window check")
            .with_inner_size([480.0, 320.0]),
        renderer: devicemesh_view::renderer(),
        ..Default::default()
    };
    let app = Check(drawn.clone());
    eframe::run_native(
        "devicemesh-view-check",
        options,
        Box::new(|_| Ok(Box::new(app))),
    )
    .map_err(|e| e.to_string())?;
    let n = drawn.load(Ordering::Relaxed);
    println!("viewer window check: {n} frame(s) drawn");
    if n < FRAMES {
        return Err(format!("only {n} of {FRAMES} frames were drawn"));
    }
    Ok(())
}
