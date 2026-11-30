# foliokey 0.2.0

A follow-up release for **foliokey**, a keyboard-first PDF reader written in Rust with egui and MuPDF. It keeps the Sioyek-style workflow while adding page rotation, global mark management, smart-case search and macOS Finder integration.

## Highlights

- Everything from 0.1.0: continuous vertical scrolling, vim-like `j`/`k`, `<space>`, `<C-d>`/`<C-u>`, `gg`/`G`, counts, fuzzy recent documents, persistent marks, bookmarks, typed highlights, text selection, undo/redo, command palette, TOC, dark mode and auto-reload
- Rotate the displayed pages with `r` / `R`; bookmarks, marks and highlights stay in the PDF's original coordinates
- Smart-case search: lower-case queries ignore case, while any capital letter makes the query case-sensitive; hyphenated line breaks are handled
- `gm` lists marks from every document; `dm` deletes a mark from the document that actually owns it
- On macOS, open PDFs from Finder with Enter or by setting Foliokey as the default app, in addition to drag-and-drop
- Graphical print dialog with CUPS options: paper size, orientation, duplex, page set, collate, reverse, number-up, scaling and custom media
- Sioyek-style tutorial PDF with Sioyek's own TikZ keycap macro for every shortcut

## Downloads

- **Arch Linux:** `foliokey-0.2.0-1-x86_64.pkg.tar.zst` — install with `sudo pacman -U foliokey-0.2.0-1-x86_64.pkg.tar.zst`.
- **Linux:** `foliokey-0.2.0-linux-x86_64.tar.gz` — contains the binary, default configs, README, tutorial PDF and icon.
- **macOS universal:** `foliokey-0.2.0-macos-universal.dmg` — a single drag-to-Applications DMG with one `lipo`-merged binary for Intel and Apple Silicon.

For Manjaro/Arch you can also build from source with `./scripts/make-source-tarball.sh && makepkg -si`.

## Known limitations

- Printing needs CUPS (`lp`/`lpstat`); which print options apply depends on the printer driver.
- macOS is shipped only as one universal DMG for Intel and Apple Silicon.
- Portals, visual marks/F7, SyncTeX, scripting and touch UI are intentionally out of scope.

Thanks for trying foliokey. Issues and feedback are welcome at <https://github.com/no-vici/foliokey/issues>.
