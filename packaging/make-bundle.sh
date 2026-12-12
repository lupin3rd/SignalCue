#!/bin/sh
# Costruisce il pacchetto portabile tar.gz (binari + presets + installer).
#
# Uso: packaging/make-bundle.sh [output-directory]
# Prerequisito: cargo build --release --workspace
set -eu

ROOT=$(dirname "$(readlink -f "$0")")/..
OUT=${1:-"$ROOT/dist"}
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)
NAME="signalcue-${VERSION}-linux-x86_64"

for bin in signalcue signalcued; do
    [ -x "$ROOT/target/release/$bin" ] || {
        echo "errore: manca target/release/$bin (esegui: cargo build --release --workspace)" >&2
        exit 1
    }
done

STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
PKG="$STAGE/$NAME"

mkdir -p "$PKG/bin" \
         "$PKG/share/applications" \
         "$PKG/share/icons/hicolor/256x256/apps" \
         "$PKG/share/doc/signalcue" \
         "$PKG/presets" \
         "$PKG/config"

cp "$ROOT/target/release/signalcue" "$ROOT/target/release/signalcued" "$PKG/bin/"
cp "$ROOT/packaging/signalcue.desktop" "$PKG/share/applications/"
cp "$ROOT/packaging/signalcue.png" "$PKG/share/icons/hicolor/256x256/apps/"
cp "$ROOT/LICENSE" "$ROOT/README.md" "$PKG/share/doc/signalcue/"
cp "$ROOT/presets/"*.toml "$PKG/presets/"
cp "$ROOT/packaging/install.sh" "$PKG/install.sh"
cp "$ROOT/packaging/BUNDLE-README.md" "$PKG/LEGGIMI.md"

# Configurazione della macchina di origine, se esiste: comoda in migrazione.
SRC_CFG=${XDG_CONFIG_HOME:-$HOME/.config}/signalcue/config.toml
if [ -f "$SRC_CFG" ]; then
    cp "$SRC_CFG" "$PKG/config/config.toml"
else
    cp "$ROOT/presets/osc-mixer.toml" "$PKG/config/config.toml"
fi

chmod 0755 "$PKG/install.sh" "$PKG/bin/signalcue" "$PKG/bin/signalcued"

# Checksum dei binari, verificabili prima dell'installazione.
( cd "$PKG" && sha256sum bin/signalcue bin/signalcued > SHA256SUMS )

mkdir -p "$OUT"
tar -C "$STAGE" -czf "$OUT/$NAME.tar.gz" "$NAME"
( cd "$OUT" && sha256sum "$NAME.tar.gz" > "$NAME.tar.gz.sha256" )
echo "creato: $OUT/$NAME.tar.gz"
echo "        $OUT/$NAME.tar.gz.sha256"
