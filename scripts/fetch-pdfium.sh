#!/usr/bin/env sh
# Downloads the prebuilt PDFium shared library (bblanchon/pdfium-binaries) that
# matches the pdfium-render API level used by this project, into ./vendor/pdfium.
set -eu
VERSION="${PDFIUM_VERSION:-8125}"
case "$(uname -m)" in
  x86_64) ARCH=x64 ;;
  aarch64|arm64) ARCH=arm64 ;;
  *) echo "unsupported arch $(uname -m)"; exit 1 ;;
esac
case "$(uname -s)" in
  Linux) PLAT=linux ;;
  Darwin) PLAT=mac ;;
  *) echo "unsupported OS"; exit 1 ;;
esac
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="$ROOT/vendor/pdfium"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
URL="https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F${VERSION}/pdfium-${PLAT}-${ARCH}.tgz"
echo "Downloading $URL"
curl -fL --progress-bar "$URL" -o "$TMP/pdfium.tgz"
mkdir -p "$TMP/x" && tar -xzf "$TMP/pdfium.tgz" -C "$TMP/x"
rm -rf "$DEST" && mkdir -p "$DEST"
cp -r "$TMP/x/lib" "$DEST/"
cp "$TMP/x/LICENSE" "$DEST/" 2>/dev/null || true
echo "PDFium installed to $DEST/lib"
