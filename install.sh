#!/usr/bin/env bash
# Build and install FigRust for the current user (~/.local) and register it
# as the handler for figma:// links.
set -euo pipefail
cd "$(dirname "$0")"

cargo build --release

PREFIX="${PREFIX:-$HOME/.local}"
install -Dm755 target/release/figrust "$PREFIX/bin/figrust"
install -Dm644 packaging/io.github.figrust.FigRust.desktop "$PREFIX/share/applications/io.github.figrust.FigRust.desktop"
install -Dm644 packaging/figrust.svg "$PREFIX/share/icons/hicolor/scalable/apps/figrust.svg"
update-desktop-database "$PREFIX/share/applications" 2>/dev/null || true
xdg-mime default io.github.figrust.FigRust.desktop x-scheme-handler/figma 2>/dev/null || true
echo "Installed to $PREFIX/bin/figrust"
