#!/usr/bin/env sh
# Builds Bookshelf in release mode and installs it for the current user:
#   ~/.local/bin/bookshelf
#   ~/.local/share/bookshelf/lib/libpdfium.so
#   ~/.local/share/applications/bookshelf.desktop (+ icon)
set -eu
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
[ -f vendor/pdfium/lib/libpdfium.so ] || ./scripts/fetch-pdfium.sh
cargo build --release
BIN="$HOME/.local/bin"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
mkdir -p "$BIN" "$DATA/bookshelf/lib" "$DATA/applications" "$DATA/icons/hicolor/scalable/apps"
install -m755 target/release/bookshelf "$BIN/bookshelf"
install -m644 vendor/pdfium/lib/libpdfium.so "$DATA/bookshelf/lib/libpdfium.so"
install -m644 assets/bookshelf.svg "$DATA/icons/hicolor/scalable/apps/bookshelf.svg"
cat > "$DATA/applications/bookshelf.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Bookshelf
Comment=Your PDF library and reader
Exec=$BIN/bookshelf
Icon=bookshelf
Terminal=false
Categories=Office;Viewer;Literature;
StartupWMClass=bookshelf
DESKTOP
echo "Installed. Launch 'Bookshelf' from your app menu or run: $BIN/bookshelf"
