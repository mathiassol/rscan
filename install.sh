#!/bin/sh
# rscan installer for Linux and macOS
#   curl -fsSL https://raw.githubusercontent.com/mathiassol/rscan/main/install.sh | sh
#
# Installs the latest release to ~/.local/bin (override with RSCAN_INSTALL_DIR).
# Falls back to `cargo install` when no prebuilt binary is available.
set -eu

REPO="mathiassol/rscan"
DIR="${RSCAN_INSTALL_DIR:-$HOME/.local/bin}"

say() { printf '  %s\n' "$*"; }
die() { printf '  error: %s\n' "$*" >&2; exit 1; }

os="$(uname -s)"
arch="$(uname -m)"
case "$arch" in
  x86_64 | amd64) arch="x86_64" ;;
  arm64 | aarch64) arch="aarch64" ;;
  *) arch="unsupported" ;;
esac
case "$os" in
  Linux) target="$arch-unknown-linux-musl" ;;
  Darwin) target="$arch-apple-darwin" ;;
  *) die "unsupported OS: $os (on Windows use install.ps1)" ;;
esac

fetch() {
  if command -v curl >/dev/null 2>&1; then curl -fsSL "$1" -o "$2"
  elif command -v wget >/dev/null 2>&1; then wget -q "$1" -O "$2"
  else die "need curl or wget"; fi
}

printf '\n'
say "Installing rscan ($target)"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT INT TERM
asset="rscan-$target.tar.gz"
url="${RSCAN_BASE_URL:-https://github.com/$REPO/releases/latest/download}/$asset"

if [ "$arch" != "unsupported" ] && fetch "$url" "$tmp/$asset" 2>/dev/null; then
  if fetch "$url.sha256" "$tmp/$asset.sha256" 2>/dev/null; then
    expected="$(cut -d' ' -f1 < "$tmp/$asset.sha256")"
    if command -v sha256sum >/dev/null 2>&1; then actual="$(sha256sum "$tmp/$asset" | cut -d' ' -f1)"
    else actual="$(shasum -a 256 "$tmp/$asset" | cut -d' ' -f1)"; fi
    [ "$expected" = "$actual" ] || die "checksum mismatch for $asset"
    say "Checksum verified"
  fi
  tar -xzf "$tmp/$asset" -C "$tmp"
  mkdir -p "$DIR"
  install -m 755 "$tmp/rscan" "$DIR/rscan" 2>/dev/null || { cp "$tmp/rscan" "$DIR/rscan" && chmod 755 "$DIR/rscan"; }
  # macOS: binaries downloaded by curl aren't quarantined, but clear it just in case.
  if [ "$os" = "Darwin" ]; then xattr -d com.apple.quarantine "$DIR/rscan" 2>/dev/null || true; fi
elif command -v cargo >/dev/null 2>&1; then
  say "No prebuilt binary found - building from source with cargo (takes a few minutes)..."
  cargo install --git "https://github.com/$REPO" --locked
  say "Installed to ~/.cargo/bin"
  exit 0
else
  die "no prebuilt binary for $target and cargo is not installed (get it at https://rustup.rs)"
fi

say "Installed $("$DIR/rscan" --version) to $DIR"
case ":$PATH:" in
  *":$DIR:"*) ;;
  *)
    say ""
    say "$DIR is not on your PATH. Add this to your shell profile:"
    say "  export PATH=\"$DIR:\$PATH\""
    ;;
esac
printf '\n'
say "Try:  rscan            (dashboard)"
say "      rscan projects   (list all your projects)"
say "      rscan clean -n   (preview what can be freed)"
printf '\n'
