#!/usr/bin/env bash
# Build Smart Clock in release mode and package it for CachyOS / Arch Linux in releases/.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

if ! command -v makepkg >/dev/null 2>&1; then
  echo "makepkg is not installed. Install base-devel first:" >&2
  echo "  sudo pacman -S --needed base-devel" >&2
  exit 1
fi

VERSION="$(sed -n 's/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' crates/app/Cargo.toml | head -n 1)"
if [[ -z "$VERSION" ]]; then
  echo "Could not determine version from crates/app/Cargo.toml" >&2
  exit 1
fi

echo "Building release binary ($VERSION)..."
cargo build --release --locked -p smart-clock

echo "Preparing Arch/CachyOS package assets..."
STAGE="$ROOT/target/arch-pkg"
rm -rf "$STAGE"
mkdir -p "$STAGE" "$ROOT/releases"

cp "$ROOT/target/release/smart-clock" "$STAGE/smart-clock"
cp "$ROOT/data/icons/smart-clock.svg" "$STAGE/smart-clock.svg"
sed 's|@BIN@|/usr/bin/smart-clock|g' "$ROOT/data/smart-clock.desktop.in" > "$STAGE/smart-clock.desktop"
sed "s|@VERSION@|$VERSION|g" "$ROOT/installer/PKGBUILD.in" > "$STAGE/PKGBUILD"

echo "Generating Arch/CachyOS package..."
(
  cd "$STAGE"
  PKGDEST="$ROOT/releases" PKGEXT='.pkg.tar.zst' makepkg -f
)

echo "Done. Generated package(s) in releases/:"
ls -lh "$ROOT/releases"/smart-clock-"$VERSION"-*.pkg.tar.zst
