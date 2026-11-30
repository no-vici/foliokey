use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use md5::{Digest, Md5};

pub fn config_dir() -> PathBuf {
    let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join("foliokey")
}

pub fn data_dir() -> PathBuf {
    let base = dirs::data_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join("foliokey")
}

pub fn database_path() -> PathBuf {
    data_dir().join("foliokey.db")
}

pub fn keymap_path() -> PathBuf {
    config_dir().join("keys.config")
}

pub fn prefs_path() -> PathBuf {
    config_dir().join("prefs.config")
}

/// Seed a minimal preferences file so `:prefs` has something to open.
pub fn ensure_prefs() -> Result<()> {
    let path = prefs_path();
    if path.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(path.parent().context("no prefs parent")?)?;
    std::fs::write(path, include_str!("../config/prefs.config"))?;
    Ok(())
}

pub fn load_dark_mode() -> bool {
    std::fs::read_to_string(prefs_path())
        .unwrap_or_default()
        .lines()
        .find_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let mut parts = line.split_whitespace();
            match (parts.next(), parts.next()) {
                (Some("dark_mode"), Some(value)) => {
                    Some(matches!(value, "1" | "true" | "yes" | "on"))
                }
                _ => None,
            }
        })
        .unwrap_or(false)
}

/// Persist the F8 toggle back into `prefs.config` without discarding comments.
pub fn save_dark_mode(enabled: bool) -> Result<()> {
    let path = prefs_path();
    let original = std::fs::read_to_string(&path).unwrap_or_default();
    let value = if enabled { "1" } else { "0" };
    let mut replaced = false;
    let mut lines: Vec<String> = original
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            if !replaced && trimmed.starts_with("dark_mode") {
                replaced = true;
                format!("dark_mode       {value}")
            } else {
                line.to_string()
            }
        })
        .collect();
    if !replaced {
        lines.push(format!("dark_mode       {value}"));
    }
    std::fs::create_dir_all(path.parent().context("no prefs parent")?)?;
    std::fs::write(path, format!("{}\n", lines.join("\n")))?;
    Ok(())
}

