use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use eframe::Frame;
use egui::{
    Align2, Color32, ColorImage, Painter, Pos2, Rect, Sense, TextureHandle, TextureOptions, Vec2,
};
use nucleo::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo::{Config, Matcher};

use crate::db::{Bookmark, Db, DocRecord, Highlight, Mark};
use crate::keymap::{Command, Keymap, Stroke};
use crate::pdf::{
    apply_dark_mode, is_case_sensitive_query, normalize_rotation, rotate_point,
    search_text_matches, unrotate_point, PdfDocument, PdfMetadata, RectPoints, SearchHit,
    SelectableChar, Word,
};
use crate::print::PrintDialog;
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
/// Thumbnails are small, so keep many more of them without evicting page
/// textures used by the main view.
const MAX_CACHED_THUMBNAILS: usize = 256;
/// Logical width of one sidebar thumbnail. Rendering uses physical pixels via
/// `pixels_per_point`, so this stays crisp on HiDPI displays.
const THUMBNAIL_WIDTH: f32 = 112.0;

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
    ("fit_page", "<f12> · fit whole page", Command::FitPage),
    ("toggle_fullscreen", "<f11>", Command::ToggleFullscreen),
    (
        "toggle_presentation",
        "<f5> · slide show",
        Command::TogglePresentation,
    ),
    ("toggle_dark_mode", "<f8>", Command::ToggleDarkMode),
    (
        "rotate_cw",
        "r · rotate page 90° clockwise",
        Command::RotateCw,
    ),
    (
        "rotate_ccw",
        "R · rotate page 90° counterclockwise",
        Command::RotateCcw,
    ),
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
        "save_copy",
        "<C-s> · save a copy of this PDF",
        Command::SaveCopy,
    ),
    (
        "document_info",
        "i · path, page size, metadata, MD5",
        Command::DocumentInfo,
    ),
    (
        "about",
        "a · about foliokey, version and repository",
        Command::About,
    ),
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
    ("show_marks", "gm · marks in all files", Command::ShowMarks),
    (
        "delete_mark",
        "dm · choose a mark to delete",
        Command::DeleteMark,
    ),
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
    (
        "edit_highlight_note",
        "e · edit note on selected highlight",
        Command::EditHighlightNote,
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
    (
        "toggle_sidebar",
        "<C-b> · toggle left side pane",
        Command::ToggleSidebar,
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
    /// User/master password for an encrypted PDF. Text is masked on screen.
    Password,
    /// Editing the short note attached to a highlight (`e`).
    HighlightNote,
}

struct Prompt {
    kind: PromptKind,
    label: &'static str,
    text: String,
}

/// View state restored when leaving `f5` presentation mode.
struct PresentationState {
    page: usize,
    x: f32,
    y: f32,
    zoom: f32,
    show_sidebar: bool,
    fullscreen: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RenderKind {
    Page,
    Thumbnail,
}

enum RenderMsg {
    OpenDoc {
        gen: u64,
        path: PathBuf,
        password: Option<String>,
    },
    RenderPage {
        gen: u64,
        key: u64,
        page: usize,
        kind: RenderKind,
        /// Effective MuPDF scale: logical zoom multiplied by pixels per point.
        scale: f32,
        rotation: u16,
        dark_mode: bool,
        /// View revision at send time. Stale requests after zoom/rotation/
        /// dark-mode changes are dropped in O(0ms) before rendering.
        rev: u64,
        ctx: egui::Context,
    },
}

struct RenderResult {
    gen: u64,
    key: u64,
    page: usize,
    kind: RenderKind,
    scale: f32,
    rotation: u16,
    dark_mode: bool,
    image: Result<ColorImage, String>,
}

/// MuPDF rendering happens on a dedicated thread so zooming and scrolling
/// stay responsive on very large pages.
fn spawn_render_worker() -> (Sender<RenderMsg>, Receiver<RenderResult>, Arc<AtomicU64>) {
    let (req_tx, req_rx) = mpsc::channel::<RenderMsg>();
    let (res_tx, res_rx) = mpsc::channel::<RenderResult>();
    let view_rev = Arc::new(AtomicU64::new(0));
    let worker_rev = view_rev.clone();

    thread::spawn(move || {
        let mut worker_doc: Option<PdfDocument> = None;
        let mut current_gen = 0u64;

        while let Ok(msg) = req_rx.recv() {
            match msg {
                RenderMsg::OpenDoc {
                    gen,
                    path,
                    password,
                } => {
                    current_gen = gen;
                    worker_doc = match password {
                        Some(pass) => PdfDocument::open_with_password(&path, &pass).ok(),
                        None => PdfDocument::open(&path).ok(),
                    };
                }
                RenderMsg::RenderPage {
                    gen,
                    key,
                    page,
                    kind,
                    scale,
                    rotation,
                    dark_mode,
                    rev,
                    ctx,
                } => {
                    // Drop stale requests in O(0ms) before touching MuPDF:
                    // a quick scroll/zoom/rotate may have queued dozens of
                    // pages that are no longer relevant.
                    if gen != current_gen || rev != worker_rev.load(Ordering::Relaxed) {
                        continue;
                    }
                    let image = match &worker_doc {
                        Some(doc) => {
                            let (w0, h0) = doc.page_size(page);
                            let image_regions = if dark_mode {
                                doc.image_regions(page)
                                    .into_iter()
                                    .map(|r| r.rotated(w0, h0, rotation))
                                    .collect()
                            } else {
                                Vec::new()
                            };
                            doc.render_rgba_with_rotation(page, scale, rotation)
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
                            kind,
                            scale,
                            rotation,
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

    (req_tx, res_rx, view_rev)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SidebarMode {
    Thumbnails,
    Annotations,
    Bookmarks,
    Marks,
    Toc,
}

impl SidebarMode {
    const ALL: [Self; 5] = [
        Self::Thumbnails,
        Self::Annotations,
        Self::Bookmarks,
        Self::Marks,
        Self::Toc,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Thumbnails => "Thumbnails",
            Self::Annotations => "Annotations",
            Self::Bookmarks => "Bookmarks",
            Self::Marks => "Marks",
            Self::Toc => "Table of contents",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SelectorKind {
    Recent,
    Bookmarks,
    Highlights,
    Marks,
    Commands,
    Toc,
}

#[derive(Clone, Debug)]
enum SelectorAction {
    OpenDoc(PathBuf),
    GotoBookmark(i64),
    GotoHighlight(i64),
    /// `doc_id` is the document that owns the mark, even when it is not the
    /// currently open one; `dm` must delete from that exact document.
    GotoMark {
        doc_id: Option<i64>,
        symbol: String,
    },
    GotoLocation(PathBuf, usize, f32, f32),
    RunCommand(Command),
}

#[derive(Clone, Debug)]
struct SelectorItem {
    label: String,
    sub: String,
    action: SelectorAction,
    /// Owning document and bookmark id, when this row represents a bookmark.
    /// `db` inside a selector deletes this exact row instead of guessing the
    /// nearest bookmark on the current page.
    bookmark: Option<(i64, i64)>,
    /// Document path, when this row represents a Recent entry; `dd` removes it.
    recent_path: Option<PathBuf>,
    /// Highlight id, when this row represents a highlight (`gh`/`gH`); `e` edits note.
    highlight_id: Option<i64>,
}

struct Selector {
    kind: SelectorKind,
    title: String,
    /// `dm` opens the same list in confirmation mode: Enter deletes the mark.
    delete_mode: bool,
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
    MarkDeleted(i64, Mark),
    /// Setting a mark; `Option` restores a previous mark on undo.
    MarkSet(i64, Option<Mark>, Mark),
}

impl UndoOp {
    fn doc_id(&self) -> i64 {
        match self {
            Self::BookmarkAdded(id, _)
            | Self::BookmarkDeleted(id, _)
            | Self::HighlightDeleted(id, _)
            | Self::HighlightsAdded(id, _)
            | Self::MarkDeleted(id, _)
            | Self::MarkSet(id, _, _) => *id,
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
    rotation: u16,
}

#[derive(Clone, Debug)]
struct TabState {
    doc_path: Option<PathBuf>,
    zoom: f32,
    offset_x: f32,
    offset_y: f32,
    page_layout: PageLayout,
    rotation: u16,
    title: String,
}

impl Default for TabState {
    fn default() -> Self {
        Self {
            doc_path: None,
            zoom: 1.0,
            offset_x: 0.0,
            offset_y: 0.0,
            page_layout: PageLayout::Single,
            rotation: 0,
            title: "New Tab".to_string(),
        }
    }
}

struct SplitPane {
    doc: PdfDocument,
    title: String,
    zoom: f32,
    offset_y: f32,
    page_tops: Vec<f32>,
    page_sizes: Vec<(f32, f32)>,
    total_height: f32,
    textures: HashMap<(usize, u32), egui::TextureHandle>,
}

impl SplitPane {
    fn open(path: &Path, viewport_w: f32) -> Result<Self> {
        let doc = PdfDocument::open(path)?;
        let title = title_from_path(path);
        let mut pane = Self {
            doc,
            title,
            zoom: 1.0,
            offset_y: 0.0,
            page_tops: Vec::new(),
            page_sizes: Vec::new(),
            total_height: 0.0,
            textures: HashMap::new(),
        };
        if viewport_w > 40.0 {
            let (w, _) = pane.doc.page_size(0);
            pane.zoom = ((viewport_w - 24.0) / w.max(1.0)).clamp(0.25, 8.0);
        }
        pane.rebuild_layout();
        Ok(pane)
    }

    fn rebuild_layout(&mut self) {
        self.page_tops.clear();
        self.page_sizes.clear();
        let mut y = 0.0_f32;
        for p in 0..self.doc.page_count {
            let (w, h) = self.doc.page_size(p);
            let sw = w * self.zoom;
            let sh = h * self.zoom;
            self.page_tops.push(y);
            self.page_sizes.push((sw, sh));
            y += sh + 12.0;
        }
        self.total_height = y.max(1.0);
    }
}

pub struct FoliokeyApp {
    keymap: Keymap,
    db: Db,
    doc: Option<PdfDocument>,
    doc_id: Option<i64>,
    doc_path: Option<PathBuf>,
    doc_mtime: Option<SystemTime>,
    /// Passwords already accepted this session, keyed by canonical path. They
    /// are deliberately never written to disk, and let history/marks reopen an
    /// encrypted document without prompting again.
    passwords: HashMap<PathBuf, String>,
    pending_password_path: Option<PathBuf>,
    /// Paths sent by macOS `application:openFiles:` (Finder double-click).
    external_open_rx: Receiver<PathBuf>,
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
    /// Quarter-turn applied only at display boundaries; annotations stay 0°.
    rotation: u16,

    // Background MuPDF rendering.
    doc_gen: u64,
    render_tx: Sender<RenderMsg>,
    render_rx: Receiver<RenderResult>,
    view_rev: Arc<AtomicU64>,
    pending_renders: HashSet<u64>,
    textures: HashMap<u64, TextureHandle>,
    texture_order: Vec<u64>,
    // Sidebar thumbnails use a separate low-resolution cache so they never
    // evict the full-size textures needed by the main document view.
    pending_thumbnails: HashSet<u64>,
    thumbnail_textures: HashMap<u64, TextureHandle>,
    thumbnail_order: Vec<u64>,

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
    selector_scroll_to_selected: bool,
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
    show_document_info: bool,
    show_about: bool,
    pending_save_copy: bool,
    show_sidebar: bool,
    sidebar_mode: SidebarMode,
    /// Rectangle from the previous frame, used to keep wheel events inside the
    /// sidebar from scrolling the document underneath it.
    sidebar_rect: Option<Rect>,
    split_rect: Option<Rect>,
    open_dialog: bool,
    suppress_next_text: bool,
    held_key: Option<egui::Key>,
    held_cmd: Option<Command>,
    held_first_frame: bool,
    fullscreen: bool,
    fullscreen_target: Option<bool>,
    presentation: bool,
    presentation_saved: Option<PresentationState>,
    pending_fit_page: bool,
    dark_mode: bool,
    history: Vec<HistoryEntry>,
    history_index: usize,
    last_save: Instant,
    tabs: Vec<TabState>,
    active_tab: usize,
    closed_tabs: Vec<TabState>,
    split_pane: Option<SplitPane>,
    sync_scroll: bool,
    split_focused: bool,
}

impl FoliokeyApp {
    pub fn new(initial_file: Option<PathBuf>, external_open_rx: Receiver<PathBuf>) -> Result<Self> {
        ensure_keymap()?;
        ensure_prefs()?;
        let dark_mode = load_dark_mode();
        let db = Db::open()?;
        let (render_tx, render_rx, view_rev) = spawn_render_worker();
        let mut app = Self {
            keymap: Keymap::load(&keymap_path()),
            db,
            doc: None,
            doc_id: None,
            doc_path: None,
            doc_mtime: None,
            passwords: HashMap::new(),
            pending_password_path: None,
            external_open_rx,
            last_reload_check: Instant::now(),
            page_tops: Vec::new(),
            page_scaled_sizes: Vec::new(),
            page_slot_x: Vec::new(),
            page_group_width: Vec::new(),
            page_row_height: Vec::new(),
            page_layout: PageLayout::Single,
            total_doc_height: 0.0,
            rotation: 0,
            doc_gen: 0,
            render_tx,
            render_rx,
            view_rev,
            pending_renders: HashSet::new(),
            textures: HashMap::new(),
            texture_order: Vec::new(),
            pending_thumbnails: HashSet::new(),
            thumbnail_textures: HashMap::new(),
            thumbnail_order: Vec::new(),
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
            selector_scroll_to_selected: false,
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
            show_document_info: false,
            show_about: false,
            pending_save_copy: false,
            show_sidebar: false,
            sidebar_mode: SidebarMode::Thumbnails,
            sidebar_rect: None,
            split_rect: None,
            open_dialog: false,
            suppress_next_text: false,
            held_key: None,
            held_cmd: None,
            held_first_frame: false,
            fullscreen: false,
            fullscreen_target: None,
            presentation: false,
            presentation_saved: None,
            pending_fit_page: false,
            dark_mode,
            history: Vec::new(),
            history_index: 0,
            last_save: Instant::now(),
            tabs: vec![TabState::default()],
            active_tab: 0,
            closed_tabs: Vec::new(),
            split_pane: None,
            sync_scroll: true,
            split_focused: false,
        };
        if let Some(path) = initial_file {
            match app.open_document(&path) {
                Ok(true) => {
                    let entry = app.current_entry();
                    app.push_history(entry);
                }
                Ok(false) => {} // password prompt is already showing
                Err(e) => app.status = format!("open failed: {e}"),
            }
        } else {
            let (session_tabs, active_idx) = app.db.load_session_tabs().unwrap_or_default();
            let restored: Vec<TabState> = session_tabs
                .into_iter()
                .filter(|t| Path::new(&t.path).exists())
                .map(|t| {
                    let path = PathBuf::from(&t.path);
                    TabState {
                        title: title_from_path(&path),
                        doc_path: Some(path),
                        zoom: (t.zoom as f32).clamp(0.25, 8.0),
                        offset_x: t.offset_x as f32,
                        offset_y: t.offset_y as f32,
                        page_layout: PageLayout::from_storage(&t.page_layout),
                        rotation: normalize_rotation(t.rotation),
                    }
                })
                .collect();
            if !restored.is_empty() {
                app.tabs = restored;
                app.active_tab = active_idx.min(app.tabs.len() - 1);
                app.load_tab(app.active_tab);
                app.status = format!("Restored {} tab(s)", app.tabs.len());
            } else if let Some(recent) = app.db.recent(1)?.into_iter().next() {
                let path = PathBuf::from(&recent.path);
                if path.exists() && app.open_document(&path)? {
                    let entry = app.current_entry();
                    app.push_history(entry);
                    app.status = format!("Restored {}", recent.title);
                }
            }
        }
        app.save_active_tab();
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
        let sizes: Vec<(f32, f32)> = (0..page_count)
            .map(|p| doc.page_size_rotated(p, self.rotation))
            .collect();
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

    /// Convert a 0° PDF point into the currently displayed page space.
    fn display_point(&self, page: usize, x: f32, y: f32) -> (f32, f32) {
        let Some(doc) = &self.doc else {
            return (x, y);
        };
        let (w, h) = doc.page_size(page);
        rotate_point(x, y, w, h, self.rotation)
    }

    /// Convert a displayed point back into the 0° PDF space used by the DB.
    fn document_point(&self, page: usize, x: f32, y: f32) -> (f32, f32) {
        let Some(doc) = &self.doc else {
            return (x, y);
        };
        let (w, h) = doc.page_size_rotated(page, self.rotation);
        unrotate_point(x, y, w, h, self.rotation)
    }

    /// Rotate a 0° annotation box into display space for overlays/hit-testing.
    fn display_rect(&self, page: usize, r: &RectPoints) -> RectPoints {
        let Some(doc) = &self.doc else {
            return r.clone();
        };
        let (w, h) = doc.page_size(page);
        r.rotated(w, h, self.rotation)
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
            rotation: self.rotation,
        }
    }

    fn same_location(a: &HistoryEntry, b: &HistoryEntry) -> bool {
        a.doc_id == b.doc_id
            && a.page == b.page
            && (a.x - b.x).abs() < 1.0
            && (a.y - b.y).abs() < 1.0
            && (a.zoom - b.zoom).abs() < 0.01
            && a.rotation == b.rotation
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
            match self.open_document(path) {
                Ok(true) => {}
                Ok(false) => return, // password prompt shown; retry lands here again
                Err(e) => {
                    self.status = format!("open failed: {e}");
                    return;
                }
            }
        }
        let (x, y) = if x.is_nan() {
            let (w, _) = self
                .doc
                .as_ref()
                .map(|d| d.page_size_rotated(page, self.rotation))
                .unwrap_or((612.0, 792.0));
            (w / 2.0, self.display_point(page, 0.0, y).1)
        } else {
            // Bookmarks, marks and link destinations are stored in 0° space.
            self.display_point(page, x, y)
        };
        self.scroll_to(page, x, y);
        self.finish_navigation();
    }

    /// Open a document and record the navigation, unless an encrypted file is
    /// waiting for a password (in which case no new history entry is added).
    fn open_document_with_history(&mut self, path: &Path) -> Result<bool> {
        self.remember_current();
        let opened = self.open_document(path)?;
        if opened {
            let entry = self.current_entry();
            self.push_history(entry);
        }
        Ok(opened)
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
                match self.open_document(path) {
                    Ok(true) => {}
                    Ok(false) => return, // password prompt takes over
                    Err(e) => {
                        self.status = format!("history open failed: {e}");
                        return;
                    }
                }
            }
        }
        self.zoom = entry.zoom;
        self.rotation = entry.rotation;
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
        self.thumbnail_textures.clear();
        self.thumbnail_order.clear();
        self.pending_thumbnails.clear();
        // Invalidate anything already queued in render_tx: the render worker
        // drops messages whose `rev` no longer matches.
        self.view_rev.fetch_add(1, Ordering::Relaxed);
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

    /// Fit the current page (or facing-page row) inside the viewport. This is
    /// the `f12` command and also the zoom used when entering presentation.
    fn fit_page_at(&mut self, page: usize) {
        let group_w = self.page_group_width.get(page).copied().unwrap_or(0.0);
        let row_h = self.page_row_height.get(page).copied().unwrap_or(0.0);
        let group_pts_w = (group_w / self.zoom).max(1.0);
        let row_pts_h = (row_h / self.zoom).max(1.0);
        let status_h = if self.presentation {
            0.0
        } else {
            STATUS_BAR_HEIGHT
        };
        let avail_w = (self.viewport.x - 40.0).max(1.0);
        let avail_h = (self.viewport.y - status_h - 40.0).max(1.0);
        let zoom = (avail_w / group_pts_w)
            .min(avail_h / row_pts_h)
            .clamp(0.25, 8.0);
        self.set_zoom(zoom);
        self.offset_x = 0.0;
        self.offset_y = self.page_top(page);
        self.clamp_scroll();
    }

    fn enter_presentation(&mut self) {
        if self.doc.is_none() {
            self.status = "no document open".to_string();
            return;
        }
        let (page, x, y) = self.current_position();
        let total = self.doc.as_ref().map(|d| d.page_count).unwrap_or(0);
        self.presentation_saved = Some(PresentationState {
            page,
            x,
            y,
            zoom: self.zoom,
            show_sidebar: self.show_sidebar,
            fullscreen: self.fullscreen,
        });
        self.presentation = true;
        self.show_sidebar = false;
        self.show_help = false;
        self.show_document_info = false;
        self.prompt = None;
        self.selector = None;
        self.print_dialog.open = false;
        self.fullscreen_target = Some(true);
        // Fit after this frame's sidebar/fullscreen change has resized the
        // central panel; a one-shot flag consumed in `ui`.
        self.pending_fit_page = true;
        self.status = format!(
            "presentation · page {}/{} · Space/→ next, F5/Esc exit",
            page + 1,
            total
        );
    }

    fn exit_presentation(&mut self) {
        if !self.presentation {
            return;
        }
        self.presentation = false;
        if let Some(saved) = self.presentation_saved.take() {
            self.fullscreen_target = Some(saved.fullscreen);
            self.zoom = saved.zoom;
            self.show_sidebar = saved.show_sidebar;
            self.rebuild_layout();
            self.scroll_to(saved.page, saved.x, saved.y);
        } else {
            self.fullscreen_target = Some(false);
        }
        self.status = "presentation off".to_string();
    }

    fn presentation_page(&mut self, delta: isize) {
        let (page, _, _) = self.current_position();
        let target = page as isize + delta;
        self.presentation_goto(target.max(0) as usize);
    }

    fn presentation_goto(&mut self, page: usize) {
        let total = self.doc.as_ref().map(|d| d.page_count).unwrap_or(0);
        if total == 0 {
            return;
        }
        let target = page.min(total - 1);
        self.remember_current();
        self.offset_y = self.page_top(target);
        self.offset_x = 0.0;
        self.clamp_scroll();
        self.finish_navigation();
        self.status = format!("slide {}/{}", target + 1, total);
    }

    /// Rotate the displayed page while keeping the same PDF point under the
    /// top-centre of the viewport. The stored annotations stay at 0°.
    fn rotate_by(&mut self, delta: i16) {
        if self.doc.is_none() {
            self.status = "no document open".to_string();
            return;
        }
        let (page, x_disp, y_disp) = self.current_position();
        let (x_doc, y_doc) = self.document_point(page, x_disp, y_disp);
        self.remember_current();
        let next = (self.rotation as i16 + delta).rem_euclid(360) as u16;
        self.rotation = normalize_rotation(next);
        self.rebuild_layout();
        self.clear_render_cache();
        let (x_disp, y_disp) = self.display_point(page, x_doc, y_doc);
        self.scroll_to(page, x_disp, y_disp);
        self.finish_navigation();
        self.status = format!("rotated {}°", self.rotation);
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

    /// Open a document without a password. Returns `false` when an encrypted
    /// PDF made us show the password prompt instead of loading the file.
    fn open_document(&mut self, path: &std::path::Path) -> Result<bool> {
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let password = self.passwords.get(&canonical).cloned();
        self.open_document_impl(&canonical, password.as_deref())
    }

    /// Open after the user supplied a password, remembering it for this session
    /// so reloads and history jumps do not prompt again.
    fn open_document_with_password(&mut self, path: &std::path::Path, pass: &str) -> Result<bool> {
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let opened = self.open_document_impl(&canonical, Some(pass))?;
        if opened {
            self.passwords.insert(canonical, pass.to_string());
        }
        Ok(opened)
    }

    fn open_document_impl(
        &mut self,
        path: &std::path::Path,
        password: Option<&str>,
    ) -> Result<bool> {
        let sum = checksum(path)?;
        let doc = match password {
            Some(pass) => PdfDocument::open_with_password(path, pass)?,
            None => match PdfDocument::open(path) {
                Ok(doc) => doc,
                Err(err) => {
                    if PdfDocument::needs_password(path).unwrap_or(false) {
                        self.pending_password_path = Some(path.to_path_buf());
                        self.prompt = Some(Prompt {
                            kind: PromptKind::Password,
                            label: "password:",
                            text: String::new(),
                        });
                        self.status = format!(
                            "{} is encrypted — enter its password",
                            title_from_path(path)
                        );
                        return Ok(false);
                    }
                    return Err(err);
                }
            },
        };
        let title = title_from_path(path);
        let id = self
            .db
            .upsert_document(path, &sum, &title, doc.page_count as i32)?;
        let saved = self.db.document_by_id(id)?;
        self.doc_gen = self.doc_gen.wrapping_add(1);
        let _ = self.render_tx.send(RenderMsg::OpenDoc {
            gen: self.doc_gen,
            path: path.to_path_buf(),
            password: password.map(str::to_string),
        });
        self.doc = Some(doc);
        self.doc_id = Some(id);
        self.doc_path = Some(path.to_path_buf());
        self.doc_mtime = Self::file_mtime(path);
        self.last_reload_check = Instant::now();
        self.rotation = saved
            .as_ref()
            .map(|d| normalize_rotation(d.rotation))
            .unwrap_or(0);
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
        if saved.is_none() && self.viewport.x > 0.0 {
            self.fit_width();
        }
        self.clamp_scroll();
        self.pending_password_path = None;
        self.status = format!("Opened {}", title);
        Ok(true)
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
    fn fit_width(&mut self) {
        if let Some(doc) = &self.doc {
            let (page, _, _) = self.current_position();
            let (w, _) = doc.page_size_rotated(page, self.rotation);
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
        let rotation = self.rotation;
        // Capture in unrotated PDF space before resetting `rotation`, and in
        // absolute scroll position, then re-derive display coordinates after
        // the rebuild so reloads keep the exact spot.
        let (x_doc, y_doc) = self.document_point(page, x, y);
        if let Ok(sum) = checksum(&path) {
            let _ = self.db.refresh_checksum(&path, &sum);
        }
        match self.open_document(&path) {
            Ok(true) => {
                self.doc_mtime = Some(mtime);
                self.rotation = rotation;
                self.rebuild_layout();
                self.set_zoom(zoom);
                let (x_disp, y_disp) = self.display_point(page, x_doc, y_doc);
                self.scroll_to(page, x_disp, y_disp);
                self.clamp_scroll();
                self.status = "document reloaded".to_string();
            }
            Ok(false) => {} // a password prompt is now waiting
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

    fn scroll_split(&mut self, dy: f32) {
        if let Some(pane) = self.split_pane.as_mut() {
            pane.offset_y = (pane.offset_y + dy).clamp(0.0, pane.total_height);
        }
        if self.sync_scroll {
            self.offset_y = (self.offset_y + dy).max(0.0);
            self.clamp_scroll();
        }
    }

    fn apply_held_movement(&mut self, cmd: Command, dt: f32) {
        let dt = dt.min(0.1);
        if self.split_focused && self.split_pane.is_some() {
            let dy = match cmd {
                Command::ScrollDown => 900.0 * dt,
                Command::ScrollUp => -900.0 * dt,
                Command::ScreenDown => self.viewport.y * 5.5 * dt,
                Command::ScreenUp => -self.viewport.y * 5.5 * dt,
                Command::HalfPageDown => self.viewport.y * 3.0 * dt,
                Command::HalfPageUp => -self.viewport.y * 3.0 * dt,
                _ => return,
            };
            self.scroll_split(dy);
            return;
        }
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
            let (page, _, _) = self.current_position();
            if let Err(e) = self.db.save_position(
                id,
                self.zoom as f64,
                self.offset_x as f64,
                self.offset_y as f64,
                self.page_layout.storage_name(),
                page as i32,
                self.rotation,
            ) {
                log::warn!("could not save position: {e:#}");
            }
            self.save_active_tab();
            let session_tabs: Vec<crate::db::SessionTab> = self
                .tabs
                .iter()
                .enumerate()
                .filter_map(|(i, t)| {
                    t.doc_path.as_ref().map(|p| crate::db::SessionTab {
                        path: p.to_string_lossy().into_owned(),
                        zoom: t.zoom as f64,
                        offset_x: t.offset_x as f64,
                        offset_y: t.offset_y as f64,
                        page_layout: t.page_layout.storage_name().to_string(),
                        rotation: t.rotation,
                        active: i == self.active_tab,
                    })
                })
                .collect();
            let _ = self.db.save_session_tabs(&session_tabs);
            self.last_save = Instant::now();
        }
    }

    // ---------------------------------------------------------------- tabs

    fn tab_title(&self) -> String {
        self.doc_path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| "New Tab".to_string())
    }

    fn save_active_tab(&mut self) {
        let title = self.tab_title();
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.doc_path = self.doc_path.clone();
            tab.zoom = self.zoom;
            tab.offset_x = self.offset_x;
            tab.offset_y = self.offset_y;
            tab.page_layout = self.page_layout;
            tab.rotation = self.rotation;
            tab.title = title;
        }
    }

    fn load_tab(&mut self, index: usize) {
        let Some(tab) = self.tabs.get(index).cloned() else {
            return;
        };
        if let Some(path) = tab.doc_path {
            if self.doc_path.as_ref() != Some(&path) {
                match self.open_document(&path) {
                    Ok(true) => {}
                    Ok(false) => return,
                    Err(e) => {
                        self.status = format!("open failed: {e}");
                        return;
                    }
                }
            }
            self.zoom = tab.zoom;
            self.page_layout = tab.page_layout;
            self.rotation = tab.rotation;
            self.rebuild_layout();
            self.offset_x = tab.offset_x;
            self.offset_y = tab.offset_y;
            self.clamp_scroll();
        } else {
            self.doc = None;
            self.doc_id = None;
            self.doc_path = None;
            self.doc_mtime = None;
            self.char_cache.clear();
            self.page_tops.clear();
            self.page_scaled_sizes.clear();
            self.page_slot_x.clear();
            self.page_group_width.clear();
            self.page_row_height.clear();
            self.total_doc_height = 0.0;
            self.bookmarks.clear();
            self.marks.clear();
            self.highlights.clear();
            self.selector = None;
        }
    }

    fn switch_to_tab(&mut self, index: usize) {
        if index >= self.tabs.len() || index == self.active_tab {
            return;
        }
        self.persist();
        self.save_active_tab();
        self.active_tab = index;
        self.load_tab(index);
    }

    fn new_tab(&mut self) {
        self.persist();
        self.save_active_tab();
        self.tabs.push(TabState::default());
        self.active_tab = self.tabs.len() - 1;
        self.load_tab(self.active_tab);
        self.open_recent_selector();
    }

    fn close_tab(&mut self, quit: &mut bool) {
        self.close_tab_at(self.active_tab, quit);
    }

    fn close_tab_at(&mut self, index: usize, quit: &mut bool) {
        if self.tabs.len() <= 1 {
            *quit = true;
            return;
        }
        if index >= self.tabs.len() {
            return;
        }
        if index == self.active_tab {
            self.persist();
            self.save_active_tab();
        }
        let removed = self.tabs.remove(index);
        if removed.doc_path.is_some() {
            self.closed_tabs.push(removed);
            if self.closed_tabs.len() > 20 {
                self.closed_tabs.remove(0);
            }
        }
        if index < self.active_tab {
            self.active_tab -= 1;
        } else if index == self.active_tab {
            if self.active_tab >= self.tabs.len() {
                self.active_tab = self.tabs.len() - 1;
            }
            self.load_tab(self.active_tab);
        }
    }

    fn reopen_tab(&mut self) {
        let Some(tab) = self.closed_tabs.pop() else {
            self.status = "no closed tab to reopen".to_string();
            return;
        };
        self.persist();
        self.save_active_tab();
        self.tabs.push(tab);
        self.active_tab = self.tabs.len() - 1;
        self.load_tab(self.active_tab);
    }

    fn prev_tab(&mut self) {
        if self.tabs.len() <= 1 {
            return;
        }
        let target = (self.active_tab + self.tabs.len() - 1) % self.tabs.len();
        self.switch_to_tab(target);
    }

    fn next_tab(&mut self) {
        if self.tabs.len() <= 1 {
            return;
        }
        let target = (self.active_tab + 1) % self.tabs.len();
        self.switch_to_tab(target);
    }

    fn swap_tab_prev(&mut self) {
        if self.tabs.len() <= 1 || self.active_tab == 0 {
            return;
        }
        self.tabs.swap(self.active_tab, self.active_tab - 1);
        self.active_tab -= 1;
    }

    fn swap_tab_next(&mut self) {
        if self.tabs.len() <= 1 || self.active_tab + 1 >= self.tabs.len() {
            return;
        }
        self.tabs.swap(self.active_tab, self.active_tab + 1);
        self.active_tab += 1;
    }

    fn toggle_split(&mut self) {
        if self.split_pane.is_some() {
            self.split_pane = None;
            self.split_focused = false;
            if self.viewport.x > 0.0 {
                self.fit_width();
            }
            self.status = "split closed".to_string();
            return;
        }
        let target_path = if self.tabs.len() > 1 {
            let other = (self.active_tab + 1) % self.tabs.len();
            self.tabs[other]
                .doc_path
                .clone()
                .or_else(|| self.doc_path.clone())
        } else {
            self.doc_path.clone()
        };
        let Some(path) = target_path else {
            self.status = "open a document first".to_string();
            return;
        };
        let half_w = (self.viewport.x * 0.5).max(200.0);
        match SplitPane::open(&path, half_w) {
            Ok(mut pane) => {
                pane.offset_y = self.offset_y.min(pane.total_height);
                self.status = format!("split: {}", pane.title);
                self.split_pane = Some(pane);
                if let Some(doc) = &self.doc {
                    let (page, _, _) = self.current_position();
                    let (w, _) = doc.page_size_rotated(page, self.rotation);
                    let group_w = self
                        .page_group_width
                        .get(page)
                        .copied()
                        .unwrap_or(w * self.zoom);
                    let group_pts = (group_w / self.zoom).max(1.0);
                    self.set_zoom(((half_w - 24.0) / group_pts).clamp(0.25, 8.0));
                    self.offset_x = 0.0;
                }
            }
            Err(e) => self.status = format!("split failed: {e}"),
        }
    }

    fn toggle_sync_scroll(&mut self) {
        self.sync_scroll = !self.sync_scroll;
        self.status = if self.sync_scroll {
            "sync scroll: on".to_string()
        } else {
            "sync scroll: off".to_string()
        };
    }

    fn draw_split_pane(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        self.split_rect = Some(ui.max_rect());
        let mut close_split = false;
        let mut toggle_sync = false;
        let mut delta_y = 0.0_f32;
        let sync_on = self.sync_scroll;
        let focused = self.split_focused;
        let Some(pane) = self.split_pane.as_mut() else {
            return;
        };
        ui.horizontal(|ui| {
            let label = if focused {
                format!("▶ {}", pane.title)
            } else {
                pane.title.clone()
            };
            ui.label(egui::RichText::new(label).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("×").clicked() {
                    close_split = true;
                }
                let sync_label = if sync_on { "sync: on" } else { "sync: off" };
                if ui.small_button(sync_label).clicked() {
                    toggle_sync = true;
                }
            });
        });
        ui.separator();

        let rect = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(rect, egui::Sense::hover());
        if response.hovered() {
            let wheel_y = ctx.input(|i| i.smooth_scroll_delta.y);
            if wheel_y.abs() > 0.0 {
                delta_y = -wheel_y;
                pane.offset_y = (pane.offset_y + delta_y).clamp(0.0, pane.total_height);
            }
        }

        let ppp = ctx.pixels_per_point();
        let render_scale = (pane.zoom * ppp).clamp(0.25, 4.0);
        let scale_key = (render_scale * 100.0).round() as u32;
        let painter = ui.painter_at(rect);
        let view_top = pane.offset_y;
        let view_bot = pane.offset_y + rect.height();

        for p in 0..pane.doc.page_count {
            let top = pane.page_tops[p];
            let (pw, ph) = pane.page_sizes[p];
            if top + ph < view_top || top > view_bot {
                continue;
            }
            let x = rect.left() + ((rect.width() - pw) * 0.5).max(0.0);
            let y = rect.top() + (top - view_top);
            let page_rect = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(pw, ph));

            let key = (p, scale_key);
            if !pane.textures.contains_key(&key) {
                if let Ok((rgba, w, h)) =
                    pane.doc
                        .render_rgba_with_rotation(p, render_scale, 0)
                {
                    let img = egui::ColorImage::from_rgba_unmultiplied(
                        [w as usize, h as usize],
                        &rgba,
                    );
                    let tex = ctx.load_texture(
                        format!("split-{}-{p}-{scale_key}", pane.title),
                        img,
                        egui::TextureOptions::LINEAR,
                    );
                    pane.textures.insert(key, tex);
                }
            }
            if let Some(tex) = pane.textures.get(&key) {
                painter.image(
                    tex.id(),
                    page_rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            }
        }

        if close_split {
            self.split_pane = None;
            self.split_focused = false;
            self.status = "split closed".to_string();
        } else if toggle_sync {
            self.toggle_sync_scroll();
        } else if delta_y.abs() > 0.0 && self.sync_scroll {
            self.offset_y = (self.offset_y + delta_y).max(0.0);
            self.clamp_scroll();
        }
        if focused {
            let focus_color = egui::Color32::from_rgba_unmultiplied(245, 210, 75, 220);
            ui.painter().rect_stroke(
                ui.max_rect(),
                2.0,
                egui::Stroke::new(2.5, focus_color),
                egui::StrokeKind::Inside,
            );
        }
    }

    // ---------------------------------------------------------------- input

    fn handle_events(&mut self, ctx: &egui::Context) {
        let mut open_dialog = false;
        let mut quit = false;
        let pointer_in_sidebar = self.sidebar_rect.is_some_and(|rect| {
            ctx.input(|input| input.pointer.latest_pos())
                .is_some_and(|pos| rect.contains(pos))
        });
        let pointer_in_split = self.split_pane.is_some()
            && self.split_rect.is_some_and(|rect| {
                ctx.input(|input| input.pointer.latest_pos())
                    .is_some_and(|pos| rect.contains(pos))
            });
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
                    egui::Event::Copy => {
                        if self.prompt.is_none() && !self.selection_text.trim().is_empty() {
                            self.pending_yank = true;
                            let words = self.selection_text.trim().split_whitespace().count();
                            self.status = format!("copied {words} word(s) to clipboard");
                        }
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
                            && !pointer_in_sidebar
                            && !pointer_in_split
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
        if self.prompt.is_some() {
            let mut kind = PromptKind::Search;
            let mut query = String::new();
            if let Some(prompt) = &mut self.prompt {
                kind = prompt.kind;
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
                query = prompt.text.clone();
            }
            // Live search: update marks + count on the status bar as you type.
            if kind == PromptKind::Search {
                self.update_search_live(&query);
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

        if self.show_document_info {
            self.clear_held();
            if key == Key::Escape || key == Key::I {
                self.show_document_info = false;
                self.suppress_next_text = true;
            }
            return;
        }
        if self.show_about {
            self.clear_held();
            if key == Key::Escape || key == Key::A {
                self.show_about = false;
                self.suppress_next_text = true;
            }
            return;
        }

        if self.presentation {
            self.clear_held();
            match key {
                Key::F5 | Key::Escape => self.exit_presentation(),
                Key::Space | Key::PageDown | Key::ArrowRight => self.presentation_page(1),
                Key::PageUp | Key::ArrowLeft => self.presentation_page(-1),
                Key::Home => self.presentation_goto(0),
                Key::End => self.presentation_goto(usize::MAX),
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
                    let mut query = None;
                    if let Some(p) = &mut self.prompt {
                        p.text.pop();
                        if p.kind == PromptKind::Search {
                            query = Some(p.text.clone());
                        }
                    }
                    if let Some(query) = query {
                        self.update_search_live(&query);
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
            // `dh` / `db` delete the row under the cursor in their respective
            // selector lists instead of being swallowed as filter text.
            let delete_key = match self.selector.as_ref().map(|s| s.kind) {
                Some(SelectorKind::Highlights) => Some(Key::H),
                Some(SelectorKind::Bookmarks) => Some(Key::B),
                Some(SelectorKind::Recent) => Some(Key::D),
                _ => None,
            };
            if let Some(delete_key) = delete_key {
                if self.selector_delete_pending && key == delete_key {
                    // Swallow the `h`/`b`/`d` character so it does not become
                    // part of the selector filter when the row is deleted.
                    self.suppress_next_text = true;
                    match delete_key {
                        Key::H => self.delete_selected_selector_highlight(),
                        Key::B => self.delete_selected_selector_bookmark(),
                        Key::D => self.delete_selected_selector_recent(),
                        _ => {}
                    }
                    return;
                }
                if key == Key::D {
                    self.selector_delete_pending = true;
                    // Same for the leading `d` of `dh`/`db`/`dd`.
                    self.suppress_next_text = true;
                    return;
                }
                self.selector_delete_pending = false;
            }
            if self.selector.as_ref().map(|s| s.kind) == Some(SelectorKind::Highlights)
                && key == Key::U
                && self.keymap.pending().is_empty()
            {
                // `u` in `gh`/`gH` undoes the last annotation change; the list
                // is rebuilt in `undo()`. Not shadowed inside selector filter.
                self.suppress_next_text = true;
                self.undo();
                return;
            }
            if self.selector.as_ref().map(|s| s.kind) == Some(SelectorKind::Highlights)
                && key == Key::E
            {
                // `e` in `gh` edits the note on the highlighted row.
                self.edit_highlight_note();
                self.suppress_next_text = true;
                return;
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
                            self.selector_scroll_to_selected = true;
                        }
                    }
                }
                Key::ArrowUp => {
                    if let Some(s) = &mut self.selector {
                        if !s.order.is_empty() {
                            s.selected = if s.selected == 0 {
                                s.order.len() - 1
                            } else {
                                s.selected - 1
                            };
                            self.selector_scroll_to_selected = true;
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

        // `e` is handled by the keymap (`edit_highlight_note e`); the trie
        // already disambiguates `e` from `ve`. No hardcoded `Key::E` here.

        match key {
            Key::Escape => {
                self.keymap.reset();
                self.count = 0;
                self.clear_selection();
                self.clear_held();
                // `Esc` with no open prompt clears search marks.
                self.search = SearchState::default();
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
            Command::NewTab => self.new_tab(),
            Command::CloseTab => self.close_tab(quit),
            Command::ReopenTab => self.reopen_tab(),
            Command::PrevTab => self.prev_tab(),
            Command::NextTab => self.next_tab(),
            Command::SwapTabPrev => self.swap_tab_prev(),
            Command::SwapTabNext => self.swap_tab_next(),
            Command::SwitchTab(idx) => self.switch_to_tab(idx),
            Command::ToggleSplit => self.toggle_split(),
            Command::ToggleSyncScroll => self.toggle_sync_scroll(),
            Command::FocusLeftPane => {
                if self.split_pane.is_some() {
                    self.split_focused = false;
                    self.status = "focus: left pane".to_string();
                }
            }
            Command::FocusRightPane => {
                if self.split_pane.is_some() {
                    self.split_focused = true;
                    self.status = "focus: right pane".to_string();
                }
            }
            Command::Help => self.show_help = !self.show_help,
            Command::ToggleSidebar => {
                self.show_sidebar = !self.show_sidebar;
                self.status = if self.show_sidebar {
                    "side pane on — choose a view from the dropdown".to_string()
                } else {
                    "side pane off".to_string()
                };
            }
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
            Command::SaveCopy => self.pending_save_copy = true,
            Command::DocumentInfo => {
                self.suppress_next_text = true;
                self.show_document_info = !self.show_document_info;
            }
            Command::About => {
                self.suppress_next_text = true;
                self.show_about = !self.show_about;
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
                let dy = self.viewport.y * 0.45 * n as f32;
                if self.split_focused && self.split_pane.is_some() {
                    self.scroll_split(dy);
                } else {
                    self.offset_y += dy;
                    self.clamp_scroll();
                }
            }
            Command::HalfPageUp => {
                let dy = -self.viewport.y * 0.45 * n as f32;
                if self.split_focused && self.split_pane.is_some() {
                    self.scroll_split(dy);
                } else {
                    self.offset_y += dy;
                    self.clamp_scroll();
                }
            }
            Command::ScrollDown => {
                let dy = 48.0 * n as f32;
                if self.split_focused && self.split_pane.is_some() {
                    self.scroll_split(dy);
                } else {
                    self.offset_y += dy;
                    self.clamp_scroll();
                }
            }
            Command::ScrollUp => {
                let dy = -48.0 * n as f32;
                if self.split_focused && self.split_pane.is_some() {
                    self.scroll_split(dy);
                } else {
                    self.offset_y += dy;
                    self.clamp_scroll();
                }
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
            Command::FitWidth => self.fit_width(),
            Command::FitWidthNoMargins => {
                if let Some(doc) = &self.doc {
                    let (page, _, _) = self.current_position();
                    if let Ok(bounds) = doc.content_bounds(page) {
                        let bounds = RectPoints {
                            x0: bounds.0,
                            y0: bounds.1,
                            x1: bounds.2,
                            y1: bounds.3,
                        }
                        .rotated(
                            doc.page_size(page).0,
                            doc.page_size(page).1,
                            self.rotation,
                        );
                        let (x0, x1) = (bounds.x0, bounds.x1);
                        let content_w = (x1 - x0).max(1.0);
                        let (full_w, _) = doc.page_size_rotated(page, self.rotation);
                        let group_w = self
                            .page_group_width
                            .get(page)
                            .copied()
                            .unwrap_or(full_w * self.zoom);
                        let group_pts = (group_w / self.zoom).max(1.0);
                        let visible_pts = (group_pts * content_w / full_w.max(1.0)).max(1.0);
                        let new_zoom = ((self.viewport.x - 40.0) / visible_pts).clamp(0.25, 8.0);
                        self.set_zoom(new_zoom);
                        if self.page_layout == PageLayout::Single {
                            let group_w = self.page_group_width.get(page).copied().unwrap_or(0.0);
                            let slot = self.page_slot_x.get(page).copied().unwrap_or(0.0);
                            let content_center = (x0 + x1) * 0.5;
                            self.offset_x = group_w / 2.0 - slot - content_center * self.zoom;
                        } else {
                            // Dual-page: fit/center the whole row, not one page.
                            self.offset_x = 0.0;
                        }
                        self.clamp_scroll();
                    }
                }
            }
            Command::FitPage => {
                if self.doc.is_none() {
                    self.status = "no document open".to_string();
                } else {
                    let (page, _, _) = self.current_position();
                    self.fit_page_at(page);
                    self.status = format!("fit page · {}%", (self.zoom * 100.0) as i32);
                }
            }
            Command::ToggleFullscreen => self.fullscreen_target = Some(!self.fullscreen),
            Command::TogglePresentation => {
                if self.presentation {
                    self.exit_presentation();
                } else {
                    self.enter_presentation();
                }
            }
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
            Command::RotateCw => self.rotate_by(90),
            Command::RotateCcw => self.rotate_by(-90),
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
                let y = self.display_point(hit.page, 0.0, hit.rect.y0).1.max(0.0) - 40.0;
                self.navigate_to_page(hit.page, y);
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
            Command::ShowMarks => {
                self.suppress_next_text = true;
                self.open_marks_selector(false);
            }
            Command::DeleteMark => {
                self.suppress_next_text = true;
                self.open_marks_selector(true);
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
            Command::EditHighlightNote => self.edit_highlight_note(),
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

    fn open_print_dialog(&mut self) {
        let current_page = self.current_position().0 + 1;
        self.print_dialog.open_for_page(current_page);
    }

    fn submit_print_dialog(&mut self) {
        let Some(path) = self.doc_path.clone() else {
            self.status = "no document open".to_string();
            return;
        };
        let page_count = self.doc.as_ref().map(|d| d.page_count).unwrap_or(0);
        let current_page = self.current_position().0 + 1;
        let first_page_size = self.doc.as_ref().map(|doc| doc.page_size(0));
        if let Some(status) =
            self.print_dialog
                .submit(&path, current_page, page_count, first_page_size)
        {
            self.status = status;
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
                    let (page, x_disp, y_disp) = self.current_position();
                    let (x, y) = self.document_point(page, x_disp, y_disp);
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
                        let (page, x_disp, y_disp) = self.current_position();
                        let (x, y) = self.document_point(page, x_disp, y_disp);
                        let s = symbol.to_string();
                        // Remember any previous mark so `u` restores it.
                        let old = self
                            .db
                            .marks(id)
                            .unwrap_or_default()
                            .into_iter()
                            .find(|m| m.symbol == s);
                        match self.db.set_mark(id, &s, page as i32, x, y, self.zoom) {
                            Ok(_) => {
                                let new = Mark {
                                    symbol: s.clone(),
                                    page: page as i32,
                                    x,
                                    y,
                                    zoom: self.zoom,
                                };
                                self.record_undo(|doc_id| UndoOp::MarkSet(doc_id, old, new));
                                self.reload_annotations().ok();
                                self.status = format!("mark {s} set · u to undo");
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
            PromptKind::HighlightNote => {
                if let Some(id) = self.selected_highlight {
                    match self.db.set_highlight_note(id, &text) {
                        Ok(()) => {
                            self.reload_annotations().ok();
                            // Keep an open `gh`/`gH` in sync immediately.
                            self.rebuild_open_highlight_selector();
                            self.status = if text.is_empty() {
                                "note cleared".to_string()
                            } else {
                                format!("note saved: {text}")
                            };
                        }
                        Err(e) => self.status = format!("note failed: {e}"),
                    }
                }
            }
            PromptKind::Password => {
                let Some(path) = self.pending_password_path.take() else {
                    return;
                };
                match self.open_document_with_password(&path, &prompt.text) {
                    Ok(true) => {
                        let entry = self.current_entry();
                        self.push_history(entry);
                    }
                    Ok(false) => {}
                    Err(e) => {
                        self.status = format!("password failed: {e} — try again");
                        self.pending_password_path = Some(path);
                        self.prompt = Some(Prompt {
                            kind: PromptKind::Password,
                            label: "password:",
                            text: String::new(),
                        });
                    }
                }
            }
        }
    }

    fn goto_mark(&mut self, symbol: char) {
        let s = symbol.to_string();
        if let Some(id) = self.doc_id {
            let exists = self.db.find_mark(id, &s).ok().flatten().is_some();
            if exists && self.goto_mark_in(id, &s) {
                return;
            }
        }
        if symbol.is_ascii_uppercase() {
            if let Ok(Some((other_id, _))) = self.db.find_doc_with_mark(&s) {
                if self.goto_mark_in(other_id, &s) {
                    return;
                }
            }
        }
        self.status = format!("mark {s} not found");
    }

    /// Jump to a mark in its owning document. Returns false when the row or
    /// its file is gone, so callers can try the next candidate.
    fn goto_mark_in(&mut self, doc_id: i64, symbol: &str) -> bool {
        let Ok(Some(mark)) = self.db.find_mark(doc_id, symbol) else {
            return false;
        };
        let Some(record) = self.db.document_by_id(doc_id).ok().flatten() else {
            return false;
        };
        let path = PathBuf::from(&record.path);
        if !path.exists() {
            self.status = format!("mark {symbol} points to a missing file");
            return false;
        }
        self.remember_current();
        if self.doc_path.as_deref() != Some(path.as_path()) {
            match self.open_document(&path) {
                Ok(true) => {}
                Ok(false) => return false, // password prompt takes over
                Err(_) => {
                    self.status = format!("could not open document for mark {symbol}");
                    return false;
                }
            }
        }
        self.set_zoom(mark.zoom);
        let (x, y) = self.display_point(mark.page as usize, mark.x, mark.y);
        self.scroll_to(mark.page as usize, x, y);
        self.finish_navigation();
        self.status = if self.doc_id == Some(doc_id) {
            format!("jumped to mark {symbol}")
        } else {
            format!("jumped to global mark {symbol} · {}", record.title)
        };
        true
    }

    /// Update `search.hits` + status while typing `/`, without navigating.
    fn update_search_live(&mut self, query: &str) {
        if query.trim().is_empty() {
            self.search = SearchState::default();
            return;
        }
        let Some(doc) = &self.doc else { return };
        let mut hits = doc.search(query, 256).unwrap_or_default();
        if is_case_sensitive_query(query) {
            hits.retain(|hit| search_text_matches(&hit.text, query));
        }
        let count = hits.len();
        self.search = SearchState {
            query: query.to_string(),
            current: 0,
            hits,
        };
        self.status = format!("{count} result(s) for '{query}'");
    }

    fn run_search(&mut self, query: &str) -> Result<()> {
        let Some(doc) = &self.doc else {
            self.status = "no document open".to_string();
            return Ok(());
        };
        let mut hits = doc.search(query, 256)?;
        if is_case_sensitive_query(query) {
            hits.retain(|hit| search_text_matches(&hit.text, query));
        }
        self.search = SearchState {
            query: query.to_string(),
            current: 0,
            hits,
        };
        if let Some(hit) = self.search.hits.first().cloned() {
            let y = self.display_point(hit.page, 0.0, hit.rect.y0).1.max(0.0) - 40.0;
            self.navigate_to_page(hit.page, y);
        }
        self.status = format!("{} result(s) for '{}'", self.search.hits.len(), query);
        Ok(())
    }

    // ---------------------------------------------------------------- selection

    fn point_in_page(pos: Pos2, prect: Rect, zoom: f32) -> Pos2 {
        Pos2::new((pos.x - prect.min.x) / zoom, (pos.y - prect.min.y) / zoom)
    }

    /// Pointer position expressed in the PDF's unrotated point space. All text
    /// extraction, link boxes and stored annotations use that space.
    fn page_point(&self, pos: Pos2, prect: Rect, page: usize) -> Pos2 {
        let p = Self::point_in_page(pos, prect, self.zoom);
        let (x, y) = self.document_point(page, p.x, p.y);
        Pos2::new(x, y)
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
        let (x, y) = self.document_point(page, clamped.x, clamped.y);
        let clamped_doc = Pos2::new(x, y);
        let (x, y) = self.document_point(page, point.x, point.y);
        let point_doc = Pos2::new(x, y);
        let index = self
            .char_index_at(page, clamped_doc)
            .or_else(|| self.char_index_at(page, point_doc))?;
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

    /// Open a prompt to edit the note attached to the selected highlight. `e`
    /// works on a selected highlight and on the row under the cursor in `gh`.
    fn edit_highlight_note(&mut self) {
        let id = self.selected_highlight.or_else(|| {
            let sel = self.selector.as_ref()?;
            if sel.kind != SelectorKind::Highlights {
                return None;
            }
            let idx = *sel.order.get(sel.selected)?;
            sel.items.get(idx)?.highlight_id
        });
        let Some(id) = id else {
            self.status = "select a highlight first".to_string();
            return;
        };
        self.selected_highlight = Some(id);
        let note = self
            .db
            .highlight_by_id(id)
            .ok()
            .flatten()
            .map(|h| h.note)
            .unwrap_or_default();
        self.suppress_next_text = true;
        self.prompt = Some(Prompt {
            kind: PromptKind::HighlightNote,
            label: "note:",
            text: note,
        });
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

    /// Delete the bookmark row highlighted in the `gb`/`gB` selector. The
    /// owning document is carried by the row, so a global list deletes the
    /// bookmark from its own document rather than the currently open one.
    fn delete_selected_selector_bookmark(&mut self) {
        self.selector_delete_pending = false;
        let (doc_id, id, query, selected, title) = {
            let Some(selector) = &self.selector else {
                return;
            };
            let Some(&index) = selector.order.get(selector.selected) else {
                return;
            };
            let Some((doc_id, id)) = selector.items[index].bookmark else {
                self.status = "selected row is not a bookmark".to_string();
                return;
            };
            (
                doc_id,
                id,
                selector.query.clone(),
                selector.selected,
                selector.title.clone(),
            )
        };
        let Some(bookmark) = self.db.bookmark_by_id(id).ok().flatten() else {
            self.status = "bookmark not found".to_string();
            return;
        };
        if let Err(e) = self.db.delete_bookmark(id) {
            self.status = format!("delete failed: {e}");
            return;
        }
        let undo_doc = doc_id;
        let undo_bookmark = bookmark;
        self.record_undo_for(doc_id, |_| UndoOp::BookmarkDeleted(undo_doc, undo_bookmark));
        if self.doc_id == Some(doc_id) {
            self.reload_annotations().ok();
        }
        if title == "All bookmarks" {
            self.open_all_bookmarks_selector();
        } else {
            self.open_bookmarks_selector();
        }
        if let Some(selector) = &mut self.selector {
            selector.query = query;
            selector.selected = selected;
        }
        self.update_selector_filter();
        self.status = "bookmark deleted from list · u to undo · db again".to_string();
    }

    /// Remove the document under the cursor in `O` from Recent. The PDF on
    /// disk is left untouched; cascade clears its marks/bookmarks/highlights.
    fn delete_selected_selector_recent(&mut self) {
        self.selector_delete_pending = false;
        let (query, selected, path) = {
            let Some(sel) = &self.selector else { return };
            let Some(&index) = sel.order.get(sel.selected) else {
                return;
            };
            let Some(path) = sel.items.get(index).and_then(|it| it.recent_path.clone()) else {
                return;
            };
            (sel.query.clone(), sel.selected, path)
        };
        let path_s = path.to_string_lossy().to_string();
        if let Err(e) = self.db.forget_document_path(&path_s) {
            self.status = format!("remove failed: {e}");
            return;
        }
        self.open_recent_selector();
        if let Some(sel) = &mut self.selector {
            sel.query = query;
            sel.selected = selected;
        }
        self.update_selector_filter();
        self.status = "removed from recent".to_string();
    }

    /// Delete a mark from the document that actually owns it, not from the
    /// currently open document.
    fn delete_mark_in(&mut self, doc_id: i64, symbol: &str, query: String, selected: usize) {
        let Some(mark) = self.db.find_mark(doc_id, symbol).ok().flatten() else {
            self.status = format!("mark {symbol} not found");
            return;
        };
        if let Err(e) = self.db.delete_mark(doc_id, symbol) {
            self.status = format!("delete failed: {e}");
            return;
        }
        let undo_mark = mark.clone();
        self.record_undo_for(doc_id, |_| UndoOp::MarkDeleted(doc_id, undo_mark));
        self.reload_annotations().ok();
        self.open_marks_selector(true);
        if let Some(sel) = &mut self.selector {
            sel.query = query;
            sel.selected = selected;
        }
        self.update_selector_filter();
        self.status = format!("mark {symbol} deleted from its document");
    }

    fn delete_nearest_bookmark(&mut self) {
        let (page, _, y) = self.current_position();
        let mut best: Option<(f64, i64)> = None;
        for b in &self.bookmarks {
            if b.page as usize == page {
                let b_y = self.display_point(page, b.x, b.y).1;
                let d = (b_y - y).abs() as f64;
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
        if let Some(doc_id) = self.doc_id {
            self.record_undo_for(doc_id, make);
        }
    }

    fn record_undo_for(&mut self, doc_id: i64, make: impl FnOnce(i64) -> UndoOp) {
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
            UndoOp::MarkDeleted(_, mark) => {
                if original {
                    self.db.delete_mark(doc_id, &mark.symbol)?;
                } else {
                    self.db.restore_mark(doc_id, mark)?;
                }
            }
            UndoOp::MarkSet(_, old, new) => {
                if original {
                    self.db.restore_mark(doc_id, new)?;
                } else if let Some(old) = old {
                    self.db.restore_mark(doc_id, old)?;
                } else {
                    self.db.delete_mark(doc_id, &new.symbol)?;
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
                self.rebuild_open_highlight_selector();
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
                self.rebuild_open_highlight_selector();
                self.undo_stack.push(op);
                self.status = "redo".to_string();
            }
            Err(e) => {
                self.redo_stack.push(op);
                self.status = format!("redo failed: {e}");
            }
        }
    }

    /// If `gh`/`gH` is open, rebuild its rows from current annotations.
    fn rebuild_open_highlight_selector(&mut self) {
        let Some((title, query, selected, kind)) = self.selector.as_ref().and_then(|sel| {
            (sel.kind == SelectorKind::Highlights)
                .then(|| (sel.title.clone(), sel.query.clone(), sel.selected, sel.kind))
        }) else {
            return;
        };
        let _ = kind;
        if title == "All highlights" {
            self.open_all_highlights_selector();
        } else {
            self.open_highlights_selector_with(query.clone(), selected);
        }
        if let Some(sel) = &mut self.selector {
            sel.query = query;
            sel.selected = selected;
        }
        self.update_selector_filter();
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
                            "note": h.note,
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
                    let mut entry = format!(
                        "\n### p. {} ({}) · type {}\n\n> {}\n",
                        h.page + 1,
                        label(h.page),
                        h.kind,
                        h.text.replace('\n', "\n> ")
                    );
                    if !h.note.is_empty() {
                        entry.push_str(&format!("\n**Note:** {}\n", h.note));
                    }
                    out.push_str(&entry);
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

    /// Copy the open PDF to a location chosen by the user. Useful when the
    /// file came from a browser cache or /tmp and should be kept permanently.
    fn save_copy(&mut self) {
        let Some(source) = self.doc_path.clone() else {
            self.status = "no document open".to_string();
            return;
        };
        let name = source
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "document.pdf".to_string());
        let Some(target) = rfd::FileDialog::new()
            .set_file_name(&name)
            .add_filter("PDF", &["pdf"])
            .save_file()
        else {
            self.status = "save a copy cancelled".to_string();
            return;
        };
        match std::fs::copy(&source, &target) {
            Ok(_) => self.status = format!("copy saved to {}", target.display()),
            Err(e) => self.status = format!("save a copy failed: {e}"),
        }
    }

    // ---------------------------------------------------------------- selectors

    fn open_recent_selector(&mut self) {
        let mut items = Vec::new();
        if let Ok(recent) = self.db.recent(200) {
            for rec in recent {
                // Never show files that have been deleted or moved.
                if !Path::new(&rec.path).exists() {
                    continue;
                }
                let page_count = rec.page_count.max(0);
                let page = (rec.page + 1).clamp(1, page_count.max(1));
                let sub = format!(
                    "{} · p. {}/{} · {}",
                    Self::time_ago(rec.last_access),
                    page,
                    page_count.max(1),
                    rec.path
                );
                items.push(SelectorItem {
                    label: rec.title,
                    sub,
                    action: SelectorAction::OpenDoc(PathBuf::from(&rec.path)),
                    bookmark: None,
                    recent_path: Some(PathBuf::from(&rec.path)),
                    highlight_id: None,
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
            delete_mode: false,
            haystacks: Vec::new(),
        });
        self.update_selector_filter();
    }

    fn bookmark_items(&self) -> Vec<SelectorItem> {
        self.bookmarks
            .iter()
            .map(|b| SelectorItem {
                label: b.desc.clone(),
                sub: format!("page {}", self.page_label(b.page as usize)),
                action: SelectorAction::GotoBookmark(b.id),
                bookmark: Some((self.doc_id.unwrap_or_default(), b.id)),
                recent_path: None,
                highlight_id: None,
            })
            .collect()
    }

    fn open_bookmarks_selector(&mut self) {
        let items = self.bookmark_items();
        self.selector = Some(Selector {
            kind: SelectorKind::Bookmarks,
            title: "Bookmarks".to_string(),
            query: String::new(),
            items,
            order: Vec::new(),
            selected: 0,
            delete_mode: false,
            haystacks: Vec::new(),
        });
        self.update_selector_filter();
    }

    fn mark_items(&self) -> Vec<SelectorItem> {
        let mut items = Vec::new();
        if let Ok(rows) = self.db.all_marks() {
            for (doc, mark) in rows {
                let page = if self.doc_id == Some(doc.id) {
                    self.page_label(mark.page as usize)
                } else {
                    // This document's /PageLabels are not loaded; show the
                    // physical page number instead of mislabelling it.
                    (mark.page + 1).to_string()
                };
                items.push(SelectorItem {
                    label: format!("{} — {}", mark.symbol, doc.title),
                    sub: format!("page {page} · {}", doc.path),
                    action: SelectorAction::GotoMark {
                        doc_id: Some(doc.id),
                        symbol: mark.symbol.clone(),
                    },
                    bookmark: None,
                    recent_path: None,
                    highlight_id: None,
                });
            }
        }
        items
    }

    /// List every mark with its owning document. In delete mode Enter removes
    /// the selected row instead of navigating to it.
    fn open_marks_selector(&mut self, delete_mode: bool) {
        let items = self.mark_items();
        let empty = items.is_empty();
        self.selector = Some(Selector {
            kind: SelectorKind::Marks,
            title: if delete_mode {
                "Delete mark".to_string()
            } else {
                "Marks".to_string()
            },
            delete_mode,
            query: String::new(),
            items,
            order: Vec::new(),
            selected: 0,
            haystacks: Vec::new(),
        });
        self.update_selector_filter();
        if empty {
            self.status = "no marks yet — m + symbol sets one".to_string();
        } else if delete_mode {
            self.status = "select a mark and press Enter to delete it".to_string();
        }
    }

    fn open_highlights_selector(&mut self) {
        self.open_highlights_selector_with(String::new(), 0);
    }

    fn highlight_items(&self) -> Vec<SelectorItem> {
        self.highlights
            .iter()
            .map(|h| {
                let preview = if h.text.chars().count() > 90 {
                    format!("{}…", h.text.chars().take(89).collect::<String>())
                } else {
                    h.text.clone()
                };
                let sub = if h.note.is_empty() {
                    format!(
                        "page {} · type {}",
                        self.page_label(h.page as usize),
                        h.kind
                    )
                } else {
                    format!(
                        "page {} · type {} · note: {}",
                        self.page_label(h.page as usize),
                        h.kind,
                        h.note
                    )
                };
                SelectorItem {
                    label: preview,
                    sub,
                    action: SelectorAction::GotoHighlight(h.id),
                    bookmark: None,
                    recent_path: None,
                    highlight_id: Some(h.id),
                }
            })
            .collect()
    }

    /// Rebuild the `gh` list while preserving the user's filter and cursor.
    fn open_highlights_selector_with(&mut self, query: String, selected: usize) {
        let items = self.highlight_items();
        self.selector = Some(Selector {
            kind: SelectorKind::Highlights,
            title: "Highlights".to_string(),
            query,
            items,
            order: Vec::new(),
            selected,
            delete_mode: false,
            haystacks: Vec::new(),
        });
        self.update_selector_filter();
    }

    fn toc_items(&self) -> Vec<SelectorItem> {
        let mut items = Vec::new();
        if let (Some(doc), Some(path)) = (&self.doc, &self.doc_path) {
            let (current_page, x_disp, _) = self.current_position();
            let (x, _) = self.document_point(current_page, x_disp, 0.0);
            for (title, page) in doc.outline() {
                items.push(SelectorItem {
                    label: title,
                    sub: format!("page {}", self.page_label(page)),
                    action: SelectorAction::GotoLocation(path.clone(), page, x, 0.0),
                    bookmark: None,
                    recent_path: None,
                    highlight_id: None,
                });
            }
        }
        items
    }

    fn open_toc_selector(&mut self) {
        let items = self.toc_items();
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
            delete_mode: false,
            haystacks: Vec::new(),
        });
        self.update_selector_filter();
    }

    fn open_all_bookmarks_selector(&mut self) {
        let mut items = Vec::new();
        if let Ok(rows) = self.db.all_bookmarks() {
            for (doc, b) in rows {
                let x = self.location_x_for(&doc);
                let page = if self.doc_id == Some(doc.id) {
                    self.page_label(b.page as usize)
                } else {
                    (b.page + 1).to_string()
                };
                items.push(SelectorItem {
                    label: format!("{} — {}", doc.title, b.desc),
                    sub: format!("page {page} · {}", doc.path),
                    action: SelectorAction::GotoLocation(
                        PathBuf::from(&doc.path),
                        b.page as usize,
                        x,
                        b.y,
                    ),
                    bookmark: Some((doc.id, b.id)),
                    recent_path: None,
                    highlight_id: None,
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
            delete_mode: false,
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
                let page = if self.doc_id == Some(doc.id) {
                    self.page_label(h.page as usize)
                } else {
                    (h.page + 1).to_string()
                };
                items.push(SelectorItem {
                    label: preview,
                    sub: if h.note.is_empty() {
                        format!("{} · page {page} · type {}", doc.title, h.kind)
                    } else {
                        format!(
                            "{} · page {page} · type {} · note: {}",
                            doc.title, h.kind, h.note
                        )
                    },
                    action: SelectorAction::GotoLocation(
                        PathBuf::from(&doc.path),
                        h.page as usize,
                        x,
                        top.max(0.0) - 40.0,
                    ),
                    bookmark: None,
                    recent_path: None,
                    highlight_id: Some(h.id),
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
            delete_mode: false,
            haystacks: Vec::new(),
        });
        self.update_selector_filter();
    }

    /// Horizontal position for cross-document selectors, in the target's 0°
    /// space. `NaN` asks `navigate_to_location` to centre the page.
    fn location_x_for(&self, doc: &DocRecord) -> f32 {
        if self.doc_id == Some(doc.id) {
            let (page, x, _) = self.current_position();
            self.document_point(page, x, 0.0).0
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
                bookmark: None,
                recent_path: None,
                highlight_id: None,
            })
            .collect();
        self.selector = Some(Selector {
            kind: SelectorKind::Commands,
            title: "Commands".to_string(),
            query: String::new(),
            items,
            order: Vec::new(),
            selected: 0,
            delete_mode: false,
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
        if sel.delete_mode {
            let (query, selected) = (sel.query.clone(), sel.selected);
            match action {
                SelectorAction::GotoMark {
                    doc_id: Some(doc_id),
                    symbol,
                } => self.delete_mark_in(doc_id, &symbol, query, selected),
                _ => self.status = "only marks can be deleted from this list".to_string(),
            }
            return;
        }
        self.run_selector_action(action, open_dialog, quit);
    }

    /// Activate one list row. Shared by the modal selectors and the sidebar so
    /// both navigate to exactly the same place.
    fn run_selector_action(
        &mut self,
        action: SelectorAction,
        open_dialog: &mut bool,
        quit: &mut bool,
    ) {
        match action {
            SelectorAction::OpenDoc(path) => {
                if let Err(e) = self.open_document_with_history(&path) {
                    self.status = format!("open failed: {e}");
                }
            }
            SelectorAction::GotoBookmark(id) => {
                if let Some(b) = self.bookmarks.iter().find(|b| b.id == id).cloned() {
                    let (x, y) = self.display_point(b.page as usize, b.x, b.y);
                    self.navigate_to(b.page as usize, x, y);
                    self.status = format!("bookmark: {}", b.desc);
                }
            }
            SelectorAction::GotoHighlight(id) => {
                if let Some(h) = self.highlights.iter().find(|h| h.id == id).cloned() {
                    self.selected_highlight = Some(id);
                    let top = h.rects.iter().map(|r| r.1).fold(f32::INFINITY, f32::min);
                    let y = self.display_point(h.page as usize, 0.0, top).1.max(0.0) - 40.0;
                    self.navigate_to_page(h.page as usize, y);
                    self.status = "highlight selected — dh to delete".to_string();
                }
            }
            SelectorAction::GotoMark { doc_id, symbol } => {
                if let Some(doc_id) = doc_id {
                    self.goto_mark_in(doc_id, &symbol);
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
            let expected_scale = match result.kind {
                RenderKind::Page => self.page_render_scale(result.page, ctx),
                RenderKind::Thumbnail => self.thumbnail_render_scale(result.page, ctx),
            };
            let stale = result.dark_mode != self.dark_mode
                || result.rotation != self.rotation
                || (result.scale - expected_scale).abs() > f32::EPSILON;
            let (pending, textures, order, limit, name) = match result.kind {
                RenderKind::Page => (
                    &mut self.pending_renders,
                    &mut self.textures,
                    &mut self.texture_order,
                    MAX_CACHED_TEXTURES,
                    "page",
                ),
                RenderKind::Thumbnail => (
                    &mut self.pending_thumbnails,
                    &mut self.thumbnail_textures,
                    &mut self.thumbnail_order,
                    MAX_CACHED_THUMBNAILS,
                    "thumb",
                ),
            };
            pending.remove(&result.key);
            if stale {
                continue;
            }
            match result.image {
                Ok(image) => {
                    let handle = ctx.load_texture(
                        format!(
                            "foliokey-{}-{}-{}-{}-{}",
                            name,
                            result.gen,
                            result.page,
                            result.rotation,
                            result.scale.to_bits(),
                        ),
                        image,
                        TextureOptions::LINEAR,
                    );
                    textures.insert(result.key, handle);
                    order.retain(|&key| key != result.key);
                    order.push(result.key);
                    while order.len() > limit {
                        if let Some(old) = order.first().copied() {
                            textures.remove(&old);
                        }
                        order.remove(0);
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
        while let Ok(path) = self.external_open_rx.try_recv() {
            // Finder may also hand us the same path via argv; avoid reopening.
            if self.doc_path.as_deref() == Some(path.as_path()) {
                continue;
            }
            if let Err(e) = self.open_document_with_history(&path) {
                self.status = format!("open failed: {e}");
            }
        }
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
        if let Some(current) = ctx.input(|input| input.viewport().fullscreen) {
            self.fullscreen = current;
        }
        if let Some(target) = self.fullscreen_target.take() {
            self.fullscreen = target;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(target));
        }
        if std::mem::take(&mut self.pending_save_copy) {
            self.save_copy();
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

        if self.tabs.len() > 1 && !self.presentation {
            let mut switch_target = None;
            let mut close_target = None;
            let mut open_new = false;
            let tab_frame = egui::Frame::new()
                .fill(self.status_bg())
                .inner_margin(egui::Margin::symmetric(8, 4));
            egui::Panel::top("foliokey-tab-bar")
                .frame(tab_frame)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (i, tab) in self.tabs.iter().enumerate() {
                            let active = i == self.active_tab;
                            let title = if i == self.active_tab {
                                self.tab_title()
                            } else {
                                tab.title.clone()
                            };
                            let label = format!("{}: {}", i + 1, title);
                            let text = if active {
                                egui::RichText::new(label).strong()
                            } else {
                                egui::RichText::new(label).weak()
                            };
                            let resp = ui.selectable_label(active, text);
                            if resp.clicked() {
                                switch_target = Some(i);
                            }
                            if resp.middle_clicked() {
                                close_target = Some(i);
                            }
                            if ui.small_button("×").clicked() {
                                close_target = Some(i);
                            }
                        }
                        if ui.small_button("+").clicked() {
                            open_new = true;
                        }
                    });
                });
            if let Some(i) = close_target {
                let mut dummy_quit = false;
                self.close_tab_at(i, &mut dummy_quit);
            } else if let Some(i) = switch_target {
                self.switch_to_tab(i);
            } else if open_new {
                self.new_tab();
            }
        }

        if self.show_sidebar && !self.presentation {
            let panel_frame = egui::Frame::new().fill(self.status_bg()).inner_margin(8.0);
            let response = egui::Panel::left("foliokey-side-pane")
                .default_size(220.0)
                .min_size(160.0)
                .max_size(360.0)
                .frame(panel_frame)
                .show(ui, |ui| self.draw_sidebar(ui, &ctx));
            self.sidebar_rect = Some(response.response.rect);
        } else {
            self.sidebar_rect = None;
        }
        if self.split_pane.is_some() && !self.presentation {
            let half_w = (ui.available_width() * 0.5).max(240.0);
            let split_frame = egui::Frame::new().fill(self.status_bg()).inner_margin(4.0);
            egui::Panel::right("foliokey-split-pane")
                .default_size(half_w)
                .min_size(200.0)
                .frame(split_frame)
                .show(ui, |ui| self.draw_split_pane(ui, &ctx));
        }

        #[cfg(target_os = "windows")]
        self.draw_windows_menu_bar(ui, &ctx);

        egui::CentralPanel::default().show(ui, |ui| {
            let rect = ui.clip_rect();
            if self.split_pane.is_some() && !self.split_focused && !self.presentation {
                let focus_color = egui::Color32::from_rgba_unmultiplied(245, 210, 75, 220);
                ui.painter().rect_stroke(
                    rect,
                    2.0,
                    egui::Stroke::new(2.5, focus_color),
                    egui::StrokeKind::Inside,
                );
            }
            self.viewport = rect.size();
            if self.pending_fit_page {
                self.pending_fit_page = false;
                let (page, _, _) = self.current_position();
                self.fit_page_at(page);
                if self.presentation {
                    self.offset_x = 0.0;
                    self.offset_y = self.page_top(page);
                    self.clamp_scroll();
                }
            }
            ui.painter().rect_filled(rect, 0.0, self.ui_bg());

            let status_h = if self.presentation {
                0.0
            } else {
                STATUS_BAR_HEIGHT
            };
            let content_rect =
                Rect::from_min_max(rect.min, Pos2::new(rect.max.x, rect.max.y - status_h));
            let (track, thumb) = self.scrollbar_geometry(content_rect);
            let scrollbar = ui.interact(
                track,
                ui.scope_id().with("foliokey-scrollbar"),
                Sense::click_and_drag(),
            );
            let claimed =
                !self.presentation && self.doc.is_some() && Self::scrollbar_claimed(&scrollbar);
            if self.doc.is_some() && !self.presentation {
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
            if !self.presentation {
                self.draw_status(painter, rect);
                self.paint_scrollbar(painter, track, thumb);
            }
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
        self.draw_document_info(&ctx);
        self.draw_about(&ctx);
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
            .map(|doc| doc.page_size_rotated(page, self.rotation))
            .unwrap_or((612.0, 792.0));
        render_scale_for(self.zoom, ctx.pixels_per_point(), (w as f64) * (h as f64))
    }

    /// Queue a render for one page unless it is already cached or in flight.
    fn request_page_render(&mut self, page: usize, ctx: &egui::Context) {
        let scale = self.page_render_scale(page, ctx);
        let key = texture_key(page, scale, self.rotation, self.dark_mode);
        if self.textures.contains_key(&key) || !self.pending_renders.insert(key) {
            return;
        }
        let _ = self.render_tx.send(RenderMsg::RenderPage {
            gen: self.doc_gen,
            key,
            page,
            kind: RenderKind::Page,
            scale,
            rotation: self.rotation,
            dark_mode: self.dark_mode,
            rev: self.view_rev.load(Ordering::Relaxed),
            ctx: ctx.clone(),
        });
    }

    /// MuPDF scale for a sidebar thumbnail. The displayed width is fixed;
    /// multiplying by `pixels_per_point` keeps the small image sharp on HiDPI
    /// screens without inflating the main page cache.
    fn thumbnail_render_scale(&self, page: usize, ctx: &egui::Context) -> f32 {
        let (w, _) = self
            .doc
            .as_ref()
            .map(|doc| doc.page_size_rotated(page, self.rotation))
            .unwrap_or((612.0, 792.0));
        let target_px = THUMBNAIL_WIDTH * ctx.pixels_per_point().max(0.25);
        (target_px / w.max(1.0)).clamp(0.05, 1.0)
    }

    fn request_thumbnail_render(&mut self, page: usize, ctx: &egui::Context) {
        if self.doc.is_none() {
            return;
        }
        let scale = self.thumbnail_render_scale(page, ctx);
        let key = texture_key(page, scale, self.rotation, self.dark_mode);
        if self.thumbnail_textures.contains_key(&key) || !self.pending_thumbnails.insert(key) {
            return;
        }
        let _ = self.render_tx.send(RenderMsg::RenderPage {
            gen: self.doc_gen,
            key,
            page,
            kind: RenderKind::Thumbnail,
            scale,
            rotation: self.rotation,
            dark_mode: self.dark_mode,
            rev: self.view_rev.load(Ordering::Relaxed),
            ctx: ctx.clone(),
        });
    }

    fn draw_sidebar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("foliokey-sidebar-mode")
                .selected_text(self.sidebar_mode.label())
                .show_ui(ui, |ui| {
                    for mode in SidebarMode::ALL {
                        ui.selectable_value(&mut self.sidebar_mode, mode, mode.label());
                    }
                });
            if ui
                .button("×")
                .on_hover_text("hide side pane (Ctrl+B)")
                .clicked()
            {
                self.show_sidebar = false;
            }
        });
        ui.separator();
        if self.doc.is_none() {
            ui.label("Open a PDF to browse its pages and annotations.");
            return;
        }
        match self.sidebar_mode {
            SidebarMode::Thumbnails => self.draw_sidebar_thumbnails(ui, ctx),
            SidebarMode::Annotations => {
                let empty = "No highlights yet — select text, then h + a-z.";
                let items = self.highlight_items();
                self.draw_sidebar_items(ui, items, empty);
            }
            SidebarMode::Bookmarks => {
                let empty = "No bookmarks yet — press b to add one here.";
                let items = self.bookmark_items();
                self.draw_sidebar_items(ui, items, empty);
            }
            SidebarMode::Marks => {
                let empty = "No marks yet — press m + symbol to set one.";
                let items = self.mark_items();
                self.draw_sidebar_items(ui, items, empty);
            }
            SidebarMode::Toc => {
                let empty = "This document has no table of contents.";
                let items = self.toc_items();
                self.draw_sidebar_items(ui, items, empty);
            }
        }
    }

    fn draw_sidebar_thumbnails(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(doc) = &self.doc else { return };
        let page_count = doc.page_count;
        let sizes: Vec<(f32, f32)> = (0..page_count)
            .map(|page| doc.page_size_rotated(page, self.rotation))
            .collect();
        let current_page = self.current_position().0;

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (page, &(w, h)) in sizes.iter().enumerate() {
                    let size = Vec2::new(THUMBNAIL_WIDTH, THUMBNAIL_WIDTH * h / w.max(1.0));
                    let key = texture_key(
                        page,
                        self.thumbnail_render_scale(page, ctx),
                        self.rotation,
                        self.dark_mode,
                    );
                    let texture = self.thumbnail_textures.get(&key).cloned();
                    let response = if let Some(texture) = texture {
                        ui.add(
                            egui::Image::new(&texture)
                                .fit_to_exact_size(size)
                                .sense(Sense::click()),
                        )
                    } else {
                        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                        ui.painter().rect_filled(
                            rect,
                            2.0,
                            Color32::from_gray(if self.dark_mode { 32 } else { 240 }),
                        );
                        response
                    };
                    if response.clicked() {
                        self.navigate_to_page(page, 0.0);
                    }
                    if page == current_page {
                        ui.painter().rect_stroke(
                            response.rect,
                            2.0,
                            (2.0, Color32::from_rgb(255, 150, 50)),
                            egui::StrokeKind::Outside,
                        );
                    }
                    let label = format!("{}  ({})", self.page_label(page), page + 1);
                    if ui.selectable_label(page == current_page, label).clicked() {
                        self.navigate_to_page(page, 0.0);
                    }
                    if ui.is_visible() {
                        self.request_thumbnail_render(page, ctx);
                    }
                    ui.add_space(6.0);
                }
            });
    }

    fn draw_sidebar_items(
        &mut self,
        ui: &mut egui::Ui,
        items: Vec<SelectorItem>,
        empty_message: &str,
    ) {
        if items.is_empty() {
            ui.label(empty_message);
            return;
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for item in items {
                    let label = format!("{}\n{}", item.label, item.sub);
                    if ui.selectable_label(false, label).clicked() {
                        let mut open_dialog = false;
                        let mut quit = false;
                        self.run_selector_action(item.action, &mut open_dialog, &mut quit);
                        if quit {
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                }
            });
    }

    fn time_ago(unix_secs: i64) -> String {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let d = (now - unix_secs).max(0);
        if d < 5 {
            "just now".to_string()
        } else if d < 60 {
            format!("{d}s ago")
        } else if d < 3600 {
            format!("{}m ago", d / 60)
        } else if d < 86400 {
            format!("{}h ago", d / 3600)
        } else {
            format!("{}d ago", d / 86400)
        }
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
            let key = texture_key(page, scale, self.rotation, self.dark_mode);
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
                let boxed = self.display_rect(
                    page,
                    &RectPoints {
                        x0: *x0,
                        y0: *y0,
                        x1: *x1,
                        y1: *y1,
                    },
                );
                let r =
                    pdf_rect_to_screen(prect, boxed.x0, boxed.y0, boxed.x1, boxed.y1, self.zoom);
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
            let boxed = self.display_rect(page, &hit.rect);
            let r = pdf_rect_to_screen(prect, boxed.x0, boxed.y0, boxed.x1, boxed.y1, self.zoom);
            let color = if i == self.search.current {
                Color32::from_rgba_premultiplied(255, 140, 0, 130)
            } else {
                Color32::from_rgba_premultiplied(255, 220, 0, 70)
            };
            painter.rect_filled(r, 1.0, color);
        }

        if let Some(rects) = self.selection_rects.get(&page) {
            for (x0, y0, x1, y1) in rects {
                let boxed = self.display_rect(
                    page,
                    &RectPoints {
                        x0: *x0,
                        y0: *y0,
                        x1: *x1,
                        y1: *y1,
                    },
                );
                let r =
                    pdf_rect_to_screen(prect, boxed.x0, boxed.y0, boxed.x1, boxed.y1, self.zoom);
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
            let y = self.display_point(page, 0.0, mark.y).1;
            let pos = Pos2::new(prect.max.x - 10.0, prect.min.y + y * self.zoom - 6.0);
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
            let y = self.display_point(page, 0.0, bm.y).1;
            let pos = Pos2::new(prect.min.x + 10.0, prect.min.y + y * self.zoom);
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
                let point = self.page_point(pos, prect, page);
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
            let point = self.page_point(pos, prect, page);
            if self.char_index_at(page, point).is_some() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
            }
        }

        if response.triple_clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                let point = self.page_point(pos, prect, page);
                if let Some((first, last)) = self.line_char_range(page, point) {
                    self.select_chars(page, first, last);
                    return;
                }
            }
        }
        if response.double_clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                let point = self.page_point(pos, prect, page);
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
                let point = self.page_point(pos, prect, page);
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
            let point = self.page_point(pos, prect, page);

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
                        let (x, y) = self.display_point(target, x, y);
                        self.navigate_to(target, x, y);
                    } else {
                        let y = self.display_point(target, 0.0, y).1;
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
        let shown = if prompt.kind == PromptKind::Password {
            "*".repeat(prompt.text.chars().count())
        } else {
            prompt.text.clone()
        };
        let text = format!("{} {}_", prompt.label, shown);
        painter.text(
            r.min + Vec2::new(10.0, 5.0),
            Align2::LEFT_TOP,
            text,
            egui::FontId::proportional(16.0),
            Color32::from_rgb(160, 230, 255),
        );
    }

    fn draw_selectors(&mut self, ctx: &egui::Context, open_dialog: &mut bool, quit: &mut bool) {
        let scroll_to_selected = std::mem::take(&mut self.selector_scroll_to_selected);
        let Some(sel) = &self.selector else { return };
        let title = sel.title.clone();
        let query = sel.query.clone();
        let order = sel.order.clone();
        let selected = sel.selected;
        let hint = if sel.kind == SelectorKind::Highlights {
            "Enter: jump · dh: delete · e: edit note"
        } else if sel.kind == SelectorKind::Bookmarks {
            "Enter: jump · db: delete selected"
        } else if sel.kind == SelectorKind::Recent {
            "Enter: open · dd: remove from recent"
        } else if sel.delete_mode {
            "Enter: delete selected · Esc: close"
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
            .pivot(Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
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
                egui::ScrollArea::vertical()
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                    .show(ui, |ui| {
                        for (row, label) in labels.iter().enumerate() {
                            let resp = ui.selectable_label(row == selected, label.clone());
                            if row == selected && scroll_to_selected {
                                resp.scroll_to_me(None);
                            }
                            if resp.clicked() {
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
        if self.print_dialog.show(ctx, current_page) {
            self.submit_print_dialog();
        }
    }

    /// Small, movable dialog with the facts people usually ask about a PDF:
    /// where it is, how big its pages are, and which MD5 Sioyek-style records
    /// are keyed on.
    fn draw_document_info(&mut self, ctx: &egui::Context) {
        if !self.show_document_info {
            return;
        }
        let (page_count, size, metadata) = match &self.doc {
            Some(doc) => {
                let (page, _, _) = self.current_position();
                (doc.page_count, doc.page_size(page), doc.metadata())
            }
            None => (0, (0.0, 0.0), PdfMetadata::default()),
        };
        let path = self
            .doc_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let title = self
            .doc_id
            .and_then(|id| self.db.document_by_id(id).ok().flatten())
            .map(|r| r.title)
            .unwrap_or_default();
        let md5 = self
            .doc_path
            .as_ref()
            .and_then(|p| checksum(p).ok())
            .unwrap_or_default();
        let file_size = self
            .doc_path
            .as_ref()
            .and_then(|p| std::fs::metadata(p).ok())
            .map(|m| {
                let bytes = m.len();
                if bytes >= 1024 * 1024 {
                    format!("{:.2} MB ({bytes} bytes)", bytes as f64 / (1024.0 * 1024.0))
                } else if bytes >= 1024 {
                    format!("{:.1} KB ({bytes} bytes)", bytes as f64 / 1024.0)
                } else {
                    format!("{bytes} bytes")
                }
            })
            .unwrap_or_default();
        let encryption = if metadata.encryption.is_empty() {
            "none".to_string()
        } else {
            metadata.encryption.clone()
        };

        let mut open = true;
        let mut close = false;
        egui::Window::new("Document info")
            .pivot(Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .default_size(Vec2::new(540.0, 440.0))
            .resizable(true)
            .open(&mut open)
            .show(ctx, |ui| {
                egui::Grid::new("foliokey-document-info")
                    .num_columns(2)
                    .spacing(Vec2::new(14.0, 6.0))
                    .show(ui, |ui| {
                        let mut row = |label: &str, value: String| {
                            ui.label(label);
                            ui.label(value);
                            ui.end_row();
                        };
                        row("File", title);
                        row("Path", path);
                        row("File size", file_size);
                        row("Format", metadata.format);
                        row("Pages", page_count.to_string());
                        row(
                            "Page size",
                            format!(
                                "{:.0} × {:.0} pt ({:.0} × {:.0} mm)",
                                size.0,
                                size.1,
                                size.0 * 25.4 / 72.0,
                                size.1 * 25.4 / 72.0
                            ),
                        );
                        row("Rotation", format!("{}°", self.rotation));
                        row("MD5", md5);
                        row("Encryption", encryption);
                        row("PDF title", metadata.title);
                        row("Author", metadata.author);
                        row("Subject", metadata.subject);
                        row("Keywords", metadata.keywords);
                        row("Producer", metadata.producer);
                        row("Creator", metadata.creator);
                        row("Created", metadata.creation_date);
                        row("Modified", metadata.modification_date);
                    });
                ui.separator();
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
        if !open || close {
            self.show_document_info = false;
        }
    }

    fn draw_about(&mut self, ctx: &egui::Context) {
        if !self.show_about {
            return;
        }
        let mut open = true;
        let mut close = false;
        egui::Window::new("About foliokey")
            .pivot(Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .default_size(Vec2::new(420.0, 220.0))
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.heading(format!("foliokey v{}", env!("CARGO_PKG_VERSION")));
                ui.add_space(4.0);
                ui.label(env!("CARGO_PKG_DESCRIPTION"));
                ui.add_space(8.0);
                ui.label(format!("License: {}", env!("CARGO_PKG_LICENSE")));
                ui.horizontal(|ui| {
                    ui.label("GitHub:");
                    let repo = env!("CARGO_PKG_REPOSITORY");
                    ui.hyperlink_to(repo, repo);
                });
                ui.add_space(8.0);
                ui.separator();
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
        if !open || close {
            self.show_about = false;
        }
    }

    #[cfg(target_os = "windows")]
    fn draw_windows_menu_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if self.presentation {
            return;
        }
        let mut open_dialog = false;
        let mut quit = false;
        egui::Panel::top("foliokey-windows-menu-bar").show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Open... (o)").clicked() {
                        open_dialog = true;
                        ui.close();
                    }
                    if ui.button("Open Recent (O)").clicked() {
                        self.execute(Command::OpenRecent, 1, &mut open_dialog, &mut quit);
                        ui.close();
                    }
                    if ui.button("Save a Copy... (Ctrl+S)").clicked() {
                        self.execute(Command::SaveCopy, 1, &mut open_dialog, &mut quit);
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Print... (Ctrl+P)").clicked() {
                        self.execute(Command::Print, 1, &mut open_dialog, &mut quit);
                        ui.close();
                    }
                    if ui.button("Document Info (i)").clicked() {
                        self.execute(Command::DocumentInfo, 1, &mut open_dialog, &mut quit);
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Quit (q)").clicked() {
                        self.execute(Command::Quit, 1, &mut open_dialog, &mut quit);
                        ui.close();
                    }
                });

                ui.menu_button("View", |ui| {
                    if ui.button("Zoom In (+)").clicked() {
                        self.execute(Command::ZoomIn, 1, &mut open_dialog, &mut quit);
                        ui.close();
                    }
                    if ui.button("Zoom Out (-)").clicked() {
                        self.execute(Command::ZoomOut, 1, &mut open_dialog, &mut quit);
                        ui.close();
                    }
                    if ui.button("Fit Width (F9)").clicked() {
                        self.execute(Command::FitWidth, 1, &mut open_dialog, &mut quit);
                        ui.close();
                    }
                    if ui.button("Fit Page (F12)").clicked() {
                        self.execute(Command::FitPage, 1, &mut open_dialog, &mut quit);
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Toggle Dark Mode (F8)").clicked() {
                        self.execute(Command::ToggleDarkMode, 1, &mut open_dialog, &mut quit);
                        ui.close();
                    }
                    if ui.button("Toggle Fullscreen (F11)").clicked() {
                        self.execute(Command::ToggleFullscreen, 1, &mut open_dialog, &mut quit);
                        ui.close();
                    }
                    if ui.button("Toggle SplitView (Ctrl+\\)").clicked() {
                        self.execute(Command::ToggleSplit, 1, &mut open_dialog, &mut quit);
                        ui.close();
                    }
                });

                ui.menu_button("Help", |ui| {
                    if ui.button("Keybindings (?)").clicked() {
                        self.execute(Command::Help, 1, &mut open_dialog, &mut quit);
                        ui.close();
                    }
                    if ui.button("About foliokey (a)").clicked() {
                        self.execute(Command::About, 1, &mut open_dialog, &mut quit);
                        ui.close();
                    }
                });
            });
        });
        if open_dialog {
            self.open_dialog = true;
        }
        if quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn draw_help(&mut self, ctx: &egui::Context) {
        if !self.show_help {
            return;
        }
        let mut open = true;
        egui::Window::new("foliokey help")
            .pivot(Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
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
                    "<f12>         fit whole page",
                    "<f5>          presentation (Space/→ next, Esc exit)",
                    "<f8>/<f11>    dark mode / fullscreen",
                    "<S-v>         cycle page layout",
                    "vs / ve / vo  single / even-left / odd-left dual page",
                    "o / O         open file / recent (O: dd removes recent row)",
                    "<C-p>         print dialog",
                    "<C-s>         save a copy of this PDF",
                    "i             document info (path, size, MD5)",
                    "m / `         set / jump to mark (uppercase = global)",
                    "b / gb / gB   bookmark / list here / list all",
                    "db            delete closest bookmark, or selected row in gb/gB",
                    "h<a-z>        label the selected text as a highlight",
                    "gh / gH / dh  list here / list all / delete",
                    "e             edit note on selected highlight",
                    "Esc           clear selection + search marks",
                    "y             copy selected text",
                    "u / <C-z>     undo annotation change",
                    "<C-r>/<C-y>   redo annotation change",
                    "/ / <C-f>     search",
                    "<C-b>         toggle left side pane",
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

fn texture_key(page: usize, scale: f32, rotation: u16, dark_mode: bool) -> u64 {
    ((page as u64) << 48)
        | ((rotation as u64) << 33)
        | ((dark_mode as u64) << 32)
        | (scale.to_bits() as u64)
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
