#!/usr/bin/env bash
# Install kde35-rs Wayland session desktop entry, xdg-desktop-portal config,
# and (when built) the kde35-compositor binary.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

PREFIX="/usr"
DESTDIR=""
DRY_RUN=0
INSTALL_DEPS=0

usage() {
    cat <<'EOF'
Usage: install-session.sh [OPTIONS]

Options:
  --prefix <dir>    Installation prefix (default: /usr)
  --destdir <dir>   Staging root directory (default: empty)
  --install-deps    Run check-arch-deps.sh --install before installing files
  --dry-run         Print install actions without modifying the filesystem
  -h, --help        Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --prefix)
            PREFIX="$2"
            shift 2
            ;;
        --destdir)
            DESTDIR="$2"
            shift 2
            ;;
        --install-deps)
            INSTALL_DEPS=1
            shift
            ;;
        --dry-run)
            DRY_RUN=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

DESKTOP_SRC="${REPO_ROOT}/packaging/kde35-rs.desktop"
PORTALS_SRC="${REPO_ROOT}/packaging/portals.conf"
BIN_SRC="${REPO_ROOT}/target/release/kde35-compositor"

if [[ ! -f "$DESKTOP_SRC" ]]; then
    echo "Error: missing ${DESKTOP_SRC}" >&2
    exit 1
fi
if [[ ! -f "$PORTALS_SRC" ]]; then
    echo "Error: missing ${PORTALS_SRC}" >&2
    exit 1
fi

if [[ "$INSTALL_DEPS" -eq 1 ]]; then
    "${SCRIPT_DIR}/check-arch-deps.sh" --install
fi

SESSIONS_DIR="${DESTDIR}${PREFIX}/share/wayland-sessions"
PORTALS_DIR="${DESTDIR}${PREFIX}/share/xdg-desktop-portal"
BIN_DIR="${DESTDIR}${PREFIX}/bin"

run_install() {
    local mode="$1"
    local src="$2"
    local dst="$3"

    if [[ "$DRY_RUN" -eq 1 ]]; then
        echo "[dry-run] install -Dm${mode} ${src} ${dst}"
    else
        install -Dm"${mode}" "${src}" "${dst}"
        echo "Installed ${dst}"
    fi
}

run_install 644 "${DESKTOP_SRC}" "${SESSIONS_DIR}/kde35-rs.desktop"
run_install 644 "${PORTALS_SRC}" "${PORTALS_DIR}/kde35-rs-portals.conf"

if [[ -x "${BIN_SRC}" ]]; then
    run_install 755 "${BIN_SRC}" "${BIN_DIR}/kde35-compositor"
else
    echo "Note: ${BIN_SRC} not found; skipping binary install."
    echo "Build it with: cargo build --release -p compositor --features drm-kms"
fi
