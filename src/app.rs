use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::Result;
use eframe::Frame;
use egui::{
    Align2, Color32, ColorImage, Painter, Pos2, Rect, Sense, TextureHandle, TextureOptions, Vec2,
};
use nucleo::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo::{Config, Matcher};

use crate::db::{Bookmark, Db, DocRecord, Highlight, Mark};
use crate::keymap::{Command, Keymap, Stroke};
use crate::pdf::{apply_dark_mode, PdfDocument, RectPoints, SearchHit, SelectableChar, Word};
use crate::util::{
    checksum, ensure_keymap, ensure_prefs, keymap_path, load_dark_mode, prefs_path, save_dark_mode,
    title_from_path,
};

const PAGE_GAP: f32 = 18.0;
const DUAL_PAGE_GAP: f32 = 12.0;
const STATUS_BAR_HEIGHT: f32 = 26.0;
const SCROLLBAR_WIDTH: f32 = 10.0;
/// Upper bound for one page texture (~64 MB RGBA). Without this, zoom 8 on a
/// HiDPI screen could ask MuPDF for a 100-million-pixel pixmap.
const MAX_PAGE_TEXTURE_PIXELS: usize = 16_000_000;
/// Dual-page rows need two textures each, and recompiling a PDF invalidates
/// all of them at once. Keep enough for roughly 16 facing-page rows.
const MAX_CACHED_TEXTURES: usize = 32;

