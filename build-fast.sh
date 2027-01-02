#!/usr/bin/env bash
# Builds Yuva with the fast profile: thin LTO, much quicker to build than
# build.sh's full release (fat LTO), and nearly as quick to run.
# Video playback needs libmpv; see libmpv/README.txt.
# Extra arguments go straight to cargo, e.g. ./build.sh --locked
set -euo pipefail

cd "$(dirname "$(readlink -f "$0")")"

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

# The linker needs libmpv.so. On Arch the "mpv" package provides it. Other
# distros ship it separately (Debian/Ubuntu: libmpv-dev, Fedora: mpv-devel).
have_libmpv() {
    if command -v pkg-config >/dev/null 2>&1 && pkg-config --exists mpv; then
        return 0
    fi
    if command -v ldconfig >/dev/null 2>&1 && ldconfig -p 2>/dev/null | grep -q 'libmpv\.so'; then
        return 0
    fi
    return 1
}

if ! have_libmpv; then
    echo "ERROR: libmpv was not found." >&2
    echo "Install it: sudo pacman -S mpv" >&2
    echo "See libmpv/README.txt for other distributions." >&2
    exit 1
fi

# The first build has no Yut in Cargo.lock yet: cargo fetches it then by itself.
if grep -q '^name = "yut"$' Cargo.lock 2>/dev/null; then
    echo "Getting the latest Yut..."
    if ! cargo update -p yut; then
        echo "NOTE: Could not update Yut (offline?), building with the one in Cargo.lock."
    fi
    echo
fi

echo "Building (fast profile: thin LTO, quicker to build)..."
echo

if ! cargo build --profile fast "$@"; then
    echo
    echo "BUILD FAILED." >&2
    exit 1
fi

echo
echo "BUILD SUCCESSFUL"
echo "Output: $PWD/target/fast/yuva"
# release/ always holds whichever build was made last, ready for release/install.sh.
if install -m755 "target/fast/yuva" release/yuva; then
    echo "It was copied to release/ too."
else
    echo "WARNING: it could not be copied to release/." >&2
fi
echo "libmpv is linked dynamically; there is nothing to copy next to it."
echo "Install it with: bash release/install.sh"
