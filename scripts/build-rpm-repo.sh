#!/usr/bin/env bash
# Build krystal RPM package via rpmbuild and generate DNF/YUM repository
# metadata (repodata/) via createrepo_c.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

BINARIES_DIR="${REPO_ROOT}/target/release"
OUTPUT_DIR="${REPO_ROOT}/rpm-repo"
PKG_VERSION=""
RPM_ARCH="$(uname -m)"
DRY_RUN=0

usage() {
    cat <<'EOF'
Usage: build-rpm-repo.sh [OPTIONS]

Build a Fedora/RHEL .rpm package from compiled binaries via `rpmbuild` and
generate DNF repository metadata (`repodata/`) via `createrepo_c`.

Options:
  --binaries-dir <dir>  Directory containing compiled release binaries
                        (default: <repo>/target/release)
  --output-dir <dir>    Output directory for .rpm and repodata/
                        (default: <repo>/rpm-repo)
  --version <ver>       Package version (default: parsed from Cargo.toml)
  --arch <arch>         Target RPM architecture (default: uname -m)
  --dry-run             Print build/createrepo_c steps without modifying files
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
            RPM_ARCH="$2"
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
# RPM forbids '-' in Version; use '~' so pre-releases sort before final releases.
PKG_VERSION="$(printf '%s' "$PKG_VERSION" | tr '-' '~')"

SPEC_FILE="${REPO_ROOT}/packaging/rpm/krystal.spec"
CORE_BINS=(
    "compositor"
    "shell-kicker"
    "krate"
    "kadenza"
    "ai-hub"
    "krystal-cli"
    "krystal-session"
)
OPTIONAL_BINS=(
    "krystal-audio"
    "krystal-displays"
    "krystal-apps"
    "krystal-control"
)

if [[ "$DRY_RUN" -eq 1 ]]; then
    echo "[dry-run] Fedora/RHEL .rpm & DNF repo plan:"
    echo "[dry-run]   binaries-dir : ${BINARIES_DIR}"
    echo "[dry-run]   output-dir   : ${OUTPUT_DIR}"
    echo "[dry-run]   spec         : ${SPEC_FILE}"
    echo "[dry-run]   version/arch : ${PKG_VERSION} / ${RPM_ARCH}"
    for bin in "${CORE_BINS[@]}"; do
        echo "[dry-run]   stage binary : ${BINARIES_DIR}/${bin}"
    done
    for opt_bin in "${OPTIONAL_BINS[@]}"; do
        echo "[dry-run]   if present   : ${BINARIES_DIR}/${opt_bin}"
    done
    echo "[dry-run]   rpmbuild -bb --target ${RPM_ARCH} --define '_topdir <topdir>' --define 'pkg_version ${PKG_VERSION}' ${SPEC_FILE}"
    echo "[dry-run]   createrepo_c ${OUTPUT_DIR}"
    exit 0
fi

for cmd in rpmbuild createrepo_c; do
    if ! command -v "$cmd" >/dev/null 2>&1; then
        echo "Error: required tool '${cmd}' not found in PATH." >&2
        exit 1
    fi
done

for bin in "${CORE_BINS[@]}"; do
    if [[ ! -f "${BINARIES_DIR}/${bin}" ]]; then
        echo "Error: missing required binary: ${BINARIES_DIR}/${bin}" >&2
        exit 1
    fi
done

TOPDIR="$(mktemp -d)"
trap 'rm -rf "${TOPDIR}"' EXIT

mkdir -p "${TOPDIR}"/{BUILD,RPMS,SOURCES,SPECS,SRPMS}
PAYLOAD_DIR="${TOPDIR}/SOURCES/payload"
mkdir -p "${PAYLOAD_DIR}/binaries" "${PAYLOAD_DIR}/packaging/applications" "${PAYLOAD_DIR}/assets" "${PAYLOAD_DIR}/themes" "${PAYLOAD_DIR}/plugins"

for bin in "${CORE_BINS[@]}"; do
    install -Dm755 "${BINARIES_DIR}/${bin}" "${PAYLOAD_DIR}/binaries/${bin}"
done

for opt_bin in "${OPTIONAL_BINS[@]}"; do
    if [[ -f "${BINARIES_DIR}/${opt_bin}" ]]; then
        install -Dm755 "${BINARIES_DIR}/${opt_bin}" "${PAYLOAD_DIR}/binaries/${opt_bin}"
    fi
done

cp "${REPO_ROOT}/packaging/krystal.desktop" "${PAYLOAD_DIR}/packaging/"
cp "${REPO_ROOT}/packaging/portals.conf" "${PAYLOAD_DIR}/packaging/"
cp "${REPO_ROOT}/packaging/applications/"*.desktop "${PAYLOAD_DIR}/packaging/applications/"
cp "${REPO_ROOT}/assets/krystal-logo.svg" "${PAYLOAD_DIR}/assets/"
cp "${REPO_ROOT}/assets/manifest.json" "${PAYLOAD_DIR}/assets/"
cp -a "${REPO_ROOT}/assets/icons" "${PAYLOAD_DIR}/assets/"
cp "${REPO_ROOT}/themes/"*.toml "${PAYLOAD_DIR}/themes/"
cp -a "${REPO_ROOT}/plugins/." "${PAYLOAD_DIR}/plugins/"
mkdir -p "${PAYLOAD_DIR}/config"
for cfg in bindings.toml bindings.conf rules.toml; do
    if [[ -f "${REPO_ROOT}/config/${cfg}" ]]; then
        cp "${REPO_ROOT}/config/${cfg}" "${PAYLOAD_DIR}/config/${cfg}"
    fi
done
cp "${REPO_ROOT}/LICENSE" "${PAYLOAD_DIR}/LICENSE"

rpmbuild -bb \
    --target "${RPM_ARCH}" \
    --define "_topdir ${TOPDIR}" \
    --define "pkg_version ${PKG_VERSION}" \
    "${SPEC_FILE}"

mkdir -p "${OUTPUT_DIR}/Packages"
find "${TOPDIR}/RPMS" -type f -name '*.rpm' -exec cp {} "${OUTPUT_DIR}/Packages/" \;
createrepo_c "${OUTPUT_DIR}"

echo "Built RPM repo in ${OUTPUT_DIR} (repodata/ created)"
