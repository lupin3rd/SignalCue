#!/bin/sh
# Build a self-contained AppImage.
#
# Usage: packaging/build-appimage.sh [output-directory]
# Requires: a release build already present in target/release/signalcue
#           and appimagetool available in PATH or via $APPIMAGETOOL.
set -eu

ROOT=$(dirname "$(readlink -f "$0")")/..
OUT=${1:-"$ROOT/dist"}
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)
APPIMAGETOOL=${APPIMAGETOOL:-appimagetool}

for bin in signalcue signalcued; do
    if [ ! -x "$ROOT/target/release/$bin" ]; then
        echo "errore: manca target/release/$bin (esegui: cargo build --release --workspace)" >&2
        exit 1
    fi
done

APPDIR=$(mktemp -d)
trap 'rm -rf "$APPDIR"' EXIT

mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/icons/hicolor/256x256/apps" "$APPDIR/usr/share/applications"
cp "$ROOT/target/release/signalcue" "$APPDIR/usr/bin/"
cp "$ROOT/target/release/signalcued" "$APPDIR/usr/bin/"
cp "$ROOT/packaging/signalcue.png" "$APPDIR/signalcue.png"
cp "$ROOT/packaging/signalcue.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/signalcue.png"
cp "$ROOT/packaging/signalcue.desktop" "$APPDIR/"
cp "$ROOT/packaging/signalcue.desktop" "$APPDIR/usr/share/applications/"
cp "$ROOT/packaging/AppRun" "$APPDIR/AppRun"
chmod +x "$APPDIR/AppRun"
# mktemp creates 0700 directories; appimagetool refuses unreadable paths.
chmod -R a+rX "$APPDIR"

mkdir -p "$OUT"
ARCH=x86_64 "$APPIMAGETOOL" --no-appstream "$APPDIR" "$OUT/SignalCue-${VERSION}-x86_64.AppImage"
echo "creato: $OUT/SignalCue-${VERSION}-x86_64.AppImage"
