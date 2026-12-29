#!/usr/bin/env bash
# Build krystal Arch Linux package (.pkg.tar.zst) and pacman repository database
# (krystal.db.tar.zst) using repo-add.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

BINARIES_DIR="${REPO_ROOT}/target/release"
OUTPUT_DIR="${REPO_ROOT}/arch-repo"
PKG_VERSION=""
PKG_REL="1"
PKG_ARCH="$(uname -m)"
DRY_RUN=0

usage() {
    cat <<'EOF'
Usage: build-arch-repo.sh [OPTIONS]

Build an Arch Linux .pkg.tar.zst package from compiled binaries and generate
a pacman repository index via `repo-add krystal.db.tar.zst`.

Options:
  --binaries-dir <dir>  Directory containing compiled release binaries
                        (default: <repo>/target/release)
  --output-dir <dir>    Output directory for .pkg.tar.zst and pacman db
                        (default: <repo>/arch-repo)
  --version <ver>       Package version (default: parsed from Cargo.toml)
  --arch <arch>         Target architecture (default: uname -m)
  --dry-run             Print build/repo-add steps without modifying files
  -h, --help            Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --binaries-dir)
            BINARIES_DIR="$2"
            shift 2
            ;;
        --output-dir)
            OUTPUT_DIR="$2"
            shift 2
            ;;
        --version)
            PKG_VERSION="$2"
            shift 2
            ;;
        --arch)
            PKG_ARCH="$2"
            shift 2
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

