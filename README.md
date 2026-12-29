<h1 align="center">
  <img src="assets/bookshelf.svg" width="64" alt=""><br>
  Bookshelf
</h1>

<p align="center">
  A lightweight desktop library and reader for PDF ebooks.<br>
  Browse your books by cover, annotate pages, and pick up where you left off.
</p>

<p align="center">
  <a href="#features">Features</a> ·
  <a href="#build--run">Build &amp; run</a> ·
  <a href="#keyboard-shortcuts">Keyboard shortcuts</a>
</p>

![Bookshelf library with folder filters, three books in progress, and a shelf of PDF covers](assets/library.png)

## Features

Bookshelf is built in Rust with
[GPUI](https://gpui.rs) (Zed's GPU-accelerated UI framework), the
[gpui-kit](https://github.com/longbridge/gpui-kit) component library, and Google's
PDFium rendering engine.

- **Library**: point it at one or more folders (subfolders included). Covers are shown
  on a bookshelf with progress, and there's a "Continue reading" row, search, sorting,
  and filters (Reading / Not started / Finished / per folder). You can drag folders onto
  the window to add them.
- **Reader**: virtualised continuous scrolling, crisp HiDPI rendering, zoom (auto, fit
  width, fit page, custom, Ctrl+scroll), and paper / sepia / night page tones.
- **Annotations**: select text to highlight it in 5 colours, add notes to highlights, pin
  sticky notes anywhere on a page, and copy text. Annotations are stored separately, so
  your PDF files are never modified.
- **Find in book** (Ctrl+F): searches every page, starting from where you are. Matches
  are highlighted on the page with an "N of M" counter; Enter / Shift+Enter step through
  them. Case-insensitive, and it matches across line breaks, hyphenation and ligatures.
- **Bookmarks**, a **table of contents** sidebar and a **notes** sidebar.
- **Clickable links**: internal links (contents, citations, footnotes) jump to their
  target, and a "Back to page N" button (Alt+←) returns you. Web links and plain-text
  URLs open in your browser (http, https and mailto only).
- **Progress you control**: click **Save progress** in the reader's top bar (or press
  Ctrl+S) to record the page on screen as your progress and resume point. Skimming
  ahead never changes it. Right-click a book in the library to reset its progress or
  mark it finished. Progress is keyed by file content, so it survives renaming or
  moving files.

## Build & run

```sh
./scripts/fetch-pdfium.sh   # downloads libpdfium.so into ./vendor (one time)
cargo run --release
```

To install it for your user (binary, PDFium, desktop entry and icon):

```sh
./scripts/install.sh
```

On Linux no `-dev` packages are needed: `build.rs` links against the runtime
xcb / xkbcommon libraries, and fontconfig is loaded with `dlopen`.

## Keyboard shortcuts

| Library | |
|---|---|
| Ctrl+O | Add folder |
| Ctrl+F | Search |
| Ctrl+R | Rescan folders |

| Reader | |
|---|---|
| ↓ ↑ / j k | Scroll |
| Space / PgDn, Shift+Space / PgUp | Scroll by a screen |
| → ← / n p | Next / previous page |
| Home / End | First / last page |
| Ctrl+S | Save progress (this page) |
| Ctrl+J | Jump to saved progress page |
| Ctrl+F | Find in book |
| Enter / F3, Shift+Enter / Shift+F3 | Next / previous match |
| Ctrl+G | Go to page |
| Ctrl+= / Ctrl+- / Ctrl+0 | Zoom in / out / auto |
| B (or Ctrl+D) | Toggle bookmark |
| H | Highlight selection (or toggle highlighter tool) |
| Ctrl+C | Copy selection |
| T | Cycle page tone |
| S / Ctrl+B | Toggle sidebar |
| Esc | Clear selection / close popups |
| Alt+← | Back after following a link (or back to library) |
| Ctrl+W / Backspace | Back to library |
| F11 | Fullscreen |

Double-click selects a word. Shift+scroll pans horizontally when zoomed in.

## Where data lives

- `~/.local/share/bookshelf/library.json`: folders and catalog
- `~/.local/share/bookshelf/books/<id>.json`: per-book progress, bookmarks, annotations
- `~/.cache/bookshelf/thumbs/`: cover thumbnails

## Architecture

- `src/engine.rs`: a single worker thread that owns PDFium, with a priority queue
  (visible pages → prefetch → text → thumbnails). Jobs whose requester has gone away
  (for example a page that scrolled off screen) are dropped. Pages render straight into
  BGRA, GPUI's native format, so no pixel conversion is needed.
- `src/ui/reader.rs`: the reader view. Uses GPUI's virtualised `list`, keeps only nearby
  pages in GPU memory and prefetches the next pages.
- `src/ui/home.rs`: the library view with virtualised shelf rows.
- `src/library.rs` / `src/store.rs`: catalog, folder scanning, persistence.
- `examples/make_sample_pdf.rs`: generates a long PDF for performance testing.
