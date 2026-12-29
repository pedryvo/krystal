<div align="center">

<img src="assets/krystal-logo.svg" alt="Krystal Desktop Logo" width="168" height="168">

# Krystal

**The tactile glass, 3D bevels, and joyful craft of the 2005–2008 desktop era — rebuilt from scratch in Rust + Wayland at razor-sharp 4K.**

*Native Fractional HiDPI • Frutiger Aero / Plastik / Liquid / Aqua • Animated Virtual Desktops • PipeWire 10-Band EQ • Superwhisper & MCP AI*

<p>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-2024_Edition-dea584?style=for-the-badge&logo=rust&logoColor=white" alt="Rust"></a>
  <a href="https://wayland.freedesktop.org/"><img src="https://img.shields.io/badge/Wayland-Smithay_0.4-ffbc00?style=for-the-badge&logo=wayland&logoColor=black" alt="Wayland"></a>
  <a href="https://www.gnu.org/licenses/gpl-3.0"><img src="https://img.shields.io/badge/License-GPLv3-blue?style=for-the-badge&logo=gnu&logoColor=white" alt="License: GPL v3"></a>
  <a href="https://github.com/pedryvo/krystal/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/pedryvo/krystal/ci.yml?branch=main&style=for-the-badge&logo=githubactions&logoColor=white&label=CI" alt="CI"></a>
  <img src="https://img.shields.io/badge/HiDPI-Vector_%2B_cosmic--text-00a8e8?style=for-the-badge" alt="HiDPI Native">
  <img src="https://img.shields.io/badge/AI-MCP_%2B_Superwhisper-7c3aed?style=for-the-badge" alt="AI Native">
  <img src="https://img.shields.io/badge/Phases_0--17-Complete-2ea44f?style=for-the-badge" alt="Status">
</p>

<p>
  <a href="#-1-minute-quick-start">Quick Start</a> •
  <a href="#-why-krystal">Why Krystal?</a> •
  <a href="#-themes--aero-materiality">Themes</a> •
  <a href="#-everything-built-in">Built-In Apps</a> •
  <a href="#-keybindings--customization">Keybindings</a> •
  <a href="#-ai-hub-voice--omarchy-cli">AI & Voice</a> •
  <a href="#-multi-distro-packages">Packages</a> •
  <a href="#-architecture">Architecture</a>
</p>

</div>

---

## 📦 Install from Package Repositories

When a release is tagged, GitHub Actions builds and publishes signed-ready package repositories for Arch Linux, Debian/Ubuntu, and Fedora to **GitHub Pages** (`https://pedryvo.github.io/krystal/`):

```bash
# Arch Linux (pacman)
echo -e "\n[krystal]\nSigLevel = Optional TrustAll\nServer = https://pedryvo.github.io/krystal/arch" | sudo tee -a /etc/pacman.conf
sudo pacman -Syu krystal

# Debian / Ubuntu (APT)
echo "deb [trusted=yes] https://pedryvo.github.io/krystal/apt ./" | sudo tee /etc/apt/sources.list.d/krystal.list
sudo apt update && sudo apt install krystal

# Fedora / RHEL (DNF)
sudo tee /etc/yum.repos.d/krystal.repo <<'EOF'
[krystal]
name=Krystal
baseurl=https://pedryvo.github.io/krystal/rpm
enabled=1
gpgcheck=0
EOF
sudo dnf install krystal
```

## ⚡ 1-Minute Quick Start

Try **Krystal** inside a nested Wayland window (`winit`) or install directly from our Arch, Debian/Ubuntu, or Fedora repositories:

```bash
git clone https://github.com/pedryvo/krystal.git
cd krystal

# Build all workspace crates, then launch a nested Krystal session (compositor + shell-kicker + ai-hub)
cargo build --workspace
cargo run -p kde35-cli --bin kde35-session -- --backend winit
```