if [[ -z "$PKG_VERSION" ]]; then
    PKG_VERSION="$(sed -nE 's/^version = "([^"]+)"/\1/p' "${REPO_ROOT}/Cargo.toml" | head -n1)"
    PKG_VERSION="${PKG_VERSION:-0.1.0}"
fi
# Arch pkgver forbids '-'; use '_' so pacman accepts pre-releases cleanly.
PKG_VERSION="${PKG_VERSION//-/_}"
# Ensure OUTPUT_DIR is absolute since tar runs inside STAGE_DIR.
if [[ "$OUTPUT_DIR" != /* ]]; then
    OUTPUT_DIR="${PWD}/${OUTPUT_DIR}"
fi

PKG_NAME="krystal"
PKG_FILENAME="${PKG_NAME}-${PKG_VERSION}-${PKG_REL}-${PKG_ARCH}.pkg.tar.zst"
DB_FILENAME="krystal.db.tar.zst"

CORE_BINS=(
    "compositor:krystal-compositor"
    "shell-kicker:shell-kicker"
    "krate:krate"
    "kadenza:kadenza"
    "ai-hub:ai-hub"
    "krystal-cli:krystal-cli"
    "krystal-session:krystal-session"
)
OPTIONAL_BINS=(
    "krystal-audio"
    "krystal-displays"
    "krystal-apps"
    "krystal-control"
)

if [[ "$DRY_RUN" -eq 1 ]]; then
    echo "[dry-run] Arch Linux package & pacman repo plan:"
    echo "[dry-run]   binaries-dir : ${BINARIES_DIR}"
    echo "[dry-run]   output-dir   : ${OUTPUT_DIR}"
    echo "[dry-run]   package      : ${PKG_FILENAME}"
    echo "[dry-run]   pacman db    : ${OUTPUT_DIR}/${DB_FILENAME}"
    for mapping in "${CORE_BINS[@]}"; do
        src="${mapping%%:*}"
        dst="${mapping##*:}"
        echo "[dry-run]   install -Dm755 ${BINARIES_DIR}/${src} -> /usr/bin/${dst}"
    done
    for opt_bin in "${OPTIONAL_BINS[@]}"; do
        echo "[dry-run]   if present: install -Dm755 ${BINARIES_DIR}/${opt_bin} -> /usr/bin/${opt_bin}"
    done
    echo "[dry-run]   tar --zstd -cf ${OUTPUT_DIR}/${PKG_FILENAME} .PKGINFO usr/"
    echo "[dry-run]   repo-add ${OUTPUT_DIR}/${DB_FILENAME} ${OUTPUT_DIR}/${PKG_FILENAME}"
    exit 0
fi

for cmd in tar zstd repo-add; do
    if ! command -v "$cmd" >/dev/null 2>&1; then
        echo "Error: required tool '${cmd}' not found in PATH." >&2
        exit 1
    fi
done

for mapping in "${CORE_BINS[@]}"; do
    src="${mapping%%:*}"
    if [[ ! -f "${BINARIES_DIR}/${src}" ]]; then
        echo "Error: missing required binary: ${BINARIES_DIR}/${src}" >&2
        exit 1
    fi
done

STAGE_DIR="$(mktemp -d)"
trap 'rm -rf "${STAGE_DIR}"' EXIT

for mapping in "${CORE_BINS[@]}"; do
    src="${mapping%%:*}"
    dst="${mapping##*:}"
    install -Dm755 "${BINARIES_DIR}/${src}" "${STAGE_DIR}/usr/bin/${dst}"
done
ln -s krystal-cli "${STAGE_DIR}/usr/bin/krystal"

for opt_bin in "${OPTIONAL_BINS[@]}"; do
    if [[ -f "${BINARIES_DIR}/${opt_bin}" ]]; then
        install -Dm755 "${BINARIES_DIR}/${opt_bin}" "${STAGE_DIR}/usr/bin/${opt_bin}"
    fi
done

install -Dm644 "${REPO_ROOT}/packaging/krystal.desktop" \
    "${STAGE_DIR}/usr/share/wayland-sessions/krystal.desktop"
install -Dm644 "${REPO_ROOT}/packaging/portals.conf" \
    "${STAGE_DIR}/usr/share/xdg-desktop-portal/krystal-portals.conf"
install -dm755 "${STAGE_DIR}/usr/share/applications"
install -Dm644 "${REPO_ROOT}/packaging/applications/"*.desktop \
    "${STAGE_DIR}/usr/share/applications/"
install -Dm644 "${REPO_ROOT}/assets/krystal-logo.svg" \
    "${STAGE_DIR}/usr/share/icons/hicolor/scalable/apps/krystal.svg"
install -dm755 "${STAGE_DIR}/usr/share/krystal/themes"
install -Dm644 "${REPO_ROOT}/themes/"*.toml "${STAGE_DIR}/usr/share/krystal/themes/"
install -dm755 "${STAGE_DIR}/usr/share/krystal/assets/icons/krystal"
install -Dm644 "${REPO_ROOT}/assets/manifest.json" "${STAGE_DIR}/usr/share/krystal/assets/manifest.json"
cp -a "${REPO_ROOT}/assets/icons/krystal/." "${STAGE_DIR}/usr/share/krystal/assets/icons/krystal/"
install -dm755 "${STAGE_DIR}/usr/share/icons/Krystal"
cp -a "${REPO_ROOT}/assets/icons/krystal/." "${STAGE_DIR}/usr/share/icons/Krystal/"
if [[ -d "${REPO_ROOT}/assets/wallpapers" ]]; then
  install -dm755 "${STAGE_DIR}/usr/share/krystal/wallpapers"
  cp -a "${REPO_ROOT}/assets/wallpapers/." "${STAGE_DIR}/usr/share/krystal/wallpapers/"
fi
install -dm755 "${STAGE_DIR}/usr/share/krystal/plugins"
cp -a "${REPO_ROOT}/plugins/." "${STAGE_DIR}/usr/share/krystal/plugins/"
install -dm755 "${STAGE_DIR}/usr/share/krystal/config"
for cfg in bindings.toml bindings.conf rules.toml; do
    if [[ -f "${REPO_ROOT}/config/${cfg}" ]]; then
        install -Dm644 "${REPO_ROOT}/config/${cfg}" "${STAGE_DIR}/usr/share/krystal/config/${cfg}"
    fi
done
install -Dm644 "${REPO_ROOT}/LICENSE" \
    "${STAGE_DIR}/usr/share/licenses/${PKG_NAME}/LICENSE"

INSTALLED_SIZE="$(du -sb "${STAGE_DIR}" | awk '{print $1}')"
BUILD_DATE="$(date +%s)"

cat > "${STAGE_DIR}/.PKGINFO" <<EOF
pkgname = ${PKG_NAME}
pkgbase = ${PKG_NAME}
pkgver = ${PKG_VERSION}-${PKG_REL}
pkgdesc = Classic Krystal desktop experience reimagined from scratch in Rust + Wayland
url = https://github.com/pedryvo/krystal
builddate = ${BUILD_DATE}
packager = pedryvo <https://github.com/pedryvo/krystal>
size = ${INSTALLED_SIZE}
arch = ${PKG_ARCH}
license = GPL-3.0-only
depend = wayland
depend = libxkbcommon
depend = pixman
depend = mesa
depend = libinput
depend = seatd
depend = systemd-libs
depend = libdrm
depend = alsa-lib
depend = dbus
depend = fontconfig
depend = xorg-xwayland
depend = xdg-desktop-portal
depend = xdg-desktop-portal-wlr
EOF

mkdir -p "${OUTPUT_DIR}"
PKG_PATH="${OUTPUT_DIR}/${PKG_FILENAME}"

(
    cd "${STAGE_DIR}"
    tar --sort=name --owner=0 --group=0 --numeric-owner -cf - .PKGINFO usr | zstd -q -T0 -o "${PKG_PATH}"
)

repo-add "${OUTPUT_DIR}/${DB_FILENAME}" "${PKG_PATH}"
echo "Built Arch repo in ${OUTPUT_DIR} (${PKG_FILENAME})"
