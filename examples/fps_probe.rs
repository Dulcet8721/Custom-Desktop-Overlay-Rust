// Temporary diagnostic example: logs UI frame cadence and pointer state.
// Not part of the app. Run with:
//   cargo run --example fps_probe
// Optional: PROBE_CONTINUOUS=1 forces a 16 ms repaint loop.

use std::io::Write;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui;

struct Probe {
    start: Instant,
    last: Instant,
    log: std::fs::File,
    frame: u64,
    continuous: bool,
}

impl Probe {
    fn new() -> Self {
        let log = std::fs::File::create("fps_probe.log").expect("create fps_probe.log");
        let now = Instant::now();
        Self {
            start: now,
            last: now,
            log,
            frame: 0,
            continuous: std::env::var_os("PROBE_CONTINUOUS").is_some(),
        }
    }
}

impl eframe::App for Probe {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let now = Instant::now();
        let dt_ms = now.duration_since(self.last).as_secs_f64() * 1000.0;
        self.last = now;
        self.frame += 1;

        let unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64());
        let (hover, pointer, any_down, focused) = ui.ctx().input(|i| {
            (
                i.pointer.hover_pos().is_some(),
                i.pointer.hover_pos(),
                i.pointer.any_down(),
                i.focused,
            )
        });
        writeln!(
            self.log,
            "{unix:.6} {:.6} {:.3} {hover} {pointer:?} {any_down} {focused}",
            now.duration_since(self.start).as_secs_f64(),
            dt_ms
        )
        .ok();
        self.log.flush().ok();

        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("FPS probe");
            ui.label(format!("frame {}  dt {:.1} ms", self.frame, dt_ms));
            ui.label(format!("pointer inside: {hover}  focused: {focused}"));
        });

        if self.continuous {
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        }
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([300.0, 160.0])
            .with_min_inner_size([300.0, 160.0]),
        ..Default::default()
    };
    eframe::run_native(
        "FPS Probe",
        options,
        Box::new(|_cc| Ok(Box::new(Probe::new()))),
    )
}
