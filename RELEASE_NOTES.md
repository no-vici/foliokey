# foliokey 0.1.0 — first release

First public release of **foliokey**, a keyboard-first PDF reader written in Rust with egui and MuPDF. It is a clean-room reimplementation of the Sioyek workflow: no SyncTeX, no scripting, no touch UI — just fast reading with muscle memory.

## Highlights

- Continuous vertical scrolling with vim-like `j`/`k`, `<space>`, `<C-d>`/`<C-u>`, `gg`/`G` and count prefixes
- `o`/`O` file opening, fuzzy recent documents, `/` search with `n`/`N`
- Persistent local/global marks, bookmarks and typed text highlights
- `y` copies selected text; selection can span pages, and `h<a-z>` highlights every touched page as one undoable group
- `gh`/`gH` list highlights and `dh` deletes the selected one
- Gentle dark mode preserves embedded images, including grayscale scans; right-edge progress bar shows bookmarks/highlights and supports drag-to-jump
- Command palette (`:`), table of contents (`t`), jump history, dark mode and fullscreen
- Background MuPDF rendering with cached page layout for large documents; pages are rasterized at physical device resolution so text stays crisp on HiDPI screens
- MD5 document identity and auto-reload that preserves annotations after recompilation
- Ctrl/Cmd+click follows internal PDF links and opens external web links in the default browser
- Graphical print dialog with CUPS options: paper size, orientation, duplex, page set, collate, reverse, number-up, scaling and custom media
- Bundled Folio + Keycap icon for the window, `.desktop` launcher and system menus
- Sioyek-style tutorial PDF with Sioyek's own TikZ keycap macro for every shortcut

## Downloads

- **Linux:** `foliokey-0.1.0-linux-x86_64.tar.gz` — contains the binary, default configs, README, tutorial PDF and icon.
- **macOS universal:** `foliokey-0.1.0-macos-universal.dmg` — a single drag-to-Applications DMG with one `lipo`-merged binary for Intel and Apple Silicon. Use this on a Mac Pro 2019 or any Apple Silicon Mac.

For Manjaro/Arch there is also a source tarball + `PKGBUILD` in the repository; build with `./scripts/make-source-tarball.sh && makepkg -si`.

## Known limitations

- Printing needs CUPS (`lp`/`lpstat`); which print options apply depends on the printer driver.
- macOS is shipped only as one universal DMG for Intel and Apple Silicon.
- Portals, visual marks/F7, SyncTeX, scripting and touch UI are intentionally out of scope.

Thanks for trying foliokey. Issues and feedback are welcome at <https://github.com/no-vici/foliokey/issues>.
