//! CUPS print dialog and `lp` command construction.
//!
//! Kept apart from the main app so the option-to-CUPS translation can be
//! unit-tested without constructing a `FoliokeyApp`.

use std::path::Path;
use std::process::Command;

use egui::{Align2, Color32, Vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrintRangeMode {
    All,
    Current,
    Range,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrintPaper {
    Default,
    A3,
    A4,
    A5,
    B5,
    Letter,
    Legal,
}

impl PrintPaper {
    pub fn cups(self) -> Option<&'static str> {
        match self {
            Self::Default => None,
            Self::A3 => Some("A3"),
            Self::A4 => Some("A4"),
            Self::A5 => Some("A5"),
            Self::B5 => Some("B5"),
            Self::Letter => Some("Letter"),
            Self::Legal => Some("Legal"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrintOrientation {
    Portrait,
    Landscape,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrintSides {
    OneSided,
    LongEdge,
    ShortEdge,
}

impl PrintSides {
    pub fn cups(self) -> &'static str {
        match self {
            Self::OneSided => "one-sided",
            Self::LongEdge => "two-sided-long-edge",
            Self::ShortEdge => "two-sided-short-edge",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrintPageSet {
    All,
    Odd,
    Even,
}

impl PrintPageSet {
    pub fn cups(self) -> Option<&'static str> {
        match self {
            Self::All => None,
            Self::Odd => Some("odd"),
            Self::Even => Some("even"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrintScale {
    None,
    Shrink,
    Fit,
    Custom,
}

#[derive(Clone, Debug)]
pub struct PrintDialog {
    pub open: bool,
    pub printers: Vec<String>,
    pub selected: usize,
    pub default_printer: Option<String>,
    pub mode: PrintRangeMode,
    pub range: String,
    pub page_set: PrintPageSet,
    pub copies: u32,
    pub collate: bool,
    pub reverse: bool,
    pub paper: PrintPaper,
    pub orientation: PrintOrientation,
    pub sides: PrintSides,
    pub number_up: u32,
    pub scale: PrintScale,
    pub scale_percent: u32,
    pub auto_rotate: bool,
    pub use_document_size: bool,
    pub error: Option<String>,
}

impl Default for PrintDialog {
    fn default() -> Self {
        Self {
            open: false,
            printers: Vec::new(),
            selected: 0,
            default_printer: None,
            mode: PrintRangeMode::All,
            range: String::new(),
            page_set: PrintPageSet::All,
            copies: 1,
            collate: false,
            reverse: false,
            paper: PrintPaper::Default,
            orientation: PrintOrientation::Portrait,
            sides: PrintSides::OneSided,
            number_up: 1,
            scale: PrintScale::None,
            scale_percent: 100,
            auto_rotate: true,
            use_document_size: false,
            error: None,
        }
    }
}

impl PrintDialog {
    /// Reset the dialog to its defaults and discover CUPS printers.
    pub fn open_for_page(&mut self, current_page_1based: usize) {
        let (printers, default) = Self::cups_printers();
        let selected = default
            .as_ref()
            .and_then(|name| printers.iter().position(|p| p == name))
            .unwrap_or(0);
        *self = Self {
            open: true,
            printers,
            selected,
            default_printer: default,
            range: current_page_1based.to_string(),
            ..Self::default()
        };
    }

    /// Validate a CUPS page range such as `1-3,5` against the document length.
    pub fn parse_page_range(text: &str, page_count: usize) -> Option<String> {
        if text.is_empty() || text.eq_ignore_ascii_case("all") {
            return Some(String::new());
        }
        for part in text.split(',') {
            let part = part.trim();
            if part.is_empty() {
                return None;
            }
            let mut nums = part.split('-');
            let start = nums.next()?.parse::<usize>().ok()?;
            let end = match nums.next() {
                Some(value) => value.parse::<usize>().ok()?,
                None => start,
            };
            if nums.next().is_some() || start == 0 || end == 0 || start > end || end > page_count {
                return None;
            }
        }
        Some(text.to_string())
    }

    pub fn cups_printers() -> (Vec<String>, Option<String>) {
        #[cfg(target_os = "windows")]
        {
            return Self::windows_printers();
        }

        #[cfg(not(target_os = "windows"))]
        {
            let mut printers = Vec::new();
            if let Ok(output) = Command::new("lpstat").arg("-p").output() {
                if let Ok(text) = String::from_utf8(output.stdout) {
                    for line in text.lines() {
                        if let Some(rest) = line.strip_prefix("printer ") {
                            if let Some(name) = rest.split_whitespace().next() {
                                if !name.is_empty() {
                                    printers.push(name.to_string());
                                }
                            }
                        }
                    }
                }
            }

            let default = Command::new("lpstat")
                .arg("-d")
                .output()
                .ok()
                .and_then(|out| String::from_utf8(out.stdout).ok())
                .and_then(|text| {
                    text.lines()
                        .find_map(|line| line.strip_prefix("system default destination:"))
                        .map(|name| name.trim().to_string())
                        .filter(|name| !name.is_empty())
                });

            Self::sort_printers(&mut printers, &default);
            (printers, default)
        }
    }

    #[cfg(target_os = "windows")]
    fn windows_printers() -> (Vec<String>, Option<String>) {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let mut printers = Vec::new();
        let mut default = None;

        let ps = "Get-CimInstance Win32_Printer | ForEach-Object { \"$($_.Default)`t$($_.Name)\" }";
        if let Ok(output) = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", ps])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            if let Ok(text) = String::from_utf8(output.stdout) {
                for line in text.lines() {
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    if let Some((is_def, name)) = line.split_once('\t') {
                        let name = name.trim();
                        if name.is_empty() {
                            continue;
                        }
                        if is_def.eq_ignore_ascii_case("true") {
                            default = Some(name.to_string());
                        }
                        printers.push(name.to_string());
                    }
                }
            }
        }

        Self::sort_printers(&mut printers, &default);
        (printers, default)
    }

    fn sort_printers(printers: &mut Vec<String>, default: &Option<String>) {
        if let Some(name) = default {
            if !printers.contains(name) {
                printers.insert(0, name.clone());
            } else {
                printers.sort_by_key(|p| p != name);
            }
        } else {
            printers.sort();
        }
        printers.dedup();
    }

    /// Translate the dialog options into an `lp` invocation. Sending the
    /// original PDF keeps vector output; CUPS filters handle paper size,
    /// duplexing, scaling and number-up.
    pub fn build_command(
        &self,
        path: &Path,
        current_page_1based: usize,
        page_count: usize,
        first_page_size: Option<(f32, f32)>,
    ) -> Result<(Command, String), String> {
        let printer = self
            .printers
            .get(self.selected)
            .cloned()
            .ok_or_else(|| "no printer selected".to_string())?;
        let range = match self.mode {
            PrintRangeMode::All => String::new(),
            PrintRangeMode::Current => current_page_1based.to_string(),
            PrintRangeMode::Range => {
                if self.range.trim().is_empty() {
                    return Err("enter a page range".to_string());
                }
                Self::parse_page_range(&self.range, page_count)
                    .ok_or_else(|| format!("invalid range (1-{})", page_count.max(1)))?
            }
        };
        if self.copies == 0 || self.copies > 99 {
            return Err("copies must be 1-99".to_string());
        }
        if self.number_up == 0 || self.number_up > 9 {
            return Err("pages per sheet must be 1-9".to_string());
        }
        if self.scale_percent < 10 || self.scale_percent > 400 {
            return Err("scale must be 10-400%".to_string());
        }

        let mut opts: Vec<String> = Vec::new();
        if let Some(media) = self.paper.cups() {
            opts.push(format!("media={media}"));
        }
        let doc_is_landscape = first_page_size.is_some_and(|(w, h)| w > h);
        let landscape = self.orientation == PrintOrientation::Landscape
            || (self.auto_rotate && doc_is_landscape);

        if self.use_document_size {
            if let Some((mut width, mut height)) = first_page_size {
                if landscape && width < height {
                    std::mem::swap(&mut width, &mut height);
                }
                if width > 0.0 && height > 0.0 {
                    let w_mm = (width * 25.4 / 72.0).round() as u32;
                    let h_mm = (height * 25.4 / 72.0).round() as u32;
                    if w_mm > 0 && h_mm > 0 {
                        opts.push(format!("media=Custom.{w_mm}x{h_mm}mm"));
                    }
                }
            }
        }
        if landscape {
            opts.push("landscape".to_string());
        }
        opts.push(format!("sides={}", self.sides.cups()));
        if let Some(page_set) = self.page_set.cups() {
            opts.push(format!("page-set={page_set}"));
        }
        if self.collate {
            opts.push("collate=true".to_string());
        }
        if self.reverse {
            opts.push("outputorder=reverse".to_string());
        }
        if self.number_up > 1 {
            opts.push(format!("number-up={}", self.number_up));
            opts.push("number-up-layout=lrtb".to_string());
        }
        match self.scale {
            // CUPS exposes one "fit to page" behaviour; both xreader-style
            // shrink and fit map onto it.
            PrintScale::Shrink | PrintScale::Fit => opts.push("fit-to-page".to_string()),
            PrintScale::Custom => opts.push(format!("scaling={}", self.scale_percent)),
            PrintScale::None => {}
        }

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;

            let escaped_path = path.display().to_string().replace('\'', "''");
            let escaped_printer = printer.replace('\'', "''");
            let ps = format!(
                "Start-Process -FilePath '{escaped_path}' -Verb PrintTo -ArgumentList '\"{escaped_printer}\"' -WindowStyle Hidden"
            );
            let mut cmd = Command::new("powershell");
            cmd.args(["-NoProfile", "-NonInteractive", "-Command", &ps])
                .creation_flags(CREATE_NO_WINDOW);
            let status = format!("printing to {printer} via Windows PrintTo");
            return Ok((cmd, status));
        }

        #[cfg(not(target_os = "windows"))]
        {
            let mut cmd = Command::new("lp");
            cmd.arg("-n")
                .arg(self.copies.to_string())
                .arg("-d")
                .arg(&printer);
            if !range.is_empty() {
                cmd.arg("-P").arg(&range);
            }
            for opt in opts {
                cmd.arg("-o").arg(opt);
            }
            cmd.arg(path);

            let status = format!(
                "printing to {} · {} copy(s) · pages {} · {} · {}",
                printer,
                self.copies,
                if range.is_empty() { "all" } else { &range },
                self.paper.cups().unwrap_or("printer default"),
                self.sides.cups()
            );
            Ok((cmd, status))
        }
    }

    /// Build and spawn the print job. On success the dialog is closed and the
    /// status message is returned for the app's status bar.
    pub fn submit(
        &mut self,
        path: &Path,
        current_page_1based: usize,
        page_count: usize,
        first_page_size: Option<(f32, f32)>,
    ) -> Option<String> {
        match self.build_command(path, current_page_1based, page_count, first_page_size) {
            Ok((mut cmd, status)) => match cmd.spawn() {
                Ok(_) => {
                    self.open = false;
                    self.error = None;
                    Some(status)
                }
                Err(e) => {
                    self.error = Some(format!("print failed: {e}"));
                    None
                }
            },
            Err(err) => {
                self.error = Some(err);
                None
            }
        }
    }

    /// Draw the Print window. Returns `true` when the Print button is clicked.
    pub fn show(&mut self, ctx: &egui::Context, current_page_1based: usize) -> bool {
        if !self.open {
            return false;
        }
        let mut open = true;
        let mut print_clicked = false;
        let mut cancel_clicked = false;

        // `anchor` would pin the window to the centre and make it immovable.
        // Use a centred initial position instead so macOS users can drag it.
        egui::Window::new("Print")
            .pivot(Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .default_size(Vec2::new(560.0, 640.0))
            .resizable(true)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label("Printer");
                if self.printers.is_empty() {
                    ui.colored_label(
                        Color32::RED,
                        "No CUPS printers found. Add one with lpadmin, then reopen Print.",
                    );
                } else {
                    let selected_name = self
                        .printers
                        .get(self.selected)
                        .cloned()
                        .unwrap_or_default();
                    let label = if self.default_printer.as_deref() == Some(selected_name.as_str()) {
                        format!("{selected_name} (default)")
                    } else {
                        selected_name.clone()
                    };
                    egui::ComboBox::from_id_salt("foliokey-printer")
                        .selected_text(label)
                        .width(360.0)
                        .show_ui(ui, |ui| {
                            for (index, printer) in self.printers.iter().enumerate() {
                                let text = if self.default_printer.as_deref() == Some(printer.as_str())
                                {
                                    format!("{printer} (default)")
                                } else {
                                    printer.clone()
                                };
                                ui.selectable_value(&mut self.selected, index, text);
                            }
                        });
                }

                ui.separator();
                ui.collapsing("Pages", |ui| {
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.mode, PrintRangeMode::All, "All");
                        ui.radio_value(
                            &mut self.mode,
                            PrintRangeMode::Current,
                            format!("Current ({current_page_1based})"),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.mode, PrintRangeMode::Range, "Range:");
                        ui.add_enabled(
                            self.mode == PrintRangeMode::Range,
                            egui::TextEdit::singleline(&mut self.range).desired_width(160.0),
                        );
                    });
                    ui.label("Range example: 1-3,5");
                    ui.horizontal(|ui| {
                        ui.label("Page set");
                        egui::ComboBox::from_id_salt("foliokey-page-set")
                            .selected_text(match self.page_set {
                                PrintPageSet::All => "All pages",
                                PrintPageSet::Odd => "Odd pages",
                                PrintPageSet::Even => "Even pages",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.page_set,
                                    PrintPageSet::All,
                                    "All pages",
                                );
                                ui.selectable_value(
                                    &mut self.page_set,
                                    PrintPageSet::Odd,
                                    "Odd pages",
                                );
                                ui.selectable_value(
                                    &mut self.page_set,
                                    PrintPageSet::Even,
                                    "Even pages",
                                );
                            });
                    });
                    ui.checkbox(&mut self.reverse, "Reverse print order");
                });

                ui.collapsing("Layout", |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Paper size");
                        egui::ComboBox::from_id_salt("foliokey-paper")
                            .selected_text(match self.paper {
                                PrintPaper::Default => "Printer default",
                                PrintPaper::A3 => "A3",
                                PrintPaper::A4 => "A4",
                                PrintPaper::A5 => "A5",
                                PrintPaper::B5 => "B5",
                                PrintPaper::Letter => "Letter",
                                PrintPaper::Legal => "Legal",
                            })
                            .show_ui(ui, |ui| {
                                for (value, label) in [
                                    (PrintPaper::Default, "Printer default"),
                                    (PrintPaper::A3, "A3"),
                                    (PrintPaper::A4, "A4"),
                                    (PrintPaper::A5, "A5"),
                                    (PrintPaper::B5, "B5"),
                                    (PrintPaper::Letter, "Letter"),
                                    (PrintPaper::Legal, "Legal"),
                                ] {
                                    ui.selectable_value(&mut self.paper, value, label);
                                }
                            });
                    });
                    ui.horizontal(|ui| {
                        ui.label("Orientation");
                        ui.radio_value(
                            &mut self.orientation,
                            PrintOrientation::Portrait,
                            "Portrait",
                        );
                        ui.radio_value(
                            &mut self.orientation,
                            PrintOrientation::Landscape,
                            "Landscape",
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label("Sides");
                        egui::ComboBox::from_id_salt("foliokey-sides")
                            .selected_text(match self.sides {
                                PrintSides::OneSided => "One-sided",
                                PrintSides::LongEdge => "Two-sided · long edge",
                                PrintSides::ShortEdge => "Two-sided · short edge",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.sides,
                                    PrintSides::OneSided,
                                    "One-sided",
                                );
                                ui.selectable_value(
                                    &mut self.sides,
                                    PrintSides::LongEdge,
                                    "Two-sided · long edge",
                                );
                                ui.selectable_value(
                                    &mut self.sides,
                                    PrintSides::ShortEdge,
                                    "Two-sided · short edge",
                                );
                            });
                    });
                    ui.horizontal(|ui| {
                        ui.label("Pages per sheet");
                        egui::ComboBox::from_id_salt("foliokey-number-up")
                            .selected_text(self.number_up.to_string())
                            .show_ui(ui, |ui| {
                                for count in [1, 2, 4, 6, 9] {
                                    ui.selectable_value(
                                        &mut self.number_up,
                                        count,
                                        count.to_string(),
                                    );
                                }
                            });
                    });
                    ui.checkbox(&mut self.collate, "Collate copies");
                });

                ui.collapsing("Page handling", |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Scaling");
                        egui::ComboBox::from_id_salt("foliokey-scale")
                            .selected_text(match self.scale {
                                PrintScale::None => "None",
                                PrintScale::Shrink => "Shrink to printable area",
                                PrintScale::Fit => "Fit to printable area",
                                PrintScale::Custom => "Custom",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.scale, PrintScale::None, "None");
                                ui.selectable_value(
                                    &mut self.scale,
                                    PrintScale::Shrink,
                                    "Shrink to printable area",
                                );
                                ui.selectable_value(
                                    &mut self.scale,
                                    PrintScale::Fit,
                                    "Fit to printable area",
                                );
                                ui.selectable_value(
                                    &mut self.scale,
                                    PrintScale::Custom,
                                    "Custom",
                                );
                            });
                        ui.add_enabled(
                            self.scale == PrintScale::Custom,
                            egui::DragValue::new(&mut self.scale_percent)
                                .range(10..=400)
                                .suffix("%"),
                        );
                    });
                    ui.checkbox(
                        &mut self.auto_rotate,
                        "Auto rotate and center (match page orientation)",
                    );
                    ui.checkbox(
                        &mut self.use_document_size,
                        "Use document page size (custom CUPS media)",
                    );
                    ui.label(
                        egui::RichText::new(
                            "CUPS handles these options; availability depends on the printer driver.",
                        )
                        .small()
                        .weak(),
                    );
                });

                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Copies");
                    ui.add(egui::DragValue::new(&mut self.copies).range(1..=99));
                });
                if let Some(error) = &self.error {
                    ui.colored_label(Color32::RED, error);
                }

                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("Print").clicked() {
                        print_clicked = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel_clicked = true;
                    }
                });
            });

        self.open = open && !cancel_clicked;
        print_clicked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_cups_page_ranges() {
        assert_eq!(
            PrintDialog::parse_page_range("1-3,5", 10),
            Some("1-3,5".into())
        );
        assert_eq!(
            PrintDialog::parse_page_range("all", 10),
            Some(String::new())
        );
        assert_eq!(PrintDialog::parse_page_range("", 10), Some(String::new()));
        assert_eq!(PrintDialog::parse_page_range("0-2", 10), None);
        assert_eq!(PrintDialog::parse_page_range("5-3", 10), None);
        assert_eq!(PrintDialog::parse_page_range("1-11", 10), None);
        assert_eq!(PrintDialog::parse_page_range("1,,2", 10), None);
        assert_eq!(PrintDialog::parse_page_range("1-2-3", 10), None);
    }

    #[test]
    fn builds_lp_command_with_expected_cups_options() {
        let dialog = PrintDialog {
            open: true,
            printers: vec!["Brother_HL".to_string()],
            selected: 0,
            mode: PrintRangeMode::Range,
            range: "2-4".to_string(),
            page_set: PrintPageSet::Odd,
            copies: 2,
            collate: true,
            reverse: true,
            paper: PrintPaper::A4,
            orientation: PrintOrientation::Landscape,
            sides: PrintSides::LongEdge,
            number_up: 2,
            scale: PrintScale::Fit,
            ..PrintDialog::default()
        };
        let (cmd, status) = dialog
            .build_command(Path::new("/tmp/test.pdf"), 1, 10, Some((595.0, 842.0)))
            .unwrap();
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(cmd.get_program(), "lp");
        assert!(args.windows(2).any(|w| w == ["-n", "2"]));
        assert!(args.windows(2).any(|w| w == ["-d", "Brother_HL"]));
        assert!(args.windows(2).any(|w| w == ["-P", "2-4"]));
        assert!(args.contains(&"media=A4".to_string()));
        assert!(args.contains(&"landscape".to_string()));
        assert!(args.contains(&"sides=two-sided-long-edge".to_string()));
        assert!(args.contains(&"page-set=odd".to_string()));
        assert!(args.contains(&"collate=true".to_string()));
        assert!(args.contains(&"outputorder=reverse".to_string()));
        assert!(args.contains(&"number-up=2".to_string()));
        assert!(args.contains(&"number-up-layout=lrtb".to_string()));
        assert!(args.contains(&"fit-to-page".to_string()));
        assert_eq!(args.last().unwrap(), "/tmp/test.pdf");
        assert!(status.contains("printing to Brother_HL"));
    }

    #[test]
    fn uses_document_size_as_custom_media() {
        let dialog = PrintDialog {
            printers: vec!["PDF".to_string()],
            orientation: PrintOrientation::Landscape,
            use_document_size: true,
            ..PrintDialog::default()
        };
        let (cmd, _) = dialog
            .build_command(Path::new("/tmp/test.pdf"), 1, 1, Some((595.0, 842.0)))
            .unwrap();
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"media=Custom.297x210mm".to_string()));
        assert!(args.contains(&"landscape".to_string()));
    }

    #[test]
    fn rejects_invalid_options() {
        let mut dialog = PrintDialog {
            printers: vec!["PDF".to_string()],
            ..PrintDialog::default()
        };
        dialog.copies = 100;
        assert!(dialog
            .build_command(Path::new("/tmp/test.pdf"), 1, 1, None)
            .is_err());

        dialog = PrintDialog {
            printers: vec!["PDF".to_string()],
            mode: PrintRangeMode::Range,
            range: "2-1".to_string(),
            ..PrintDialog::default()
        };
        assert!(dialog
            .build_command(Path::new("/tmp/test.pdf"), 1, 10, None)
            .is_err());
    }
}
