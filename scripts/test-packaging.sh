#!/usr/bin/env bash
# Validate shell syntax (bash -n) for all packaging scripts, PKGBUILDs, and
# Debian maintainer scripts, and verify --dry-run across all 3 repo builders.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

echo "==> Checking bash -n syntax on scripts, PKGBUILDs, and postinst..."
SYNTAX_TARGETS=(
    "scripts/build-arch-repo.sh"
    "scripts/build-deb-repo.sh"
    "scripts/build-rpm-repo.sh"
    "scripts/test-packaging.sh"
    "scripts/check-arch-deps.sh"
    "scripts/install-session.sh"
    "packaging/PKGBUILD"
    "packaging/arch/PKGBUILD"
    "packaging/debian/postinst"
)

for rel_path in "${SYNTAX_TARGETS[@]}"; do
    full_path="${REPO_ROOT}/${rel_path}"
    if [[ ! -f "$full_path" ]]; then
        echo "Error: missing file ${rel_path}" >&2
        exit 1
    fi
    bash -n "$full_path"
    echo "  OK: bash -n ${rel_path}"
done

echo "==> Verifying packaging/PKGBUILD and packaging/arch/PKGBUILD are in sync..."
diff -u "${REPO_ROOT}/packaging/PKGBUILD" "${REPO_ROOT}/packaging/arch/PKGBUILD"
echo "  OK: PKGBUILD files match"

echo "==> Verifying required packaging templates and workflow files exist..."
REQUIRED_FILES=(
    "packaging/debian/control.in"
    "packaging/debian/postinst"
    "packaging/rpm/kde35-rs.spec"
    ".github/workflows/release-repos.yml"
)
for rel_path in "${REQUIRED_FILES[@]}"; do
    if [[ ! -s "${REPO_ROOT}/${rel_path}" ]]; then
        echo "Error: missing or empty file ${rel_path}" >&2
        exit 1
    fi
    echo "  OK: ${rel_path}"
done

echo "==> Verifying executable permissions on repo builder scripts..."
for script in scripts/build-arch-repo.sh scripts/build-deb-repo.sh scripts/build-rpm-repo.sh scripts/test-packaging.sh; do
    if [[ ! -x "${REPO_ROOT}/${script}" ]]; then
        echo "Error: ${script} is not executable" >&2
        exit 1
    fi
    echo "  OK: +x ${script}"
done

MOCK_BIN_DIR="$(mktemp -d)"
trap 'rm -rf "${MOCK_BIN_DIR}"' EXIT

for bin in compositor shell-kicker app-files app-amarok ai-hub kde35-cli kde35-session kde35-audio kde35-displays kde35-apps kde35-control dictation-superwhisper volume-mixer; do
    printf '#!/bin/sh\nexit 0\n' > "${MOCK_BIN_DIR}/${bin}"
    chmod +x "${MOCK_BIN_DIR}/${bin}"
done

echo "==> Running --dry-run on build-arch-repo.sh..."
"${REPO_ROOT}/scripts/build-arch-repo.sh" --dry-run --binaries-dir "${MOCK_BIN_DIR}"

echo "==> Running --dry-run on build-deb-repo.sh..."
"${REPO_ROOT}/scripts/build-deb-repo.sh" --dry-run --binaries-dir "${MOCK_BIN_DIR}"

echo "==> Running --dry-run on build-rpm-repo.sh..."
"${REPO_ROOT}/scripts/build-rpm-repo.sh" --dry-run --binaries-dir "${MOCK_BIN_DIR}"

echo "All packaging checks passed!"
