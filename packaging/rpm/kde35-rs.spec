Name:           kde35-rs
Version:        %{?pkg_version}%{!?pkg_version:0.1.0}
Release:        1%{?dist}
Summary:        Classic KDE 3.5 desktop experience reimagined from scratch in Rust + Wayland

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
Classic KDE 3.5 desktop experience reimagined from scratch in Rust + Wayland.
Built with Smithay, cosmic-text, resvg, and tiny-skia, featuring native 4K/HiDPI
vector rendering, declarative plugins, MCP AI Hub, kde35-audio, and kde35-displays.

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
install -dm755 %{buildroot}%{_datadir}/kde35-rs/themes
install -dm755 %{buildroot}%{_datadir}/kde35-rs/plugins

# Core binaries
install -Dm755 %{_sourcedir}/payload/binaries/compositor %{buildroot}%{_bindir}/kde35-compositor
for bin in shell-kicker krate kadenza ai-hub kde35-cli kde35-session; do
    install -Dm755 "%{_sourcedir}/payload/binaries/${bin}" "%{buildroot}%{_bindir}/${bin}"
done
ln -s kde35-cli %{buildroot}%{_bindir}/kde35

# Optional / Phase 10-14 binaries
for extra_bin in kde35-audio kde35-displays kde35-apps kde35-control; do
    if [ -f "%{_sourcedir}/payload/binaries/${extra_bin}" ]; then
        install -Dm755 "%{_sourcedir}/payload/binaries/${extra_bin}" "%{buildroot}%{_bindir}/${extra_bin}"
    fi
done

# Wayland session, xdg-desktop-portal config, .desktop entries & icon
install -Dm644 %{_sourcedir}/payload/packaging/kde35-rs.desktop %{buildroot}%{_datadir}/wayland-sessions/kde35-rs.desktop
install -Dm644 %{_sourcedir}/payload/packaging/portals.conf %{buildroot}%{_datadir}/xdg-desktop-portal/kde35-rs-portals.conf
install -Dm644 %{_sourcedir}/payload/packaging/applications/*.desktop %{buildroot}%{_datadir}/applications/
install -Dm644 %{_sourcedir}/payload/assets/krystal-logo.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/krystal.svg

# Themes, built-in plugins & default keybindings/rules config
install -Dm644 %{_sourcedir}/payload/themes/*.toml %{buildroot}%{_datadir}/kde35-rs/themes/
cp -a %{_sourcedir}/payload/plugins/. %{buildroot}%{_datadir}/kde35-rs/plugins/
install -dm755 %{buildroot}%{_datadir}/kde35-rs/config
for cfg in bindings.toml bindings.conf rules.toml; do
    if [ -f "%{_sourcedir}/payload/config/${cfg}" ]; then
        install -Dm644 "%{_sourcedir}/payload/config/${cfg}" "%{buildroot}%{_datadir}/kde35-rs/config/${cfg}"
    fi
done

# Build dynamic file manifest so optional Phase 10-12 binaries are included when present
: > %{_builddir}/kde35-rs.files
for f in %{buildroot}%{_bindir}/*; do
    echo "%{_bindir}/$(basename "$f")" >> %{_builddir}/kde35-rs.files
done

%files -f %{_builddir}/kde35-rs.files
%license %{_sourcedir}/payload/LICENSE
%{_datadir}/wayland-sessions/kde35-rs.desktop
%{_datadir}/xdg-desktop-portal/kde35-rs-portals.conf
%{_datadir}/applications/*.desktop
%{_datadir}/icons/hicolor/scalable/apps/krystal.svg
%{_datadir}/kde35-rs/

%changelog
* Tue Dec 29 2026 pedryvo <https://github.com/pedryvo/krystal> - 0.1.0-1
- Initial multi-distro RPM package for kde35-rs
