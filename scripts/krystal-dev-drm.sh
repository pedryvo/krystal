#!/usr/bin/env bash
# Launches the local dev build of Krystal on bare-metal DRM/KMS from the Omarchy greeter.
# Emergency exit back to the greeter: Ctrl+Alt+Backspace
# VT switch (TTY2/TTY3):              Ctrl+Alt+F2 .. Ctrl+Alt+F12
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

export PATH="$REPO_ROOT/target/debug:$HOME/.rustup/toolchains/stable-x86_64-unknown-linux-gnu/bin:$PATH"
export RUST_LOG="${RUST_LOG:-info}"
export ELECTRON_OZONE_PLATFORM_HINT="wayland"
export NIXOS_OZONE_WL="1"
export QT_QPA_PLATFORM="wayland;xcb"
export GDK_BACKEND="wayland,x11,*"
export MOZ_ENABLE_WAYLAND="1"

exec "$REPO_ROOT/target/debug/krystal-session" --backend drm
