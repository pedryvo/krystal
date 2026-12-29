Name:           krystal
Version:        %{?pkg_version}%{!?pkg_version:0.1.0}
Release:        1%{?dist}
Summary:        Classic Krystal desktop experience reimagined from scratch in Rust + Wayland

License:        GPL-3.0-only
URL:            https://github.com/pedryvo/krystal

Requires:       wayland-libs
Requires:       libxkbcommon
Requires:       pixman
Requires:       mesa-libEGL
Requires:       mesa-libGLES
Requires:       mesa-libgbm
Requires:       libinput
Requires:       libseat
Requires:       systemd-libs
Requires:       libdrm
Requires:       alsa-lib
Requires:       dbus-libs
Requires:       fontconfig
Requires:       xorg-x11-server-Xwayland
Requires:       xdg-desktop-portal
Requires:       xdg-desktop-portal-wlr

Recommends:     grim
Recommends:     slurp
Recommends:     wl-clipboard
Recommends:     pipewire
Recommends:     wireplumber
Recommends:     python3

%description
Classic Krystal desktop experience reimagined from scratch in Rust + Wayland.
Built with Smithay, cosmic-text, resvg, and tiny-skia, featuring native 4K/HiDPI
vector rendering, declarative plugins, MCP AI Hub, krystal-audio, and krystal-displays.

%prep
# Sources are staged by scripts/build-rpm-repo.sh in %{_sourcedir}/payload

%build
# Pre-built release binaries are provided in %{_sourcedir}/payload/binaries

%install
rm -rf %{buildroot}
install -dm755 %{buildroot}%{_bindir}
install -dm755 %{buildroot}%{_datadir}/wayland-sessions
install -dm755 %{buildroot}%{_datadir}/xdg-desktop-portal
install -dm755 %{buildroot}%{_datadir}/applications
install -dm755 %{buildroot}%{_datadir}/krystal/themes
install -dm755 %{buildroot}%{_datadir}/krystal/plugins

# Core binaries
install -Dm755 %{_sourcedir}/payload/binaries/compositor %{buildroot}%{_bindir}/krystal-compositor
for bin in shell-kicker krate kadenza ai-hub krystal-cli krystal-session; do
    install -Dm755 "%{_sourcedir}/payload/binaries/${bin}" "%{buildroot}%{_bindir}/${bin}"
done
ln -s krystal-cli %{buildroot}%{_bindir}/krystal

# Optional / Phase 10-14 binaries
for extra_bin in krystal-audio krystal-displays krystal-apps krystal-control; do
    if [ -f "%{_sourcedir}/payload/binaries/${extra_bin}" ]; then
        install -Dm755 "%{_sourcedir}/payload/binaries/${extra_bin}" "%{buildroot}%{_bindir}/${extra_bin}"
    fi
done

# Wayland session, xdg-desktop-portal config, .desktop entries & icon
install -Dm644 %{_sourcedir}/payload/packaging/krystal.desktop %{buildroot}%{_datadir}/wayland-sessions/krystal.desktop
install -Dm644 %{_sourcedir}/payload/packaging/portals.conf %{buildroot}%{_datadir}/xdg-desktop-portal/krystal-portals.conf
install -Dm644 %{_sourcedir}/payload/packaging/applications/*.desktop %{buildroot}%{_datadir}/applications/
install -Dm644 %{_sourcedir}/payload/assets/krystal-logo.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/krystal.svg
install -dm755 %{buildroot}%{_datadir}/krystal/assets/icons/krystal
install -Dm644 %{_sourcedir}/payload/assets/manifest.json %{buildroot}%{_datadir}/krystal/assets/manifest.json
cp -a %{_sourcedir}/payload/assets/icons/krystal/. %{buildroot}%{_datadir}/krystal/assets/icons/krystal/
install -dm755 %{buildroot}%{_datadir}/icons/Krystal
cp -a %{_sourcedir}/payload/assets/icons/krystal/. %{buildroot}%{_datadir}/icons/Krystal/
if [ -d %{_sourcedir}/payload/assets/wallpapers ]; then
    install -dm755 %{buildroot}%{_datadir}/krystal/wallpapers
    cp -a %{_sourcedir}/payload/assets/wallpapers/. %{buildroot}%{_datadir}/krystal/wallpapers/
fi

# Themes, built-in plugins & default keybindings/rules config
install -Dm644 %{_sourcedir}/payload/themes/*.toml %{buildroot}%{_datadir}/krystal/themes/
cp -a %{_sourcedir}/payload/plugins/. %{buildroot}%{_datadir}/krystal/plugins/
install -dm755 %{buildroot}%{_datadir}/krystal/config
for cfg in bindings.toml bindings.conf rules.toml; do
    if [ -f "%{_sourcedir}/payload/config/${cfg}" ]; then
        install -Dm644 "%{_sourcedir}/payload/config/${cfg}" "%{buildroot}%{_datadir}/krystal/config/${cfg}"
    fi
done
install -Dm644 %{_sourcedir}/payload/LICENSE %{buildroot}%{_datadir}/licenses/%{name}/LICENSE

# Build dynamic file manifest so optional Phase 10-12 binaries are included when present
: > %{_builddir}/krystal.files
for f in %{buildroot}%{_bindir}/*; do
    echo "%{_bindir}/$(basename "$f")" >> %{_builddir}/krystal.files
done

%files -f %{_builddir}/krystal.files
%license %{_datadir}/licenses/%{name}/LICENSE
%{_datadir}/wayland-sessions/krystal.desktop
%{_datadir}/xdg-desktop-portal/krystal-portals.conf
%{_datadir}/applications/*.desktop
%{_datadir}/icons/hicolor/scalable/apps/krystal.svg
%{_datadir}/icons/Krystal/
%{_datadir}/krystal/

%changelog
* Tue Dec 29 2026 pedryvo <https://github.com/pedryvo/krystal> - 0.1.0-1
- Initial multi-distro RPM package for krystal
