use std::collections::HashMap;
use std::fs;
use std::path::Path;

use egui::{Key, Modifiers};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Stroke {
    pub key: Key,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
}

impl Stroke {
    pub fn from_event(key: Key, m: Modifiers) -> Self {
        Self {
            key,
            ctrl: m.ctrl,
            shift: m.shift,
            alt: m.alt,
            meta: m.mac_cmd,
        }
    }

    fn parse_token(token: &str) -> Option<Self> {
        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;
        let mut meta = false;
        let body_storage: String;
        let body: &str = if token.starts_with('<') && token.ends_with('>') {
            let inner = &token[1..token.len() - 1];
            let mut parts = inner.split('-').collect::<Vec<_>>();
            while let Some(first) = parts.first().copied() {
                match first {
                    "C" => ctrl = true,
                    "S" => shift = true,
                    "A" => alt = true,
                    "M" => meta = true,
                    _ => break,
                }
                parts.remove(0);
            }
            body_storage = parts.join("-");
            &body_storage
        } else {
            if token.chars().count() == 1 && token.chars().next().unwrap().is_uppercase() {
                shift = true;
            }
            token
        };

        let lower = body.to_ascii_lowercase();
        let key = match lower.as_str() {
            "space" => Key::Space,
            "tab" => Key::Tab,
            "enter" | "return" => Key::Enter,
            "esc" | "escape" => Key::Escape,
            "backspace" => Key::Backspace,
            "up" => Key::ArrowUp,
            "down" => Key::ArrowDown,
            "left" => Key::ArrowLeft,
            "right" => Key::ArrowRight,
            "pageup" => Key::PageUp,
            "pagedown" => Key::PageDown,
            "home" => Key::Home,
            "end" => Key::End,
            // egui 0.37 already accepts these through Key::from_name, but map
            // them explicitly so older/newer egui releases cannot silently
            // drop punctuation bindings from keys.config.
            "`" => Key::Backtick,
            "/" => Key::Slash,
            ":" => Key::Colon,
            "?" => Key::Questionmark,
            "+" => Key::Plus,
            "-" => Key::Minus,
            "=" => Key::Equals,
            _ if lower.starts_with('f') && lower.len() > 1 => {
                match Key::from_name(&format!("F{}", &lower[1..])) {
                    Some(key) => key,
                    None => Key::from_name(body)?,
                }
            }
            _ => Key::from_name(body)?,
        };
        Some(Self {
            key,
            ctrl,
            shift,
            alt,
            meta,
        })
    }

