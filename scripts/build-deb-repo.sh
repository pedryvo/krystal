#!/usr/bin/env bash
# Build kde35-rs Debian/Ubuntu package (.deb) via dpkg-deb and generate APT
# repository metadata (Packages, Packages.gz, Release).

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

BINARIES_DIR="${REPO_ROOT}/target/release"
OUTPUT_DIR="${REPO_ROOT}/apt-repo"
PKG_VERSION=""
HOST_ARCH="$(uname -m)"
DEB_ARCH=""
DRY_RUN=0

usage() {
    cat <<'EOF'
Usage: build-deb-repo.sh [OPTIONS]

Build a Debian/Ubuntu .deb package from compiled binaries via `dpkg-deb --build`
and generate APT repository metadata (`Packages`, `Packages.gz`, `Release`) via
`dpkg-scanpackages` and `apt-ftparchive`.

Options:
  --binaries-dir <dir>  Directory containing compiled release binaries
                        (default: <repo>/target/release)
  --output-dir <dir>    Output directory for .deb and APT metadata
                        (default: <repo>/apt-repo)
  --version <ver>       Package version (default: parsed from Cargo.toml)
  --arch <arch>         Debian architecture (default: mapped from uname -m)
  --dry-run             Print build/metadata steps without modifying files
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
            DEB_ARCH="$2"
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

if [[ -z "$DEB_ARCH" ]]; then
    case "$HOST_ARCH" in
        x86_64) DEB_ARCH="amd64" ;;
        aarch64|arm64) DEB_ARCH="arm64" ;;
        *) DEB_ARCH="$HOST_ARCH" ;;
    esac
fi

PKG_NAME="kde35-rs"
DEB_FILENAME="${PKG_NAME}_${PKG_VERSION}_${DEB_ARCH}.deb"
CONTROL_IN="${REPO_ROOT}/packaging/debian/control.in"
POSTINST_SRC="${REPO_ROOT}/packaging/debian/postinst"

CORE_BINS=(
    "compositor:kde35-compositor"
    "shell-kicker:shell-kicker"
    "krate:krate"
    "kadenza:kadenza"
    "ai-hub:ai-hub"
    "kde35-cli:kde35-cli"
    "kde35-session:kde35-session"
)
OPTIONAL_BINS=(
    "kde35-audio"
    "kde35-displays"
    "kde35-apps"
    "kde35-control"
)

if [[ "$DRY_RUN" -eq 1 ]]; then
    echo "[dry-run] Debian/Ubuntu .deb & APT repo plan:"
    echo "[dry-run]   binaries-dir : ${BINARIES_DIR}"
    echo "[dry-run]   output-dir   : ${OUTPUT_DIR}"
    echo "[dry-run]   package      : ${DEB_FILENAME}"
    echo "[dry-run]   control.in   : ${CONTROL_IN} (VERSION=${PKG_VERSION}, ARCH=${DEB_ARCH})"
    echo "[dry-run]   postinst     : ${POSTINST_SRC}"
    for mapping in "${CORE_BINS[@]}"; do
        src="${mapping%%:*}"
        dst="${mapping##*:}"
        echo "[dry-run]   install -Dm755 ${BINARIES_DIR}/${src} -> /usr/bin/${dst}"
    done
    for opt_bin in "${OPTIONAL_BINS[@]}"; do
        echo "[dry-run]   if present: install -Dm755 ${BINARIES_DIR}/${opt_bin} -> /usr/bin/${opt_bin}"
    done
    echo "[dry-run]   dpkg-deb --build --root-owner-group <staging> ${OUTPUT_DIR}/${DEB_FILENAME}"
    echo "[dry-run]   dpkg-scanpackages --multiversion . /dev/null > ${OUTPUT_DIR}/Packages"
    echo "[dry-run]   gzip -kf ${OUTPUT_DIR}/Packages"
    echo "[dry-run]   apt-ftparchive release . > ${OUTPUT_DIR}/Release"
    exit 0
fi

for cmd in dpkg-deb dpkg-scanpackages gzip; do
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

install -dm755 "${STAGE_DIR}/DEBIAN"
sed -e "s/@VERSION@/${PKG_VERSION}/g" \
    -e "s/@ARCH@/${DEB_ARCH}/g" \
    "${CONTROL_IN}" > "${STAGE_DIR}/DEBIAN/control"
install -Dm755 "${POSTINST_SRC}" "${STAGE_DIR}/DEBIAN/postinst"

for mapping in "${CORE_BINS[@]}"; do
    src="${mapping%%:*}"
    dst="${mapping##*:}"
    install -Dm755 "${BINARIES_DIR}/${src}" "${STAGE_DIR}/usr/bin/${dst}"
done
ln -s kde35-cli "${STAGE_DIR}/usr/bin/kde35"

for opt_bin in "${OPTIONAL_BINS[@]}"; do
    if [[ -f "${BINARIES_DIR}/${opt_bin}" ]]; then
        install -Dm755 "${BINARIES_DIR}/${opt_bin}" "${STAGE_DIR}/usr/bin/${opt_bin}"
    fi
done

install -Dm644 "${REPO_ROOT}/packaging/kde35-rs.desktop" \
    "${STAGE_DIR}/usr/share/wayland-sessions/kde35-rs.desktop"
install -Dm644 "${REPO_ROOT}/packaging/portals.conf" \
    "${STAGE_DIR}/usr/share/xdg-desktop-portal/kde35-rs-portals.conf"
install -dm755 "${STAGE_DIR}/usr/share/applications"
install -Dm644 "${REPO_ROOT}/packaging/applications/"*.desktop \
    "${STAGE_DIR}/usr/share/applications/"
install -Dm644 "${REPO_ROOT}/assets/krystal-logo.svg" \
    "${STAGE_DIR}/usr/share/icons/hicolor/scalable/apps/krystal.svg"
install -dm755 "${STAGE_DIR}/usr/share/kde35-rs/themes"
install -Dm644 "${REPO_ROOT}/themes/"*.toml "${STAGE_DIR}/usr/share/kde35-rs/themes/"
install -dm755 "${STAGE_DIR}/usr/share/kde35-rs/plugins"
cp -a "${REPO_ROOT}/plugins/." "${STAGE_DIR}/usr/share/kde35-rs/plugins/"
install -dm755 "${STAGE_DIR}/usr/share/kde35-rs/config"
for cfg in bindings.toml bindings.conf rules.toml; do
    if [[ -f "${REPO_ROOT}/config/${cfg}" ]]; then
        install -Dm644 "${REPO_ROOT}/config/${cfg}" "${STAGE_DIR}/usr/share/kde35-rs/config/${cfg}"
    fi
done
install -Dm644 "${REPO_ROOT}/LICENSE" \
    "${STAGE_DIR}/usr/share/doc/${PKG_NAME}/copyright"

mkdir -p "${OUTPUT_DIR}"
dpkg-deb --build --root-owner-group "${STAGE_DIR}" "${OUTPUT_DIR}/${DEB_FILENAME}"

(
    cd "${OUTPUT_DIR}"
    dpkg-scanpackages --multiversion . /dev/null > Packages
    gzip -kf Packages
    if command -v apt-ftparchive >/dev/null 2>&1; then
        apt-ftparchive release . > Release
    else
        echo "Origin: kde35-rs" > Release
        echo "Label: kde35-rs" >> Release
        echo "Architectures: ${DEB_ARCH}" >> Release
    fi
)

echo "Built APT repo in ${OUTPUT_DIR} (${DEB_FILENAME})"
