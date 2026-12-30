#!/usr/bin/env bash
# Run from the checkout root after extracting the PDFium archive into pdfium/.
set -euo pipefail
case "${1:-}" in
  linux) name=bookshelf-linux-x64; ext=; lib=lib/libpdfium.so ;;
  win) name=bookshelf-windows-x64; ext=.exe; lib=bin/pdfium.dll ;;
  *) echo "Usage: bash scripts/package-release.sh linux|win" >&2; exit 2 ;;
esac

mkdir -p dist
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
bundle="$stage/$name"
mkdir "$bundle"
cp "target/release/bookshelf$ext" "pdfium/$lib" README.md "$bundle/"
cp pdfium/LICENSE "$bundle/LICENSE-PDFium"
if [[ -d pdfium/licenses ]]; then
  cp -R pdfium/licenses "$bundle/"
fi

# Exercise the exact shared library that will ship, without starting the GUI.
export BOOKSHELF_PDFIUM="$bundle/${lib##*/}"
if [[ $1 == win ]]; then
  export BOOKSHELF_PDFIUM="$(cygpath -w "$BOOKSHELF_PDFIUM")"
fi
"target/release/examples/make_sample_pdf$ext" "$stage/sample.pdf" 2
"target/release/examples/bench_render$ext" "$stage/sample.pdf" 800

if [[ $1 == linux ]]; then
  tar -czf "dist/$name.tar.gz" -C "$stage" "$name"
else
  python -m zipfile -c "dist/$name.zip" "$bundle"
fi
