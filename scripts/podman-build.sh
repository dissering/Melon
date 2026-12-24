#!/usr/bin/env bash
# Build melon-core locally in a Fedora 45 Podman container.
# No GitHub Actions, no sudo: dependencies are installed inside the
# container, sources come from this checkout (mounted at /src).
#
# Usage: scripts/podman-build.sh [build-dir]   (default: build-local)
set -euo pipefail

cd "$(dirname "$0")/.."
BUILD_DIR="${1:-build-local}"

podman run --rm \
  -v "$PWD:/src:Z" \
  -e BUILD_DIR="$BUILD_DIR" \
  -w /src fedora:45 bash -euo pipefail -c '
    dnf -y -q install cmake ninja-build gcc-c++ git pkgconf-pkg-config lld \
      SDL3-devel SDL3_ttf-devel vulkan-loader-devel vulkan-headers \
      libplacebo-devel capstone-devel libyaml-devel minizip-devel \
      utf8proc-devel nlohmann-json-devel gtk4-devel libadwaita-devel \
      webkitgtk6.0-devel libsecret-devel libpng-devel zlib-devel \
      libcurl-devel openssl-devel elfutils-libelf-devel fontconfig-devel \
      mesa-libGL-devel mesa-libEGL-devel
    git config --global --add safe.directory /src
    git submodule update --init --recursive --depth 1
    cmake -S . -B "$BUILD_DIR" -G Ninja -DCMAKE_BUILD_TYPE=Release
    cmake --build "$BUILD_DIR" --parallel 4
    echo "Built: $BUILD_DIR/melon-core"
  '