    fn label(&self) -> String {
        let mut s = String::new();
        if self.ctrl {
            s.push_str("C-");
        }
        if self.shift {
            s.push_str("S-");
        }
        if self.alt {
            s.push_str("A-");
        }
        s.push_str(self.key.name());
        s
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    GotoBeginning,
    GotoEnd,
    GotoPage,
    GotoToc,
    ScreenDown,
    ScreenUp,
    HalfPageDown,
    HalfPageUp,
    ScrollDown,
    ScrollUp,
    NextPage,
    PrevPage,
    HistoryBack,
    HistoryForward,
    ScrollLeft,
    ScrollRight,
    ZoomIn,
    ZoomOut,
    FitWidth,
    FitWidthNoMargins,
    /// `f12` · fit the whole page (or facing-page row) in the viewport.
    FitPage,
    ToggleFullscreen,
    /// `f5` · full-screen, status-bar-free, one-page-at-a-time reading.
    TogglePresentation,
    ToggleDarkMode,
    RotateCw,
    RotateCcw,
    CyclePageLayout,
    SinglePage,
    DualPageEvenLeft,
    DualPageOddLeft,
    OpenDocument,
    OpenRecent,
    Print,
    /// `<C-s>` · copy the open PDF to a chosen location.
    SaveCopy,
    /// `i` · page size, /Info fields and MD5 of the open document.
    DocumentInfo,
    /// `a` · about foliokey (version, license, repository).
    About,
    OpenKeysConfig,
    OpenPrefsConfig,
    Search,
    NextItem,
    PrevItem,
    AddBookmark,
    ShowBookmarks,
    ShowAllBookmarks,
    DeleteBookmark,
    SetMark,
    GotoMark,
    ShowMarks,
    DeleteMark,
    AddHighlight,
    /// `h` followed by a letter: label the current selection immediately.
    HighlightLabeled(char),
    ShowHighlights,
    ShowAllHighlights,
    DeleteHighlight,
    /// `e` · attach/edit a short note on the selected highlight.
    EditHighlightNote,
    Yank,
    Undo,
    Redo,
    ExportAnnotationsJson,
    ExportAnnotationsMarkdown,
    CommandPalette,
    ToggleSidebar,
    NewTab,
    CloseTab,
    ReopenTab,
    PrevTab,
    NextTab,
    SwapTabPrev,
    SwapTabNext,
    /// Switch to 0-based tab index (`tab_1` .. `tab_9`).
    SwitchTab(usize),
    ToggleSplit,
    ToggleSyncScroll,
    FocusLeftPane,
    FocusRightPane,
    Help,
    Quit,
}

impl Command {
    fn from_name(name: &str) -> Option<Self> {
        if let Some(label) = name.strip_prefix("highlight_") {
            let mut chars = label.chars();
            if let (Some(kind), None) = (chars.next(), chars.next()) {
                if kind.is_ascii_lowercase() {
                    return Some(Self::HighlightLabeled(kind));
                }
            }
        }
        Some(match name {
            "goto_beginning" => Self::GotoBeginning,
            "goto_end" => Self::GotoEnd,
            "goto_page" => Self::GotoPage,
            "goto_toc" => Self::GotoToc,
            "screen_down" => Self::ScreenDown,
            "screen_up" => Self::ScreenUp,
            "half_page_down" => Self::HalfPageDown,
            "half_page_up" => Self::HalfPageUp,
            "scroll_down" => Self::ScrollDown,
            "scroll_up" => Self::ScrollUp,
            "next_page" => Self::NextPage,
            "prev_page" => Self::PrevPage,
            "history_back" => Self::HistoryBack,
            "history_forward" => Self::HistoryForward,
            "scroll_left" => Self::ScrollLeft,
            "scroll_right" => Self::ScrollRight,
            "zoom_in" => Self::ZoomIn,
            "zoom_out" => Self::ZoomOut,
            "fit_width" => Self::FitWidth,
            "fit_width_no_margins" => Self::FitWidthNoMargins,
            "fit_page" => Self::FitPage,
            "toggle_fullscreen" => Self::ToggleFullscreen,
            "toggle_presentation" => Self::TogglePresentation,
            "toggle_dark_mode" => Self::ToggleDarkMode,
            "rotate_cw" => Self::RotateCw,
            "rotate_ccw" => Self::RotateCcw,
            "cycle_page_layout" => Self::CyclePageLayout,
            "single_page" => Self::SinglePage,
            "dual_page_even_left" => Self::DualPageEvenLeft,
            "dual_page_odd_left" => Self::DualPageOddLeft,
            "open_document" => Self::OpenDocument,
            "open_recent" => Self::OpenRecent,
            "print" => Self::Print,
            "save_copy" => Self::SaveCopy,
            "document_info" => Self::DocumentInfo,
            "about" => Self::About,
            "open_keys_config" => Self::OpenKeysConfig,
            "open_prefs_config" => Self::OpenPrefsConfig,
            "search" => Self::Search,
            "next_item" => Self::NextItem,
            "prev_item" => Self::PrevItem,
            "add_bookmark" => Self::AddBookmark,
            "show_bookmarks" => Self::ShowBookmarks,
            "show_all_bookmarks" => Self::ShowAllBookmarks,
            "delete_bookmark" => Self::DeleteBookmark,
            "set_mark" => Self::SetMark,
            "goto_mark" => Self::GotoMark,
            "show_marks" => Self::ShowMarks,
            "delete_mark" => Self::DeleteMark,
            "add_highlight" => Self::AddHighlight,
            "show_highlights" => Self::ShowHighlights,
            "show_all_highlights" => Self::ShowAllHighlights,
            "delete_highlight" => Self::DeleteHighlight,
            "edit_highlight_note" => Self::EditHighlightNote,
            "yank" => Self::Yank,
            "undo" => Self::Undo,
            "redo" => Self::Redo,
            "export_annotations_json" => Self::ExportAnnotationsJson,
            "export_annotations_markdown" => Self::ExportAnnotationsMarkdown,
            "command_palette" => Self::CommandPalette,
            "toggle_sidebar" => Self::ToggleSidebar,
            "new_tab" => Self::NewTab,
            "close_tab" => Self::CloseTab,
            "reopen_tab" => Self::ReopenTab,
            "prev_tab" => Self::PrevTab,
            "next_tab" => Self::NextTab,
            "swap_tab_prev" => Self::SwapTabPrev,
            "swap_tab_next" => Self::SwapTabNext,
            "tab_1" => Self::SwitchTab(0),
            "tab_2" => Self::SwitchTab(1),
            "tab_3" => Self::SwitchTab(2),
            "tab_4" => Self::SwitchTab(3),
            "tab_5" => Self::SwitchTab(4),
            "tab_6" => Self::SwitchTab(5),
            "tab_7" => Self::SwitchTab(6),
            "tab_8" => Self::SwitchTab(7),
            "tab_9" => Self::SwitchTab(8),
            "toggle_split" => Self::ToggleSplit,
            "toggle_sync_scroll" => Self::ToggleSyncScroll,
            "focus_left_pane" => Self::FocusLeftPane,
            "focus_right_pane" => Self::FocusRightPane,
            "help" => Self::Help,
            "quit" => Self::Quit,
            _ => return None,
        })
    }
}

#[derive(Default)]
struct Node {
    command: Option<Command>,
    children: HashMap<Stroke, Node>,
}

pub struct Keymap {
    root: Node,
    current: Vec<Stroke>,
}

impl Keymap {
    pub fn load(path: &Path) -> Self {
        let text = fs::read_to_string(path)
            .unwrap_or_else(|_| include_str!("../config/keys.config").to_string());
        Self::parse(&text)
    }

