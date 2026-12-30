<h1 align="center">
  <img src="assets/bookshelf.svg" width="64" alt=""><br>
  Bookshelf
</h1>

<p align="center">
  A lightweight desktop library and reader for PDF ebooks.<br>
  Browse your books by cover, annotate pages, and return to your saved place.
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

- **Library.** Add a folder to scan it and its subfolders for PDFs. Dropping a
  single file onto the library adds its **entire parent folder**. Duplicate copies
  appear once. Search by title, author, or filename, sort by Recent, Title, or
  Added, and filter by folder or reading status.
- **Reading progress.** Click **Save progress** or press **Ctrl+S** to save your
  position within a page. Skim ahead and press **Ctrl+J** to return. Scrolling
  alone leaves your saved position unchanged. **Continue reading** shows up to
  three books in progress. Right-click a book to reset progress, mark it as
  finished, or show it in your file manager.
- **Reader.** Scroll continuously or click the bottom progress bar to jump through
  a book. Click the zoom percentage to cycle through auto, fit width, and fit page.
  Use Ctrl+scroll for custom zoom. Choose paper, sepia, or night for the page
  independently of the app’s light or dark theme.
- **Annotations.** Copy text, highlight it in five colours, add notes to highlights,
  or pin a sticky note anywhere on a page. Bookshelf stores annotations separately
  and leaves your PDFs unchanged.
- **Find in book.** Ctrl+F searches from the current page and wraps around. Search
  ignores case and handles line breaks, hyphenated words, and common ligatures.
  Search and text selection require a PDF text layer.
- **Navigation.** Open the sidebar for contents, bookmarks, and notes. Follow an
  internal PDF link and press **Alt+←** to return. Bookshelf also detects plain-text
  web addresses and opens HTTP, HTTPS, and mailto links in your default apps.

## Release downloads

Download the x64 archive for your platform from [GitHub Releases](https://github.com/sashpawar11/bookshelf/releases)
and extract the entire folder. On Windows, run `bookshelf.exe` with `pdfium.dll`
beside it. On Linux, run `./bookshelf` with `libpdfium.so` beside it.
Linux releases are built on Ubuntu 24.04.

## Build & run

Use a Rust toolchain with Cargo and Rust 2024 support. The PDFium download
script requires `curl` and `tar` and supports Linux and macOS on x86-64 and ARM64.

```sh
./scripts/fetch-pdfium.sh   # downloads PDFium into vendor/pdfium/lib
cargo run --release
```

To use an existing PDFium build, set `BOOKSHELF_PDFIUM` to the full path of
the shared library. The project targets PDFium 8125.

### Install on Linux

```sh
./scripts/install.sh
```

The installer fetches PDFium if missing, builds the release binary, and installs
it in `~/.local/bin` along with a per-user PDFium library, desktop entry, and icon.
On Linux, `build.rs` looks for the runtime libraries for XCB, xkbcommon, and
xkbcommon-x11 when linker symlinks are missing. Fontconfig loads at runtime.

## Keyboard shortcuts

Press **Ctrl+Q** to quit from either view.

| Library | Action |
|---|---|
| Ctrl+O | Add folder |
| Ctrl+F | Search |
| Ctrl+R | Rescan folders |

| Reader | Action |
|---|---|
| ↓ ↑ / j k | Scroll |
| Space / PgDn, Shift+Space / PgUp | Scroll by a screen |
| → ← / n p | Next / previous page |
| Home / End | First / last page |
| Ctrl+S | Save the current reading position |
| Ctrl+J | Return to the saved position |
| Ctrl+F | Find in book |
| Enter / F3, Shift+Enter / Shift+F3 | Next / previous match |
| Ctrl+G | Go to page |
| Ctrl+= or Ctrl++ | Zoom in |
| Ctrl+- | Zoom out |
| Ctrl+0 | Reset to auto zoom |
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

On Linux, the default data directory is `~/.local/share/bookshelf/`. Set
`XDG_DATA_HOME` to change the parent directory.

| File | Contents |
|---|---|
| `library.json` | Watched folders, catalog, and progress summaries |
| `settings.json` | Light or dark theme preference |
| `books/<id>.json` | Reading position, custom zoom, page tone, bookmarks, and annotations |

Bookshelf identifies books by file content, so renaming a PDF or moving it
between watched folders preserves its reading state. Cover thumbnails live in
`~/.cache/bookshelf/thumbs/` or `$XDG_CACHE_HOME/bookshelf/thumbs/` when set.

## Architecture

- `src/engine.rs`: a single worker thread that owns PDFium, with a priority queue
  (visible pages → prefetch → text → search → thumbnails). Jobs whose requester has gone away
  (for example a page that scrolled off screen) are dropped. Pages render straight into
  BGRA, GPUI's native format, so no pixel conversion is needed.
- `src/ui/reader.rs`: the reader view. Uses GPUI's virtualised `list`, keeps only nearby
  pages in GPU memory and prefetches the next pages.
- `src/ui/home.rs`: the library view with virtualised shelf rows.
- `src/library.rs` / `src/store.rs`: catalog, folder scanning, persistence.
- `src/ui/textsel.rs` handles text selection and search matching.
- `examples/bench_render.rs` times PDF rendering.
- `examples/make_sample_pdf.rs`: generates a long PDF for performance testing.