const COMMANDS: &[(&str, &str, Command)] = &[
    ("goto_beginning", "gg · first page", Command::GotoBeginning),
    ("goto_end", "G / <end> · last page", Command::GotoEnd),
    ("goto_page", "<home> · prompt for page", Command::GotoPage),
    ("goto_toc", "t · table of contents", Command::GotoToc),
    ("screen_down", "<space> · screen down", Command::ScreenDown),
    ("screen_up", "<S-space> · screen up", Command::ScreenUp),
    (
        "half_page_down",
        "<C-d> · half page down",
        Command::HalfPageDown,
    ),
    ("half_page_up", "<C-u> · half page up", Command::HalfPageUp),
    ("scroll_down", "j · small scroll down", Command::ScrollDown),
    ("scroll_up", "k · small scroll up", Command::ScrollUp),
    ("next_page", "<pagedown> / <C-pagedown>", Command::NextPage),
    ("prev_page", "<pageup> / <C-pageup>", Command::PrevPage),
    (
        "history_back",
        "<backspace> / <C-left>",
        Command::HistoryBack,
    ),
    ("history_forward", "<C-right>", Command::HistoryForward),
    ("scroll_left", "<left> · pan left", Command::ScrollLeft),
    ("scroll_right", "<right> · pan right", Command::ScrollRight),
    ("zoom_in", "+ / = / <S-=> · zoom in", Command::ZoomIn),
    ("zoom_out", "- · zoom out", Command::ZoomOut),
    ("fit_width", "<f9> · fit with margins", Command::FitWidth),
    (
        "fit_width_no_margins",
        "<f10> · fit ignoring margins",
        Command::FitWidthNoMargins,
    ),
    ("toggle_fullscreen", "<f11>", Command::ToggleFullscreen),
    ("toggle_dark_mode", "<f8>", Command::ToggleDarkMode),
    (
        "cycle_page_layout",
        "<S-v> · cycle single / odd-left / even-left",
        Command::CyclePageLayout,
    ),
    ("single_page", "vs · one page", Command::SinglePage),
    (
        "dual_page_even_left",
        "ve · two pages, even on left",
        Command::DualPageEvenLeft,
    ),
    (
        "dual_page_odd_left",
        "vo · two pages, odd on left",
        Command::DualPageOddLeft,
    ),
    ("open_document", "o · pick a PDF", Command::OpenDocument),
    ("open_recent", "O · recent documents", Command::OpenRecent),
    ("print", "<C-p> · print dialog", Command::Print),
    (
        "open_keys_config",
        "palette only · edit keys.config",
        Command::OpenKeysConfig,
    ),
    (
        "open_prefs_config",
        "palette only · edit prefs.config",
        Command::OpenPrefsConfig,
    ),
    ("search", "/ / <C-f> · search text", Command::Search),
    ("next_item", "n · next result", Command::NextItem),
    ("prev_item", "N · previous result", Command::PrevItem),
    ("add_bookmark", "b · bookmark here", Command::AddBookmark),
    (
        "show_bookmarks",
        "gb · bookmarks in this file",
        Command::ShowBookmarks,
    ),
    (
        "show_all_bookmarks",
        "gB · bookmarks in all files",
        Command::ShowAllBookmarks,
    ),
    (
        "delete_bookmark",
        "db · delete bookmark",
        Command::DeleteBookmark,
    ),
    ("set_mark", "m + symbol", Command::SetMark),
    ("goto_mark", "` + symbol", Command::GotoMark),
    (
        "add_highlight",
        "select text, then h + a-z",
        Command::AddHighlight,
    ),
    (
        "show_highlights",
        "gh · highlights in this file",
        Command::ShowHighlights,
    ),
    (
        "show_all_highlights",
        "gH · highlights in all files",
        Command::ShowAllHighlights,
    ),
    (
        "delete_highlight",
        "dh · delete selected",
        Command::DeleteHighlight,
    ),
    ("yank", "y · copy selected text", Command::Yank),
    (
        "undo",
        "u / <C-z> · undo last annotation change",
        Command::Undo,
    ),
    (
        "redo",
        "<C-r> / <C-y> · redo annotation change",
        Command::Redo,
    ),
    (
        "export_annotations_json",
        "palette only · export annotations as JSON",
        Command::ExportAnnotationsJson,
    ),
    (
        "export_annotations_markdown",
        "palette only · export annotations as Markdown",
        Command::ExportAnnotationsMarkdown,
    ),
    ("help", "? · help", Command::Help),
    ("quit", "q / <C-q>", Command::Quit),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PromptKind {
    Search,
    GotoPage,
    Bookmark,
    SetMark,
    GotoMark,
    Highlight,
}

struct Prompt {
    kind: PromptKind,
    label: &'static str,
    text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrintRangeMode {
    All,
    Current,
    Range,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrintPaper {
    Default,
    A3,
    A4,
    A5,
    B5,
    Letter,
    Legal,
}

impl PrintPaper {
    fn cups(self) -> Option<&'static str> {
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
enum PrintOrientation {
    Portrait,
    Landscape,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrintSides {
    OneSided,
    LongEdge,
    ShortEdge,
}

impl PrintSides {
    fn cups(self) -> &'static str {
        match self {
            Self::OneSided => "one-sided",
            Self::LongEdge => "two-sided-long-edge",
            Self::ShortEdge => "two-sided-short-edge",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrintPageSet {
    All,
    Odd,
    Even,
}

impl PrintPageSet {
    fn cups(self) -> Option<&'static str> {
        match self {
            Self::All => None,
            Self::Odd => Some("odd"),
            Self::Even => Some("even"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrintScale {
    None,
    Shrink,
    Fit,
    Custom,
}

#[derive(Clone, Debug)]
struct PrintDialog {
    open: bool,
    printers: Vec<String>,
    selected: usize,
    default_printer: Option<String>,
    mode: PrintRangeMode,
    range: String,
    page_set: PrintPageSet,
    copies: u32,
    collate: bool,
    reverse: bool,
    paper: PrintPaper,
    orientation: PrintOrientation,
    sides: PrintSides,
    number_up: u32,
    scale: PrintScale,
    scale_percent: u32,
    auto_rotate: bool,
    use_document_size: bool,
    error: Option<String>,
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

enum RenderMsg {
    OpenDoc {
        gen: u64,
        path: PathBuf,
    },
    RenderPage {
        gen: u64,
        key: u64,
        page: usize,
        /// Effective MuPDF scale: logical zoom multiplied by pixels per point.
        scale: f32,
        dark_mode: bool,
        ctx: egui::Context,
    },
}

struct RenderResult {
    gen: u64,
    key: u64,
    page: usize,
    scale: f32,
    dark_mode: bool,
    image: Result<ColorImage, String>,
}

/// MuPDF rendering happens on a dedicated thread so zooming and scrolling
/// stay responsive on very large pages.
fn spawn_render_worker() -> (Sender<RenderMsg>, Receiver<RenderResult>) {
    let (req_tx, req_rx) = mpsc::channel::<RenderMsg>();
    let (res_tx, res_rx) = mpsc::channel::<RenderResult>();

    thread::spawn(move || {
        let mut worker_doc: Option<PdfDocument> = None;
        let mut current_gen = 0u64;

        while let Ok(msg) = req_rx.recv() {
            match msg {
                RenderMsg::OpenDoc { gen, path } => {
                    current_gen = gen;
                    worker_doc = PdfDocument::open(&path).ok();
                }
                RenderMsg::RenderPage {
                    gen,
                    key,
                    page,
                    scale,
                    dark_mode,
                    ctx,
                } => {
                    if gen != current_gen {
                        continue;
                    }
                    let image = match &worker_doc {
                        Some(doc) => {
                            let image_regions = if dark_mode {
                                doc.image_regions(page)
                            } else {
                                Vec::new()
                            };
                            doc.render_rgba(page, scale)
                                .map(|(mut rgba, w, h)| {
                                    let w = w as usize;
                                    let h = h as usize;
                                    if dark_mode {
                                        apply_dark_mode(&mut rgba, w, h, scale, &image_regions);
                                    }
                                    let mut image =
                                        ColorImage::new([w, h], vec![Color32::WHITE; w * h]);
                                    for (i, px) in image.pixels.iter_mut().enumerate() {
                                        let s = i * 4;
                                        *px = Color32::from_rgb(rgba[s], rgba[s + 1], rgba[s + 2]);
                                    }
                                    image
                                })
                                .map_err(|e| e.to_string())
                        }
                        None => Err("document not loaded in render worker".to_string()),
                    };
                    if res_tx
                        .send(RenderResult {
                            gen,
                            key,
                            page,
                            scale,
                            dark_mode,
                            image,
                        })
                        .is_ok()
                    {
                        ctx.request_repaint();
                    }
                }
            }
        }
    });

    (req_tx, res_rx)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SelectorKind {
    Recent,
    Bookmarks,
    Highlights,
    Commands,
    Toc,
}

#[derive(Clone, Debug)]
enum SelectorAction {
    OpenDoc(PathBuf),
    GotoBookmark(i64),
    GotoHighlight(i64),
    GotoLocation(PathBuf, usize, f32, f32),
    RunCommand(Command),
}

#[derive(Clone, Debug)]
struct SelectorItem {
    label: String,
    sub: String,
    action: SelectorAction,
}

struct Selector {
    kind: SelectorKind,
    title: String,
    query: String,
    items: Vec<SelectorItem>,
    order: Vec<usize>,
    selected: usize,
    haystacks: Vec<String>,
}

struct SearchState {
    query: String,
    hits: Vec<SearchHit>,
    current: usize,
}

impl Default for SearchState {
    fn default() -> Self {
        Self {
            query: String::new(),
            hits: Vec::new(),
            current: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PageLayout {
    Single,
    /// Physical page 2 sits on the left, page 3 on the right (book style).
    DualEvenLeft,
    /// Physical page 1 sits on the left, page 2 on the right.
    DualOddLeft,
}

impl PageLayout {
    fn storage_name(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::DualEvenLeft => "even-left",
            Self::DualOddLeft => "odd-left",
        }
    }

    fn from_storage(value: &str) -> Self {
        match value {
            "even-left" => Self::DualEvenLeft,
            "odd-left" => Self::DualOddLeft,
            _ => Self::Single,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Single => "single page",
            Self::DualEvenLeft => "dual page, even on left",
            Self::DualOddLeft => "dual page, odd on left",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Single => Self::DualOddLeft,
            Self::DualOddLeft => Self::DualEvenLeft,
            Self::DualEvenLeft => Self::Single,
        }
    }
}

/// A text selection expressed as `(page, glyph index)` endpoints. Keeping the
/// anchors in PDF space means dragging across page boundaries, zooming and
/// copying all agree on the exact characters the user touched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Selection {
    start: (usize, usize),
    end: (usize, usize),
}

impl Selection {
    /// Endpoints in reading order, regardless of drag direction.
    fn ordered(self) -> ((usize, usize), (usize, usize)) {
        if self.start <= self.end {
            (self.start, self.end)
        } else {
            (self.end, self.start)
        }
    }
}

/// One reversible annotation mutation. The full row is kept so both undo and
/// redo can restore it verbatim, including its database id and timestamp.
#[derive(Clone, Debug)]
enum UndoOp {
    BookmarkAdded(i64, Bookmark),
    BookmarkDeleted(i64, Bookmark),
    HighlightDeleted(i64, Highlight),
    /// One `h<label>` on a multi-page selection creates one DB row per page;
    /// keep them in a single history entry so `u` removes the whole highlight.
    HighlightsAdded(i64, Vec<Highlight>),
}

impl UndoOp {
    fn doc_id(&self) -> i64 {
        match self {
            Self::BookmarkAdded(id, _)
            | Self::BookmarkDeleted(id, _)
            | Self::HighlightDeleted(id, _)
            | Self::HighlightsAdded(id, _) => *id,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExportFormat {
    Json,
    Markdown,
}

#[derive(Clone, Debug)]
struct HistoryEntry {
    path: Option<PathBuf>,
    doc_id: Option<i64>,
    page: usize,
    x: f32,
    y: f32,
    zoom: f32,
}

pub struct FoliokeyApp {
    keymap: Keymap,
    db: Db,
    doc: Option<PdfDocument>,
    doc_id: Option<i64>,
    doc_path: Option<PathBuf>,
    doc_mtime: Option<SystemTime>,
    last_reload_check: Instant,

    // Cached geometry: rebuilt only on open/zoom, not every frame.
    page_tops: Vec<f32>,
    page_scaled_sizes: Vec<(f32, f32)>,
    // Dual-page geometry: each page's left inset inside its row, the row's
    // total width, and the row height (the taller page wins).
    page_slot_x: Vec<f32>,
    page_group_width: Vec<f32>,
    page_row_height: Vec<f32>,
    page_layout: PageLayout,
    total_doc_height: f32,

    // Background MuPDF rendering.
    doc_gen: u64,
    render_tx: Sender<RenderMsg>,
    render_rx: Receiver<RenderResult>,
    pending_renders: HashSet<u64>,
    textures: HashMap<u64, TextureHandle>,
    texture_order: Vec<u64>,

    zoom: f32,
    offset_x: f32,
    offset_y: f32,
    viewport: Vec2,
    // Right-edge mini-progress. It brightens briefly after any scroll and
    // remembers the grab offset while the user drags the thumb.
    last_scroll_activity: Instant,
    last_scroll_offset: f32,
    scrollbar_grab: Option<f32>,

    count: usize,
    prompt: Option<Prompt>,
    selector: Option<Selector>,
    selector_delete_pending: bool,
    print_dialog: PrintDialog,
    search: SearchState,
    highlights: Vec<Highlight>,
    marks: Vec<Mark>,
    bookmarks: Vec<Bookmark>,

    selection: Option<Selection>,
    // Page-local glyph boxes. Independent of zoom, so it survives zoom but
    // not document changes.
    char_cache: HashMap<usize, Vec<SelectableChar>>,
    selection_text: String,
    selection_rects: HashMap<usize, Vec<(f32, f32, f32, f32)>>,
    selection_page_texts: HashMap<usize, String>,
    selection_drag_active: bool,
    selected_highlight: Option<i64>,
    pending_yank: bool,
    undo_stack: Vec<UndoOp>,
    redo_stack: Vec<UndoOp>,
    pending_export: Option<ExportFormat>,

    status: String,
    show_help: bool,
    open_dialog: bool,
    suppress_next_text: bool,
    held_key: Option<egui::Key>,
    held_cmd: Option<Command>,
    held_first_frame: bool,
    fullscreen: bool,
    toggle_fullscreen: bool,
    dark_mode: bool,
    history: Vec<HistoryEntry>,
    history_index: usize,
    last_save: Instant,
}

impl FoliokeyApp {
    pub fn new(initial_file: Option<PathBuf>) -> Result<Self> {
        ensure_keymap()?;
        ensure_prefs()?;
        let dark_mode = load_dark_mode();
        let db = Db::open()?;
        let (render_tx, render_rx) = spawn_render_worker();
        let mut app = Self {
            keymap: Keymap::load(&keymap_path()),
            db,
            doc: None,
            doc_id: None,
            doc_path: None,
            doc_mtime: None,
            last_reload_check: Instant::now(),
            page_tops: Vec::new(),
            page_scaled_sizes: Vec::new(),
            page_slot_x: Vec::new(),
            page_group_width: Vec::new(),
            page_row_height: Vec::new(),
            page_layout: PageLayout::Single,
            total_doc_height: 0.0,
            doc_gen: 0,
            render_tx,
            render_rx,
            pending_renders: HashSet::new(),
            textures: HashMap::new(),
            texture_order: Vec::new(),
            zoom: 1.0,
            offset_x: 0.0,
            offset_y: 0.0,
            viewport: Vec2::new(1200.0, 800.0),
            last_scroll_activity: Instant::now() - Duration::from_secs(3),
            last_scroll_offset: 0.0,
            scrollbar_grab: None,
            count: 0,
            prompt: None,
            selector: None,
            selector_delete_pending: false,
            print_dialog: PrintDialog::default(),
            search: SearchState::default(),
            highlights: Vec::new(),
            marks: Vec::new(),
            bookmarks: Vec::new(),
            selection: None,
            char_cache: HashMap::new(),
            selection_text: String::new(),
            selection_rects: HashMap::new(),
            selection_page_texts: HashMap::new(),
            selection_drag_active: false,
            selected_highlight: None,
            pending_yank: false,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            pending_export: None,
            status: "Press ? for help, o to open a PDF, O for recent documents".to_string(),
            show_help: false,
            open_dialog: false,
            suppress_next_text: false,
            held_key: None,
            held_cmd: None,
            held_first_frame: false,
            fullscreen: false,
            toggle_fullscreen: false,
            dark_mode,
            history: Vec::new(),
            history_index: 0,
            last_save: Instant::now(),
        };
        if let Some(path) = initial_file {
            match app.open_document(&path) {
                Ok(()) => {
                    let entry = app.current_entry();
                    app.push_history(entry);
                }
                Err(e) => app.status = format!("open failed: {e}"),
            }
        } else if let Some(recent) = app.db.recent(1)?.into_iter().next() {
            let path = PathBuf::from(&recent.path);
            if path.exists() {
                app.open_document(&path)?;
                let entry = app.current_entry();
                app.push_history(entry);
                app.status = format!("Restored {}", recent.title);
            }
        }
        Ok(app)
    }

    // ---------------------------------------------------------------- geometry

    /// Recompute page offsets after opening a file, changing zoom or changing
    /// the page layout. In dual mode each row is treated as one centred group.
    fn rebuild_layout(&mut self) {
        self.page_tops.clear();
        self.page_scaled_sizes.clear();
        self.page_slot_x.clear();
        self.page_group_width.clear();
        self.page_row_height.clear();
        let Some(doc) = &self.doc else {
            self.total_doc_height = 0.0;
            return;
        };
        self.page_tops.reserve(doc.page_count);
        self.page_scaled_sizes.reserve(doc.page_count);
        self.page_slot_x.reserve(doc.page_count);
        self.page_group_width.reserve(doc.page_count);
        self.page_row_height.reserve(doc.page_count);
        let page_count = doc.page_count;
        let sizes: Vec<(f32, f32)> = (0..page_count).map(|p| doc.page_size(p)).collect();
        let mut top = 0.0;

        let push_page =
            |app: &mut Self, page: usize, top: f32, slot: f32, group_w: f32, row_h: f32| {
                let (w, h) = sizes[page];
                app.page_tops.push(top);
                app.page_scaled_sizes.push((w * app.zoom, h * app.zoom));
                app.page_slot_x.push(slot);
                app.page_group_width.push(group_w);
                app.page_row_height.push(row_h);
            };

        if self.page_layout == PageLayout::Single {
            for page in 0..page_count {
                let (w, h) = sizes[page];
                let h = h * self.zoom;
                push_page(self, page, top, 0.0, w * self.zoom, h);
                top += h + PAGE_GAP;
            }
        } else {
            for (left, right) in page_pairs(page_count, self.page_layout) {
                let left_size = left.map(|p| sizes[p]);
                let right_size = right.map(|p| sizes[p]);
                let lw = left_size.map_or(0.0, |(w, _)| w * self.zoom);
                let lh = left_size.map_or(0.0, |(_, h)| h * self.zoom);
                let rw = right_size.map_or(0.0, |(w, _)| w * self.zoom);
                let rh = right_size.map_or(0.0, |(_, h)| h * self.zoom);
                let row_h = lh.max(rh);
                let Some((group_w, left_slot, right_slot)) =
                    row_geometry(left.map(|_| lw), right.map(|_| rw))
                else {
                    continue;
                };
                if let Some(page) = left {
                    push_page(self, page, top, left_slot, group_w, row_h);
                }
                if let Some(page) = right {
                    push_page(self, page, top, right_slot, group_w, row_h);
                }
                top += row_h + PAGE_GAP;
            }
        }
        self.total_doc_height = (top - PAGE_GAP).max(0.0);
    }

    fn total_height(&self) -> f32 {
        self.total_doc_height
    }

    fn page_top(&self, page: usize) -> f32 {
        self.page_tops.get(page).copied().unwrap_or(0.0)
    }

    /// Page label from the PDF's /PageLabels tree, falling back to the
    /// physical page number when the document has no labels.
    fn page_label(&self, page: usize) -> String {
        self.doc
            .as_ref()
            .map(|doc| doc.page_label(page))
            .unwrap_or_else(|| (page + 1).to_string())
    }

    fn page_rect(&self, page: usize) -> Option<Rect> {
        let top = *self.page_tops.get(page)?;
        let (w, h) = *self.page_scaled_sizes.get(page)?;
        let group_w = self.page_group_width.get(page).copied().unwrap_or(w);
        let slot = self.page_slot_x.get(page).copied().unwrap_or(0.0);
        let x = self.offset_x + (self.viewport.x - group_w) / 2.0 + slot;
        Some(Rect::from_min_size(
            Pos2::new(x, top - self.offset_y),
            Vec2::new(w, h),
        ))
    }

    fn page_at_y(&self, y: f32) -> usize {
        if self.page_tops.is_empty() {
            return 0;
        }
        let index = self
            .page_tops
            .partition_point(|&top| top <= y)
            .saturating_sub(1);
        if index + 1 < self.page_tops.len() {
            let h = self.page_row_height.get(index).copied().unwrap_or(0.0);
            if y >= self.page_tops[index] + h + PAGE_GAP / 2.0 {
                return index + 1;
            }
        }
        index.min(self.page_tops.len() - 1)
    }

    /// Page centre relative to the centre of its row. Zero in single-page
    /// mode; negative for a left-hand page, positive for a right-hand page.
    fn page_center_offset(&self, page: usize) -> f32 {
        let (w, _) = self
            .page_scaled_sizes
            .get(page)
            .copied()
            .unwrap_or((612.0 * self.zoom, 792.0 * self.zoom));
        let group_w = self.page_group_width.get(page).copied().unwrap_or(w);
        let slot = self.page_slot_x.get(page).copied().unwrap_or(0.0);
        slot + w / 2.0 - group_w / 2.0
    }

    /// Page under the top-centre of the viewport. In dual mode several pages
    /// share a row, so x must break the tie between left and right pages.
    fn page_at_viewport_center(&self) -> usize {
        let fallback = self.page_at_y(self.offset_y);
        let x = self.viewport.x * 0.5;
        let low = fallback.saturating_sub(1);
        let high = (fallback + 1).min(self.page_tops.len().saturating_sub(1));
        for page in low..=high {
            if let Some(rect) = self.page_rect(page) {
                if rect.min.x <= x && x <= rect.max.x && rect.min.y <= 0.0 && rect.max.y >= 0.0 {
                    return page;
                }
            }
        }
        fallback
    }

    fn current_position(&self) -> (usize, f32, f32) {
        let page = self.page_at_viewport_center();
        let top = self.page_top(page);
        let (w, _) = self
            .page_scaled_sizes
            .get(page)
            .copied()
            .unwrap_or((612.0 * self.zoom, 792.0 * self.zoom));
        let center_offset = self.page_center_offset(page);
        let x = ((w / 2.0 - center_offset - self.offset_x) / self.zoom).max(0.0);
        let y = ((self.offset_y - top) / self.zoom).max(0.0);
        (page, x, y)
    }

    fn scroll_to(&mut self, page: usize, x_pts: f32, y_pts: f32) {
        self.offset_y = self.page_top(page) + y_pts * self.zoom;
        let (w, _) = self
            .page_scaled_sizes
            .get(page)
            .copied()
            .unwrap_or((self.viewport.x, self.viewport.y));
        let center_offset = self.page_center_offset(page);
        self.offset_x = w / 2.0 - center_offset - x_pts * self.zoom;
        self.clamp_scroll();
    }

    /// Jump to a page while keeping the current horizontal position.
    fn scroll_to_page(&mut self, page: usize, y_pts: f32) {
        let (_, x, _) = self.current_position();
        self.scroll_to(page, x, y_pts);
    }

    // ---------------------------------------------------------------- history

    fn current_entry(&self) -> HistoryEntry {
        let (page, x, y) = self.current_position();
        HistoryEntry {
            path: self.doc_path.clone(),
            doc_id: self.doc_id,
            page,
            x,
            y,
            zoom: self.zoom,
        }
    }

    fn same_location(a: &HistoryEntry, b: &HistoryEntry) -> bool {
        a.doc_id == b.doc_id
            && a.page == b.page
            && (a.x - b.x).abs() < 1.0
            && (a.y - b.y).abs() < 1.0
            && (a.zoom - b.zoom).abs() < 0.01
    }

    fn push_history(&mut self, entry: HistoryEntry) {
        if self
            .history
            .last()
            .is_some_and(|last| Self::same_location(last, &entry))
        {
            return;
        }
        if self.history_index + 1 < self.history.len() {
            self.history.truncate(self.history_index + 1);
        }
        self.history.push(entry);
        if self.history.len() > 100 {
            self.history.remove(0);
        }
        self.history_index = self.history.len().saturating_sub(1);
    }

    fn remember_current(&mut self) {
        let entry = self.current_entry();
        self.push_history(entry);
    }

    fn finish_navigation(&mut self) {
        let entry = self.current_entry();
        self.push_history(entry);
    }

    /// Navigate inside the current document, recording both endpoints.
    fn navigate_to(&mut self, page: usize, x: f32, y: f32) {
        self.remember_current();
        self.scroll_to(page, x, y);
        self.finish_navigation();
    }

    /// Navigate to a page while keeping the horizontal position.
    fn navigate_to_page(&mut self, page: usize, y: f32) {
        self.remember_current();
        self.scroll_to_page(page, y);
        self.finish_navigation();
    }

    /// Navigate to a location that may be in another document. `x.is_nan()`
    /// means "center the page horizontally".
    fn navigate_to_location(&mut self, path: &Path, page: usize, x: f32, y: f32) {
        self.remember_current();
        let same_doc = self.doc_path.as_deref() == Some(path);
        if !same_doc {
            if let Err(e) = self.open_document(path) {
                self.status = format!("open failed: {e}");
                return;
            }
        }
        let x = if x.is_nan() {
            let (w, _) = self
                .doc
                .as_ref()
                .map(|d| d.page_size(page))
                .unwrap_or((612.0, 792.0));
            w / 2.0
        } else {
            x
        };
        self.scroll_to(page, x, y);
        self.finish_navigation();
    }

    fn open_document_with_history(&mut self, path: &Path) -> Result<()> {
        self.remember_current();
        self.open_document(path)?;
        let entry = self.current_entry();
        self.push_history(entry);
        Ok(())
    }

    fn go_history(&mut self, direction: isize) {
        if self.history.len() < 2 {
            self.status = "no more history".to_string();
            return;
        }
        let target = (self.history_index as isize + direction)
            .clamp(0, self.history.len() as isize - 1) as usize;
        if target == self.history_index {
            self.status = "no more history".to_string();
            return;
        }
        self.history_index = target;
        let entry = self.history[target].clone();
        if let Some(path) = &entry.path {
            if self.doc_path.as_deref() != Some(path.as_path()) {
                if let Err(e) = self.open_document(path) {
                    self.status = format!("history open failed: {e}");
                    return;
                }
            }
        }
        self.zoom = entry.zoom;
        self.rebuild_layout();
        self.clear_render_cache();
        self.scroll_to(entry.page, entry.x, entry.y);
        self.status = format!("history · page {}", entry.page + 1);
    }

    fn clamp_scroll(&mut self) {
        let total = self.total_height();
        let max_y = (total - self.viewport.y + 80.0).max(0.0);
        self.offset_y = self.offset_y.clamp(0.0, max_y);
        let page = self.page_at_viewport_center();
        let group_w = self
            .page_group_width
            .get(page)
            .copied()
            .unwrap_or(self.viewport.x);
        let max_x = ((group_w - self.viewport.x).max(0.0) * 0.5 + 120.0).max(self.viewport.x * 0.5);
        self.offset_x = self.offset_x.clamp(-max_x, max_x);
    }

    fn clear_render_cache(&mut self) {
        self.textures.clear();
        self.texture_order.clear();
        self.pending_renders.clear();
    }

    fn set_zoom(&mut self, zoom: f32) {
        let (page, x, y) = self.current_position();
        self.zoom = zoom.clamp(0.25, 8.0);
        self.rebuild_layout();
        self.offset_y = self.page_top(page) + y * self.zoom;
        let (w, _) = self
            .page_scaled_sizes
            .get(page)
            .copied()
            .unwrap_or((self.viewport.x, self.viewport.y));
        let center_offset = self.page_center_offset(page);
        self.offset_x = w / 2.0 - center_offset - x * self.zoom;
        self.clear_render_cache();
        self.status = format!("Zoom {}%", (self.zoom * 100.0) as i32);
        self.clamp_scroll();
    }

    /// Switch page layout while keeping the same page and vertical position.
    /// The row is re-centred horizontally so the new arrangement is obvious;
    /// textures depend on render resolution, not on page arrangement.
    fn set_page_layout(&mut self, layout: PageLayout) {
        if self.doc.is_none() {
            self.status = "no document open".to_string();
            return;
        }
        let (page, _, y) = self.current_position();
        self.page_layout = layout;
        self.rebuild_layout();
        self.offset_y = self.page_top(page) + y * self.zoom;
        self.offset_x = 0.0;
        self.clamp_scroll();
        self.status = format!("view: {}", layout.label());
    }

    // ---------------------------------------------------------------- documents

    fn open_document(&mut self, path: &std::path::Path) -> Result<()> {
        let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let sum = checksum(&path)?;
        let doc = PdfDocument::open(&path)?;
        let title = title_from_path(&path);
        let id = self
            .db
            .upsert_document(&path, &sum, &title, doc.page_count as i32)?;
        let saved = self.db.document_by_id(id)?;
        self.doc_gen = self.doc_gen.wrapping_add(1);
        let _ = self.render_tx.send(RenderMsg::OpenDoc {
            gen: self.doc_gen,
            path: path.to_path_buf(),
        });
        self.doc = Some(doc);
        self.doc_id = Some(id);
        self.doc_path = Some(path.to_path_buf());
        self.doc_mtime = Self::file_mtime(&path);
        self.last_reload_check = Instant::now();
        self.zoom = saved
            .as_ref()
            .map(|d| d.zoom as f32)
            .filter(|z| z.is_finite() && *z > 0.0)
            .unwrap_or(1.0);
        self.page_layout = saved
            .as_ref()
            .map(|d| PageLayout::from_storage(&d.page_layout))
            .unwrap_or(PageLayout::Single);
        self.rebuild_layout();
        self.offset_y = saved.as_ref().map(|d| d.offset_y as f32).unwrap_or(0.0);
        self.offset_x = saved.as_ref().map(|d| d.offset_x as f32).unwrap_or(0.0);
        self.clear_render_cache();
        self.search = SearchState::default();
        self.selection = None;
        self.char_cache.clear();
        self.selection_rects.clear();
        self.selection_page_texts.clear();
        self.selection_text.clear();
        self.selection_drag_active = false;
        self.selected_highlight = None;
        // Undo entries are session-only and carry a doc_id. A reload can
        // change that id (e.g. when two files share an MD5), so stale entries
        // must not survive into the newly opened document.
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.reload_annotations()?;
        self.clamp_scroll();
        self.status = format!("Opened {}", title);
        Ok(())
    }

    fn reload_annotations(&mut self) -> Result<()> {
        if let Some(id) = self.doc_id {
            self.highlights = self.db.highlights(id)?;
            self.marks = self.db.marks(id)?;
            self.bookmarks = self.db.bookmarks(id)?;
        }
        Ok(())
    }

    fn file_mtime(path: &Path) -> Option<SystemTime> {
        std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok()
    }

    /// Reload when a LaTeX/ConTeXt/Typst build rewrites the open PDF, keeping
    /// the page position and the document's database identity.
    fn reload_document_if_changed(&mut self) {
        if self.last_reload_check.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.last_reload_check = Instant::now();
        let Some(path) = self.doc_path.clone() else {
            return;
        };
        let Some(mtime) = Self::file_mtime(&path) else {
            return;
        };
        if self.doc_mtime == Some(mtime) {
            return;
        }

        let (page, x, y) = self.current_position();
        let zoom = self.zoom;
        if let Ok(sum) = checksum(&path) {
            let _ = self.db.refresh_checksum(&path, &sum);
        }
        match self.open_document(&path) {
            Ok(()) => {
                self.doc_mtime = Some(mtime);
                self.set_zoom(zoom);
                self.scroll_to(page, x, y);
                self.clamp_scroll();
                self.status = "document reloaded".to_string();
            }
            Err(e) => self.status = format!("reload failed: {e}"),
        }
    }

    fn ui_bg(&self) -> Color32 {
        if self.dark_mode {
            Color32::from_gray(24)
        } else {
            Color32::from_gray(235)
        }
    }

    fn ui_fg(&self) -> Color32 {
        if self.dark_mode {
            Color32::LIGHT_GRAY
        } else {
            Color32::DARK_GRAY
        }
    }

    fn status_bg(&self) -> Color32 {
        if self.dark_mode {
            Color32::from_gray(16)
        } else {
            Color32::from_gray(215)
        }
    }

    fn open_config(&mut self, path: &Path) {
        #[cfg(target_os = "macos")]
        let opener = "open";
        #[cfg(not(target_os = "macos"))]
        let opener = "xdg-open";

        match std::process::Command::new(opener).arg(path).spawn() {
            Ok(_) => self.status = format!("opened {}", path.display()),
            Err(e) => self.status = format!("could not open {}: {e}", path.display()),
        }
    }

    fn clear_held(&mut self) {
        self.held_key = None;
        self.held_cmd = None;
        self.held_first_frame = false;
    }

    fn repeatable_movement(cmd: Command) -> bool {
        matches!(
            cmd,
            Command::ScrollDown
                | Command::ScrollUp
                | Command::ScreenDown
                | Command::ScreenUp
                | Command::HalfPageDown
                | Command::HalfPageUp
                | Command::ScrollLeft
                | Command::ScrollRight
        )
    }

    fn apply_held_input(&mut self, ctx: &egui::Context) {
        if self.prompt.is_some() || self.selector.is_some() || !self.keymap.pending().is_empty() {
            self.clear_held();
            return;
        }
        let Some(key) = self.held_key else { return };
        let Some(cmd) = self.held_cmd else { return };
        if !ctx.input(|input| input.key_down(key)) {
            self.clear_held();
            return;
        }
        // The initial tap was already applied by the keymap; subsequent frames
        // give smooth continuous scrolling without relying on OS key repeat.
        if self.held_first_frame {
            self.held_first_frame = false;
            return;
        }
        let dt = ctx.input(|input| input.stable_dt);
        self.apply_held_movement(cmd, dt);
        ctx.request_repaint();
    }

    fn apply_held_movement(&mut self, cmd: Command, dt: f32) {
        let dt = dt.min(0.1);
        match cmd {
            Command::ScrollDown => self.offset_y += 900.0 * dt,
            Command::ScrollUp => self.offset_y -= 900.0 * dt,
            Command::ScreenDown => self.offset_y += self.viewport.y * 5.5 * dt,
            Command::ScreenUp => self.offset_y -= self.viewport.y * 5.5 * dt,
            Command::HalfPageDown => self.offset_y += self.viewport.y * 3.0 * dt,
            Command::HalfPageUp => self.offset_y -= self.viewport.y * 3.0 * dt,
            Command::ScrollLeft => self.offset_x += 520.0 * dt,
            Command::ScrollRight => self.offset_x -= 520.0 * dt,
            _ => return,
        }
        self.clamp_scroll();
    }

    fn persist(&mut self) {
        if let (Some(id), Some(_)) = (self.doc_id, &self.doc) {
            if let Err(e) = self.db.save_position(
                id,
                self.zoom as f64,
                self.offset_x as f64,
                self.offset_y as f64,
                self.page_layout.storage_name(),
            ) {
                log::warn!("could not save position: {e:#}");
            }
            self.last_save = Instant::now();
        }
    }

    // ---------------------------------------------------------------- input

    fn handle_events(&mut self, ctx: &egui::Context) {
        let mut open_dialog = false;
        let mut quit = false;
        ctx.input(|input| {
            for event in &input.events {
                if quit {
                    continue;
                }
                match event {
                    egui::Event::Key {
                        key,
                        pressed: false,
                        ..
                    } => {
                        if self.held_key == Some(*key) {
                            self.clear_held();
                        }
                    }
                    egui::Event::Key {
                        key,
                        pressed: true,
                        repeat: false,
                        modifiers,
                        ..
                    } => {
                        if self.held_key.is_some() && self.held_key != Some(*key) {
                            self.clear_held();
                        }
                        self.handle_key(*key, *modifiers, &mut open_dialog, &mut quit);
                    }
                    egui::Event::Text(text) => {
                        self.handle_text(text);
                    }
                    egui::Event::MouseWheel {
                        delta,
                        modifiers,
                        unit,
                        source,
                        ..
                    } => {
                        if self.prompt.is_none()
                            && self.selector.is_none()
                            && !self.print_dialog.open
                        {
                            if modifiers.ctrl {
                                self.set_zoom(self.zoom * 1.15_f32.powf(delta.y * 0.25));
                            } else {
                                // egui's delta describes how the _content_ moves:
                                // positive y means content moves down (natural scrolling).
                                // A physical wheel reports negative y when rolled down,
                                // so wheels keep the inverted sign, while trackpads are
                                // flipped to make swipe-down advance the document like Sioyek.
                                let scale = match unit {
                                    egui::MouseWheelUnit::Point => 1.0,
                                    egui::MouseWheelUnit::Line => 42.0,
                                    egui::MouseWheelUnit::Page => ctx.content_rect().height(),
                                };
                                let trackpad = matches!(
                                    source,
                                    egui::MouseWheelSource::Trackpad
                                        | egui::MouseWheelSource::Momentum
                                );
                                let sign = if trackpad { 1.0 } else { -1.0 };
                                self.offset_y += delta.y * scale * sign;
                                self.offset_x += delta.x * scale * sign;
                                self.clamp_scroll();
                            }
                        }
                    }
                    _ => {}
                }
            }
        });
        self.open_dialog |= open_dialog;
        // A printable key that opened a prompt/selector also emits an egui Text
        // event in the same frame. Skip that one event, then always clear the
        // flag so keys without text don't swallow the next real character.
        self.suppress_next_text = false;
        if quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn handle_text(&mut self, text: &str) {
        if self.suppress_next_text {
            self.suppress_next_text = false;
            return;
        }
        if let Some(prompt) = &mut self.prompt {
            if matches!(
                prompt.kind,
                PromptKind::SetMark | PromptKind::GotoMark | PromptKind::Highlight
            ) {
                if let Some(ch) = text.chars().next() {
                    prompt.text.push(ch);
                }
            } else {
                prompt.text.push_str(text);
            }
            return;
        }
        if let Some(sel) = &mut self.selector {
            sel.query.push_str(text);
            self.update_selector_filter();
        }
    }

    fn handle_key(
        &mut self,
        key: egui::Key,
        mods: egui::Modifiers,
        open_dialog: &mut bool,
        quit: &mut bool,
    ) {
        use egui::Key;

        if self.print_dialog.open {
            self.clear_held();
            match key {
                Key::Escape => self.print_dialog.open = false,
                Key::Enter => self.submit_print_dialog(),
                _ => {}
            }
            return;
        }

        if self.prompt.is_some() || self.selector.is_some() {
            self.clear_held();
        }

        if self.prompt.is_some() {
            match key {
                Key::Escape => self.prompt = None,
                Key::Backspace => {
                    if let Some(p) = &mut self.prompt {
                        p.text.pop();
                    }
                }
                Key::Enter => self.submit_prompt(),
                _ => {}
            }
            return;
        }

        if self.selector.is_none() {
            self.selector_delete_pending = false;
        }

        if self.selector.is_some() {
            // In the highlights list, `dh` deletes the row under the cursor
            // instead of being swallowed as filter text.
            if self
                .selector
                .as_ref()
                .is_some_and(|s| s.kind == SelectorKind::Highlights)
            {
                if self.selector_delete_pending && key == Key::H {
                    self.delete_selected_selector_highlight();
                    return;
                }
                if key == Key::D {
                    self.selector_delete_pending = true;
                    return;
                }
                self.selector_delete_pending = false;
            }
            match key {
                Key::Escape => {
                    self.selector = None;
                    self.selector_delete_pending = false;
                }
                Key::Backspace => {
                    if let Some(s) = &mut self.selector {
                        s.query.pop();
                    }
                    self.update_selector_filter();
                }
                Key::ArrowDown | Key::Tab => {
                    if let Some(s) = &mut self.selector {
                        if !s.order.is_empty() {
                            s.selected = (s.selected + 1) % s.order.len();
                        }
                    }
                }
                Key::ArrowUp => {
                    if let Some(s) = &mut self.selector {
                        if !s.order.is_empty() {
                            s.selected = s.selected.saturating_sub(1);
                        }
                    }
                }
                Key::Enter => {
                    self.selector_delete_pending = false;
                    self.activate_selector(open_dialog, quit);
                }
                _ => {}
            }
            return;
        }

        if mods.ctrl || mods.alt || mods.mac_cmd {
            if let Some((cmd, n)) = self
                .keymap
                .handle(Stroke::from_event(key, mods), self.count)
            {
                self.count = 0;
                self.execute(cmd, n, open_dialog, quit);
                if Self::repeatable_movement(cmd) {
                    self.held_key = Some(key);
                    self.held_cmd = Some(cmd);
                    self.held_first_frame = true;
                }
            } else if self.keymap.pending().is_empty() {
                self.count = 0;
            }
            return;
        }

        if let Some(digit) = digit_from_key(key) {
            if self.keymap.pending().is_empty() {
                self.count = self.count.saturating_mul(10).saturating_add(digit);
                self.status = format!("count {}", self.count);
                return;
            }
        }

        match key {
            Key::Escape => {
                self.keymap.reset();
                self.count = 0;
                self.clear_selection();
                self.clear_held();
            }
            _ => {
                if let Some((cmd, n)) = self
                    .keymap
                    .handle(Stroke::from_event(key, mods), self.count)
                {
                    self.count = 0;
                    self.execute(cmd, n, open_dialog, quit);
                    if Self::repeatable_movement(cmd) {
                        self.held_key = Some(key);
                        self.held_cmd = Some(cmd);
                        self.held_first_frame = true;
                    }
                } else if self.keymap.pending().is_empty() {
                    self.count = 0;
                } else {
                    self.status = format!("key: {}", self.keymap.pending());
                }
            }
        }
    }

    fn execute(&mut self, cmd: Command, n: usize, open_dialog: &mut bool, quit: &mut bool) {
        match cmd {
            Command::Quit => *quit = true,
            Command::Help => self.show_help = !self.show_help,
            Command::OpenDocument => *open_dialog = true,
            Command::OpenRecent => {
                self.suppress_next_text = true;
                self.open_recent_selector();
            }
            Command::Print => {
                if self.doc_path.is_none() {
                    self.status = "no document open".to_string();
                } else {
                    self.suppress_next_text = true;
                    self.open_print_dialog();
                }
            }
            Command::GotoBeginning => {
                if n > 1 {
                    self.navigate_to_page(n.saturating_sub(1), 0.0);
                } else {
                    self.navigate_to_page(0, 0.0);
                }
            }
            Command::GotoEnd => {
                self.remember_current();
                let total = self.total_height();
                self.offset_y = (total - self.viewport.y).max(0.0);
                self.clamp_scroll();
                self.finish_navigation();
            }
            Command::GotoPage => {
                self.suppress_next_text = true;
                self.prompt = Some(Prompt {
                    kind: PromptKind::GotoPage,
                    label: "page / label:",
                    text: String::new(),
                });
            }
            Command::GotoToc => {
                self.suppress_next_text = true;
                self.open_toc_selector();
            }
            Command::ScreenDown => {
                self.offset_y += self.viewport.y * 0.9 * n as f32;
                self.clamp_scroll();
            }
            Command::ScreenUp => {
                self.offset_y -= self.viewport.y * 0.9 * n as f32;
                self.clamp_scroll();
            }
            Command::HalfPageDown => {
                self.offset_y += self.viewport.y * 0.45 * n as f32;
                self.clamp_scroll();
            }
            Command::HalfPageUp => {
                self.offset_y -= self.viewport.y * 0.45 * n as f32;
                self.clamp_scroll();
            }
            Command::ScrollDown => {
                self.offset_y += 48.0 * n as f32;
                self.clamp_scroll();
            }
            Command::ScrollUp => {
                self.offset_y -= 48.0 * n as f32;
                self.clamp_scroll();
            }
            Command::NextPage => {
                let (p, _, _) = self.current_position();
                self.navigate_to_page(p + n, 0.0);
            }
            Command::PrevPage => {
                let (p, _, _) = self.current_position();
                self.navigate_to_page(p.saturating_sub(n), 0.0);
            }
            Command::HistoryBack => self.go_history(-1),
            Command::HistoryForward => self.go_history(1),
            Command::ScrollLeft => {
                self.offset_x += 60.0 * n as f32;
                self.clamp_scroll();
            }
            Command::ScrollRight => {
                self.offset_x -= 60.0 * n as f32;
                self.clamp_scroll();
            }
            Command::ZoomIn => self.set_zoom(self.zoom * 1.15_f32.powi(n as i32)),
            Command::ZoomOut => self.set_zoom(self.zoom / 1.15_f32.powi(n as i32)),
            Command::FitWidth => {
                if let Some(doc) = &self.doc {
                    let (page, _, _) = self.current_position();
                    let (w, _) = doc.page_size(page);
                    let group_w = self
                        .page_group_width
                        .get(page)
                        .copied()
                        .unwrap_or(w * self.zoom);
                    let group_pts = (group_w / self.zoom).max(1.0);
                    self.set_zoom(((self.viewport.x - 40.0) / group_pts).clamp(0.25, 8.0));
                    self.offset_x = 0.0;
                }
            }
            Command::FitWidthNoMargins => {
                if let Some(doc) = &self.doc {
                    let (page, _, _) = self.current_position();
                    if let Ok((x0, _, x1, _)) = doc.content_bounds(page) {
                        let content_w = (x1 - x0).max(1.0);
                        let (full_w, _) = doc.page_size(page);
                        let group_w = self
                            .page_group_width
                            .get(page)
                            .copied()
                            .unwrap_or(full_w * self.zoom);
                        let group_pts = (group_w / self.zoom).max(1.0);
                        let visible_pts = (group_pts * content_w / full_w.max(1.0)).max(1.0);
                        let new_zoom = ((self.viewport.x - 40.0) / visible_pts).clamp(0.25, 8.0);
                        self.set_zoom(new_zoom);
                        let group_w = self.page_group_width.get(page).copied().unwrap_or(0.0);
                        let slot = self.page_slot_x.get(page).copied().unwrap_or(0.0);
                        let content_center = (x0 + x1) * 0.5;
                        self.offset_x = group_w / 2.0 - slot - content_center * self.zoom;
                        self.clamp_scroll();
                    }
                }
            }
            Command::ToggleFullscreen => self.toggle_fullscreen = true,
            Command::ToggleDarkMode => {
                self.dark_mode = !self.dark_mode;
                self.clear_render_cache();
                if let Err(e) = save_dark_mode(self.dark_mode) {
                    log::warn!("could not save dark mode: {e:#}");
                }
                self.status = if self.dark_mode {
                    "dark mode on".to_string()
                } else {
                    "dark mode off".to_string()
                };
            }
            Command::CyclePageLayout => {
                let next = self.page_layout.next();
                self.set_page_layout(next);
            }
            Command::SinglePage => self.set_page_layout(PageLayout::Single),
            Command::DualPageEvenLeft => self.set_page_layout(PageLayout::DualEvenLeft),
            Command::DualPageOddLeft => self.set_page_layout(PageLayout::DualOddLeft),
            Command::OpenKeysConfig => self.open_config(&keymap_path()),
            Command::OpenPrefsConfig => self.open_config(&prefs_path()),
            Command::CommandPalette => {
                self.suppress_next_text = true;
                self.open_command_selector();
            }
            Command::Search => {
                self.suppress_next_text = true;
                self.prompt = Some(Prompt {
                    kind: PromptKind::Search,
                    label: "/",
                    text: String::new(),
                });
            }
            Command::NextItem | Command::PrevItem => {
                if self.search.hits.is_empty() {
                    self.status = "no search results".to_string();
                    return;
                }
                let len = self.search.hits.len();
                if cmd == Command::NextItem {
                    self.search.current = (self.search.current + n) % len;
                } else {
                    self.search.current = (self.search.current + len - (n % len)) % len;
                }
                let hit = self.search.hits[self.search.current].clone();
                self.navigate_to_page(hit.page, hit.rect.y0.max(0.0) - 40.0);
                self.status = format!(
                    "search '{}' {}/{}",
                    self.search.query,
                    self.search.current + 1,
                    self.search.hits.len()
                );
            }
            Command::AddBookmark => {
                self.suppress_next_text = true;
                self.prompt = Some(Prompt {
                    kind: PromptKind::Bookmark,
                    label: "bookmark:",
                    text: String::new(),
                });
            }
            Command::ShowBookmarks => {
                self.suppress_next_text = true;
                self.open_bookmarks_selector();
            }
            Command::ShowAllBookmarks => {
                self.suppress_next_text = true;
                self.open_all_bookmarks_selector();
            }
            Command::DeleteBookmark => self.delete_nearest_bookmark(),
            Command::SetMark => {
                self.suppress_next_text = true;
                self.prompt = Some(Prompt {
                    kind: PromptKind::SetMark,
                    label: "mark symbol:",
                    text: String::new(),
                });
            }
            Command::GotoMark => {
                self.suppress_next_text = true;
                self.prompt = Some(Prompt {
                    kind: PromptKind::GotoMark,
                    label: "goto mark:",
                    text: String::new(),
                });
            }
            Command::AddHighlight => {
                self.suppress_next_text = true;
                self.prompt = Some(Prompt {
                    kind: PromptKind::Highlight,
                    label: "highlight type (a-z):",
                    text: String::new(),
                });
            }
            Command::HighlightLabeled(kind) => self.add_highlight(kind),
            Command::ShowHighlights => {
                self.suppress_next_text = true;
                self.open_highlights_selector();
            }
            Command::ShowAllHighlights => {
                self.suppress_next_text = true;
                self.open_all_highlights_selector();
            }
            Command::DeleteHighlight => self.delete_selected_highlight(),
            Command::Yank => {
                let text = self.selection_text.trim();
                if text.is_empty() {
                    self.status = "nothing selected to copy".to_string();
                } else {
                    self.pending_yank = true;
                    let words = text.split_whitespace().count();
                    self.status = format!("copied {words} word(s) to clipboard");
                }
            }
            Command::Undo => self.undo(),
            Command::Redo => self.redo(),
            Command::ExportAnnotationsJson => {
                self.pending_export = Some(ExportFormat::Json);
                self.status = "choose where to save annotations (JSON)".to_string();
            }
            Command::ExportAnnotationsMarkdown => {
                self.pending_export = Some(ExportFormat::Markdown);
                self.status = "choose where to save annotations (Markdown)".to_string();
            }
        }
    }

    // ---------------------------------------------------------------- prompts

    /// Validate a CUPS page range such as `1-3,5` against the document length.
    fn parse_page_range(text: &str, page_count: usize) -> Option<String> {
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

    fn cups_printers() -> (Vec<String>, Option<String>) {
        let mut printers = Vec::new();
        if let Ok(output) = std::process::Command::new("lpstat").arg("-p").output() {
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

        let default = std::process::Command::new("lpstat")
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

        if let Some(name) = &default {
            if !printers.contains(name) {
                printers.insert(0, name.clone());
            } else {
                printers.sort_by_key(|p| p != name);
            }
        } else {
            printers.sort();
        }
        printers.dedup();
        (printers, default)
    }

    fn open_print_dialog(&mut self) {
        let (printers, default) = Self::cups_printers();
        let selected = default
            .as_ref()
            .and_then(|name| printers.iter().position(|p| p == name))
            .unwrap_or(0);
        let current_page = self.current_position().0 + 1;
        self.print_dialog = PrintDialog {
            open: true,
            printers,
            selected,
            default_printer: default,
            mode: PrintRangeMode::All,
            range: current_page.to_string(),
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
        };
    }

    fn submit_print_dialog(&mut self) {
        let Some(path) = self.doc_path.clone() else {
            self.status = "no document open".to_string();
            return;
        };
        let dialog = self.print_dialog.clone();
        let Some(printer) = dialog.printers.get(dialog.selected).cloned() else {
            self.print_dialog.error = Some("no printer selected".to_string());
            return;
        };
        let page_count = self.doc.as_ref().map(|d| d.page_count).unwrap_or(0);
        let range = match dialog.mode {
            PrintRangeMode::All => String::new(),
            PrintRangeMode::Current => (self.current_position().0 + 1).to_string(),
            PrintRangeMode::Range => {
                if dialog.range.trim().is_empty() {
                    self.print_dialog.error = Some("enter a page range".to_string());
                    return;
                }
                match Self::parse_page_range(&dialog.range, page_count) {
                    Some(range) => range,
                    None => {
                        self.print_dialog.error =
                            Some(format!("invalid range (1-{})", page_count.max(1)));
                        return;
                    }
                }
            }
        };
        if dialog.copies == 0 || dialog.copies > 99 {
            self.print_dialog.error = Some("copies must be 1-99".to_string());
            return;
        }
        if dialog.number_up == 0 || dialog.number_up > 9 {
            self.print_dialog.error = Some("pages per sheet must be 1-9".to_string());
            return;
        }
        if dialog.scale_percent < 10 || dialog.scale_percent > 400 {
            self.print_dialog.error = Some("scale must be 10-400%".to_string());
            return;
        }

        // Translate the dialog options into CUPS job options. Sending the
        // original PDF to `lp` keeps vector output and lets the print filters
        // handle paper size, duplexing, scaling and number-up.
        let mut opts: Vec<String> = Vec::new();
        if let Some(media) = dialog.paper.cups() {
            opts.push(format!("media={media}"));
        }
        if dialog.use_document_size {
            if let Some(doc) = &self.doc {
                let (mut width, mut height) = doc.page_size(0);
                let landscape = dialog.orientation == PrintOrientation::Landscape
                    || (dialog.auto_rotate && width > height);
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
        let landscape = dialog.orientation == PrintOrientation::Landscape
            || (dialog.auto_rotate
                && self
                    .doc
                    .as_ref()
                    .is_some_and(|doc| doc.page_size(0).0 > doc.page_size(0).1));
        if landscape {
            opts.push("landscape".to_string());
        }
        opts.push(format!("sides={}", dialog.sides.cups()));
        if let Some(page_set) = dialog.page_set.cups() {
            opts.push(format!("page-set={page_set}"));
        }
        if dialog.collate {
            opts.push("collate=true".to_string());
        }
        if dialog.reverse {
            opts.push("outputorder=reverse".to_string());
        }
        if dialog.number_up > 1 {
            opts.push(format!("number-up={}", dialog.number_up));
            opts.push("number-up-layout=lrtb".to_string());
        }
        match dialog.scale {
            // CUPS exposes one "fit to page" behaviour; both xreader-style
            // shrink and fit map onto it.
            PrintScale::Shrink | PrintScale::Fit => opts.push("fit-to-page".to_string()),
            PrintScale::Custom => opts.push(format!("scaling={}", dialog.scale_percent)),
            PrintScale::None => {}
        }

        let mut cmd = std::process::Command::new("lp");
        cmd.arg("-n")
            .arg(dialog.copies.to_string())
            .arg("-d")
            .arg(&printer);
        if !range.is_empty() {
            cmd.arg("-P").arg(&range);
        }
        for opt in opts {
            cmd.arg("-o").arg(opt);
        }
        cmd.arg(path);
        match cmd.spawn() {
            Ok(_) => {
                self.print_dialog.open = false;
                self.print_dialog.error = None;
                self.status = format!(
                    "printing to {} · {} copy(s) · pages {} · {} · {}",
                    printer,
                    dialog.copies,
                    if range.is_empty() { "all" } else { &range },
                    dialog.paper.cups().unwrap_or("printer default"),
                    dialog.sides.cups()
                );
            }
            Err(e) => self.print_dialog.error = Some(format!("print failed: {e}")),
        }
    }

    fn submit_prompt(&mut self) {
        let Some(prompt) = self.prompt.take() else {
            return;
        };
        let text = prompt.text.trim().to_string();
        match prompt.kind {
            PromptKind::Search => {
                if let Err(e) = self.run_search(&text) {
                    self.status = format!("search failed: {e}");
                }
            }
            PromptKind::GotoPage => {
                let target = if let Ok(number) = text.parse::<usize>() {
                    Some(number.saturating_sub(1))
                } else {
                    self.doc.as_ref().and_then(|doc| doc.resolve_label(&text))
                };
                if let Some(page) = target {
                    self.navigate_to_page(page, 0.0);
                    self.status = format!("page {} ({})", self.page_label(page), page + 1);
                } else {
                    self.status = "invalid page number or label".to_string();
                }
            }
            PromptKind::Bookmark => {
                if let Some(id) = self.doc_id {
                    let (page, x, y) = self.current_position();
                    let desc = if !text.is_empty() {
                        text
                    } else {
                        let selected = self.selection_text.trim();
                        if selected.is_empty() {
                            format!("page {}", page + 1)
                        } else if selected.chars().count() > 80 {
                            format!("{}…", selected.chars().take(79).collect::<String>())
                        } else {
                            selected.to_string()
                        }
                    };
                    match self.db.add_bookmark(id, &desc, page as i32, x, y) {
                        Ok(new_id) => {
                            if let Ok(Some(bookmark)) = self.db.bookmark_by_id(new_id) {
                                self.record_undo(|doc_id| UndoOp::BookmarkAdded(doc_id, bookmark));
                            }
                            self.reload_annotations().ok();
                            self.status = format!("bookmark added: {desc} · u to undo");
                        }
                        Err(e) => self.status = format!("bookmark failed: {e}"),
                    }
                }
            }
            PromptKind::SetMark => {
                if let Some(symbol) = text.chars().next() {
                    if let Some(id) = self.doc_id {
                        let (page, x, y) = self.current_position();
                        let s = symbol.to_string();
                        match self.db.set_mark(id, &s, page as i32, x, y, self.zoom) {
                            Ok(_) => {
                                self.reload_annotations().ok();
                                self.status = format!("mark {s} set");
                            }
                            Err(e) => self.status = format!("mark failed: {e}"),
                        }
                    }
                }
            }
            PromptKind::GotoMark => {
                if let Some(symbol) = text.chars().next() {
                    self.goto_mark(symbol);
                }
            }
            PromptKind::Highlight => {
                let kind = text.chars().next().unwrap_or('a').to_ascii_lowercase();
                self.add_highlight(kind);
            }
        }
    }

    fn goto_mark(&mut self, symbol: char) {
        let Some(id) = self.doc_id else { return };
        let s = symbol.to_string();
        if let Ok(Some(mark)) = self.db.find_mark(id, &s) {
            self.navigate_to(mark.page as usize, mark.x, mark.y);
            self.status = format!("jumped to mark {s}");
            return;
        }
        if symbol.is_ascii_uppercase() {
            if let Ok(Some((other_id, mark))) = self.db.find_doc_with_mark(&s) {
                if let Some(record) = self.db.document_by_id(other_id).ok().flatten() {
                    let path = PathBuf::from(&record.path);
                    if path.exists() {
                        self.remember_current();
                        if self.open_document(&path).is_ok() {
                            self.set_zoom(mark.zoom);
                            self.scroll_to(mark.page as usize, mark.x, mark.y);
                            self.finish_navigation();
                            self.status = format!("jumped to global mark {s}");
                            return;
                        }
                    }
                }
            }
        }
        self.status = format!("mark {s} not found");
    }

    fn run_search(&mut self, query: &str) -> Result<()> {
        let Some(doc) = &self.doc else {
            self.status = "no document open".to_string();
            return Ok(());
        };
        let hits = doc.search(query, 256)?;
        self.search = SearchState {
            query: query.to_string(),
            current: 0,
            hits,
        };
        if let Some(hit) = self.search.hits.first().cloned() {
            self.navigate_to_page(hit.page, hit.rect.y0.max(0.0) - 40.0);
        }
        self.status = format!("{} result(s) for '{}'", self.search.hits.len(), query);
        Ok(())
    }

    // ---------------------------------------------------------------- selection

    fn point_in_page(pos: Pos2, prect: Rect, zoom: f32) -> Pos2 {
        Pos2::new((pos.x - prect.min.x) / zoom, (pos.y - prect.min.y) / zoom)
    }

    /// Find the word under a point, with a small tolerance so clicking the
    /// gap between two words still selects the nearer one.
    fn word_at(&self, page: usize, point: Pos2) -> Option<Word> {
        let words = self.doc.as_ref()?.words(page).ok()?;
        let mut best: Option<(f32, Word)> = None;
        for word in words {
            let r = &word.rect;
            let inside = r.x0 <= point.x && point.x <= r.x1 && r.y0 <= point.y && point.y <= r.y1;
            if inside {
                return Some(word);
            }
            let cx = (r.x0 + r.x1) * 0.5;
            let cy = (r.y0 + r.y1) * 0.5;
            let dx = (point.x - cx).abs().max(0.0);
            let dy = (point.y - cy).abs().max(0.0);
            let dist = (dx * dx + dy * dy).sqrt();
            let tolerance = (r.y1 - r.y0).max(4.0) * 1.5;
            if dist <= tolerance && best.as_ref().map_or(true, |(d, _)| dist < *d) {
                best = Some((dist, word));
            }
        }
        best.map(|(_, word)| word)
    }

    fn clear_selection(&mut self) {
        self.selection = None;
        self.selection_text.clear();
        self.selection_rects.clear();
        self.selection_page_texts.clear();
        self.selection_drag_active = false;
    }

    fn chars_for_page(&mut self, page: usize) -> &[SelectableChar] {
        if !self.char_cache.contains_key(&page) {
            let chars = self
                .doc
                .as_ref()
                .map(|doc| doc.chars(page))
                .unwrap_or_default();
            self.char_cache.insert(page, chars);
        }
        self.char_cache
            .get(&page)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Nearest glyph to a page-local point. A point inside a glyph always wins
    /// over the surrounding whitespace so dragging feels anchored to text.
    fn nearest_char_index(chars: &[SelectableChar], point: Pos2) -> Option<usize> {
        let mut best: Option<(f32, usize)> = None;
        for (index, glyph) in chars.iter().enumerate() {
            let r = &glyph.rect;
            if r.x0 <= point.x && point.x <= r.x1 && r.y0 <= point.y && point.y <= r.y1 {
                return Some(index);
            }
            let cx = (r.x0 + r.x1) * 0.5;
            let cy = (r.y0 + r.y1) * 0.5;
            let dx = (point.x - cx).abs();
            let dy = (point.y - cy).abs();
            let dist = (dx * dx + dy * dy).sqrt();
            let tolerance = (r.y1 - r.y0).max(3.0) * 2.0;
            if dist <= tolerance && best.map_or(true, |(d, _)| dist < d) {
                best = Some((dist, index));
            }
        }
        best.map(|(_, index)| index)
    }

    fn char_index_at(&mut self, page: usize, point: Pos2) -> Option<usize> {
        let chars = self.chars_for_page(page);
        Self::nearest_char_index(chars, point)
    }

    fn rect_distance_sq(rect: Rect, pos: Pos2) -> f32 {
        let dx = (rect.min.x - pos.x).max(0.0).max(pos.x - rect.max.x);
        let dy = (rect.min.y - pos.y).max(0.0).max(pos.y - rect.max.y);
        dx * dx + dy * dy
    }

    /// Page and glyph under a pointer during a drag. The pointer may be in the
    /// gap between pages, so choose the nearest page and clamp into its box.
    fn page_char_at_drag_point(&mut self, pos: Pos2) -> Option<(usize, usize)> {
        let page_count = self.doc.as_ref()?.page_count;
        if page_count == 0 {
            return None;
        }
        let base = self.page_at_y(self.offset_y + pos.y);
        let lo = base.saturating_sub(1);
        let hi = (base + 1).min(page_count - 1);
        let mut best: Option<(f32, usize, Rect)> = None;
        for page in lo..=hi {
            let Some(rect) = self.page_rect(page) else {
                continue;
            };
            let dist = Self::rect_distance_sq(rect, pos);
            if best.as_ref().map_or(true, |(d, _, _)| dist < *d) {
                best = Some((dist, page, rect));
            }
        }
        let (_, page, rect) = best?;
        let point = Self::point_in_page(pos, rect, self.zoom);
        let (w, h) = self
            .page_scaled_sizes
            .get(page)
            .copied()
            .unwrap_or((rect.width(), rect.height()));
        let clamped = Pos2::new(point.x.clamp(0.0, w), point.y.clamp(0.0, h));
        let index = self
            .char_index_at(page, clamped)
            .or_else(|| self.char_index_at(page, point))?;
        Some((page, index))
    }

    /// Continue an active selection drag from the global pointer position.
    /// Near the viewport edges the document scrolls so a drag can cross pages
    /// that are not visible yet.
    fn update_selection_drag(&mut self, ctx: &egui::Context, content_rect: Rect, blocked: bool) {
        if blocked {
            self.selection_drag_active = false;
            return;
        }
        if !self.selection_drag_active {
            return;
        }
        let (down, pointer, dt) = ctx.input(|input| {
            (
                input.pointer.primary_down(),
                input.pointer.latest_pos(),
                input.stable_dt,
            )
        });
        if !down {
            self.selection_drag_active = false;
            return;
        }
        let Some(pos) = pointer else { return };

        let edge = 36.0;
        let mut scroll_delta = 0.0;
        if pos.y < content_rect.min.y + edge {
            let strength = 1.0 - ((pos.y - content_rect.min.y) / edge).clamp(0.0, 1.0);
            scroll_delta = -900.0 * strength * dt.min(0.1);
        } else if pos.y > content_rect.max.y - edge {
            let strength = 1.0 - ((content_rect.max.y - pos.y) / edge).clamp(0.0, 1.0);
            scroll_delta = 900.0 * strength * dt.min(0.1);
        }
        if scroll_delta.abs() > 0.0 {
            self.offset_y += scroll_delta;
            self.clamp_scroll();
            ctx.request_repaint();
        }

        if let (Some(head), Some(sel)) = (self.page_char_at_drag_point(pos), self.selection) {
            if head != sel.end {
                self.selection = Some(Selection {
                    start: sel.start,
                    end: head,
                });
                self.refresh_selection();
            }
        }
    }

    /// Glyph range covered by a MuPDF word box, used for double-clicks.
    fn char_range_for_rect(&mut self, page: usize, rect: &RectPoints) -> Option<(usize, usize)> {
        let chars = self.chars_for_page(page);
        let mut range: Option<(usize, usize)> = None;
        for (index, glyph) in chars.iter().enumerate() {
            let cx = (glyph.rect.x0 + glyph.rect.x1) * 0.5;
            let cy = (glyph.rect.y0 + glyph.rect.y1) * 0.5;
            if cx < rect.x0 - 0.5 || cx > rect.x1 + 0.5 {
                continue;
            }
            if cy < rect.y0 - 1.0 || cy > rect.y1 + 1.0 {
                continue;
            }
            range = Some(match range {
                Some((first, _)) => (first, index),
                None => (index, index),
            });
        }
        range
    }

    /// Whole reading-order line under a point, used for triple-clicks.
    fn line_char_range(&mut self, page: usize, point: Pos2) -> Option<(usize, usize)> {
        let chars = self.chars_for_page(page);
        let anchor = Self::nearest_char_index(chars, point)?;
        let line = chars.get(anchor)?.line;
        let mut range = (anchor, anchor);
        for (index, glyph) in chars.iter().enumerate() {
            if glyph.line == line {
                range.0 = range.0.min(index);
                range.1 = range.1.max(index);
            }
        }
        Some(range)
    }

    fn clamp_position(&mut self, pos: (usize, usize)) -> Option<(usize, usize)> {
        let len = self.chars_for_page(pos.0).len();
        if len == 0 {
            return None;
        }
        Some((pos.0, pos.1.min(len - 1)))
    }

    /// Set both endpoints of a selection. Coordinates are page-local glyph
    /// indices; endpoints may be on different pages and may be in either order.
    fn select_positions(&mut self, start: (usize, usize), end: (usize, usize)) {
        let (Some(start), Some(end)) = (self.clamp_position(start), self.clamp_position(end))
        else {
            self.clear_selection();
            self.status = "no selectable text on this page".to_string();
            return;
        };
        self.selection = Some(Selection { start, end });
        self.refresh_selection();
    }

    fn select_chars(&mut self, page: usize, anchor: usize, head: usize) {
        self.select_positions((page, anchor), (page, head));
    }

    /// Build copied text and tight per-word boxes between two glyph indices.
    /// Only adjacent glyphs are merged, so the overlay follows the text instead
    /// of painting one rectangle across the whole dragged area.
    fn chars_to_selection(
        chars: &[SelectableChar],
        anchor: usize,
        head: usize,
    ) -> (String, Vec<(f32, f32, f32, f32)>) {
        let (lo, hi) = (anchor.min(head), anchor.max(head));
        if lo >= chars.len() || hi >= chars.len() {
            return (String::new(), Vec::new());
        }

        let mut text = String::new();
        let mut line_text = String::new();
        let mut current_line: Option<usize> = None;
        let mut rects = Vec::new();
        let mut span: Option<(usize, (f32, f32, f32, f32))> = None;

        for glyph in &chars[lo..=hi] {
            if current_line != Some(glyph.line) {
                if current_line.is_some() {
                    while line_text.ends_with(' ') {
                        line_text.pop();
                    }
                    text.push_str(&line_text);
                    text.push('\n');
                    line_text.clear();
                }
                current_line = Some(glyph.line);
            }
            match glyph.ch {
                '\n' | '\r' => {}
                c if c.is_whitespace() => {
                    if !line_text.ends_with(' ') {
                        line_text.push(' ');
                    }
                }
                c => line_text.push(c),
            }

            let (x0, y0, x1, y1) = glyph.rect.tuple();
            if x1 <= x0 + 0.1 || y1 <= y0 + 0.1 {
                continue;
            }
            let gap = (y1 - y0) * 0.35;
            match &mut span {
                Some((line, acc)) if *line == glyph.line && x0 <= acc.2 + gap => {
                    acc.0 = acc.0.min(x0);
                    acc.1 = acc.1.min(y0);
                    acc.2 = acc.2.max(x1);
                    acc.3 = acc.3.max(y1);
                }
                _ => {
                    if let Some((_, acc)) = span.take() {
                        rects.push(acc);
                    }
                    span = Some((glyph.line, (x0, y0, x1, y1)));
                }
            }
        }
        while line_text.ends_with(' ') {
            line_text.pop();
        }
        text.push_str(&line_text);
        if let Some((_, acc)) = span.take() {
            rects.push(acc);
        }
        (text, rects)
    }

    /// Rebuild copied text and per-page overlay boxes between two glyph indices.
    /// Pages always contribute in reading order, even when the drag went up.
    fn refresh_selection(&mut self) {
        let Some(sel) = self.selection else {
            return;
        };
        let ((first_page, first_idx), (last_page, last_idx)) = sel.ordered();
        let mut page_texts = HashMap::new();
        let mut page_rects = HashMap::new();
        let mut full_text = String::new();

        for page in first_page..=last_page {
            let chars = self.chars_for_page(page);
            if chars.is_empty() {
                continue;
            }
            let lo = if page == first_page { first_idx } else { 0 };
            let hi = if page == last_page {
                last_idx
            } else {
                chars.len() - 1
            };
            let (text, rects) = Self::chars_to_selection(chars, lo, hi);
            if rects.is_empty() {
                continue;
            }
            if !full_text.is_empty() {
                full_text.push('\n');
            }
            full_text.push_str(&text);
            page_texts.insert(page, text);
            page_rects.insert(page, rects);
        }

        if page_rects.is_empty() {
            self.clear_selection();
            self.status = "no text under cursor".to_string();
            return;
        }
        self.selection_text = full_text;
        self.selection_page_texts = page_texts;
        self.selection_rects = page_rects;
        let words = self.selection_text.split_whitespace().count();
        let pages = self.selection_rects.len();
        self.status = if pages > 1 {
            format!("selected {words} word(s) on {pages} pages — y to copy, h + letter to label")
        } else {
            format!("selected {words} word(s) — y to copy, h + letter to label")
        };
    }

    fn add_highlight(&mut self, kind: char) {
        let kind = kind.to_ascii_lowercase();
        if self.selection_rects.is_empty() {
            self.status = "select text first (drag, double-click or triple-click)".to_string();
            return;
        }
        let Some(id) = self.doc_id else {
            return;
        };
        let mut pages: Vec<usize> = self.selection_rects.keys().copied().collect();
        pages.sort_unstable();
        let mut first_id = None;
        let mut added_rows = Vec::new();
        let mut error = None;
        for page in pages {
            let rects = self.selection_rects.get(&page).cloned().unwrap_or_default();
            let text = self
                .selection_page_texts
                .get(&page)
                .cloned()
                .unwrap_or_default();
            match self
                .db
                .add_highlight(id, &kind.to_string(), page as i32, &text, &rects)
            {
                Ok(new_id) => {
                    if first_id.is_none() {
                        first_id = Some(new_id);
                    }
                    if let Ok(Some(highlight)) = self.db.highlight_by_id(new_id) {
                        added_rows.push(highlight);
                    }
                }
                Err(e) => error = Some(e.to_string()),
            }
        }
        if added_rows.is_empty() {
            self.status = format!(
                "highlight failed: {}",
                error.unwrap_or_else(|| "nothing selected".to_string())
            );
            return;
        }
        self.record_undo(|doc_id| UndoOp::HighlightsAdded(doc_id, added_rows));
        self.reload_annotations().ok();
        self.selected_highlight = first_id;
        let count_pages = self.selection_rects.len();
        self.clear_selection();
        self.status = if count_pages > 1 {
            format!("highlight {kind} added on {count_pages} pages · u to undo")
        } else {
            format!("highlight {kind} added · u to undo")
        };
    }

    fn delete_selected_highlight(&mut self) {
        let Some(id) = self.selected_highlight else {
            self.status = "select a highlight first".to_string();
            return;
        };
        let Some(highlight) = self.db.highlight_by_id(id).ok().flatten() else {
            self.status = "highlight not found".to_string();
            return;
        };
        if let Err(e) = self.db.delete_highlight(id) {
            self.status = format!("delete failed: {e}");
            return;
        }
        self.record_undo(|doc_id| UndoOp::HighlightDeleted(doc_id, highlight));
        self.reload_annotations().ok();
        self.selected_highlight = None;
        self.status = "highlight deleted · u to undo".to_string();
    }

    /// Delete the highlight currently highlighted in the `gh` selector.
    fn delete_selected_selector_highlight(&mut self) {
        self.selector_delete_pending = false;
        let (id, query, selected, kind) = {
            let Some(selector) = &self.selector else {
                return;
            };
            let Some(&index) = selector.order.get(selector.selected) else {
                return;
            };
            let id = match selector.items[index].action {
                SelectorAction::GotoHighlight(id) => id,
                _ => return,
            };
            (id, selector.query.clone(), selector.selected, selector.kind)
        };
        let Some(highlight) = self.db.highlight_by_id(id).ok().flatten() else {
            self.status = "highlight not found".to_string();
            return;
        };
        if let Err(e) = self.db.delete_highlight(id) {
            self.status = format!("delete failed: {e}");
            return;
        }
        self.record_undo(|doc_id| UndoOp::HighlightDeleted(doc_id, highlight));
        self.reload_annotations().ok();
        self.selected_highlight = None;
        // Keep the list open so several old highlights can be removed in a
        // row. Preserve the filter and the cursor (clamped by the rebuild).
        if kind == SelectorKind::Highlights {
            self.open_highlights_selector_with(query, selected);
        }
        self.status = "highlight deleted from list · u to undo · dh again".to_string();
    }

    fn delete_nearest_bookmark(&mut self) {
        let (page, _, y) = self.current_position();
        let mut best: Option<(f64, i64)> = None;
        for b in &self.bookmarks {
            if b.page as usize == page {
                let d = (b.y - y).abs() as f64;
                if best.map(|(bd, _)| d < bd).unwrap_or(true) {
                    best = Some((d, b.id));
                }
            }
        }
        if let Some((_, id)) = best {
            if let Ok(Some(bookmark)) = self.db.bookmark_by_id(id) {
                if self.db.delete_bookmark(id).is_ok() {
                    self.record_undo(|doc_id| UndoOp::BookmarkDeleted(doc_id, bookmark));
                    self.reload_annotations().ok();
                    self.status = "bookmark deleted · u to undo".to_string();
                }
            }
        } else {
            self.status = "no bookmark on this page".to_string();
        }
    }

    // ------------------------------------------------------ annotation history

    fn record_undo(&mut self, make: impl FnOnce(i64) -> UndoOp) {
        let Some(doc_id) = self.doc_id else {
            return;
        };
        self.undo_stack.push(make(doc_id));
        self.redo_stack.clear();
        if self.undo_stack.len() > 100 {
            self.undo_stack.remove(0);
        }
    }

    /// `original = true` reapplies the recorded operation (redo); otherwise
    /// its inverse is applied (undo).
    fn apply_annotation_op(&self, op: &UndoOp, original: bool) -> Result<()> {
        let doc_id = op.doc_id();
        match op {
            UndoOp::BookmarkAdded(_, b) | UndoOp::BookmarkDeleted(_, b) => {
                if original == matches!(op, UndoOp::BookmarkAdded(..)) {
                    self.db.restore_bookmark(doc_id, b)?;
                } else {
                    self.db.delete_bookmark(b.id)?;
                }
            }
            UndoOp::HighlightDeleted(_, h) => {
                if original {
                    self.db.delete_highlight(h.id)?;
                } else {
                    self.db.restore_highlight(doc_id, h)?;
                }
            }
            UndoOp::HighlightsAdded(_, rows) => {
                for h in rows {
                    if original {
                        self.db.restore_highlight(doc_id, h)?;
                    } else {
                        self.db.delete_highlight(h.id)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn op_for_current_doc(&self, op: &UndoOp) -> bool {
        self.doc_id == Some(op.doc_id())
    }

    fn undo(&mut self) {
        let Some(op) = self.undo_stack.pop() else {
            self.status = "nothing to undo".to_string();
            return;
        };
        if !self.op_for_current_doc(&op) {
            self.undo_stack.push(op);
            self.status = "undo history belongs to another document".to_string();
            return;
        }
        match self.apply_annotation_op(&op, false) {
            Ok(()) => {
                self.reload_annotations().ok();
                self.selected_highlight = None;
                self.redo_stack.push(op);
                self.status = "undo · <C-r> to redo".to_string();
            }
            Err(e) => {
                self.undo_stack.push(op);
                self.status = format!("undo failed: {e}");
            }
        }
    }

    fn redo(&mut self) {
        let Some(op) = self.redo_stack.pop() else {
            self.status = "nothing to redo".to_string();
            return;
        };
        if !self.op_for_current_doc(&op) {
            self.redo_stack.push(op);
            self.status = "redo history belongs to another document".to_string();
            return;
        }
        match self.apply_annotation_op(&op, true) {
            Ok(()) => {
                self.reload_annotations().ok();
                self.undo_stack.push(op);
                self.status = "redo".to_string();
            }
            Err(e) => {
                self.redo_stack.push(op);
                self.status = format!("redo failed: {e}");
            }
        }
    }

    // -------------------------------------------------------------- export

    fn build_export(&self, format: ExportFormat) -> Option<(String, String)> {
        let id = self.doc_id?;
        let record = self.db.document_by_id(id).ok().flatten();
        let title = record
            .as_ref()
            .map(|r| r.title.clone())
            .unwrap_or_else(|| "untitled".to_string());
        let path = record.as_ref().map(|r| r.path.clone()).unwrap_or_default();
        let checksum = record
            .as_ref()
            .map(|r| r.checksum.clone())
            .unwrap_or_default();
        let label = |page: i32| self.page_label(page as usize);

        let content = match format {
            ExportFormat::Json => {
                let bookmarks: Vec<_> = self
                    .bookmarks
                    .iter()
                    .map(|b| {
                        serde_json::json!({
                            "desc": b.desc,
                            "page": b.page + 1,
                            "page_label": label(b.page),
                            "x": b.x,
                            "y": b.y,
                        })
                    })
                    .collect();
                let highlights: Vec<_> = self
                    .highlights
                    .iter()
                    .map(|h| {
                        serde_json::json!({
                            "kind": h.kind,
                            "page": h.page + 1,
                            "page_label": label(h.page),
                            "text": h.text,
                            "rects": h.rects,
                        })
                    })
                    .collect();
                let marks: Vec<_> = self
                    .marks
                    .iter()
                    .map(|m| {
                        serde_json::json!({
                            "symbol": m.symbol,
                            "page": m.page + 1,
                            "page_label": label(m.page),
                            "x": m.x,
                            "y": m.y,
                        })
                    })
                    .collect();
                serde_json::to_string_pretty(&serde_json::json!({
                    "format": "foliokey-annotations",
                    "version": 1,
                    "title": title,
                    "path": path,
                    "checksum": checksum,
                    "bookmarks": bookmarks,
                    "highlights": highlights,
                    "marks": marks,
                }))
                .ok()?
            }
            ExportFormat::Markdown => {
                let mut out = format!("# {title}\n\nSource: `{path}`\nMD5: `{checksum}`\n");
                out.push_str(&format!("\n## Bookmarks ({})\n\n", self.bookmarks.len()));
                for b in &self.bookmarks {
                    out.push_str(&format!(
                        "- p. {} ({}) — {}\n",
                        b.page + 1,
                        label(b.page),
                        b.desc
                    ));
                }
                out.push_str(&format!("\n## Highlights ({})\n", self.highlights.len()));
                for h in &self.highlights {
                    out.push_str(&format!(
                        "\n### p. {} ({}) · type {}\n\n> {}\n",
                        h.page + 1,
                        label(h.page),
                        h.kind,
                        h.text.replace('\n', "\n> ")
                    ));
                }
                out.push_str(&format!("\n## Marks ({})\n\n", self.marks.len()));
                for m in &self.marks {
                    out.push_str(&format!(
                        "- `{}` p. {} ({})\n",
                        m.symbol,
                        m.page + 1,
                        label(m.page)
                    ));
                }
                out
            }
        };
        let ext = match format {
            ExportFormat::Json => "json",
            ExportFormat::Markdown => "md",
        };
        Some((content, ext.to_string()))
    }

    fn save_annotations(&mut self, format: ExportFormat) {
        let Some((content, ext)) = self.build_export(format) else {
            self.status = "no document open".to_string();
            return;
        };
        let title = self
            .doc_id
            .and_then(|id| self.db.document_by_id(id).ok().flatten())
            .map(|r| r.title)
            .unwrap_or_else(|| "foliokey".to_string());
        let stem: String = title
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let name = format!("{stem}-annotations.{ext}");
        let mut dialog = rfd::FileDialog::new().set_file_name(&name);
        dialog = match format {
            ExportFormat::Json => dialog.add_filter("JSON", &["json"]),
            ExportFormat::Markdown => dialog.add_filter("Markdown", &["md", "markdown"]),
        };
        if let Some(path) = dialog.save_file() {
            match std::fs::write(&path, content) {
                Ok(()) => self.status = format!("annotations exported to {}", path.display()),
                Err(e) => self.status = format!("export failed: {e}"),
            }
        }
    }

    // ---------------------------------------------------------------- selectors

    fn open_recent_selector(&mut self) {
        let mut items = Vec::new();
        if let Ok(recent) = self.db.recent(200) {
            for rec in recent {
                items.push(SelectorItem {
                    label: rec.title,
                    sub: rec.path.clone(),
                    action: SelectorAction::OpenDoc(PathBuf::from(&rec.path)),
                });
            }
        }
        self.selector = Some(Selector {
            kind: SelectorKind::Recent,
            title: "Recent documents".to_string(),
            query: String::new(),
            items,
            order: Vec::new(),
            selected: 0,
            haystacks: Vec::new(),
        });
        self.update_selector_filter();
    }

    fn open_bookmarks_selector(&mut self) {
        let mut items = Vec::new();
        for b in &self.bookmarks {
            items.push(SelectorItem {
                label: b.desc.clone(),
                sub: format!("page {}", self.page_label(b.page as usize)),
                action: SelectorAction::GotoBookmark(b.id),
            });
        }
        self.selector = Some(Selector {
            kind: SelectorKind::Bookmarks,
            title: "Bookmarks".to_string(),
            query: String::new(),
            items,
            order: Vec::new(),
            selected: 0,
            haystacks: Vec::new(),
        });
        self.update_selector_filter();
    }

    fn open_highlights_selector(&mut self) {
        self.open_highlights_selector_with(String::new(), 0);
    }

    /// Rebuild the `gh` list while preserving the user's filter and cursor.
    fn open_highlights_selector_with(&mut self, query: String, selected: usize) {
        let mut items = Vec::new();
        for h in &self.highlights {
            let preview = if h.text.chars().count() > 90 {
                format!("{}…", h.text.chars().take(89).collect::<String>())
            } else {
                h.text.clone()
            };
            items.push(SelectorItem {
                label: preview,
                sub: format!(
                    "page {} · type {}",
                    self.page_label(h.page as usize),
                    h.kind
                ),
                action: SelectorAction::GotoHighlight(h.id),
            });
        }
        self.selector = Some(Selector {
            kind: SelectorKind::Highlights,
            title: "Highlights".to_string(),
            query,
            items,
            order: Vec::new(),
            selected,
            haystacks: Vec::new(),
        });
        self.update_selector_filter();
    }

    fn open_toc_selector(&mut self) {
        let mut items = Vec::new();
        if let (Some(doc), Some(path)) = (&self.doc, &self.doc_path) {
            let (_, x, _) = self.current_position();
            for (title, page) in doc.outline() {
                items.push(SelectorItem {
                    label: title,
                    sub: format!("page {}", self.page_label(page)),
                    action: SelectorAction::GotoLocation(path.clone(), page, x, 0.0),
                });
            }
        }
        if items.is_empty() {
            self.status = "no table of contents in this document".to_string();
            return;
        }
        self.selector = Some(Selector {
            kind: SelectorKind::Toc,
            title: "Table of contents".to_string(),
            query: String::new(),
            items,
            order: Vec::new(),
            selected: 0,
            haystacks: Vec::new(),
        });
        self.update_selector_filter();
    }

    fn open_all_bookmarks_selector(&mut self) {
        let mut items = Vec::new();
        if let Ok(rows) = self.db.all_bookmarks() {
            for (doc, b) in rows {
                let x = self.location_x_for(&doc);
                items.push(SelectorItem {
                    label: format!("{} — {}", doc.title, b.desc),
                    sub: format!("page {} · {}", self.page_label(b.page as usize), doc.path),
                    action: SelectorAction::GotoLocation(
                        PathBuf::from(&doc.path),
                        b.page as usize,
                        x,
                        b.y,
                    ),
                });
            }
        }
        self.selector = Some(Selector {
            kind: SelectorKind::Bookmarks,
            title: "All bookmarks".to_string(),
            query: String::new(),
            items,
            order: Vec::new(),
            selected: 0,
            haystacks: Vec::new(),
        });
        self.update_selector_filter();
    }

    fn open_all_highlights_selector(&mut self) {
        let mut items = Vec::new();
        if let Ok(rows) = self.db.all_highlights() {
            for (doc, h) in rows {
                let preview = if h.text.chars().count() > 90 {
                    format!("{}…", h.text.chars().take(89).collect::<String>())
                } else {
                    h.text.clone()
                };
                let top = h.rects.iter().map(|r| r.1).fold(f32::INFINITY, f32::min);
                let x = self.location_x_for(&doc);
                items.push(SelectorItem {
                    label: preview,
                    sub: format!(
                        "{} · page {} · type {}",
                        doc.title,
                        self.page_label(h.page as usize),
                        h.kind
                    ),
                    action: SelectorAction::GotoLocation(
                        PathBuf::from(&doc.path),
                        h.page as usize,
                        x,
                        top.max(0.0) - 40.0,
                    ),
                });
            }
        }
        self.selector = Some(Selector {
            kind: SelectorKind::Highlights,
            title: "All highlights".to_string(),
            query: String::new(),
            items,
            order: Vec::new(),
            selected: 0,
            haystacks: Vec::new(),
        });
        self.update_selector_filter();
    }

    fn location_x_for(&self, doc: &DocRecord) -> f32 {
        if self.doc_id == Some(doc.id) {
            let (_, x, _) = self.current_position();
            x
        } else {
            f32::NAN
        }
    }

    fn open_command_selector(&mut self) {
        let items = COMMANDS
            .iter()
            .map(|(name, hint, cmd)| SelectorItem {
                label: (*name).to_string(),
                sub: (*hint).to_string(),
                action: SelectorAction::RunCommand(*cmd),
            })
            .collect();
        self.selector = Some(Selector {
            kind: SelectorKind::Commands,
            title: "Commands".to_string(),
            query: String::new(),
            items,
            order: Vec::new(),
            selected: 0,
            haystacks: Vec::new(),
        });
        self.update_selector_filter();
    }

    fn update_selector_filter(&mut self) {
        let Some(sel) = &mut self.selector else {
            return;
        };
        sel.haystacks = sel
            .items
            .iter()
            .map(|i| format!("{} {}", i.label, i.sub))
            .collect();
        let pattern = Pattern::new(
            &sel.query,
            CaseMatching::Ignore,
            Normalization::Smart,
            AtomKind::Fuzzy,
        );
        let mut matcher = Matcher::new(Config::DEFAULT);
        let scored = pattern.match_list(sel.haystacks.iter(), &mut matcher);
        let mut map = HashMap::new();
        for (i, hay) in sel.haystacks.iter().enumerate() {
            map.insert(hay.as_str(), i);
        }
        sel.order = scored
            .into_iter()
            .filter_map(|(hay, _)| map.get(hay.as_str()).copied())
            .collect();
        if sel.order.is_empty() {
            sel.order = (0..sel.items.len()).collect();
        }
        sel.selected = sel.selected.min(sel.order.len().saturating_sub(1));
    }

    fn activate_selector(&mut self, open_dialog: &mut bool, quit: &mut bool) {
        let Some(sel) = self.selector.take() else {
            return;
        };
        let Some(&idx) = sel.order.get(sel.selected) else {
            return;
        };
        let action = sel.items[idx].action.clone();
        match action {
            SelectorAction::OpenDoc(path) => {
                if let Err(e) = self.open_document_with_history(&path) {
                    self.status = format!("open failed: {e}");
                }
            }
            SelectorAction::GotoBookmark(id) => {
                if let Some(b) = self.bookmarks.iter().find(|b| b.id == id).cloned() {
                    self.navigate_to(b.page as usize, b.x, b.y);
                    self.status = format!("bookmark: {}", b.desc);
                }
            }
            SelectorAction::GotoHighlight(id) => {
                if let Some(h) = self.highlights.iter().find(|h| h.id == id).cloned() {
                    self.selected_highlight = Some(id);
                    let top = h.rects.iter().map(|r| r.1).fold(f32::INFINITY, f32::min);
                    self.navigate_to_page(h.page as usize, top.max(0.0) - 40.0);
                    self.status = "highlight selected — dh to delete".to_string();
                }
            }
            SelectorAction::GotoLocation(path, page, x, y) => {
                self.navigate_to_location(&path, page, x, y);
            }
            SelectorAction::RunCommand(cmd) => self.execute(cmd, 1, open_dialog, quit),
        }
    }

    // ---------------------------------------------------------------- drawing

    fn poll_rendered_pages(&mut self, ctx: &egui::Context) {
        while let Ok(result) = self.render_rx.try_recv() {
            if result.gen != self.doc_gen {
                continue;
            }
            self.pending_renders.remove(&result.key);
            if result.dark_mode != self.dark_mode
                || (result.scale - self.page_render_scale(result.page, ctx)).abs() > f32::EPSILON
            {
                continue;
            }
            match result.image {
                Ok(image) => {
                    let handle = ctx.load_texture(
                        format!(
                            "foliokey-page-{}-{}-{}",
                            result.gen,
                            result.page,
                            result.scale.to_bits()
                        ),
                        image,
                        TextureOptions::LINEAR,
                    );
                    self.textures.insert(result.key, handle);
                    self.texture_order.retain(|&key| key != result.key);
                    self.texture_order.push(result.key);
                    while self.texture_order.len() > MAX_CACHED_TEXTURES {
                        if let Some(old) = self.texture_order.first().copied() {
                            self.textures.remove(&old);
                        }
                        self.texture_order.remove(0);
                    }
                }
                Err(e) => self.status = format!("render error: {e}"),
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut Frame) {
        let ctx = ui.ctx().clone();
        self.poll_rendered_pages(&ctx);
        self.reload_document_if_changed();
        self.handle_events(&ctx);
        let dropped_pdf = ctx.input(|input| {
            input.raw.dropped_files.iter().find_map(|file| {
                let path = file.path();
                path.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
                    .then(|| path.to_path_buf())
            })
        });
        if let Some(path) = dropped_pdf {
            if let Err(e) = self.open_document_with_history(&path) {
                self.status = format!("open failed: {e}");
            }
        }
        self.apply_held_input(&ctx);
        if self.pending_yank {
            self.pending_yank = false;
            ctx.copy_text(self.selection_text.trim().to_string());
        }
        if self.toggle_fullscreen {
            self.toggle_fullscreen = false;
            let current = ctx
                .input(|input| input.viewport().fullscreen)
                .unwrap_or(self.fullscreen);
            self.fullscreen = !current;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
        }
        if self.open_dialog {
            self.open_dialog = false;
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("PDF", &["pdf"])
                .pick_file()
            {
                if let Err(e) = self.open_document_with_history(&path) {
                    self.status = format!("open failed: {e}");
                }
            }
        }
        if let Some(format) = self.pending_export.take() {
            self.save_annotations(format);
        }

        self.viewport = ui.available_size();
        egui::CentralPanel::default().show(ui, |ui| {
            let rect = ui.clip_rect();
            ui.painter().rect_filled(rect, 0.0, self.ui_bg());

            let content_rect = Rect::from_min_max(
                rect.min,
                Pos2::new(rect.max.x, rect.max.y - STATUS_BAR_HEIGHT),
            );
            let (track, thumb) = self.scrollbar_geometry(content_rect);
            let scrollbar = ui.interact(
                track,
                ui.scope_id().with("foliokey-scrollbar"),
                Sense::click_and_drag(),
            );
            let claimed = self.doc.is_some() && Self::scrollbar_claimed(&scrollbar);
            if self.doc.is_some() {
                self.handle_scrollbar(&scrollbar, track, thumb);
            }

            if self.doc.is_none() {
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "foliokey — press o to open a PDF, O for recent documents, ? for help",
                    egui::FontId::proportional(18.0),
                    self.ui_fg(),
                );
            } else {
                self.draw_pages(ui, !claimed);
                self.update_selection_drag(&ctx, content_rect, claimed);
            }
            let painter = ui.painter();
            self.draw_status(painter, rect);
            self.paint_scrollbar(painter, track, thumb);
            if let Some(prompt) = &self.prompt {
                self.draw_prompt(painter, rect, prompt);
            }
        });

        let mut selector_dialog = false;
        let mut selector_quit = false;
        self.draw_selectors(&ctx, &mut selector_dialog, &mut selector_quit);
        self.open_dialog |= selector_dialog;
        if selector_quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.draw_help(&ctx);
        self.draw_print_dialog(&ctx);
        if self.last_save.elapsed().as_secs() > 5 {
            self.persist();
        }
    }

    /// MuPDF pixmaps must be rendered at physical device resolution. egui works
    /// in logical points, so rendering at `zoom` alone leaves a 1/ppd-sized
    /// pixmap that gets linearly upscaled on HiDPI screens and looks blurred.
    fn page_render_scale(&self, page: usize, ctx: &egui::Context) -> f32 {
        let (w, h) = self
            .doc
            .as_ref()
            .map(|doc| doc.page_size(page))
            .unwrap_or((612.0, 792.0));
        render_scale_for(self.zoom, ctx.pixels_per_point(), (w as f64) * (h as f64))
    }

    /// Queue a render for one page unless it is already cached or in flight.
    fn request_page_render(&mut self, page: usize, ctx: &egui::Context) {
        let scale = self.page_render_scale(page, ctx);
        let key = texture_key(page, scale, self.dark_mode);
        if self.textures.contains_key(&key) || !self.pending_renders.insert(key) {
            return;
        }
        let _ = self.render_tx.send(RenderMsg::RenderPage {
            gen: self.doc_gen,
            key,
            page,
            scale,
            dark_mode: self.dark_mode,
            ctx: ctx.clone(),
        });
    }

    // ---------------------------------------------------------------- scrollbar

    fn scrollbar_geometry(&self, rect: Rect) -> (Rect, Rect) {
        let track = Rect::from_min_max(
            Pos2::new(rect.max.x - SCROLLBAR_WIDTH, rect.min.y),
            Pos2::new(rect.max.x, rect.max.y),
        );
        let total = self.total_height();
        let visible = self.viewport.y.max(1.0);
        let thumb_h = if total <= visible {
            track.height()
        } else {
            (track.height() * visible / total)
                .max(28.0)
                .min(track.height())
        };
        let max_offset = (total - visible).max(0.0);
        let progress = if max_offset <= 0.0 {
            0.0
        } else {
            (self.offset_y / max_offset).clamp(0.0, 1.0)
        };
        let top = track.min.y + progress * (track.height() - thumb_h);
        let thumb = Rect::from_min_size(
            Pos2::new(track.min.x + 2.0, top),
            Vec2::new((SCROLLBAR_WIDTH - 4.0).max(2.0), thumb_h),
        );
        (track, thumb)
    }

    fn scrollbar_progress(track: Rect, thumb: Rect, thumb_top: f32) -> f32 {
        let usable = (track.height() - thumb.height()).max(1.0);
        ((thumb_top - track.min.y) / usable).clamp(0.0, 1.0)
    }

    fn scrollbar_jump(&mut self, progress: f32) {
        let max_offset = (self.total_height() - self.viewport.y).max(0.0);
        self.offset_y = progress * max_offset;
        self.clamp_scroll();
    }

    fn scrollbar_claimed(response: &egui::Response) -> bool {
        response.hovered()
            || response.is_pointer_button_down_on()
            || response.dragged()
            || response.clicked()
    }

    fn handle_scrollbar(&mut self, response: &egui::Response, track: Rect, thumb: Rect) {
        let pointer = response.interact_pointer_pos();
        if response.drag_started() {
            let y = pointer.map_or(thumb.center().y, |p| p.y);
            if (thumb.min.y..=thumb.max.y).contains(&y) {
                self.scrollbar_grab = Some(y - thumb.min.y);
            } else {
                self.scrollbar_grab = Some(thumb.height() * 0.5);
                let progress = Self::scrollbar_progress(track, thumb, y - thumb.height() * 0.5);
                self.scrollbar_jump(progress);
            }
        } else if response.dragged() {
            if let Some(pos) = pointer {
                let grab = self.scrollbar_grab.unwrap_or(thumb.height() * 0.5);
                let progress = Self::scrollbar_progress(track, thumb, pos.y - grab);
                self.scrollbar_jump(progress);
            }
        } else if response.clicked() {
            let y = pointer.map_or(thumb.center().y, |p| p.y);
            let progress = Self::scrollbar_progress(track, thumb, y - thumb.height() * 0.5);
            self.scrollbar_jump(progress);
        }
        if response.drag_stopped() {
            self.scrollbar_grab = None;
        }
    }

    fn scrollbar_track_y(&self, track: Rect, thumb: Rect, doc_y: f32) -> f32 {
        let total = self.total_height().max(1.0);
        let usable = (track.height() - thumb.height()).max(0.0);
        let fraction = (doc_y / total).clamp(0.0, 1.0);
        track.min.y + thumb.height() * 0.5 + fraction * usable
    }

    fn paint_scrollbar(&mut self, painter: &Painter, track: Rect, thumb: Rect) {
        if self.doc.is_none() {
            return;
        }
        if (self.offset_y - self.last_scroll_offset).abs() > 0.1 {
            self.last_scroll_activity = Instant::now();
            self.last_scroll_offset = self.offset_y;
        }
        let active = self.scrollbar_grab.is_some()
            || self.last_scroll_activity.elapsed() < Duration::from_millis(1200);
        let (track_alpha, thumb_alpha) = if active { (90, 210) } else { (24, 80) };
        let tint = |alpha: u8| {
            if self.dark_mode {
                Color32::from_rgba_unmultiplied(255, 255, 255, alpha)
            } else {
                Color32::from_rgba_unmultiplied(20, 20, 20, alpha)
            }
        };
        painter.rect_filled(track, 4.0, tint(track_alpha));
        painter.rect_filled(thumb, 4.0, tint(thumb_alpha));

        for bm in &self.bookmarks {
            let doc_y = self.page_top(bm.page as usize) + bm.y * self.zoom;
            let y = self.scrollbar_track_y(track, thumb, doc_y);
            painter.line_segment(
                [
                    Pos2::new(track.min.x + 1.0, y),
                    Pos2::new(track.max.x - 1.0, y),
                ],
                (2.0, Color32::from_rgba_unmultiplied(255, 140, 60, 200)),
            );
        }
        for h in &self.highlights {
            let Some((_, y0, _, _)) = h.rects.first() else {
                continue;
            };
            let doc_y = self.page_top(h.page as usize) + *y0 * self.zoom;
            let y = self.scrollbar_track_y(track, thumb, doc_y);
            painter.line_segment(
                [
                    Pos2::new(track.min.x + 1.0, y),
                    Pos2::new(track.max.x - 1.0, y),
                ],
                (2.0, Color32::from_rgba_unmultiplied(90, 170, 255, 170)),
            );
        }

        if active {
            let page = self.page_at_y(self.offset_y + self.viewport.y * 0.5);
            let count = self.doc.as_ref().map_or(0, |d| d.page_count);
            let label = format!("page {}/{}", page + 1, count);
            let font = egui::FontId::proportional(12.0);
            let width = label.len() as f32 * 6.8 + 10.0;
            let bubble = Rect::from_min_max(
                Pos2::new(track.min.x - width - 4.0, thumb.center().y - 11.0),
                Pos2::new(track.min.x - 4.0, thumb.center().y + 11.0),
            );
            let bg = if self.dark_mode {
                Color32::from_gray(18)
            } else {
                Color32::from_gray(245)
            };
            painter.rect_filled(bubble, 4.0, bg);
            painter.text(
                bubble.center(),
                Align2::CENTER_CENTER,
                label,
                font,
                self.ui_fg(),
            );
        }
    }

    fn draw_pages(&mut self, ui: &mut egui::Ui, allow_interaction: bool) {
        let Some(doc) = &self.doc else { return };
        let page_count = doc.page_count;
        let first = self.page_at_y(self.offset_y).saturating_sub(1);
        let last = self
            .page_at_y(self.offset_y + self.viewport.y)
            .saturating_add(1)
            .min(page_count.saturating_sub(1));

        for page in first..=last {
            let Some(prect) = self.page_rect(page) else {
                continue;
            };
            let scale = self.page_render_scale(page, ui.ctx());
            let key = texture_key(page, scale, self.dark_mode);
            if let Some(tex) = self.textures.get(&key).cloned() {
                ui.painter().image(
                    tex.id(),
                    prect,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );
            } else {
                let bg = if self.dark_mode {
                    Color32::from_gray(32)
                } else {
                    Color32::from_gray(248)
                };
                ui.painter().rect_filled(prect, 0.0, bg);
                self.request_page_render(page, ui.ctx());
            }
            ui.painter().rect_stroke(
                prect,
                0.0,
                (1.0, Color32::from_gray(80)),
                egui::StrokeKind::Outside,
            );
            self.draw_overlays(ui.painter(), page, prect);
            self.handle_page_interaction(ui, page, prect, allow_interaction);
        }

        // Warm one or two rows outside the viewport so scrolling in dual-page
        // mode does not have to wait for MuPDF on every step.
        let pre_lo = first.saturating_sub(2);
        let pre_hi = (last + 2).min(page_count.saturating_sub(1));
        for page in pre_lo..=pre_hi {
            if page >= first && page <= last {
                continue;
            }
            self.request_page_render(page, ui.ctx());
        }
    }

    fn draw_overlays(&self, painter: &Painter, page: usize, prect: Rect) {
        for h in &self.highlights {
            if h.page as usize != page {
                continue;
            }
            let base = color_for_kind(&h.kind);
            let fill = Color32::from_rgba_premultiplied(base.r(), base.g(), base.b(), 70);
            for (x0, y0, x1, y1) in &h.rects {
                let r = pdf_rect_to_screen(prect, *x0, *y0, *x1, *y1, self.zoom);
                painter.rect_filled(r, 1.0, fill);
                if self.selected_highlight == Some(h.id) {
                    painter.rect_stroke(r, 1.0, (1.5, Color32::WHITE), egui::StrokeKind::Outside);
                }
            }
        }

        for (i, hit) in self.search.hits.iter().enumerate() {
            if hit.page != page {
                continue;
            }
            let r = pdf_rect_to_screen(
                prect,
                hit.rect.x0,
                hit.rect.y0,
                hit.rect.x1,
                hit.rect.y1,
                self.zoom,
            );
            let color = if i == self.search.current {
                Color32::from_rgba_premultiplied(255, 140, 0, 130)
            } else {
                Color32::from_rgba_premultiplied(255, 220, 0, 70)
            };
            painter.rect_filled(r, 1.0, color);
        }

        if let Some(rects) = self.selection_rects.get(&page) {
            for (x0, y0, x1, y1) in rects {
                let r = pdf_rect_to_screen(prect, *x0, *y0, *x1, *y1, self.zoom);
                painter.rect_filled(r, 1.0, Color32::from_rgba_premultiplied(80, 160, 255, 80));
                painter.rect_stroke(
                    r,
                    1.0,
                    (1.0, Color32::from_rgba_premultiplied(120, 200, 255, 180)),
                    egui::StrokeKind::Outside,
                );
            }
        }

        for mark in &self.marks {
            if mark.page as usize != page {
                continue;
            }
            let pos = Pos2::new(prect.max.x - 10.0, prect.min.y + mark.y * self.zoom - 6.0);
            painter.circle_filled(pos, 9.0, Color32::from_rgba_premultiplied(0, 0, 0, 150));
            painter.text(
                pos,
                Align2::CENTER_CENTER,
                mark.symbol.clone(),
                egui::FontId::proportional(12.0),
                Color32::YELLOW,
            );
        }

        for bm in &self.bookmarks {
            if bm.page as usize != page {
                continue;
            }
            let pos = Pos2::new(prect.min.x + 10.0, prect.min.y + bm.y * self.zoom);
            painter.rect_filled(
                Rect::from_center_size(pos, Vec2::new(6.0, 18.0)),
                1.0,
                Color32::from_rgb(255, 120, 40),
            );
        }
    }

    fn handle_page_interaction(
        &mut self,
        ui: &mut egui::Ui,
        page: usize,
        prect: Rect,
        allow_interaction: bool,
    ) {
        if !allow_interaction {
            return;
        }
        let id = ui.scope_id().with(("foliokey-page", page));
        let response = ui.interact(prect, id, Sense::click_and_drag());
        let shift = ui.input(|input| input.modifiers.shift);
        let follow_link = ui.input(|input| input.modifiers.ctrl || input.modifiers.mac_cmd);

        if follow_link {
            if let Some(pos) = response.hover_pos() {
                let point = Self::point_in_page(pos, prect, self.zoom);
                let over_link = self.doc.as_ref().is_some_and(|doc| {
                    doc.links(page)
                        .iter()
                        .any(|link| link.contains(point.x, point.y))
                });
                if over_link {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
            }
        } else if let Some(pos) = response.hover_pos() {
            let point = Self::point_in_page(pos, prect, self.zoom);
            if self.char_index_at(page, point).is_some() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
            }
        }

        if response.triple_clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                let point = Self::point_in_page(pos, prect, self.zoom);
                if let Some((first, last)) = self.line_char_range(page, point) {
                    self.select_chars(page, first, last);
                    return;
                }
            }
        }
        if response.double_clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                let point = Self::point_in_page(pos, prect, self.zoom);
                if let Some(word) = self.word_at(page, point) {
                    if let Some((first, last)) = self.char_range_for_rect(page, &word.rect) {
                        self.select_chars(page, first, last);
                        return;
                    }
                }
            }
        }

        if response.drag_started() {
            if let Some(pos) = response.interact_pointer_pos() {
                let point = Self::point_in_page(pos, prect, self.zoom);
                if let Some(index) = self.char_index_at(page, point) {
                    self.select_positions((page, index), (page, index));
                    // The head is tracked globally so it can cross pages and
                    // follow the pointer through the gaps between them.
                    self.selection_drag_active = true;
                }
            }
        }
        if response.clicked() {
            let Some(pos) = response.interact_pointer_pos() else {
                return;
            };
            let point = Self::point_in_page(pos, prect, self.zoom);

            if follow_link {
                let link = self.doc.as_ref().and_then(|doc| {
                    doc.links(page)
                        .into_iter()
                        .find(|link| link.contains(point.x, point.y))
                });
                if let Some(link) = link {
                    if let Some(url) = web_link_uri(&link.uri) {
                        match launch_web_browser(url) {
                            Ok(()) => self.status = format!("opened {url} in browser"),
                            Err(e) => self.status = format!("could not open browser: {e}"),
                        }
                        return;
                    }
                    let valid = link.target_page.is_some_and(|p| {
                        p < self.doc.as_ref().map_or(usize::MAX, |d| d.page_count)
                    });
                    if !valid {
                        self.status = format!("external link: {}", link.uri);
                        return;
                    }
                    let target = link.target_page.unwrap_or(0);
                    let y = link.target_y.unwrap_or(0.0).max(0.0);
                    if let Some(x) = link.target_x {
                        self.navigate_to(target, x, y);
                    } else {
                        self.navigate_to_page(target, y);
                    }
                    self.status = format!(
                        "followed link to page {} ({})",
                        self.page_label(target),
                        target + 1
                    );
                }
                return;
            }

            if shift {
                let index = self.char_index_at(page, point);
                if let Some(index) = index {
                    let anchor = self.selection.map_or((page, index), |sel| sel.start);
                    self.select_positions(anchor, (page, index));
                }
                return;
            }

            self.clear_selection();
            let mut found = None;
            for h in &self.highlights {
                if h.page as usize != page {
                    continue;
                }
                if h.rects.iter().any(|(x0, y0, x1, y1)| {
                    *x0 <= point.x && point.x <= *x1 && *y0 <= point.y && point.y <= *y1
                }) {
                    found = Some(h.id);
                    break;
                }
            }
            if let Some(id) = found {
                self.selected_highlight = Some(id);
                self.status = "highlight selected — dh to delete".to_string();
            }
        }
    }

    fn draw_status(&self, painter: &Painter, rect: Rect) {
        let h = STATUS_BAR_HEIGHT;
        let bar = Rect::from_min_size(
            Pos2::new(rect.min.x, rect.max.y - h),
            Vec2::new(rect.width(), h),
        );
        painter.rect_filled(bar, 0.0, self.status_bg());
        let (page, _, _) = self.current_position();
        let page_count = self.doc.as_ref().map(|d| d.page_count).unwrap_or(0);
        let progress = if page_count == 0 {
            0
        } else {
            ((page + 1) * 100) / page_count
        };
        let label = self.page_label(page);
        let last_label = if page_count == 0 {
            "0".to_string()
        } else {
            self.page_label(page_count - 1)
        };
        let page_text = if label == (page + 1).to_string() {
            format!("page {}/{}", page + 1, page_count)
        } else {
            format!(
                "page {}/{} ({}/{})",
                label,
                last_label,
                page + 1,
                page_count
            )
        };
        let mut text = format!(
            "foliokey  ·  {}  ·  {}% read  ·  {}% zoom  ·  {}",
            page_text,
            progress.min(100),
            (self.zoom * 100.0) as i32,
            self.status
        );
        if !self.keymap.pending().is_empty() {
            text.push_str(&format!("  ·  key: {}", self.keymap.pending()));
        }
        if self.count > 0 {
            text.push_str(&format!("  ·  count: {}", self.count));
        }
        painter.text(
            bar.min + Vec2::new(10.0, 5.0),
            Align2::LEFT_TOP,
            text,
            egui::FontId::proportional(13.0),
            self.ui_fg(),
        );
    }

    fn draw_prompt(&self, painter: &Painter, rect: Rect, prompt: &Prompt) {
        let h = 30.0;
        let r = Rect::from_min_size(
            Pos2::new(rect.min.x, rect.max.y - 26.0 - h),
            Vec2::new(rect.width(), h),
        );
        painter.rect_filled(
            r,
            0.0,
            if self.dark_mode {
                Color32::from_gray(10)
            } else {
                Color32::from_gray(248)
            },
        );
        let text = format!("{} {}_", prompt.label, prompt.text);
        painter.text(
            r.min + Vec2::new(10.0, 5.0),
            Align2::LEFT_TOP,
            text,
            egui::FontId::proportional(16.0),
            Color32::from_rgb(160, 230, 255),
        );
    }

    fn draw_selectors(&mut self, ctx: &egui::Context, open_dialog: &mut bool, quit: &mut bool) {
        let Some(sel) = &self.selector else { return };
        let title = sel.title.clone();
        let query = sel.query.clone();
        let order = sel.order.clone();
        let selected = sel.selected;
        let hint = if sel.kind == SelectorKind::Highlights {
            "Enter: jump · dh: delete selected"
        } else {
            "Enter: select · Esc: close"
        };
        let labels: Vec<String> = order
            .iter()
            .map(|&idx| format!("{}\n{}", sel.items[idx].label, sel.items[idx].sub))
            .collect();

        let mut open = true;
        let mut clicked_row = None;
        egui::Window::new(title)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .default_size(Vec2::new(560.0, 420.0))
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("filter:");
                    ui.label(egui::RichText::new(format!("{}_", query)).monospace());
                });
                ui.label(egui::RichText::new(hint).small().weak());
                ui.separator();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for (row, label) in labels.iter().enumerate() {
                        if ui
                            .selectable_label(row == selected, label.clone())
                            .clicked()
                        {
                            clicked_row = Some(row);
                        }
                    }
                });
            });

        if let Some(row) = clicked_row {
            if let Some(selector) = &mut self.selector {
                selector.selected = row;
            }
            self.activate_selector(open_dialog, quit);
        } else if !open {
            self.selector = None;
        }
    }

    fn draw_print_dialog(&mut self, ctx: &egui::Context) {
        if !self.print_dialog.open {
            return;
        }
        let current_page = self.current_position().0 + 1;
        let mut dialog = self.print_dialog.clone();
        let mut open = true;
        let mut print_clicked = false;
        let mut cancel_clicked = false;

        egui::Window::new("Print")
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .default_size(Vec2::new(560.0, 640.0))
            .resizable(true)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label("Printer");
                if dialog.printers.is_empty() {
                    ui.colored_label(
                        Color32::RED,
                        "No CUPS printers found. Add one with lpadmin, then reopen Print.",
                    );
                } else {
                    let selected_name = dialog
                        .printers
                        .get(dialog.selected)
                        .cloned()
                        .unwrap_or_default();
                    let label = if dialog.default_printer.as_deref() == Some(selected_name.as_str())
                    {
                        format!("{selected_name} (default)")
                    } else {
                        selected_name.clone()
                    };
                    egui::ComboBox::from_id_salt("foliokey-printer")
                        .selected_text(label)
                        .width(360.0)
                        .show_ui(ui, |ui| {
                            for (index, printer) in dialog.printers.iter().enumerate() {
                                let text = if dialog.default_printer.as_deref()
                                    == Some(printer.as_str())
                                {
                                    format!("{printer} (default)")
                                } else {
                                    printer.clone()
                                };
                                ui.selectable_value(&mut dialog.selected, index, text);
                            }
                        });
                }

                ui.separator();
                ui.collapsing("Pages", |ui| {
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut dialog.mode, PrintRangeMode::All, "All");
                        ui.radio_value(
                            &mut dialog.mode,
                            PrintRangeMode::Current,
                            format!("Current ({current_page})"),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut dialog.mode, PrintRangeMode::Range, "Range:");
                        ui.add_enabled(
                            dialog.mode == PrintRangeMode::Range,
                            egui::TextEdit::singleline(&mut dialog.range).desired_width(160.0),
                        );
                    });
                    ui.label("Range example: 1-3,5");
                    ui.horizontal(|ui| {
                        ui.label("Page set");
                        egui::ComboBox::from_id_salt("foliokey-page-set")
                            .selected_text(match dialog.page_set {
                                PrintPageSet::All => "All pages",
                                PrintPageSet::Odd => "Odd pages",
                                PrintPageSet::Even => "Even pages",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut dialog.page_set,
                                    PrintPageSet::All,
                                    "All pages",
                                );
                                ui.selectable_value(
                                    &mut dialog.page_set,
                                    PrintPageSet::Odd,
                                    "Odd pages",
                                );
                                ui.selectable_value(
                                    &mut dialog.page_set,
                                    PrintPageSet::Even,
                                    "Even pages",
                                );
                            });
                    });
                    ui.checkbox(&mut dialog.reverse, "Reverse print order");
                });

                ui.collapsing("Layout", |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Paper size");
                        egui::ComboBox::from_id_salt("foliokey-paper")
                            .selected_text(match dialog.paper {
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
                                    ui.selectable_value(&mut dialog.paper, value, label);
                                }
                            });
                    });
                    ui.horizontal(|ui| {
                        ui.label("Orientation");
                        ui.radio_value(
                            &mut dialog.orientation,
                            PrintOrientation::Portrait,
                            "Portrait",
                        );
                        ui.radio_value(
                            &mut dialog.orientation,
                            PrintOrientation::Landscape,
                            "Landscape",
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label("Sides");
                        egui::ComboBox::from_id_salt("foliokey-sides")
                            .selected_text(match dialog.sides {
                                PrintSides::OneSided => "One-sided",
                                PrintSides::LongEdge => "Two-sided · long edge",
                                PrintSides::ShortEdge => "Two-sided · short edge",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut dialog.sides,
                                    PrintSides::OneSided,
                                    "One-sided",
                                );
                                ui.selectable_value(
                                    &mut dialog.sides,
                                    PrintSides::LongEdge,
                                    "Two-sided · long edge",
                                );
                                ui.selectable_value(
                                    &mut dialog.sides,
                                    PrintSides::ShortEdge,
                                    "Two-sided · short edge",
                                );
                            });
                    });
                    ui.horizontal(|ui| {
                        ui.label("Pages per sheet");
                        egui::ComboBox::from_id_salt("foliokey-number-up")
                            .selected_text(dialog.number_up.to_string())
                            .show_ui(ui, |ui| {
                                for count in [1, 2, 4, 6, 9] {
                                    ui.selectable_value(
                                        &mut dialog.number_up,
                                        count,
                                        count.to_string(),
                                    );
                                }
                            });
                    });
                    ui.checkbox(&mut dialog.collate, "Collate copies");
                });

                ui.collapsing("Page handling", |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Scaling");
                        egui::ComboBox::from_id_salt("foliokey-scale")
                            .selected_text(match dialog.scale {
                                PrintScale::None => "None",
                                PrintScale::Shrink => "Shrink to printable area",
                                PrintScale::Fit => "Fit to printable area",
                                PrintScale::Custom => "Custom",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut dialog.scale, PrintScale::None, "None");
                                ui.selectable_value(
                                    &mut dialog.scale,
                                    PrintScale::Shrink,
                                    "Shrink to printable area",
                                );
                                ui.selectable_value(
                                    &mut dialog.scale,
                                    PrintScale::Fit,
                                    "Fit to printable area",
                                );
                                ui.selectable_value(
                                    &mut dialog.scale,
                                    PrintScale::Custom,
                                    "Custom",
                                );
                            });
                        ui.add_enabled(
                            dialog.scale == PrintScale::Custom,
                            egui::DragValue::new(&mut dialog.scale_percent)
                                .range(10..=400)
                                .suffix("%"),
                        );
                    });
                    ui.checkbox(
                        &mut dialog.auto_rotate,
                        "Auto rotate and center (match page orientation)",
                    );
                    ui.checkbox(
                        &mut dialog.use_document_size,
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
                    ui.add(egui::DragValue::new(&mut dialog.copies).range(1..=99));
                });
                if let Some(error) = &dialog.error {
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

        dialog.open = open && !cancel_clicked;
        self.print_dialog = dialog;
        if print_clicked {
            self.submit_print_dialog();
        }
    }

    fn draw_help(&mut self, ctx: &egui::Context) {
        if !self.show_help {
            return;
        }
        let mut open = true;
        egui::Window::new("foliokey help")
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .default_size(Vec2::new(480.0, 420.0))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label("Navigation");
                for line in [
                    "gg / G        beginning / end (150gg -> page 150)",
                    "j / k         small scroll down / up (hold to repeat)",
                    "<space>       screen down (S-space = up)",
                    "<C-d>/<C-u>   half page down / up",
                    "<pagedown>    next page (C-pagedown too)",
                    "<backspace>   back in history (C-left / C-right)",
                    "t             table of contents",
                    "n / N         next / previous search result",
                    "+ / -         zoom in / out (Ctrl+wheel too)",
                    "<f9>/<f10>    fit with / without margins",
                    "<f8>/<f11>    dark mode / fullscreen",
                    "<S-v>         cycle page layout",
                    "vs / ve / vo  single / even-left / odd-left dual page",
                    "o / O         open file / recent documents",
                    "<C-p>         print dialog",
                    "m / `         set / jump to mark (uppercase = global)",
                    "b / gb / gB   bookmark / list here / list all",
                    "db            delete closest bookmark",
                    "h<a-z>        label the selected text as a highlight",
                    "gh / gH / dh  list here / list all / delete",
                    "y             copy selected text",
                    "u / <C-z>     undo annotation change",
                    "<C-r>/<C-y>   redo annotation change",
                    "/ / <C-f>     search",
                    ":             command palette",
                    "?             toggle this help",
                    "q / <C-q>     quit",
                ] {
                    ui.monospace(line);
                }
                ui.separator();
                ui.label("Drag to select; double-click = word, triple-click = line, shift+click extends.");
                ui.label("Drop a PDF to open it. Ctrl/Cmd+click follows PDF links and opens web links. Home accepts page labels (e.g. iv).");
                ui.label("Use the command palette (:) to export annotations as JSON or Markdown.");
            });
        if !open {
            self.show_help = false;
        }
    }
}

impl eframe::App for FoliokeyApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut Frame) {
        self.ui(ui, frame);
    }

    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        self.persist();
    }
}

fn digit_from_key(key: egui::Key) -> Option<usize> {
    use egui::Key;
    Some(match key {
        Key::Num0 => 0,
        Key::Num1 => 1,
        Key::Num2 => 2,
        Key::Num3 => 3,
        Key::Num4 => 4,
        Key::Num5 => 5,
        Key::Num6 => 6,
        Key::Num7 => 7,
        Key::Num8 => 8,
        Key::Num9 => 9,
        _ => return None,
    })
}

/// Horizontal geometry for one dual-page row: total group width and the left
/// inset of each page. A lone page keeps a blank slot of equal width so it
/// stays on its expected side.
fn row_geometry(left_w: Option<f32>, right_w: Option<f32>) -> Option<(f32, f32, f32)> {
    match (left_w, right_w) {
        (Some(lw), Some(rw)) => Some((lw + DUAL_PAGE_GAP + rw, 0.0, lw + DUAL_PAGE_GAP)),
        (Some(lw), None) => Some((lw * 2.0 + DUAL_PAGE_GAP, 0.0, 0.0)),
        (None, Some(rw)) => Some((
            rw * 2.0 + DUAL_PAGE_GAP,
            rw + DUAL_PAGE_GAP,
            rw + DUAL_PAGE_GAP,
        )),
        (None, None) => None,
    }
}

/// Rows of physical pages for a layout. `None` is a blank facing page.
fn page_pairs(count: usize, layout: PageLayout) -> Vec<(Option<usize>, Option<usize>)> {
    match layout {
        PageLayout::Single => (0..count).map(|page| (Some(page), None)).collect(),
        PageLayout::DualOddLeft => (0..count)
            .step_by(2)
            .map(|page| (Some(page), (page + 1 < count).then_some(page + 1)))
            .collect(),
        PageLayout::DualEvenLeft => {
            let mut rows = Vec::new();
            if count > 0 {
                rows.push((None, Some(0)));
            }
            rows.extend(
                (1..count)
                    .step_by(2)
                    .map(|page| (Some(page), (page + 1 < count).then_some(page + 1))),
            );
            rows
        }
    }
}

/// Only hand well-known web schemes to the desktop; PDF links can contain
/// arbitrary URIs, and control characters must never reach a shell or browser.
fn web_link_uri(uri: &str) -> Option<&str> {
    if uri.chars().any(|c| c.is_control()) {
        return None;
    }
    let url = uri.trim();
    if url.is_empty() || url.len() > 8192 {
        return None;
    }
    let lower = url.to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://")).then_some(url)
}

/// Launch the user's default browser without a shell, so URL contents cannot
/// be interpreted as commands. The child is reaped in a small detached thread.
fn launch_web_browser(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    let mut child = ProcessCommand::new("open").arg(url).spawn()?;
    #[cfg(target_os = "windows")]
    let mut child = ProcessCommand::new("cmd")
        .args(["/C", "start", "", url])
        .spawn()?;
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let mut child = match ProcessCommand::new("xdg-open").arg(url).spawn() {
        Ok(child) => child,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            ProcessCommand::new("gio").args(["open", url]).spawn()?
        }
        Err(err) => return Err(err),
    };
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Effective MuPDF scale for one page. `ppd` is egui's physical pixels per
/// logical point; multiplying by it is what keeps text crisp on HiDPI screens.
fn render_scale_for(zoom: f32, ppd: f32, page_area: f64) -> f32 {
    let requested = zoom * ppd.max(0.25);
    if !requested.is_finite() {
        return zoom.clamp(0.25, 8.0);
    }
    let budget = if page_area > 1.0 {
        ((MAX_PAGE_TEXTURE_PIXELS as f64) / page_area).sqrt() as f32
    } else {
        requested
    };
    requested.clamp(0.25, budget.max(0.25))
}

fn texture_key(page: usize, scale: f32, dark_mode: bool) -> u64 {
    ((page as u64) << 33) | ((dark_mode as u64) << 32) | (scale.to_bits() as u64)
}

fn pdf_rect_to_screen(prect: Rect, x0: f32, y0: f32, x1: f32, y1: f32, zoom: f32) -> Rect {
    Rect::from_min_max(
        Pos2::new(prect.min.x + x0 * zoom, prect.min.y + y0 * zoom),
        Pos2::new(prect.min.x + x1 * zoom, prect.min.y + y1 * zoom),
    )
}

fn color_for_kind(kind: &str) -> Color32 {
    let ch = kind.chars().next().unwrap_or('a').to_ascii_lowercase();
    let idx = (ch as u8).saturating_sub(b'a') as usize % 8;
    let colors = [
        (240, 163, 255),
        (0, 117, 219),
        (153, 64, 0),
        (77, 0, 92),
        (26, 26, 26),
        (0, 92, 48),
        (43, 207, 71),
        (255, 204, 153),
    ];
    let (r, g, b) = colors[idx];
    Color32::from_rgb(r, g, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_links_only_accept_http_and_https() {
        assert_eq!(
            web_link_uri("  https://example.com/a?b=c  "),
            Some("https://example.com/a?b=c")
        );
        assert_eq!(
            web_link_uri("HTTP://EXAMPLE.COM"),
            Some("HTTP://EXAMPLE.COM")
        );
        assert_eq!(web_link_uri("file:///etc/passwd"), None);
        assert_eq!(web_link_uri("javascript:alert(1)"), None);
        assert_eq!(web_link_uri("https://example.com/\n"), None);
    }

    #[test]
    fn render_scale_follows_device_pixels_per_point() {
        let a4 = 595.0_f64 * 842.0;
        assert!((render_scale_for(1.0, 1.0, a4) - 1.0).abs() < f32::EPSILON);
        assert!((render_scale_for(1.0, 2.0, a4) - 2.0).abs() < f32::EPSILON);
        assert!((render_scale_for(1.5, 1.5, a4) - 2.25).abs() < f32::EPSILON);
    }

    #[test]
    fn render_scale_caps_huge_pages() {
        let scale = render_scale_for(8.0, 2.0, 595.0 * 842.0);
        assert!(scale < 8.0, "scale should be capped, got {scale}");
        let pixels = (595.0 * scale) as usize * (842.0 * scale) as usize;
        assert!(pixels <= MAX_PAGE_TEXTURE_PIXELS, "pixels = {pixels}");
    }

    #[test]
    fn dual_page_pairs_put_each_page_on_its_named_side() {
        assert_eq!(
            page_pairs(4, PageLayout::DualOddLeft),
            vec![(Some(0), Some(1)), (Some(2), Some(3))]
        );
        assert_eq!(
            page_pairs(4, PageLayout::DualEvenLeft),
            vec![(None, Some(0)), (Some(1), Some(2)), (Some(3), None)]
        );
        assert_eq!(
            page_pairs(3, PageLayout::DualEvenLeft),
            vec![(None, Some(0)), (Some(1), Some(2))]
        );
        assert_eq!(
            page_pairs(2, PageLayout::Single),
            vec![(Some(0), None), (Some(1), None)]
        );
    }

    #[test]
    fn page_layout_storage_round_trips() {
        for layout in [
            PageLayout::Single,
            PageLayout::DualEvenLeft,
            PageLayout::DualOddLeft,
        ] {
            assert_eq!(PageLayout::from_storage(layout.storage_name()), layout);
        }
        assert_eq!(PageLayout::from_storage("unknown"), PageLayout::Single);
    }

    #[test]
    fn row_geometry_keeps_a_lone_right_page_on_the_right() {
        let gap = DUAL_PAGE_GAP;
        assert_eq!(
            row_geometry(Some(600.0), Some(600.0)),
            Some((1200.0 + gap, 0.0, 600.0 + gap))
        );
        assert_eq!(
            row_geometry(Some(600.0), None),
            Some((1200.0 + gap, 0.0, 0.0))
        );
        assert_eq!(
            row_geometry(None, Some(600.0)),
            Some((1200.0 + gap, 600.0 + gap, 600.0 + gap))
        );
        assert_eq!(row_geometry(None, None), None);
    }

    #[test]
    fn selection_endpoints_are_sorted_in_reading_order() {
        let forward = Selection {
            start: (2, 4),
            end: (3, 1),
        };
        let backward = Selection {
            start: (3, 1),
            end: (2, 4),
        };
        assert_eq!(forward.ordered(), backward.ordered());
        assert_eq!(forward.ordered(), ((2, 4), (3, 1)));
        let ((first, _), (last, _)) = backward.ordered();
        assert_eq!((first..=last).collect::<Vec<_>>(), vec![2, 3]);
    }

    #[test]
    fn scrollbar_progress_maps_thumb_top_to_document_position() {
        let track = Rect::from_min_size(Pos2::new(100.0, 0.0), Vec2::new(10.0, 200.0));
        let thumb = Rect::from_min_size(Pos2::new(102.0, 50.0), Vec2::new(6.0, 100.0));
        assert!((FoliokeyApp::scrollbar_progress(track, thumb, 0.0) - 0.0).abs() < 0.001);
        assert!((FoliokeyApp::scrollbar_progress(track, thumb, 100.0) - 1.0).abs() < 0.001);
    }

    #[test]
    fn adjacent_glyphs_merge_into_one_selection_rect() {
        let glyph = |ch, x0, x1, line| SelectableChar {
            ch,
            rect: RectPoints {
                x0,
                y0: 0.0,
                x1,
                y1: 10.0,
            },
            line,
        };
        let chars = vec![glyph('a', 0.0, 5.0, 0), glyph('b', 5.0, 10.0, 0)];
        let (text, rects) = FoliokeyApp::chars_to_selection(&chars, 0, 1);
        assert_eq!(text, "ab");
        assert_eq!(rects, vec![(0.0, 0.0, 10.0, 10.0)]);
    }

    #[test]
    fn page_layout_cycles_back_to_single() {
        let mut layout = PageLayout::Single;
        layout = layout.next();
        assert_eq!(layout, PageLayout::DualOddLeft);
        layout = layout.next();
        assert_eq!(layout, PageLayout::DualEvenLeft);
        layout = layout.next();
        assert_eq!(layout, PageLayout::Single);
    }
}
