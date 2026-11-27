#!/usr/bin/env bash
# Installs the system libraries GPUI needs on Debian/Ubuntu. CI uses this too.
set -euo pipefail
SUDO=""
[[ "$(id -u)" -ne 0 ]] && SUDO="sudo"
$SUDO apt-get update
$SUDO apt-get install -y cmake clang pkg-config libwayland-dev libxkbcommon-dev \
  libxkbcommon-x11-dev libx11-xcb-dev libxcb1-dev libvulkan-dev libfontconfig-dev \
  libasound2-dev libssl-dev libdrm-dev libgbm-dev