    fn parse(text: &str) -> Self {
        let mut root = Node::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut pieces = line.split_whitespace();
            let Some(name) = pieces.next() else { continue };
            let Some(command) = Command::from_name(name) else {
                log::warn!("unknown foliokey command in keymap: {name}");
                continue;
            };
            let keyseq = pieces.collect::<Vec<_>>().join(" ");
            let strokes = parse_strokes(&keyseq);
            if strokes.is_empty() {
                log::warn!("empty key sequence for {name}");
                continue;
            }
            let mut node = &mut root;
            for stroke in strokes {
                node = node.children.entry(stroke).or_default();
            }
            node.command = Some(command);
        }
        Self {
            root,
            current: Vec::new(),
        }
    }

    /// Feed one stroke. Returns a command and the repeat count when a leaf is reached.
    pub fn handle(&mut self, stroke: Stroke, count: usize) -> Option<(Command, usize)> {
        let node = if self.current.is_empty() {
            self.root.children.get(&stroke)
        } else {
            let mut node = &self.root;
            for s in &self.current {
                let Some(next) = node.children.get(s) else {
                    self.current.clear();
                    return None;
                };
                node = next;
            }
            node.children.get(&stroke)
        };

        match node {
            Some(node) => {
                self.current.push(stroke);
                if let Some(command) = node.command {
                    self.current.clear();
                    Some((command, count.max(1)))
                } else {
                    None
                }
            }
            None => {
                self.current.clear();
                None
            }
        }
    }

    pub fn reset(&mut self) {
        self.current.clear();
    }

