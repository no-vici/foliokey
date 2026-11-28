mod app;
mod db;
mod keymap;
mod pdf;
mod util;

use anyhow::Result;
use app::FoliokeyApp;

fn main() -> Result<()> {
    env_logger::init();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("foliokey")
            .with_inner_size([1200.0, 820.0])
            .with_min_inner_size([640.0, 480.0]),
        ..Default::default()
    };

    eframe::run_native(
        "foliokey",
        options,
        Box::new(|_cc| Ok(Box::new(FoliokeyApp::new()?))),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}
