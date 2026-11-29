# foliokey 0.1.0 — first release

First public release of **foliokey**, a keyboard-first PDF reader written in Rust with egui and MuPDF. It is a clean-room reimplementation of the Sioyek workflow: no SyncTeX, no scripting, no touch UI — just fast reading with muscle memory.

## Highlights

- Continuous vertical scrolling with vim-like `j`/`k`, `<space>`, `<C-d>`/`<C-u>`, `gg`/`G` and count prefixes
- `o`/`O` file opening, fuzzy recent documents, `/` search with `n`/`N`
- Persistent local/global marks, bookmarks and typed text highlights
- `y` copies selected text; `gh`/`gH` list highlights and `dh` deletes the selected one
- Command palette (`:`), table of contents (`t`), jump history, dark mode and fullscreen
- Background MuPDF rendering with cached page layout for large documents
- MD5 document identity and auto-reload that preserves annotations after recompilation
- Graphical print dialog with CUPS options: paper size, orientation, duplex, page set, collate, reverse, number-up, scaling and custom media
- Bundled Folio + Keycap icon for the window, `.desktop` launcher and system menus

## Downloads

- **Linux:** `foliokey-0.1.0-linux-x86_64.tar.gz` — contains the binary, default configs, README, tutorial PDF and icon.
- **macOS universal (Intel + Apple Silicon):** `foliokey-0.1.0-macos-universal.tar.gz` — one `lipo`-merged binary for both architectures; use this on a Mac Pro 2019 or any Apple Silicon Mac.
- **macOS single-arch:** `foliokey-0.1.0-macos-x86_64.tar.gz` and `foliokey-0.1.0-macos-arm64.tar.gz` are also provided.

For Manjaro/Arch there is also a source tarball + `PKGBUILD` in the repository; build with `./scripts/make-source-tarball.sh && makepkg -si`.

## Known limitations

- Printing needs CUPS (`lp`/`lpstat`); which print options apply depends on the printer driver.
- macOS universal build covers both Intel and Apple Silicon.
- Portals, visual marks/F7, SyncTeX, scripting and touch UI are intentionally out of scope.

Thanks for trying foliokey. Issues and feedback are welcome at <https://github.com/no-vici/foliokey/issues>.
