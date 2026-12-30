#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-stable}"
export PATH="$HOME/.rustup/toolchains/stable-x86_64-unknown-linux-gnu/bin:$REPO_ROOT/target/debug:$PATH"
CHILD_DISPLAY="${KRYSTAL_CHILD_WAYLAND_DISPLAY:-wayland-0}"
PID_FILE="${XDG_RUNTIME_DIR:-/tmp}/krystal-dev-live.pid"
LOG_FILE="${XDG_STATE_HOME:-$HOME/.local/state}/krystal/logs/dev-live.log"

mkdir -p "$(dirname "$LOG_FILE")"

cmd="${1:-start}"

case "$cmd" in
  start)
    echo "[dev-live] Building workspace dev binaries (compositor+drm-kms, shell-kicker, ai-hub, krystal-cli, app-files, app-amarok, app-utils)..."
    cargo build --manifest-path "$REPO_ROOT/Cargo.toml" \
      -p compositor --features compositor/drm-kms
    cargo build --manifest-path "$REPO_ROOT/Cargo.toml" \
      -p shell-kicker -p ai-hub -p krystal-cli \
      -p app-files -p app-amarok -p app-utils
    echo "[dev-live] Launching nested Krystal session (--backend winit) using target/debug/..."
    KRYSTAL_CHILD_WAYLAND_DISPLAY="$CHILD_DISPLAY" \
      exec "$REPO_ROOT/target/debug/krystal-session" --backend winit
    ;;
  build-drm)
    echo "[dev-live] Building full bare-metal DRM/KMS dev suite into target/debug/..."
    cargo build --manifest-path "$REPO_ROOT/Cargo.toml" \
      -p compositor --features compositor/drm-kms
    cargo build --manifest-path "$REPO_ROOT/Cargo.toml" \
      -p shell-kicker -p ai-hub -p krystal-cli \
      -p app-files -p app-amarok -p app-utils
    echo "[dev-live] DRM build ready. Dry-run check:"
    "$REPO_ROOT/target/debug/krystal-session" --backend drm --dry-run
    ;;
  install-greeter-dev)
    chmod +x "$REPO_ROOT/scripts/krystal-dev-drm.sh"
    sudo tee /usr/share/wayland-sessions/krystal-dev-live.desktop >/dev/null <<EOF
[Desktop Entry]
Name=Krystal (Dev Live — DRM)
Comment=Local target/debug Krystal bare-metal DRM session (Ctrl+Alt+Backspace to exit)
Exec=$REPO_ROOT/scripts/krystal-dev-drm.sh
TryExec=$REPO_ROOT/target/debug/krystal-session
Type=Application
DesktopNames=KRYSTAL;krystal;wlroots
EOF
    echo "[dev-live] Installed /usr/share/wayland-sessions/krystal-dev-live.desktop"
    ;;
  uninstall-greeter-dev)
    sudo rm -f /usr/share/wayland-sessions/krystal-dev-live.desktop
    echo "[dev-live] Removed /usr/share/wayland-sessions/krystal-dev-live.desktop"
    ;;
  test-antigravity)
    echo "[dev-live] Launching Antigravity inside nested Krystal (WAYLAND_DISPLAY=$CHILD_DISPLAY)..."
    nohup env WAYLAND_DISPLAY="$CHILD_DISPLAY" ELECTRON_OZONE_PLATFORM_HINT=wayland NIXOS_OZONE_WL=1 \
      antigravity --ozone-platform=wayland >/dev/null 2>&1 &
    echo "[dev-live] Spawned Antigravity pid=$!"
    ;;
  start-bg)
    cargo build --manifest-path "$REPO_ROOT/Cargo.toml" \
      -p compositor -p shell-kicker -p ai-hub -p krystal-cli \
      -p app-files -p app-amarok -p app-utils
    nohup env KRYSTAL_CHILD_WAYLAND_DISPLAY="$CHILD_DISPLAY" \
      "$REPO_ROOT/target/debug/krystal-session" --backend winit \
      >"$LOG_FILE" 2>&1 &
    echo $! >"$PID_FILE"
    echo "[dev-live] Started pid=$(cat "$PID_FILE") log=$LOG_FILE"
    ;;
  reload)
    target="${2:-shell-kicker}"
    case "$target" in
      shell-kicker)
        pkg="shell-kicker"
        bin="shell-kicker"
        ;;
      krate|app-files)
        pkg="app-files"
        bin="krate"
        ;;
      kadenza|app-amarok)
        pkg="app-amarok"
        bin="kadenza"
        ;;
      krystal-control|app-utils)
        pkg="app-utils"
        bin="krystal-control"
        ;;
      *)
        echo "Usage: $0 reload {shell-kicker|krate|kadenza|krystal-control}" >&2
        exit 1
        ;;
    esac
    echo "[dev-live] Rebuilding $pkg ($bin)..."
    cargo build --manifest-path "$REPO_ROOT/Cargo.toml" -p "$pkg"
    pkill -x "$bin" || true
    sleep 0.2
    echo "[dev-live] Restarting $bin on WAYLAND_DISPLAY=$CHILD_DISPLAY..."
    nohup env WAYLAND_DISPLAY="$CHILD_DISPLAY" "$REPO_ROOT/target/debug/$bin" \
      >>"$LOG_FILE" 2>&1 &
    echo "[dev-live] Reloaded $bin pid=$!"
    ;;
  stop)
    if [[ -f "$PID_FILE" ]]; then
      kill "$(cat "$PID_FILE")" 2>/dev/null || true
      rm -f "$PID_FILE"
      echo "[dev-live] Stopped session."
    else
      pkill -f "target/debug/krystal-session" 2>/dev/null || true
      echo "[dev-live] Sent stop signal."
    fi
    ;;
  *)
    echo "Usage: $0 {start|start-bg|build-drm|reload <shell-kicker|krate|kadenza|krystal-control>|install-greeter-dev|uninstall-greeter-dev|test-antigravity|stop}" >&2
    exit 1
    ;;
esac
