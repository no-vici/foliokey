<p align="center">
  <img src="assets/foliokey.svg" width="96" alt="foliokey logo">
</p>

# foliokey

A keyboard-first PDF reader that remembers where you were.

`foliokey` is a small, adopted PDF reader built with Rust, egui/eframe and MuPDF. It implements a deliberately narrow subset of the Sioyek workflow: vim-like navigation, recent-document switching, search, marks, bookmarks and highlights. No SyncTeX, no touch UI, no scripting, no embedded annotations.

## Features

- Continuous vertical document view with smooth wheel scrolling and a thin right-edge progress bar (drag to jump; bookmark/highlight ticks)
- Page layouts: single page, dual page with even pages on left (book) or odd pages on left (presentation)
- Optional left side pane (`<C-b>`) with a dropdown for thumbnails, annotations, bookmarks, marks and the table of contents
- Rotate the view with `r` / `R`; annotations are stored in the PDF's original coordinates
- Vim-style key chords and count prefixes (`gg`, `G`, `n`, `N`, `150gg`, ...)
- `o` opens a PDF; `O` opens a fuzzy recent-document picker; on macOS you can also open a PDF from Finder or drag it onto the app
- Search (`/`, `n`, `N`) with per-result highlights and smart case (uppercase makes a query case-sensitive)
- Marks (`m` + letter, `` ` `` + letter; uppercase marks are global across documents), `gm` lists all marks, `dm` deletes a mark from its owning document
- Bookmarks (`b`, `gb`, `db`)
- Character-accurate text selection that highlights glyphs instead of drawing a rough rectangle; drags can cross page boundaries
- Press `h` + a letter (`a`–`z`) to label the selection as a highlight, or `y` to yank it; a cross-page highlight becomes one undoable annotation group
- Double-click selects a word, triple-click a line, and Shift+click extends the selection across pages
- Ctrl/Cmd+click follows internal PDF links and opens external web links in the default browser; PDF page labels (e.g. roman front matter) work in the status bar and page prompt
- Undo/redo annotation changes (`u` / `<C-z>`, `<C-r>` / `<C-y>`) and export annotations as JSON or Markdown from the palette
- Open a PDF directly from the terminal or file manager: `foliokey path/to/file.pdf`; you can also drag a PDF onto the window
- Half-page scrolling (`<C-d>` / `<C-u>`) and one-key clipboard copy (`y`)
- Trackpad swipe-down advances the document; mouse wheel keeps the conventional direction
- Page rendering on a background thread with a cached layout for large documents; MuPDF pixmaps are rendered at physical device resolution, so text stays sharp on HiDPI screens
- Auto-reload when the open PDF is rewritten (e.g. after a ConTeXt/LaTeX build)
- Bundled SVG/PNG icon used for the window, `.desktop` launcher and system menus
- Per-document position, zoom and page layout restored on startup; gentle dark mode remaps paper/text tones while preserving embedded images (including grayscale scans), and persists in `prefs.config`
- Keymap is plain text; highlight color palette lives in `src/app.rs` (`color_for_kind`)

## Default keys

| Key | Action |
| --- | --- |
| `gg` / `G` / `<end>` | First / last page (`150gg` jumps to page 150) |
| `<home>` | Jump to a page number or PDF page label (e.g. `iv`) |
| `j` / `k` | Small scroll down / up (`10j` for ten steps, hold to repeat) |
| `<space>` / `<S-space>` | Screen down / up |
| `<C-d>` / `<C-u>` | Half page down / up (hold to repeat) |
| `<pagedown>` / `<pageup>` | Next / previous page (`<C-pagedown>` / `<C-pageup>` also work) |
| `<backspace>` / `<C-left>` / `<C-right>` | Back / forward in jump history |
| `t` | Table of contents |
| `n` / `N` | Next / previous search result (`10n` works) |
| `/` / `<C-f>` | Search |
| `+` / `=` / `Shift+=` / `Ctrl+wheel` / `-` | Zoom in / out |
| `<f9>` / `<f10>` / `<f12>` | Fit width with / without white margins / fit whole page |
| `<f5>` | Presentation: fullscreen, one page at a time (Space/→ next, ←/PageUp back, F5/Esc exit) |
| `<f8>` / `<f11>` | Toggle dark mode / fullscreen |
| `<C-b>` | Toggle left side pane (dropdown: thumbnails / annotations / bookmarks / marks / TOC) |
| `<S-v>` / `vs` / `ve` / `vo` | Cycle layout / single / even-left / odd-left dual page |
| `o` / `O` | Open file / recent documents (encrypted PDFs prompt for a password; `O` hides dead files, shows last-open + page, `dd` removes a row from Recent) |
| `<C-p>` | Print dialog (printer, pages, paper, sides, scaling, copies) |
| `<C-s>` | Save a copy of the open PDF to another folder |
| `i` | Document info: path, page count, page size, PDF metadata, MD5 |
| `m` + letter | Set mark |
| `` ` `` + letter | Jump to mark (uppercase = global) |
| `b` / `gb` / `gB` / `db` | Add / list here / list all / delete closest bookmark (or selected row in `gb`/`gB`) |
| `gb` then `db` | Delete the selected bookmark directly from the list |
| drag / double-click / triple-click / Shift+click | Select text / word / line / extend (across pages) |
| drag right-edge progress bar | Jump to a document position |
| Ctrl/Cmd+click | Follow an internal PDF link |
| `h` + letter | Highlight selected words |
| `gh` / `gH` / `dh` | Highlight list here / all / delete selected |
| `gh` then `dh` | Delete the highlighted row directly from the list |
| `e` / `gh` then `e` | Edit note on selected highlight (saved + exported; also `edit_highlight_note`) |
| `/` then `Esc` | Live result count + keyword marks while typing; `Esc` clears search marks when no prompt is open |
| `y` | Copy selected text to clipboard |
| `u` / `<C-z>` | Undo last annotation change |
| `<C-r>` / `<C-y>` | Redo annotation change |
| `:` | Command palette (fuzzy-search all commands, export annotations) |
| `?` | Help |
| `q` / `<C-q>` | Quit |

The keymap is copied to `~/.config/foliokey/keys.config` and preferences to `~/.config/foliokey/prefs.config` on first run. Edit them and restart to change bindings/defaults; you can also run `open_keys_config` or `open_prefs_config` from the `:` palette to open them in your default editor.

## Data locations

- Configuration: `~/.config/foliokey/keys.config`, `~/.config/foliokey/prefs.config`
- Database: `~/.local/share/foliokey/foliokey.db`

Document identity uses an MD5 checksum, matching Sioyek's scheme, so renaming a PDF keeps its marks and position. When a file is recompiled, foliokey refreshes that checksum in place so auto-reload preserves annotations too.

Pressing `<C-p>` opens a Print window modeled after xreader's GTK dialog:

- Printer dropdown from CUPS, with the default printer preselected
- Pages: All / Current / range (`1-3,5`), odd/even page set, reverse order
- Layout: paper size (A3/A4/A5/B5/Letter/Legal), orientation, one-sided or two-sided (long/short edge), pages per sheet, collate
- Page handling: none / shrink / fit / custom scale, auto-rotate and center, use document page size
- Copies (1-99)

Foliokey sends the original PDF to `lp` with the equivalent CUPS `-o` options, so vector quality is preserved. Which options take effect depends on the printer/PPD driver; unsupported options are ignored by CUPS.

A Sioyek-style tutorial lives in `docs/foliokey-tutorial.pdf`; its keycaps use Sioyek's own TikZ macro (ConTeXt `tikz` module/PGF required), and you can rebuild it with `cd docs && context foliokey-tutorial.tex`.

## Downloads

The [latest release](https://github.com/no-vici/foliokey/releases/tag/v0.4.0) ships packages built by GitHub Actions:

- `foliokey-0.4.0-1-x86_64.pkg.tar.zst` — Arch package for `sudo pacman -U`
- `foliokey-0.4.0-linux-x86_64.tar.gz`
- `foliokey-0.4.0-macos-universal.dmg` — one universal app for Intel and Apple Silicon

The macOS DMG contains `foliokey.app` with a `lipo`-merged binary that runs on both Intel Macs (including Mac Pro 2019) and Apple Silicon. Open the DMG and drag `foliokey.app` to Applications. Configs, README, tutorial PDF and icon are bundled inside the app; the default config files are copied to `~/.config/foliokey/` on first run. The Linux tarball contains the binary, default configs, README, tutorial PDF, SVG icon and an `install.sh` that installs everything under `~/.local/` and registers the desktop entry.

## macOS (Homebrew)

```bash
brew tap no-vici/foliokey https://github.com/no-vici/foliokey
brew install --cask foliokey
```

## Building on Arch based system

### With the PKGBUILD

One command (do **not** run `makepkg` in the repo root; `scripts/arch-install` uses a clean `mktemp -d`):

```bash
scripts/arch-install        # run as your user, NOT sudo; pacman asks for sudo at -i
```

Equivalent manual steps:

```bash
./scripts/make-source-tarball.sh
pkgdir="$(mktemp -d)"
cp PKGBUILD foliokey-*.tar.gz "$pkgdir"/
( cd "$pkgdir" && makepkg -C -si --nocheck )
```

The helper creates `foliokey-<version>.tar.gz` beside the `PKGBUILD`; `PKGBUILD` builds it with `cargo build --release --locked` and installs the binary to `/usr/bin/foliokey`, the default keymap to `/usr/share/foliokey/keys.config`, a `.desktop` launcher to `/usr/share/applications/`, the SVG icon to `hicolor/scalable/apps`, and this README to `/usr/share/doc/foliokey/README.md`.

### Plain Cargo build

```bash
cargo build --release
./target/release/foliokey
```

## Notes

MuPDF is compiled from the crate's bundled sources. A C/C++ toolchain, `pkg-config`, `cmake` and `make` are required; the PKGBUILD declares these in `makedepends`.