> [!TIP]
> **On Arch / Omarchy?** Run `./scripts/check-arch-deps.sh --install` and `./scripts/install-session.sh` to register **Krystal** directly in SDDM (`/usr/share/wayland-sessions/kde35-rs.desktop`).

---

## ✨ Why Krystal?

Modern Linux desktops often force a choice between **minimalist tiling compositors** (great ergonomics, zero cohesive GUI polish) and **heavyweight C++ suites** carrying decades of legacy baggage. **Krystal** *(codename `kde35-rs`)* takes a clean-room approach in **Rust + Wayland (`Smithay`)**:

| | Legacy TDE / Classic DEs | Minimal Tiling WMs | **Krystal** |
| :--- | :--- | :--- | :--- |
| **Rendering** | Legacy C++ / stretched bitmaps | Minimal borders, external bars | **100% Vector (`resvg` + `tiny-skia`) & `cosmic-text` HiDPI** |
| **Aesthetics** | Dated on 4K/5K displays | Flat rectangles | **4 Hot-Reload Themes** (Plastik, Liquid, Aqua 2000, Frutiger Aero + Dual Kawase Blur) |
| **Multi-Monitor** | Basic X11/RandR | Manual config files | **HyprMon-style 2D GUI** + **Per-Desktop Window Groups** + **5 Switch Animations** |
| **Audio & Voice** | Basic volume slider | External `pavucontrol` | **PipeWire Mixer + 10-Band EQ** + **Superwhisper Dictation (`Super+D`)** |
| **AI & CLI** | None | DIY scripts | **Native MCP Server, KRunner AI (`Alt+F2`), Global Selection Actions & `kde35` CLI** |

> [!NOTE]
> **Zero Legacy C++ in Runtime:** Upstream TDE/KDE 3.5 repositories (`tdebase`, `tdeartwork`, `tdelibs`) are used strictly as **read-only** references in `reference/` for Crystal SVG assets and classic proportions.

---

## 🎨 Themes & Aero Materiality

Every window titlebar (SSD), panel, popup, notification toast, and mini-app is rendered procedurally in physical pixels using **`theme-engine`** (`themes/*.toml`) with **WCAG AA contrast verification**, **Flutter-inspired spring motion**, **cursor-tracking specular glow**, **double-rim glass bevels**, and **procedural SVG wallpapers**:

