#!/usr/bin/env bash
# Build FigRust-<version>-x86_64.AppImage from target/release/figrust.
# The image carries the app only: GTK and WebKitGTK come from the host
# (webkit2gtk-4.1 must be installed), as WebKit's helper processes cannot be
# relocated into an AppImage reliably.
set -euo pipefail
cd "$(dirname "$0")/../.."

VERSION="${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)}"
APPDIR="$(mktemp -d)/FigRust.AppDir"
OUT="${OUT:-dist}"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/applications" "$APPDIR/usr/share/icons/hicolor/scalable/apps" "$OUT"

install -m755 target/release/figrust "$APPDIR/usr/bin/figrust"
install -m644 packaging/io.github.figrust.FigRust.desktop "$APPDIR/usr/share/applications/"
install -m644 packaging/figrust.svg "$APPDIR/usr/share/icons/hicolor/scalable/apps/"
cp packaging/io.github.figrust.FigRust.desktop "$APPDIR/"
cp packaging/figrust.svg "$APPDIR/figrust.svg"
ln -s figrust.svg "$APPDIR/.DirIcon"

cat > "$APPDIR/AppRun" <<'RUN'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
if ! ldconfig -p 2>/dev/null | grep -q libwebkit2gtk-4.1.so.0; then
  msg="FigRust needs WebKitGTK 4.1. Install it with your package manager:
  Debian/Ubuntu: sudo apt install libwebkit2gtk-4.1-0
  Fedora:        sudo dnf install webkit2gtk4.1
  Arch:          sudo pacman -S webkit2gtk-4.1"
  echo "$msg" >&2
  command -v notify-send >/dev/null && notify-send "FigRust" "$msg"
fi
exec "$HERE/usr/bin/figrust" "$@"
RUN
chmod +x "$APPDIR/AppRun"

TOOL="${APPIMAGETOOL:-appimagetool}"
if ! command -v "$TOOL" >/dev/null; then
  TOOL="$(mktemp -d)/appimagetool"
  curl -fsSL -o "$TOOL" https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
  chmod +x "$TOOL"
fi
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$TOOL" --no-appstream "$APPDIR" "$OUT/FigRust-$VERSION-x86_64.AppImage"
echo "built $OUT/FigRust-$VERSION-x86_64.AppImage"
