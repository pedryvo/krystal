#!/usr/bin/env bash
# Check (and optionally install) Arch Linux / Omarchy build & runtime
# dependencies for the kde35-rs DRM/KMS Wayland compositor.

set -euo pipefail

QUIET=0
INSTALL=0

usage() {
    cat <<'EOF'
Usage: check-arch-deps.sh [OPTIONS]

Options:
  -q, --quiet     Only print missing dependencies and errors
  -i, --install   Install missing Arch packages via `sudo pacman -S --needed`
  -h, --help      Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        -q|--quiet)
            QUIET=1
            shift
            ;;
        -i|--install)
            INSTALL=1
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

# Arch package -> check specification ("cmd:<bin>" or "pkg:<pkg-config-name>")
declare -A PKG_CHECKS=(
    ["clang"]="cmd:clang"
    ["mold"]="cmd:mold"
    ["pkgconf"]="cmd:pkg-config"
    ["seatd"]="pkg:libseat"
    ["libinput"]="pkg:libinput"
    ["systemd-libs"]="pkg:libudev"
    ["libdrm"]="pkg:libdrm"
    ["mesa"]="pkg:gbm"
    ["wayland"]="pkg:wayland-server"
    ["libxkbcommon"]="pkg:xkbcommon"
    ["pixman"]="pkg:pixman-1"
    ["xdg-desktop-portal"]="cmd:xdg-desktop-portal"
    ["xdg-desktop-portal-wlr"]="pkg_or_file:/usr/lib/xdg-desktop-portal-wlr"
    ["wf-recorder"]="cmd:wf-recorder"
)

ORDERED_PKGS=(
    clang
    mold
    pkgconf
    seatd
    libinput
    systemd-libs
    libdrm
    mesa
    wayland
    libxkbcommon
    pixman
    xdg-desktop-portal
    xdg-desktop-portal-wlr
    wf-recorder
)

is_installed() {
    local pkg="$1"
    local spec="${PKG_CHECKS[$pkg]}"

    if command -v pacman >/dev/null 2>&1; then
        if pacman -Qq "$pkg" >/dev/null 2>&1; then
            return 0
        fi
    fi

    case "$spec" in
        cmd:*)
            command -v "${spec#cmd:}" >/dev/null 2>&1
            ;;
        pkg:*)
            command -v pkg-config >/dev/null 2>&1 && pkg-config --exists "${spec#pkg:}" >/dev/null 2>&1
            ;;
        pkg_or_file:*)
            [[ -e "${spec#pkg_or_file:}" ]]
            ;;
        *)
            return 1
            ;;
    esac
}

MISSING=()
for pkg in "${ORDERED_PKGS[@]}"; do
    if is_installed "$pkg"; then
        if [[ "$QUIET" -eq 0 ]]; then
            printf '  [OK]      %s\n' "$pkg"
        fi
    else
        printf '  [MISSING] %s\n' "$pkg"
        MISSING+=("$pkg")
    fi
done

if [[ "${#MISSING[@]}" -eq 0 ]]; then
    if [[ "$QUIET" -eq 0 ]]; then
        echo "All kde35-rs Arch/Omarchy dependencies are installed."
    fi
    exit 0
fi

echo ""
echo "Missing packages (${#MISSING[@]}): ${MISSING[*]}"
echo "Install with:"
echo "  sudo pacman -S --needed ${MISSING[*]}"

if [[ "$INSTALL" -eq 1 ]]; then
    if ! command -v pacman >/dev/null 2>&1; then
        echo "Error: pacman not found; cannot auto-install on non-Arch hosts." >&2
        exit 1
    fi
    sudo pacman -S --needed "${MISSING[@]}"
    exit 0
fi

exit 1
