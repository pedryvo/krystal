#!/usr/bin/env bash
# Install krystal Wayland session desktop entry, xdg-desktop-portal config,
# themes, plugins, default config, application .desktop files, icon, and
# built workspace binaries.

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

DESKTOP_SRC="${REPO_ROOT}/packaging/krystal.desktop"
PORTALS_SRC="${REPO_ROOT}/packaging/portals.conf"
LOGO_SRC="${REPO_ROOT}/assets/krystal-logo.svg"
RELEASE_DIR="${REPO_ROOT}/target/release"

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
APPS_DIR="${DESTDIR}${PREFIX}/share/applications"
ICON_DST="${DESTDIR}${PREFIX}/share/icons/hicolor/scalable/apps/krystal.svg"
DATA_DIR="${DESTDIR}${PREFIX}/share/krystal"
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

run_copy_dir() {
    local src="$1"
    local dst="$2"

    if [[ "$DRY_RUN" -eq 1 ]]; then
        echo "[dry-run] install -dm755 ${dst} && cp -a ${src}/. ${dst}/"
    else
        install -dm755 "${dst}"
        cp -a "${src}/." "${dst}/"
        echo "Installed ${dst}/"
    fi
}

run_install 644 "${DESKTOP_SRC}" "${SESSIONS_DIR}/krystal.desktop"
run_install 644 "${PORTALS_SRC}" "${PORTALS_DIR}/krystal-portals.conf"

if [[ -f "${LOGO_SRC}" ]]; then
    run_install 644 "${LOGO_SRC}" "${ICON_DST}"
fi

for app_desktop in "${REPO_ROOT}/packaging/applications/"*.desktop; do
    if [[ -f "${app_desktop}" ]]; then
        run_install 644 "${app_desktop}" "${APPS_DIR}/$(basename "${app_desktop}")"
    fi
done

for theme_file in "${REPO_ROOT}/themes/"*.toml; do
    if [[ -f "${theme_file}" ]]; then
        run_install 644 "${theme_file}" "${DATA_DIR}/themes/$(basename "${theme_file}")"
    fi
done

if [[ -d "${REPO_ROOT}/plugins" ]]; then
    run_copy_dir "${REPO_ROOT}/plugins" "${DATA_DIR}/plugins"
fi

for cfg in bindings.toml bindings.conf rules.toml; do
    if [[ -f "${REPO_ROOT}/config/${cfg}" ]]; then
        run_install 644 "${REPO_ROOT}/config/${cfg}" "${DATA_DIR}/config/${cfg}"
    fi
done

BIN_MAPPINGS=(
    "compositor:krystal-compositor"
    "krystal-session:krystal-session"
    "krystal-cli:krystal-cli"
    "ai-hub:ai-hub"
    "shell-kicker:shell-kicker"
    "krate:krate"
    "kadenza:kadenza"
    "krystal-control:krystal-control"
    "krystal-audio:krystal-audio"
    "krystal-displays:krystal-displays"
    "krystal-apps:krystal-apps"
)

MISSING_BINS=0
for mapping in "${BIN_MAPPINGS[@]}"; do
    src_name="${mapping%%:*}"
    dst_name="${mapping##*:}"
    src_path="${RELEASE_DIR}/${src_name}"
    if [[ -x "${src_path}" ]]; then
        run_install 755 "${src_path}" "${BIN_DIR}/${dst_name}"
    elif [[ "$DRY_RUN" -eq 1 ]]; then
        echo "[dry-run] if built: install -Dm755 ${src_path} ${BIN_DIR}/${dst_name}"
    else
        MISSING_BINS=1
    fi
done

if [[ -x "${RELEASE_DIR}/krystal-cli" ]]; then
    if [[ "$DRY_RUN" -eq 1 ]]; then
        echo "[dry-run] ln -sf krystal-cli ${BIN_DIR}/krystal"
    else
        ln -sf krystal-cli "${BIN_DIR}/krystal"
        echo "Linked ${BIN_DIR}/krystal -> krystal-cli"
    fi
fi

if [[ "$MISSING_BINS" -eq 1 ]]; then
    echo "Note: some release binaries were not found in ${RELEASE_DIR}; build them with:"
    echo "  cargo build --release --workspace --exclude compositor"
    echo "  cargo build --release -p compositor --features drm-kms"
fi
