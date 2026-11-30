mod app;
mod db;
mod keymap;
mod macos_open;
mod pdf;
mod print;
mod util;

use std::path::PathBuf;

use anyhow::Result;
use app::FoliokeyApp;

fn main() -> Result<()> {
    env_logger::init();

    let initial_file = std::env::args().nth(1).map(PathBuf::from);
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/foliokey.png"))
        .expect("bundled foliokey icon is a valid PNG");

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("foliokey")
            .with_icon(icon)
            .with_inner_size([1200.0, 820.0])
            .with_min_inner_size([640.0, 480.0]),
        ..Default::default()
    };

    eframe::run_native(
        "foliokey",
        options,
        Box::new(move |_cc| {
            let external_open_rx = macos_open::install();
            Ok(Box::new(FoliokeyApp::new(initial_file, external_open_rx)?))
        }),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}
