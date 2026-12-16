#!/bin/sh
# Wrap the release archive in a self-extracting installer: make-run.sh ARCHIVE.tar.gz OUT.run
set -eu
cat > "$2" <<'HEADER'
#!/bin/sh
# Inglorious installer. Run with: sh <this file> [--uninstall]
set -eu
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
tail -n +9 "$0" | tar -xz -C "$tmp"
"$tmp/inglorious-linux-x64/install.sh" "$@"
exit
HEADER
cat "$1" >> "$2"
chmod +x "$2"
