#!/bin/sh
# SignalCue — installazione da pacchetto precompilato.
#
# Uso:
#   ./install.sh                  installa in ~/.local (nessun sudo)
#   ./install.sh --system         installa in /usr/local (serve sudo)
#   ./install.sh --prefix /opt/sc installa in /opt/sc
#   ./install.sh --uninstall      rimuove i file installati da questo pacchetto
#
# Opzioni:
#   --with-config   copia la configurazione di esempio in ~/.config/signalcue/
#                   solo se non ne esiste già una (non sovrascrive mai)
#   --no-desktop    non installa la voce di menu né l'icona
set -eu

HERE=$(cd -- "$(dirname -- "$0")" && pwd -P)

PREFIX=""
PREFIX_SET=0
SYSTEM=0
UNINSTALL=0
WITH_CONFIG=0
DESKTOP=1

die() { printf 'errore: %s\n' "$*" >&2; exit 1; }
info() { printf '%s\n' "$*" >&2; }

while [ $# -gt 0 ]; do
    case "$1" in
        --system) SYSTEM=1 ;;
        --user) SYSTEM=0 ;;
        --prefix) [ $# -ge 2 ] || die "--prefix richiede un percorso"; PREFIX=$2; PREFIX_SET=1; shift ;;
        --prefix=*) PREFIX=${1#*=}; PREFIX_SET=1 ;;
        --with-config) WITH_CONFIG=1 ;;
        --no-desktop) DESKTOP=0 ;;
        --uninstall) UNINSTALL=1 ;;
        -h|--help)
            sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *) die "opzione sconosciuta: $1" ;;
    esac
    shift
done

if [ "$PREFIX_SET" -eq 0 ]; then
    if [ "$SYSTEM" -eq 1 ]; then
        PREFIX=/usr/local
    else
        PREFIX=${XDG_DATA_HOME:-$HOME/.local}
    fi
fi
BINDIR="$PREFIX/bin"
APPDIR="$PREFIX/share/applications"
ICONDIR="$PREFIX/share/icons/hicolor/256x256/apps"
DOCDIR="$PREFIX/share/doc/signalcue"

SUDO=""
if [ "$SYSTEM" -eq 1 ] && [ "$(id -u)" -ne 0 ]; then
    command -v sudo >/dev/null 2>&1 || die "serve root (o sudo) per installare in $PREFIX"
    SUDO=sudo
fi

run() {
    if [ -n "$SUDO" ]; then sudo "$@"; else "$@"; fi
}

if [ "$UNINSTALL" -eq 1 ]; then
    info "rimuovo SignalCue da $PREFIX"
    run rm -f "$BINDIR/signalcue" "$BINDIR/signalcued"
    run rm -f "$APPDIR/signalcue.desktop" "$ICONDIR/signalcue.png"
    run rm -rf "$DOCDIR"
    info "fatto. La configurazione dell'utente non viene toccata:"
    info "  ~/.config/signalcue/  e  ~/.local/share/signalcue/"
    exit 0
fi

[ -x "$HERE/bin/signalcue" ] || die "pacchetto incompleto: manca bin/signalcue"
[ -x "$HERE/bin/signalcued" ] || die "pacchetto incompleto: manca bin/signalcued"

info "installo SignalCue in $PREFIX"
run mkdir -p "$BINDIR" "$DOCDIR"
run install -m 0755 "$HERE/bin/signalcue" "$BINDIR/signalcue"
run install -m 0755 "$HERE/bin/signalcued" "$BINDIR/signalcued"

if [ -d "$HERE/share/doc/signalcue" ]; then
    run cp -R "$HERE/share/doc/signalcue/." "$DOCDIR/"
fi
if [ -d "$HERE/presets" ]; then
    run mkdir -p "$DOCDIR/presets"
    run cp -R "$HERE/presets/." "$DOCDIR/presets/"
fi

if [ "$DESKTOP" -eq 1 ] && [ -f "$HERE/share/applications/signalcue.desktop" ]; then
    run mkdir -p "$APPDIR" "$ICONDIR"
    # Exec assoluto: le voci di menu non ereditano il PATH della shell.
    sed "s|^Exec=.*|Exec=$BINDIR/signalcue|" \
        "$HERE/share/applications/signalcue.desktop" > /tmp/signalcue.desktop.$$
    run install -m 0644 /tmp/signalcue.desktop.$$ "$APPDIR/signalcue.desktop"
    rm -f /tmp/signalcue.desktop.$$
    run install -m 0644 "$HERE/share/icons/hicolor/256x256/apps/signalcue.png" \
        "$ICONDIR/signalcue.png"
    if command -v update-desktop-database >/dev/null 2>&1; then
        run update-desktop-database "$APPDIR" >/dev/null 2>&1 || true
    fi
    if command -v gtk-update-icon-cache >/dev/null 2>&1; then
        run gtk-update-icon-cache -q -t "$PREFIX/share/icons/hicolor" >/dev/null 2>&1 || true
    fi
fi

if [ "$WITH_CONFIG" -eq 1 ] && [ -f "$HERE/config/config.toml" ]; then
    CFG=${XDG_CONFIG_HOME:-$HOME/.config}/signalcue
    if [ -f "$CFG/config.toml" ]; then
        info "configurazione già presente in $CFG/config.toml: non la tocco"
    else
        mkdir -p "$CFG"
        cp "$HERE/config/config.toml" "$CFG/config.toml"
        info "configurazione copiata in $CFG/config.toml"
    fi
fi

# Dipendenze runtime: ALSA serve sempre (porte MIDI), OpenGL/GTK solo alla GUI.
lib_missing() {
    local d
    for d in /lib /usr/lib /lib64 /usr/lib64 /usr/local/lib \
             /lib/*/ /usr/lib/*/ /usr/local/lib/*/; do
        [ -e "${d%/}/$1" ] && return 1
    done
    return 0
}
if lib_missing libasound.so.2; then
    info ""
    info "attenzione: libasound.so.2 non trovata."
    info "  Debian/Ubuntu/Devuan: sudo apt install libasound2"
    info "  Fedora:               sudo dnf install alsa-lib"
    info "  Arch:                 sudo pacman -S alsa-lib"
fi

info ""
info "installato:"
info "  $BINDIR/signalcue   interfaccia"
info "  $BINDIR/signalcued  daemon headless"
case ":$PATH:" in
    *":$BINDIR:"*) ;;
    *)
        info ""
        info "nota: $BINDIR non è nel PATH. Aggiungi alla shell:"
        info "  export PATH=\"$BINDIR:\$PATH\""
        ;;
esac
info ""
info "verifica:  $BINDIR/signalcue --version"
