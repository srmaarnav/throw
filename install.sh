#!/bin/sh
set -eu

REPOSITORY="${THROW_REPOSITORY:-${1:-}}"
if [ -z "$REPOSITORY" ]; then
    echo "Set THROW_REPOSITORY=OWNER/REPO or pass OWNER/REPO as the first argument." >&2
    exit 2
fi

OS=$(uname -s)
ARCH=$(uname -m)
case "$OS" in
    Linux) PLATFORM=linux ;;
    Darwin) PLATFORM=darwin ;;
    *) echo "Unsupported operating system: $OS" >&2; exit 1 ;;
esac
case "$ARCH" in
    x86_64|amd64) CPU=amd64 ;;
    arm64|aarch64) CPU=arm64 ;;
    *) echo "Unsupported architecture: $ARCH" >&2; exit 1 ;;
esac

ASSET="throw-$PLATFORM-$CPU"
BASE="https://github.com/$REPOSITORY/releases/latest/download"
DEST_DIR="${THROW_INSTALL_DIR:-$HOME/.local/bin}"
DEST="$DEST_DIR/throw"
mkdir -p "$DEST_DIR"
TMP="$DEST_DIR/.throw-download-$$"
SUMS="$DEST_DIR/.throw-checksums-$$"
trap 'rm -f "$TMP" "$SUMS"' EXIT HUP INT TERM

echo "Downloading Throw for $PLATFORM/$CPU..."
curl -fsSL "$BASE/$ASSET" -o "$TMP"
curl -fsSL "$BASE/checksums.txt" -o "$SUMS"
EXPECTED=$(awk -v asset="$ASSET" '{name=$2; sub(/^\*/, "", name); if (name == asset) {print tolower($1); exit}}' "$SUMS")
if [ -z "$EXPECTED" ]; then
    echo "checksums.txt does not contain $ASSET" >&2
    exit 1
fi
if command -v sha256sum >/dev/null 2>&1; then
    ACTUAL=$(sha256sum "$TMP" | awk '{print tolower($1)}')
elif command -v shasum >/dev/null 2>&1; then
    ACTUAL=$(shasum -a 256 "$TMP" | awk '{print tolower($1)}')
else
    echo "Install sha256sum or shasum to verify the downloaded binary." >&2
    exit 1
fi
if [ "$ACTUAL" != "$EXPECTED" ]; then
    echo "Checksum verification failed; Throw was not installed." >&2
    exit 1
fi

chmod 755 "$TMP"
mv -f "$TMP" "$DEST"
echo "Installed Throw to $DEST"
case ":$PATH:" in
    *":$DEST_DIR:"*) ;;
    *) echo "Add $DEST_DIR to PATH to run 'throw' from any directory." ;;
esac
