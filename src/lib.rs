mod app;
mod db;
mod keymap;
mod macos_open;
mod pdf;
mod print;
mod util;

use std::ffi::{c_char, CStr};
use std::path::PathBuf;

use anyhow::Result;
use app::FoliokeyApp;

/// Launch the foliokey GUI, optionally opening `initial_file`.
pub fn run(initial_file: Option<PathBuf>) -> Result<()> {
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

/// C-ABI entry point for launching foliokey from a host process (e.g. Python `ctypes`).
///
/// # Safety
/// `pdf_path` must be either null or a valid, NUL-terminated UTF-8 C string.
#[no_mangle]
pub unsafe extern "C" fn foliokey_run(pdf_path: *const c_char) -> i32 {
    let _ = env_logger::try_init();

    let initial_file = if pdf_path.is_null() {
        None
    } else {
        match CStr::from_ptr(pdf_path).to_str() {
            Ok(s) if !s.is_empty() => Some(PathBuf::from(s)),
            _ => None,
        }
    };

    match run(initial_file) {
        Ok(()) => 0,
        Err(err) => {
            log::error!("foliokey failed: {err:#}");
            eprintln!("foliokey failed: {err:#}");
            1
        }
    }
}
