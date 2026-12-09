#!/usr/bin/env bash
# Build Smart Clock in release mode and package it as an RPM in releases/.
set -euo pipefail

cd "$(dirname "$0")/.."

if ! command -v cargo-generate-rpm >/dev/null 2>&1; then
  echo "cargo-generate-rpm is not installed. Install it with:" >&2
  echo "  cargo install cargo-generate-rpm" >&2
  exit 1
fi

echo "Building release binary..."
cargo build --release -p smart-clock

echo "Preparing RPM assets..."
mkdir -p target/rpm-assets releases
sed 's|@BIN@|/usr/bin/smart-clock|g' data/smart-clock.desktop.in > target/rpm-assets/smart-clock.desktop

echo "Generating RPM package..."
cargo generate-rpm -p crates/app -o releases/

echo "Done. Generated RPM(s) in releases/:"
ls -lh releases/*.rpm
