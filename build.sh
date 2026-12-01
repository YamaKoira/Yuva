#!/usr/bin/env bash
# Builds Yuva (images only, no libmpv needed). Use build-video.sh for video.
# Extra arguments go straight to cargo, e.g. ./build.sh --locked
set -euo pipefail

cd "$(dirname "$(readlink -f "$0")")"

# Read the version from Cargo.toml so the banner never goes stale.
VER=$(grep -m1 '^version' Cargo.toml | cut -d '"' -f 2)

echo "========================================"
echo "            Yuva ${VER}"
echo "========================================"
echo

if ! command -v cargo >/dev/null 2>&1; then
    echo "ERROR: Cargo was not found." >&2
    echo "Install Rust: sudo pacman -S rust   (or use https://rustup.rs/)" >&2
    exit 1
fi

if ! command -v cc >/dev/null 2>&1; then
    echo "ERROR: No C compiler/linker was found." >&2
    echo "Install one: sudo pacman -S base-devel" >&2
    exit 1
fi

echo "Building release version..."
echo

if ! cargo build --release "$@"; then
    echo
    echo "BUILD FAILED." >&2
    exit 1
fi

echo
echo "BUILD SUCCESSFUL"
echo "Output: $PWD/target/release/yuva"
echo "Install it with: release/install.sh"