| Preset | Inspiration | Signature Visuals | Palette Swatches |
| :--- | :--- | :--- | :--- |
| **`plastik`** *(Default)* | KDE 3.5 (2005) | Crisp `1px` physical 3D bevels, subtle gradients, `2–3px` corners, right-aligned buttons, rigid pixel-grid font hinting | ![Steel Blue](https://img.shields.io/badge/-%23418EDC-418EDC?style=flat-square) ![Classic Silver](https://img.shields.io/badge/-%23EFEFEF-EFEFEF?style=flat-square) ![Active Slate](https://img.shields.io/badge/-%23678DB2-678DB2?style=flat-square) |
| **`liquid-glass`** | Mosfet Liquid (KDE 3) | Glossy gel buttons, translucent Kicker & menus, soft white top-edge specular highlight, light blur | ![Liquid Cyan](https://img.shields.io/badge/-%231C6BC4-1C6BC4?style=flat-square) ![Gel White](https://img.shields.io/badge/-%23EEF5FA-EEF5FA?style=flat-square) ![Deep Glass](https://img.shields.io/badge/-%231F4E78-1F4E78?style=flat-square) |
| **`aqua-fruit-2000`** | iMac G3 / OS X Jaguar–Panther | Translucent *Bondi Blue*, *Tangerine*, *Strawberry* & *Graphite* accents, specular pill buttons, pinstripes, left traffic-light buttons | ![Bondi Blue](https://img.shields.io/badge/-%2300728F-00728F?style=flat-square) ![Tangerine](https://img.shields.io/badge/-%23F28500-F28500?style=flat-square) ![Strawberry](https://img.shields.io/badge/-%23E63946-E63946?style=flat-square) ![Graphite](https://img.shields.io/badge/-%236C757D-6C757D?style=flat-square) |
| **`frutiger-aero`** | Aero Era (2006–2009) | High-translucency glass panels & titlebars powered by **Dual Kawase Blur** (GLSL), diagonal glass reflections, multi-layer shadows | ![Aero Sky](https://img.shields.io/badge/-%231673B2-1673B2?style=flat-square) ![Aurora Mint](https://img.shields.io/badge/-%2338BDF8-38BDF8?style=flat-square) ![Glass Mist](https://img.shields.io/badge/-%231B3B5A-1B3B5A?style=flat-square) |

Switching themes (`kde35 theme set frutiger-aero`) hot-reloads the compositor, shell, apps, and automatically syncs **Ghostty, Kitty, Alacritty, Foot, GTK 3/4, qt5ct/qt6ct/Kvantum**, and your **wallpaper** (pair with GPU-accelerated **Ghostty** or **Kitty** via `krystal-terminal.desktop`).

---

## 🧩 Everything Built-In (Zero Bloat)

### 🖥️ Compositor, Multi-Monitor & Virtual Desktops
- **Universal App Support:** Qt5/Qt6, GTK3/GTK4, Electron, SDL, Iced, egui, and on-demand `Xwayland`, wrapped in themed **Server-Side Decorations (SSD)** with `xdg-desktop-portal` support.
- **Hybrid Stacking + Tiling:** Classic floating windows by default; `Super+T` / `Super+Arrows` tiles workspaces while preserving SSD borders.
- **HyprMon-Style Display Manager (`kde35-displays`):** Drag-and-drop 2D monitor arrangement with magnetic edge snapping, resolution/Hz, fractional HiDPI scale (`1.0x`–`2.0x`), rotation, VRR, and persistent `~/.config/kde35/monitors.toml`.
- **Animated Multi-Monitor Virtual Desktops:** Each virtual desktop owns its own window group across all connected monitors, with **5 selectable switch animations** (`SlideHorizontal`, `CubeRotate`, `CrossFade`, `ZoomOutIn`, `Instant`) configurable in `kde35-displays` or `kde35 workspace anim <style>`.
- **Krystal Control Center (`kde35-control`):** Unified KDE 3.5-style (`KControl`) Settings & System Control Center with tree navigation across Appearance, Desktop, Displays, Audio & EQ, AI & Voice, Plugins, and System (`kde35 control [section]`).
- **Compiz-Style Wobbly Windows & Window Effects:** Spring-physics wobbly window dragging (`Wobbly`, `JellyBounce`, `None`), configurable stiffness presets (`Subtle`, `Classic Compiz`, `Super Jelly`), and open/close/minimize animations (`MagicLamp`, `ZoomFade`, `BurnDissolve`, `None`) — configurable live in `kde35-control` (`Desktops & Displays`) and applied via `compositor.effects.set` IPC.

### 🎵 Audio Mixer, 10-Band EQ & Kadenza
- **Kadenza (`kadenza` in `app-amarok`):** Classic 3-pane music player with SQLite FTS5 indexing (<20ms search), `lofty` metadata/cover art, `rodio` playback, MPRIS2, and AI context panels.
- **PipeWire Audio Mixer & 10-Band EQ (`kde35-audio`):** Integrated **Input (microphones)** and **Output (sinks)** selector, per-app streams, and a **10-band graphic equalizer** (`31Hz`–`16kHz`, `-12..=+12 dB`, 7 presets) writing native PipeWire `filter-chain` (`99-kde35-eq.conf`).

### 📁 Krate File Manager & 10 Curated Mini-Apps (`kde35-apps`)
- **Krate (`krate` in `app-files`):** 2-pane tree + Crystal SVG grid/list, tabs, async 1,000+ file queue, Freedesktop trash, drag-and-drop, and **mandatory diff confirmation modal** for AI batch actions.
- **10 Essential Mini-Apps & Classic Games** (all `.desktop`-registered in the K-Menu):

| Utilities (7) | Classic Micro-Games (3) |
| :--- | :--- |
| `calc` — Scientific & standard calculator | `mines` — Classic Minesweeper (9×9, 16×16, 30×16) |
| `notes` — Markdown sticky notes (`notes.md`) | `blocks` — 60 FPS falling-blocks Tetris |
| `shot` — KSnapshot-style capture GUI (`grim`/`slurp`) | `memory` — Crystal SVG vector memory game |
| `view` — Fast PNG/SVG image viewer | |
| `sysmon` — `/proc` CPU/RAM sparklines & process manager | |
| `colors` — RGB/HSL/Hex picker + WCAG contrast checker | |
| `timer` — Pomodoro countdown & lap stopwatch | |

---

## ⌨️ Keybindings & Customization

All compositor and shell shortcuts are **non-hardcoded** and user-customizable via **`~/.config/krystal/bindings.toml`** (auto-generated on first run by `kde35 init`) or Hyprland-style **`~/.config/krystal/bindings.conf`** (system defaults are also shipped in `/usr/share/kde35-rs/config/`).

| Shortcut | Action |
| :--- | :--- |
| `Super+Return` | Launch terminal (`ghostty` / `kitty` / `$TERMINAL`) |
| `Super+E` / `Super+C` | Open **Krate** file manager / **Krystal Control Center** |
| `Alt+F2` / `Super+Space` | Open **KRunner AI** command & MCP launcher |
| `Super+Alt+Space` | Open **Power User Menu** |
| `Super+D` | Toggle **Superwhisper** voice dictation |
| `Super+Q` / `Alt+F4` | Close active window (`killactive`) |
| `Super+T` / `Super+M` / `Super+F` | Toggle workspace tiling / fullscreen / floating |
| `Super+Arrows` / `Super+Shift+Arrows` | Focus / swap windows across tiling slots |
| `Alt+Tab` / `Alt+Shift+Tab` | Cycle next / previous in **Window Switcher** |
| `Super+1..8` / `Super+Shift+1..8` | Switch to / move window to Virtual Desktop `1..8` |
| `Super+L` | Lock session (`ext-session-lock-v1`) |
| `Print` / `Super+Shift+S` / `Shift+Print` | Area / full-screen screenshot (`kde35 shot`) |
| `XF86AudioRaiseVolume` / `LowerVolume` / `Mute` | Adjust master volume / mute |
| `XF86AudioPlay` / `Next` / `Prev` | Media playback controls (MPRIS2) |

Example `~/.config/krystal/bindings.conf` (Hyprland-style keybindings, see `config/bindings.conf`):
```ini
$mainMod = SUPER
$terminal = ghostty

bind = $mainMod, Return, exec, $terminal
bind = $mainMod, E, exec, krate
bind = $mainMod, Q, killactive
bind = $mainMod, M, fullscreen
bind = $mainMod, T, toggle_workspace_tiling
bind = $mainMod, F, togglefloating
bind = ALT, F2, krunner
bind = $mainMod, Space, krunner
bind = $mainMod ALT, Space, power_user_menu
```

Window rules are configured separately in `~/.config/krystal/rules.toml` (see `config/rules.toml`):
```toml
[[rule]]
app_id = "kde35-control"
floating = true
center = true
```

---

## 🤖 AI Hub, Voice & Omarchy CLI

- **KRunner AI (`Alt+F2` / `Super+Space`):** Sub-50ms launcher routing apps, `calc-convert` / `quick-notes` / `system-toggle`, and multi-step natural language commands via **MCP (Model Context Protocol)**.
- **Superwhisper Voice Dictation (`Super+D`):** Native integration with `superwhisper` (`offline`, `offline_lite`, `cloud`), Kicker live indicator applet, and `kde35 dictation <start|stop|toggle|status|read|transcribe>`.
- **13 Sandboxed Declarative Plugins (`plugin.toml`):** Process-isolated JSON-RPC over stdio with env scrubbing & `bwrap` policies (`sysmon-mini`, `weather-glass`, `clipboard-history`, `media-mini-control`, `volume-mixer`, `dictation-superwhisper`, `calc-convert`, `quick-notes`, `system-toggle`, `batch-image-opt`, `ai-summarize-rename`, `lyrics-story`, `auto-playlist-mood`).

```bash
kde35 doctor --json                      # Check GPU/DRM, 0600 sockets, PipeWire, Superwhisper, portals & fonts
kde35 theme set frutiger-aero            # Hot-reload themes, terminals, GTK/Qt & wallpaper
kde35 workspace anim cube                # Choose virtual desktop switch animation
kde35 dictation toggle                   # Toggle Superwhisper voice transcription
kde35 webapp create "Notion" https://... # Standalone PWA window with SSD borders
kde35 shot area                          # grim + slurp + wl-clipboard + notification toast
kde35 snapshot && kde35 rollback         # Safe config & theme snapshots
```

---

## 📦 Multi-Distro Packages

Automated repository builders are included for the major Linux distributions (and published on `v*` tags via [`.github/workflows/release-repos.yml`](.github/workflows/release-repos.yml)):

- **Arch Linux / Omarchy (`pacman` / AUR):** [`packaging/arch/PKGBUILD`](packaging/arch/PKGBUILD) + [`scripts/build-arch-repo.sh`](scripts/build-arch-repo.sh) (`repo-add`)
- **Debian / Ubuntu (`apt`):** [`packaging/debian/control.in`](packaging/debian/control.in) + [`scripts/build-deb-repo.sh`](scripts/build-deb-repo.sh) (`dpkg-deb` + `apt-ftparchive`)
- **Fedora / RHEL (`dnf`):** [`packaging/rpm/kde35-rs.spec`](packaging/rpm/kde35-rs.spec) + [`scripts/build-rpm-repo.sh`](scripts/build-rpm-repo.sh) (`rpmbuild` + `createrepo_c`)

---

## 🏗 Architecture

```text
krystal/
├── crates/
│   ├── kde35-protocol/ # Shared JSON-RPC 2.0, D-Bus, MCP schemas & SO_PEERCRED socket security
│   ├── theme-engine/   # ThemeManifest, cosmic-text, resvg/tiny-skia, motion, aero_material, WindowHost, i18n
│   ├── plugin-host/    # Declarative plugin.toml loader, env-scrubbing/bwrap sandbox & WidgetBridge
│   ├── compositor/     # Smithay compositor (SSD, HiDPI, Kawase blur, tiling, virtual desktops, HyprMon displays, DRM/KMS)
│   ├── shell-kicker/   # wlr-layer-shell panel, K-Menu, Power User menu, taskbar, SNI tray & Notifications daemon
│   ├── app-files/      # Krate (`krate`) 2-pane file manager + async ops + mandatory AI diff modal
│   ├── app-amarok/     # Kadenza (`kadenza`) 3-pane music player + PipeWire Mixer & 10-Band EQ (`kde35-audio`)
│   ├── app-utils/      # 10 curated mini-apps & classic micro-games (`kde35-apps`)
│   ├── ai-hub/         # MCP daemon, LLM providers, KRunner AI, clipboard daemon & Superwhisper dictation
│   └── kde35-cli/      # `kde35` CLI & `kde35-session` supervisor
├── themes/             # plastik.toml, liquid-glass.toml, aqua-fruit-2000.toml, frutiger-aero.toml
├── plugins/            # 13 built-in declarative plugins
├── packaging/          # Arch PKGBUILD, Debian control, RPM spec, .desktop entries & portals.conf
├── scripts/            # Arch/Debian/Fedora repo builders & session installers
└── reference/          # Read-only upstream references (tdebase, tdeartwork, tdelibs, wayland-protocols)
```

---

## 🗺 Roadmap

| Phase | Scope | Status |
| :--- | :--- | :--- |
| **Phase 0 — Foundation** | Cargo workspace, `AGENTS.md`, read-only `reference/` clones, frozen UI & IPC/MCP contracts | ✅ Completed |
| **Phase 1 — `theme-engine` + `compositor`** | 4 presets, `cosmic-text`, `resvg`, `Smithay`, SSD, fractional HiDPI, hybrid tiling, Dual Kawase Blur | ✅ Completed |
| **Phase 2 — `shell-kicker` + `plugin-host`** | `wlr-layer-shell` panel, K-Menu, Power User menu, taskbar, SNI tray, isolated `plugin.toml` runtime | ✅ Completed |
| **Phase 3 — `app-files` + `app-amarok`** | **Krate** (`krate`) file manager + **Kadenza** (`kadenza`) music player with SQLite FTS5, `lofty`, `rodio`, MPRIS2 & AI diff | ✅ Completed |
| **Phase 4 — `ai-hub` + `kde35-cli`** | MCP server, KRunner AI (`Alt+F2`), global selection actions, `webapp`, `shot`/`record`, `init` | ✅ Completed |
| **Phase 5 — Session & Polish** | DRM/KMS + `libinput` + `seatd`, `Xwayland`, portals, pixel-perfect 1:1 HiDPI QA & E2E tests | ✅ Completed |
| **Phase 6 — Live Compositor Wiring** | Protocol handlers (`layer-shell`, `xdg-decoration`, `screencopy`), `CompositorRenderPipeline`, `InputRouter` | ✅ Completed |
| **Phase 7 — Live Shell & Daemons** | `KickerShellController` popups/applets, `org.freedesktop.Notifications` toasts & clipboard daemon | ✅ Completed |
| **Phase 8 — WindowKit & Live Apps** | `WindowHost` Wayland event loop + live `krate` (`app-files`), `kadenza` (`app-amarok`) & `KRunner` | ✅ Completed |
| **Phase 9 — Lock, Sandbox & CI** | `ext-session-lock-v1`, `bwrap`/UID `SO_PEERCRED` sandboxing, `i18n`/`A11y`, CI & `PKGBUILD` | ✅ Completed |
| **Phase 10 — Aero & Flutter UX Polish** | WCAG AA contrast tokens, `motion.rs` springs/scroll, `aero_material.rs`, `Alt+Tab` switcher | ✅ Completed |
| **Phase 11 — Live Runtime & Session** | `LiveCompositorRuntime`, `WindowApp` wiring & `kde35-session` supervisor | ✅ Completed |
| **Phase 12 — Audio EQ, Displays, Voice & Repos** | PipeWire 10-band EQ (`kde35-audio`), HyprMon displays (`kde35-displays`), Superwhisper & Arch/Deb/RPM repos | ✅ Completed |
| **Phase 13 — 10 Mini-Apps & Virtual Desktops** | `kde35-apps` (7 utilities + 3 games) + multi-monitor virtual desktops with 5 selectable animations | ✅ Completed |
| **Phase 14 — Krystal Control Center (`KControl`)** | Unified KDE 3.5-style Settings & System Control Center (`kde35-control`, `kde35 control`) | ✅ Completed |
| **Phase 15 — Configurable Keybindings** | Hyprland-style `~/.config/krystal/bindings.toml` & `bindings.conf`, `kde35 init` generation, Control Center reference & package config | ✅ Completed |
| **Phase 16 — Events, Scratchpad, Rules & Doctor** | `events.sock` NDJSON broadcast (`EventStreamServer`), `Super+S` Scratchpad, `windowrule` rules, Wayland protocols & `kde35 doctor [--json]` | ✅ Completed |
| **Phase 17 — Compiz Wobbly Windows & Effects** | Spring-physics Wobbly Windows (`Wobbly`/`JellyBounce`), `MagicLamp`/`ZoomFade`/`BurnDissolve` open/close/minimize effects, stiffness presets & `kde35-control` UI | ✅ Completed |

---

## 📜 License

Licensed under the **GNU General Public License v3.0 (GPL-3.0)** — see the [LICENSE](LICENSE) file for details.
