#!/bin/sh
# Build and install Inglorious for the current user (the udev rule needs sudo).
#   ./packaging/install.sh             install
#   ./packaging/install.sh --uninstall remove
set -eu
cd "$(dirname "$0")"
bin="$HOME/.local/bin"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
desktop="$data/applications/inglorious.desktop"
icon="$data/icons/hicolor/scalable/apps/inglorious.svg"
rule=/etc/udev/rules.d/70-inglorious.rules

if [ "${1:-}" = --uninstall ]; then
    [ -x "$bin/inglorious" ] && "$bin/inglorious" --autostart off
    rm -f "$bin/inglorious" "$bin/gdpi" "$desktop" "$icon"
    [ -e "$rule" ] && sudo rm "$rule"
    exit 0
fi

# From a source checkout: build first. From a release archive: the binaries are right here.
if [ -f ../Cargo.toml ]; then
    PATH="$PATH:$HOME/.cargo/bin"
    cargo build --release --locked --manifest-path ../Cargo.toml
    built=../target/release
else
    built=.
fi
install -Dm755 "$built/inglorious" "$bin/inglorious"
install -Dm755 "$built/gdpi" "$bin/gdpi"
install -Dm644 inglorious.svg "$icon"
mkdir -p "$(dirname "$desktop")"
sed "s|@BIN@|$bin|" inglorious.desktop > "$desktop"
# A stale icon cache would hide the new icon; bumping the theme folder makes desktops rescan it.
touch "$data/icons/hicolor"
command -v kbuildsycoca6 >/dev/null && kbuildsycoca6 >/dev/null 2>&1 || true

if ! cmp -s 70-inglorious.rules "$rule"; then
    echo "Installing the udev rule (needs sudo)..."
    sudo install -Dm644 70-inglorious.rules "$rule"
    sudo udevadm control --reload
    sudo udevadm trigger --subsystem-match=hidraw
fi
echo "Done. Start Inglorious from your app menu."
