#!/bin/sh
# zcuscode installer.
#
#   curl -fsSL https://<your-domain>/install.sh | sh
#
# Local test without hosting anything (archive next to this script):
#   ZCUSCODE_BASE=./dist sh install.sh
#
# Overrides:
#   ZCUSCODE_BASE   where the archive lives (release host or any local directory)
#   ZCUSCODE_DIR    install directory (default: ~/.local/bin, or ~/bin on Windows)
set -eu

BASE="${ZCUSCODE_BASE:-https://github.com/zcus0/zcuscode/releases/latest/download}"

os="$(uname -s)"
arch="$(uname -m)"
case "$arch" in
  x86_64|amd64) arch="x86_64" ;;
  arm64|aarch64) arch="aarch64" ;;
  *) echo "unsupported arch: $arch" >&2; exit 1 ;;
esac

case "$os" in
  MINGW*|MSYS*|CYGWIN*|Windows_NT)
    [ "$arch" = "x86_64" ] || { echo "windows builds are x86_64 only" >&2; exit 1; }
    target="x86_64-pc-windows-msvc"; bin="zcuscode.exe"
    DIR="${ZCUSCODE_DIR:-$HOME/bin}"
    ;;
  Darwin)
    target="$arch-apple-darwin"; bin="zcuscode"
    DIR="${ZCUSCODE_DIR:-$HOME/.local/bin}"
    ;;
  Linux)
    [ "$arch" = "x86_64" ] || { echo "linux builds are x86_64 only" >&2; exit 1; }
    target="x86_64-unknown-linux-gnu"; bin="zcuscode"
    DIR="${ZCUSCODE_DIR:-$HOME/.local/bin}"
    ;;
  *)
    echo "unsupported OS: $os" >&2; exit 1
    ;;
esac

archive="zcuscode-$target.tar.gz"
url="$BASE/$archive"

echo "downloading $url"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

if [ -f "$BASE/$archive" ]; then
  cp "$BASE/$archive" "$tmp/$archive"   # local directory instead of a URL
elif command -v curl >/dev/null 2>&1; then
  curl -fsSL "$url" -o "$tmp/$archive"
else
  wget -qO "$tmp/$archive" "$url"
fi

tar -xzf "$tmp/$archive" -C "$tmp"
mkdir -p "$DIR"
rm -f "$DIR/$bin"
mv "$tmp/$bin" "$DIR/$bin"
chmod +x "$DIR/$bin"

echo "installed $DIR/$bin"
case ":$PATH:" in
  *":$DIR:"*) ;;
  *) echo "add to PATH:  export PATH=\"$DIR:\$PATH\"" ;;
esac

echo
echo "next:"
echo "  zcuscode --models                 # see providers"
echo "  export ANTHROPIC_API_KEY=sk-...   # or ZCUSCODE_OPENROUTER_API_KEY, ..."
echo "  zcuscode                          # start"
