# Changelog

All notable changes to **Krystal** (`kde35-rs`) are documented in this file.

## [0.1.0] - 2026-12-29

### Added
- **Compositor (`compositor`):** Clean-room Smithay Wayland + Xwayland compositor with Server-Side Decorations (SSD), fractional HiDPI scaling, hybrid stacking + tiling, Dual Kawase Blur, DRM/KMS + `libinput` + `seatd` support, `ext-session-lock-v1`, multi-monitor virtual desktops with 5 switch animations, scratchpad, `rules.toml` window rules, and Compiz-style wobbly windows & window effects (`compositor.effects.set`).
- **Theme Engine (`theme-engine`):** 4 hot-reloadable themes (`plastik`, `liquid-glass`, `aqua-fruit-2000`, `frutiger-aero`) with WCAG AA contrast tokens, `cosmic-text` + `resvg`/`tiny-skia` vector rendering, spring motion, and external app/terminal syncing.
- **Desktop Shell (`shell-kicker`):** `wlr-layer-shell` panel, K-Menu, Power User menu, taskbar, SNI system tray, and `org.freedesktop.Notifications` toast daemon.
- **Built-in Apps:**
  - **Krate (`krate`):** 2-pane Crystal SVG file manager with async operations, Freedesktop trash, and mandatory AI diff confirmation modal.
  - **Kadenza (`kadenza`):** 3-pane music player with SQLite FTS5 search, `lofty` metadata/cover art, `rodio` playback, and MPRIS2.
  - **Krystal Audio & EQ (`kde35-audio`):** PipeWire mixer and 10-band graphic equalizer.
  - **Krystal Displays (`kde35-displays`):** HyprMon-style 2D monitor arrangement and HiDPI/VRR configurator.
  - **Krystal Control Center (`kde35-control`):** Unified KDE 3.5-style settings hub.
  - **Mini-Apps (`kde35-apps`):** 7 utilities (`calc`, `notes`, `shot`, `view`, `sysmon`, `colors`, `timer`) and 3 classic games (`mines`, `blocks`, `memory`).
- **AI Hub & Voice (`ai-hub`):** Native MCP server, KRunner AI (`Alt+F2` / `Super+Space`), clipboard daemon, Superwhisper dictation (`Super+D`), and 13 sandboxed declarative plugins (`plugin-host`).
- **CLI & Packaging (`kde35-cli`, `packaging/`, `scripts/`):** `kde35` CLI, `kde35-session` supervisor, `kde35 doctor`, and automated Arch (`pacman`), Debian/Ubuntu (`apt`), and Fedora/RHEL (`dnf`) repository builders.