/// Ensure the user keymap exists, seeding it from the shipped default.
pub fn ensure_keymap() -> Result<()> {
    let path = keymap_path();
    if !path.exists() {
        std::fs::create_dir_all(path.parent().context("no keymap parent")?)?;
        std::fs::write(&path, include_str!("../config/keys.config"))?;
        return Ok(());
    }

    let text = std::fs::read_to_string(&path)?;

    // Older configs bound plain `h` to the prompt. `h` is now a prefix for
    // `ha`..`hz`, so move the prompt to `h <enter>` without discarding custom
    // lines.
    let mut migrated = false;
    let migrated_text = text
        .lines()
        .map(|line| {
            let parts: Vec<_> = line.split_whitespace().collect();
            if parts.len() == 2 && parts[0] == "add_highlight" && parts[1] == "h" {
                migrated = true;
                "add_highlight       h <enter>".to_string()
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let text = if migrated {
        let text = format!("{migrated_text}\n");
        std::fs::write(&path, &text)?;
        text
    } else {
        text
    };

    // Inspect real bindings, not marker comments. This prevents a second
    // launch from appending the same defaults again to an existing config.
    let parsed: Vec<(&str, Vec<&str>)> = text
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let mut parts = line.split_whitespace();
            let cmd = parts.next()?;
            Some((cmd, parts.collect()))
        })
        .collect();

    let matches = |keys: &Vec<&str>, key: &str| {
        let wanted: Vec<_> = key.split_whitespace().collect();
        keys.len() == wanted.len()
            && keys
                .iter()
                .zip(wanted.iter())
                .all(|(actual, expected)| actual == expected)
    };
    let has_binding = |cmd: &str, key: &str| {
        parsed
            .iter()
            .any(|(name, keys)| *name == cmd && matches(keys, key))
    };
    let bound_except = |key: &str, except: &str| {
        parsed
            .iter()
            .any(|(name, keys)| *name != except && matches(keys, key))
    };
    let mut additions: Vec<String> = Vec::new();
    let mut add = |line: &str, cmd: &str, key: &str, except: &str| {
        if !has_binding(cmd, key) && !bound_except(key, except) {
            additions.push(line.to_string());
        }
    };

    add("goto_beginning      gg", "goto_beginning", "gg", "");
    add("goto_end            G", "goto_end", "G", "");
    add("goto_end            <end>", "goto_end", "<end>", "");
    add("goto_page           <home>", "goto_page", "<home>", "");
    add("goto_toc            t", "goto_toc", "t", "");
    add("screen_down         <space>", "screen_down", "<space>", "");
    add(
        "screen_up           <S-space>",
        "screen_up",
        "<S-space>",
        "",
    );
    add("half_page_down      <C-d>", "half_page_down", "<C-d>", "");
    add("half_page_up        <C-u>", "half_page_up", "<C-u>", "");
    add("scroll_down         j", "scroll_down", "j", "");
    add("scroll_up           k", "scroll_up", "k", "");
    add(
        "next_page           <pagedown>",
        "next_page",
        "<pagedown>",
        "",
    );
    add(
        "next_page           <C-pagedown>",
        "next_page",
        "<C-pagedown>",
        "",
    );
    add("prev_page           <pageup>", "prev_page", "<pageup>", "");
    add(
        "prev_page           <C-pageup>",
        "prev_page",
        "<C-pageup>",
        "",
    );
    add(
        "history_back        <backspace>",
        "history_back",
        "<backspace>",
        "",
    );
    add(
        "history_back        <C-left>",
        "history_back",
        "<C-left>",
        "",
    );
    add(
        "history_forward     <C-right>",
        "history_forward",
        "<C-right>",
        "",
    );
    add("scroll_left         <left>", "scroll_left", "<left>", "");
    add("scroll_right        <right>", "scroll_right", "<right>", "");
    add("zoom_in             =", "zoom_in", "=", "");
    add("zoom_in             +", "zoom_in", "+", "");
    add("zoom_in             <S-=>", "zoom_in", "<S-=>", "");
    add("zoom_in             <S-+>", "zoom_in", "<S-+>", "");
    add("zoom_out            -", "zoom_out", "-", "");
    add("fit_width           <f9>", "fit_width", "<f9>", "");
    // Older configs wrongly mapped F10 to fit_width; append the correct one
    // so the later binding wins without deleting a user's custom line.
    add(
        "fit_width_no_margins <f10>",
        "fit_width_no_margins",
        "<f10>",
        "fit_width",
    );
    add("fit_page            <f12>", "fit_page", "<f12>", "");
    add(
        "toggle_fullscreen   <f11>",
        "toggle_fullscreen",
        "<f11>",
        "",
    );
    add(
        "toggle_presentation <f5>",
        "toggle_presentation",
        "<f5>",
        "",
    );
    add("toggle_dark_mode    <f8>", "toggle_dark_mode", "<f8>", "");
    add("rotate_cw           r", "rotate_cw", "r", "");
    add("rotate_ccw          R", "rotate_ccw", "R", "");
    add(
        "cycle_page_layout   <S-v>",
        "cycle_page_layout",
        "<S-v>",
        "",
    );
    add("single_page         vs", "single_page", "vs", "");
    add("dual_page_even_left ve", "dual_page_even_left", "ve", "");
    add("dual_page_odd_left  vo", "dual_page_odd_left", "vo", "");
    add("open_document       o", "open_document", "o", "");
    add("open_recent         O", "open_recent", "O", "");
    add("print               <C-p>", "print", "<C-p>", "");
    add("save_copy           <C-s>", "save_copy", "<C-s>", "");
    add("document_info       i", "document_info", "i", "");
    add("search              /", "search", "/", "");
    add("search              <C-f>", "search", "<C-f>", "");
    add("next_item           n", "next_item", "n", "");
    add("prev_item           N", "prev_item", "N", "");
    add("add_bookmark        b", "add_bookmark", "b", "");
    add("show_bookmarks      gb", "show_bookmarks", "gb", "");
    add("show_all_bookmarks  gB", "show_all_bookmarks", "gB", "");
    add("delete_bookmark     db", "delete_bookmark", "db", "");
    add("set_mark            m", "set_mark", "m", "");
    add("goto_mark           `", "goto_mark", "`", "");
    add("show_marks          gm", "show_marks", "gm", "");
    add("delete_mark         dm", "delete_mark", "dm", "");
    add(
        "add_highlight       h <enter>",
        "add_highlight",
        "h <enter>",
        "",
    );
    for kind in 'a'..='z' {
        let name = format!("highlight_{kind}");
        let seq = format!("h{kind}");
        let line = format!("highlight_{kind}       {seq}");
        add(&line, &name, &seq, "");
    }
    add("show_highlights     gh", "show_highlights", "gh", "");
    add("show_all_highlights gH", "show_all_highlights", "gH", "");
    add("delete_highlight    dh", "delete_highlight", "dh", "");
    add("yank                y", "yank", "y", "");
    add("undo                u", "undo", "u", "");
    add("undo                <C-z>", "undo", "<C-z>", "");
    add("redo                <C-r>", "redo", "<C-r>", "");
    add("redo                <C-y>", "redo", "<C-y>", "");
    add("toggle_sidebar      <C-b>", "toggle_sidebar", "<C-b>", "");
    add("command_palette     :", "command_palette", ":", "");
    add("command_palette     <S-:>", "command_palette", "<S-:>", "");
    add("help                ?", "help", "?", "");
    add("help                <S-?>", "help", "<S-?>", "");
    add("quit                q", "quit", "q", "");
    add("quit                <C-q>", "quit", "<C-q>", "");

    if !additions.is_empty() {
        let mut f = std::fs::OpenOptions::new().append(true).open(&path)?;
        writeln!(f, "\n# foliokey: added default bindings")?;
        for line in additions {
            writeln!(f, "{line}")?;
        }
    }
    Ok(())
}

/// MD5 checksum, compatible with Sioyek's document identity scheme.
pub fn checksum(path: &Path) -> Result<String> {
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hasher = Md5::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub fn title_from_path(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("untitled")
        .to_string()
}
