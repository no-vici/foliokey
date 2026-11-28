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

/// Ensure the user keymap exists, seeding it from the shipped default.
pub fn ensure_keymap() -> Result<()> {
    let path = keymap_path();
    if path.exists() {
        // Older configs predate j/k and plain q. Add the bindings only where
        // those keys are not already bound, so custom keymaps are left alone.
        let text = std::fs::read_to_string(&path)?;
        let bound = |target: &str| {
            text.lines().any(|line| {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    return false;
                }
                let mut parts = line.split_whitespace();
                parts.next(); // command name
                parts.any(|token| token == target)
            })
        };
        let mut additions = Vec::new();
        if !bound("j") && !bound("k") && !text.contains("foliokey: j/k line scrolling") {
            additions.push("scroll_down         j");
            additions.push("scroll_up           k");
        }
        if !bound("q") && !text.contains("foliokey: plain q quit") {
            additions.push("quit                q");
        }
        if !bound("+") && !bound("<S-=>") && !text.contains("foliokey: plus zoom") {
            additions.push("zoom_in             +");
            additions.push("zoom_in             <S-=>");
        }
        if !bound("<S-+>") && !text.contains("foliokey: shift plus zoom") {
            additions.push("zoom_in             <S-+>");
        }
        if !bound("<C-pagedown>")
            && !bound("<C-pageup>")
            && !text.contains("foliokey: ctrl page keys")
        {
            additions.push("next_page           <C-pagedown>");
            additions.push("prev_page           <C-pageup>");
        }
        if !bound("<f10>") && !bound("<f11>") && !text.contains("foliokey: f10 f11") {
            additions.push("fit_width           <f10>");
            additions.push("toggle_fullscreen   <f11>");
        }
        if !bound(":") && !bound("<S-:>") && !text.contains("foliokey: command palette") {
            additions.push("command_palette     :");
            additions.push("command_palette     <S-:>");
        }
        if !bound("<S-?>") && !text.contains("foliokey: shifted help key") {
            additions.push("help                <S-?>");
        }
        if !bound("<C-f>") && !text.contains("foliokey: ctrl f search") {
            additions.push("search              <C-f>");
        }
        if !bound("<C-p>") && !text.contains("foliokey: ctrl p print") {
            additions.push("print               <C-p>");
        }
        if !bound("<end>") && !text.contains("foliokey: end key") {
            additions.push("goto_end            <end>");
        }
        if !bound("t") && !text.contains("foliokey: toc key") {
            additions.push("goto_toc            t");
        }
        if !bound("<backspace>") && !bound("<C-left>") && !text.contains("foliokey: history keys") {
            additions.push("history_back        <backspace>");
            additions.push("history_back        <C-left>");
        }
        if !bound("<C-right>") && !text.contains("foliokey: history forward") {
            additions.push("history_forward     <C-right>");
        }
        if !text.contains("foliokey: f8 dark mode") {
            additions.push("toggle_dark_mode    <f8>");
        }
        if !text.contains("foliokey: f10 no margins") {
            additions.push("fit_width_no_margins <f10>");
        }
        if !bound("gB") && !text.contains("foliokey: global bookmarks") {
            additions.push("show_all_bookmarks  gB");
        }
        if !bound("gH") && !text.contains("foliokey: global highlights") {
            additions.push("show_all_highlights gH");
        }
        if !additions.is_empty() {
            let mut f = std::fs::OpenOptions::new().append(true).open(&path)?;
            writeln!(f, "\n# foliokey: added default bindings")?;
            for line in additions {
                writeln!(f, "{line}")?;
            }
        }
        return Ok(());
    }
    std::fs::create_dir_all(path.parent().context("no keymap parent")?)?;
    let mut f = File::create(&path)?;
    f.write_all(include_str!("../config/keys.config").as_bytes())?;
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