    pub fn pending(&self) -> String {
        self.current
            .iter()
            .map(|s| s.label())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

fn parse_strokes(seq: &str) -> Vec<Stroke> {
    let bytes = seq.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if bytes[i] == b'<' {
            if let Some(end_rel) = seq[i..].find('>') {
                let end = i + end_rel;
                let token = &seq[i..=end];
                if let Some(stroke) = Stroke::parse_token(token) {
                    out.push(stroke);
                }
                i = end + 1;
                continue;
            }
        }
        let ch = seq[i..].chars().next().unwrap();
        let token = ch.to_string();
        if let Some(stroke) = Stroke::parse_token(&token) {
            out.push(stroke);
        }
        i += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke(key: Key, ctrl: bool, shift: bool) -> Stroke {
        Stroke {
            key,
            ctrl,
            shift,
            alt: false,
            meta: false,
        }
    }

    #[test]
    fn parses_punctuation_bindings() {
        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert_eq!(
            map.handle(stroke(Key::Backtick, false, false), 0),
            Some((Command::GotoMark, 1))
        );
        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert_eq!(
            map.handle(stroke(Key::Slash, false, false), 0),
            Some((Command::Search, 1))
        );
        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert_eq!(
            map.handle(stroke(Key::Colon, false, false), 0),
            Some((Command::CommandPalette, 1))
        );
        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert_eq!(
            map.handle(stroke(Key::Questionmark, false, false), 0),
            Some((Command::Help, 1))
        );
        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert_eq!(
            map.handle(stroke(Key::Equals, false, false), 0),
            Some((Command::ZoomIn, 1))
        );
        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert_eq!(
            map.handle(stroke(Key::Minus, false, false), 0),
            Some((Command::ZoomOut, 1))
        );
    }

    #[test]
    fn parses_default_keymap() {
        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        let g = stroke(Key::G, false, false);
        assert!(map.handle(g, 0).is_none(), "gg needs two keys");
        assert_eq!(map.handle(g, 0), Some((Command::GotoBeginning, 1)));

        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        let space = stroke(Key::Space, false, false);
        let s_space = stroke(Key::Space, false, true);
        assert_eq!(map.handle(space, 2), Some((Command::ScreenDown, 2)));
        assert_eq!(map.handle(s_space, 0), Some((Command::ScreenUp, 1)));

        let j = stroke(Key::J, false, false);
        let k = stroke(Key::K, false, false);
        assert_eq!(map.handle(j, 3), Some((Command::ScrollDown, 3)));
        assert_eq!(map.handle(k, 0), Some((Command::ScrollUp, 1)));

        let q = stroke(Key::Q, false, false);
        assert_eq!(map.handle(q, 0), Some((Command::Quit, 1)));

        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert_eq!(
            map.handle(stroke(Key::V, false, true), 0),
            Some((Command::CyclePageLayout, 1))
        );
        assert!(
            map.handle(stroke(Key::V, false, false), 0).is_none(),
            "ve needs both keys"
        );
        assert_eq!(
            map.handle(stroke(Key::E, false, false), 0),
            Some((Command::DualPageEvenLeft, 1))
        );
        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert!(map.handle(stroke(Key::V, false, false), 0).is_none());
        assert_eq!(
            map.handle(stroke(Key::O, false, false), 0),
            Some((Command::DualPageOddLeft, 1))
        );
        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert!(map.handle(stroke(Key::V, false, false), 0).is_none());
        assert_eq!(
            map.handle(stroke(Key::S, false, false), 0),
            Some((Command::SinglePage, 1))
        );

        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert!(map.handle(stroke(Key::H, false, false), 0).is_none());
        assert_eq!(
            map.handle(stroke(Key::A, false, false), 0),
            Some((Command::HighlightLabeled('a'), 1))
        );

        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert!(map.handle(stroke(Key::H, false, false), 0).is_none());
        assert_eq!(
            map.handle(stroke(Key::Enter, false, false), 0),
            Some((Command::AddHighlight, 1))
        );

        let plus = stroke(Key::Plus, false, false);
        let shift_equal = stroke(Key::Equals, false, true);
        let shift_plus = stroke(Key::Plus, false, true);
        assert_eq!(map.handle(plus, 0), Some((Command::ZoomIn, 1)));
        assert_eq!(map.handle(shift_equal, 0), Some((Command::ZoomIn, 1)));
        assert_eq!(map.handle(shift_plus, 0), Some((Command::ZoomIn, 1)));

        let ctrl_pgdn = stroke(Key::PageDown, true, false);
        let ctrl_pgup = stroke(Key::PageUp, true, false);
        assert_eq!(map.handle(ctrl_pgdn, 0), Some((Command::NextPage, 1)));
        assert_eq!(map.handle(ctrl_pgup, 0), Some((Command::PrevPage, 1)));

        assert_eq!(
            map.handle(stroke(Key::F9, false, false), 0),
            Some((Command::FitWidth, 1))
        );
        assert_eq!(
            map.handle(stroke(Key::F10, false, false), 0),
            Some((Command::FitWidthNoMargins, 1))
        );
        assert_eq!(
            map.handle(stroke(Key::F11, false, false), 0),
            Some((Command::ToggleFullscreen, 1))
        );
        assert_eq!(
            map.handle(stroke(Key::F8, false, false), 0),
            Some((Command::ToggleDarkMode, 1))
        );
        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert_eq!(
            map.handle(stroke(Key::R, false, false), 0),
            Some((Command::RotateCw, 1))
        );
        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert_eq!(
            map.handle(stroke(Key::R, false, true), 0),
            Some((Command::RotateCcw, 1))
        );

        assert_eq!(
            map.handle(stroke(Key::End, false, false), 0),
            Some((Command::GotoEnd, 1))
        );
        assert_eq!(
            map.handle(stroke(Key::F, true, false), 0),
            Some((Command::Search, 1))
        );
        assert_eq!(
            map.handle(stroke(Key::Backspace, false, false), 0),
            Some((Command::HistoryBack, 1))
        );
        assert_eq!(
            map.handle(stroke(Key::ArrowLeft, true, false), 0),
            Some((Command::HistoryBack, 1))
        );
        assert_eq!(
            map.handle(stroke(Key::ArrowRight, true, false), 0),
            Some((Command::HistoryForward, 1))
        );
        assert_eq!(
            map.handle(stroke(Key::P, true, false), 0),
            Some((Command::Print, 1))
        );

        let colon = stroke(Key::Colon, false, false);
        let shift_colon = stroke(Key::Colon, false, true);
        assert_eq!(map.handle(colon, 0), Some((Command::CommandPalette, 1)));
        assert_eq!(
            map.handle(shift_colon, 0),
            Some((Command::CommandPalette, 1))
        );

        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert!(map.handle(stroke(Key::G, false, false), 0).is_none());
        assert_eq!(
            map.handle(stroke(Key::B, false, true), 0),
            Some((Command::ShowAllBookmarks, 1))
        );

        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert!(map.handle(stroke(Key::G, false, false), 0).is_none());
        assert_eq!(
            map.handle(stroke(Key::H, false, true), 0),
            Some((Command::ShowAllHighlights, 1))
        );

        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert!(map.handle(stroke(Key::G, false, false), 0).is_none());
        assert_eq!(
            map.handle(stroke(Key::M, false, false), 0),
            Some((Command::ShowMarks, 1))
        );
        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert!(map.handle(stroke(Key::D, false, false), 0).is_none());
        assert_eq!(
            map.handle(stroke(Key::M, false, false), 0),
            Some((Command::DeleteMark, 1))
        );

        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert_eq!(
            map.handle(stroke(Key::T, false, false), 0),
            Some((Command::GotoToc, 1))
        );

        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert_eq!(
            map.handle(stroke(Key::U, false, false), 0),
            Some((Command::Undo, 1))
        );
        assert_eq!(
            map.handle(stroke(Key::Z, true, false), 0),
            Some((Command::Undo, 1))
        );
        assert_eq!(
            map.handle(stroke(Key::R, true, false), 0),
            Some((Command::Redo, 1))
        );
    }

    #[test]
    fn toggles_sidebar_with_ctrl_b() {
        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert_eq!(
            map.handle(stroke(Key::B, true, false), 0),
            Some((Command::ToggleSidebar, 1))
        );
    }

    #[test]
    fn parses_named_keys() {
        let home = Stroke::parse_token("<home>").unwrap();
        assert_eq!(home.key, Key::Home);
        let cq = Stroke::parse_token("<C-q>").unwrap();
        assert_eq!((cq.key, cq.ctrl), (Key::Q, true));
        let f9 = Stroke::parse_token("<f9>").unwrap();
        assert_eq!(f9.key, Key::F9);
    }

    #[test]
    fn parses_view_and_file_bindings() {
        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert_eq!(
            map.handle(stroke(Key::F12, false, false), 0),
            Some((Command::FitPage, 1))
        );
        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert_eq!(
            map.handle(stroke(Key::F5, false, false), 0),
            Some((Command::TogglePresentation, 1))
        );
        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert_eq!(
            map.handle(stroke(Key::S, true, false), 0),
            Some((Command::SaveCopy, 1))
        );
        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert_eq!(
            map.handle(stroke(Key::I, false, false), 0),
            Some((Command::DocumentInfo, 1))
        );
    }

    #[test]
    fn parses_tab_bindings() {
        let mut map = Keymap::parse(include_str!("../config/keys.config"));
        assert_eq!(
            map.handle(stroke(Key::T, true, false), 0),
            Some((Command::NewTab, 1))
        );
        assert_eq!(
            map.handle(stroke(Key::W, true, false), 0),
            Some((Command::CloseTab, 1))
        );
        assert_eq!(
            map.handle(stroke(Key::OpenBracket, false, false), 0),
            Some((Command::PrevTab, 1))
        );
        assert_eq!(
            map.handle(stroke(Key::CloseBracket, false, false), 0),
            Some((Command::NextTab, 1))
        );
        assert_eq!(
            map.handle(stroke(Key::OpenCurlyBracket, false, false), 0),
            Some((Command::SwapTabPrev, 1))
        );
        assert_eq!(
            map.handle(stroke(Key::CloseCurlyBracket, false, false), 0),
            Some((Command::SwapTabNext, 1))
        );
        let alt1 = Stroke::parse_token("<A-1>").unwrap();
        assert_eq!(map.handle(alt1, 0), Some((Command::SwitchTab(0), 1)));
    }
}
