# foliokey

A keyboard-first PDF reader that remembers where you were.

`foliokey` is a small, clean-room PDF reader built with Rust, egui/eframe and MuPDF. It implements a deliberately narrow subset of the Sioyek workflow: vim-like navigation, recent-document switching, search, marks, bookmarks and highlights. No SyncTeX, no touch UI, no scripting, no embedded annotations.

## Features

- Continuous vertical document view with smooth wheel scrolling
- Vim-style key chords and count prefixes (`gg`, `G`, `n`, `N`, `150gg`, ...)
- `o` opens a PDF; `O` opens a fuzzy recent-document picker
- Search (`/`, `n`, `N`) with per-result highlights
- Marks (`m` + letter, `` ` `` + letter; uppercase marks are global across documents)
- Bookmarks (`b`, `gb`, `db`)
- Text highlights by dragging over words, then pressing `h` + a letter (`a`–`z`)
- Per-document position and zoom restored on startup
- Keymap is plain text; highlight color palette lives in `src/app.rs` (`color_for_kind`)

## Default keys

| Key | Action |
| --- | --- |
| `gg` / `G` | First / last page (`150gg` jumps to page 150) |
| `j` / `k` | Small scroll down / up (`10j` for ten steps) |
| `<space>` / `<S-space>` | Screen down / up |
| `<pagedown>` / `<pageup>` | Next / previous page (`<C-pagedown>` / `<C-pageup>` also work) |
| `n` / `N` | Next / previous search result |
| `+` / `=` / `-` | Zoom in / out |
| `<f9>` / `<f10>` | Fit page to window width |
| `<f11>` | Toggle fullscreen |
| `o` / `O` | Open file / recent documents |
| `/` | Search |
| `m` + letter | Set mark |
| `` ` `` + letter | Jump to mark (uppercase = global) |
| `b` / `gb` / `db` | Add / list / delete bookmark |
| drag + `h` + letter | Highlight selected words |
| `gh` / `dh` | Highlight list / delete selected highlight |
| `:` | Command palette (fuzzy-search all commands) |
| `?` | Help |
| `q` / `<C-q>` | Quit |

The keymap is copied to `~/.config/foliokey/keys.config` on first run. Edit it and restart to change bindings.

## Data locations

- Configuration: `~/.config/foliokey/keys.config`
- Database: `~/.local/share/foliokey/foliokey.db`

Document identity uses an MD5 checksum, matching Sioyek's scheme, so renaming a PDF keeps its marks and position.

## Building on Manjaro / Arch

### With the PKGBUILD

From a checkout of this repository:

```bash
./scripts/make-source-tarball.sh
makepkg -si
```

The helper creates `foliokey-<version>.tar.gz` beside the `PKGBUILD`; `PKGBUILD` builds it with `cargo build --release --locked` and installs the binary to `/usr/bin/foliokey`, the default keymap to `/usr/share/foliokey/keys.config`, and this README to `/usr/share/doc/foliokey/README.md`.

### Plain Cargo build

```bash
cargo build --release
./target/release/foliokey
```

## Notes

MuPDF is compiled from the crate's bundled sources. A C/C++ toolchain, `pkg-config`, `cmake` and `make` are required; the PKGBUILD declares these in `makedepends`.
