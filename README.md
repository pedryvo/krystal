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
  <img src="https://img.shields.io/badge/Phases_0--23-Complete-2ea44f?style=for-the-badge" alt="Status">
</p>

<p>
  <a href="#-1-minute-quick-start">Quick Start</a> •
  <a href="#-why-krystal">Why Krystal?</a> •
  <a href="#-themes--aero-materiality">Themes</a> •
  <a href="#-everything-built-in">Built-In Apps</a> •
  <a href="#-keybindings--customization">Keybindings</a> •
  <a href="#-development--contributing">Contributing</a> •
  <a href="docs/design/README.md">Design DB</a> •
  <a href="docs/ideas/README.md">Ideas Backlog</a> •
  <a href="docs/roadmap/README.md">Roadmap</a> •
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
sudo pacman -Sy krystal

# Note for Omarchy users: run `omarchy update` instead of direct `pacman -Syu`,
# or install just the package with `sudo pacman -Sy krystal`.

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
cargo run -p krystal-cli --bin krystal-session -- --backend winit
```

> [!TIP]
> **On Arch / Omarchy?** Run `./scripts/check-arch-deps.sh --install` and `./scripts/install-session.sh` to register **Krystal** directly in SDDM (`/usr/share/wayland-sessions/krystal.desktop`).

---

## ✨ Why Krystal?

Modern Linux desktops often force a choice between **minimalist tiling compositors** (great ergonomics, zero cohesive GUI polish) and **heavyweight C++ suites** carrying decades of legacy baggage. **Krystal** *(codename `krystal`)* takes a clean-room approach in **Rust + Wayland (`Smithay`)**:

| | Legacy TDE / Classic DEs | Minimal Tiling WMs | **Krystal** |
| :--- | :--- | :--- | :--- |
| **Rendering** | Legacy C++ / stretched bitmaps | Minimal borders, external bars | **100% Vector (`resvg` + `tiny-skia`) & `cosmic-text` HiDPI** |
| **Aesthetics** | Dated on 4K/5K displays | Flat rectangles | **4 Hot-Reload Themes** (Plastik, Liquid, Aqua 2000, Frutiger Aero + Dual Kawase Blur) |
| **Multi-Monitor** | Basic X11/RandR | Manual config files | **HyprMon-style 2D GUI** + **Per-Desktop Window Groups** + **5 Switch Animations** |
| **Audio & Voice** | Basic volume slider | External `pavucontrol` | **PipeWire Mixer + 10-Band EQ** + **Superwhisper Dictation (`Super+D`)** |
| **AI & CLI** | None | DIY scripts | **Native MCP Server, KRunner AI (`Alt+F2`), Global Selection Actions & `krystal` CLI** |

> [!NOTE]
> **Zero Legacy C++ in Runtime:** Upstream TDE/Krystal repositories (`tdebase`, `tdeartwork`, `tdelibs`) are used strictly as **read-only** references in `reference/` for Crystal SVG assets and classic proportions.

---

## 🎨 Themes & Aero Materiality

Every window titlebar (SSD), panel, popup, notification toast, and mini-app is rendered procedurally in physical pixels using **`theme-engine`** (`themes/*.toml`) with **WCAG AA contrast verification**, **Flutter-inspired spring motion**, **cursor-tracking specular glow**, **double-rim glass bevels**, and **procedural SVG wallpapers**:

| Preset | Inspiration | Button Style (`window_button_style`) | Signature Visuals | Palette Swatches |
| :--- | :--- | :--- | :--- | :--- |
| **`plastik`** *(Default)* | Krystal (2005) | `plastik_bevel` *(right)* | Crisp `1px` physical 3D bevels, subtle gradients, `2–3px` corners, rigid pixel-grid font hinting | ![Steel Blue](https://img.shields.io/badge/-%23418EDC-418EDC?style=flat-square) ![Classic Silver](https://img.shields.io/badge/-%23EFEFEF-EFEFEF?style=flat-square) ![Active Slate](https://img.shields.io/badge/-%23678DB2-678DB2?style=flat-square) |
| **`liquid-glass`** | Mosfet Liquid (Krystal) | `liquid_orb` *(right)* | Glossy gel buttons, translucent Kicker & menus, soft white top-edge specular highlight, light blur | ![Liquid Cyan](https://img.shields.io/badge/-%231C6BC4-1C6BC4?style=flat-square) ![Gel White](https://img.shields.io/badge/-%23EEF5FA-EEF5FA?style=flat-square) ![Deep Glass](https://img.shields.io/badge/-%231F4E78-1F4E78?style=flat-square) |
| **`aqua-fruit-2000`** | iMac G3 / OS X Jaguar–Panther | `aqua_dots` *(left)* | Translucent *Bondi Blue*, *Tangerine*, *Strawberry* & *Graphite* accents, specular traffic-light orbs, pinstripes | ![Bondi Blue](https://img.shields.io/badge/-%2300728F-00728F?style=flat-square) ![Tangerine](https://img.shields.io/badge/-%23F28500-F28500?style=flat-square) ![Strawberry](https://img.shields.io/badge/-%23E63946-E63946?style=flat-square) ![Graphite](https://img.shields.io/badge/-%236C757D-6C757D?style=flat-square) |
| **`frutiger-aero`** | Aero Era (2006–2009) | `aero_glass` *(right)* | High-translucency glass panels & titlebars powered by **Dual Kawase Blur** (GLSL), diagonal reflections, glowing red Close pill | ![Aero Sky](https://img.shields.io/badge/-%231673B2-1673B2?style=flat-square) ![Aurora Mint](https://img.shields.io/badge/-%2338BDF8-38BDF8?style=flat-square) ![Glass Mist](https://img.shields.io/badge/-%231B3B5A-1B3B5A?style=flat-square) |

All **7 `window_button_style` presets** (`plastik_bevel`, `aqua_dots`, `aero_glass`, `liquid_orb`, `longhorn_tabs`, `minimal_pill`, `metro_flat`) are orthogonal to `window_button_layout` (`left` / `right`) and selectable live in **`krystal-control`** (*Appearance & Themes*). Active buttons feature high-contrast Close pills (`×`) across all light and dark themes (including `plastik_bevel`).

Plus **`dark-aero.toml`** (midnight sapphire glass) and **`metro.toml`** (sharp `0px` Windows 8 cobalt flat mode, WCAG 2.1 AA) alongside the 4 classic presets above.

> [!TIP]
> Explore the full visual research database (CARI, `frutiger-aero.org`, `7.css`, `Frutiger.js`, Windows Longhorn/Vista, macOS Aqua, Crystal SVG iconography & GLSL glass shader math) in **[`docs/design/`](docs/design/README.md)**.

Switching themes (`krystal theme set frutiger-aero`) hot-reloads the compositor, shell, apps, and automatically syncs **Ghostty, Kitty, Alacritty, Foot, GTK 3/4, qt5ct/qt6ct/Kvantum**, and your **wallpaper** (pair with GPU-accelerated **Ghostty** or **Kitty** via `krystal-terminal.desktop`).

---

## 🧩 Everything Built-In (Zero Bloat)

### 🖥️ Compositor, Multi-Monitor & Virtual Desktops
- **Universal App Support:** Qt5/Qt6, GTK3/GTK4, Electron, SDL, Iced, egui, and on-demand `Xwayland`, wrapped in themed **Server-Side Decorations (SSD)** with `xdg-desktop-portal` support.
- **Hybrid Stacking + Tiling:** Classic floating windows by default; `Super+T` / `Super+Arrows` tiles workspaces while preserving SSD borders.
- **HyprMon-Style Display Manager (`krystal-displays`):** Drag-and-drop 2D monitor arrangement with magnetic edge snapping, resolution/Hz, fractional HiDPI scale (`1.0x`–`2.0x`), rotation, VRR, and persistent `~/.config/krystal/monitors.toml`.
- **Animated Multi-Monitor Virtual Desktops:** Each virtual desktop owns its own window group across all connected monitors, with **5 selectable switch animations** (`SlideHorizontal`, `CubeRotate`, `CrossFade`, `ZoomOutIn`, `Instant`) configurable in `krystal-displays` or `krystal workspace anim <style>`.
- **Krystal Control Center (`krystal-control`):** Unified Control Center with tree navigation across Appearance (**Theme Preset**, **Window Button Style**, **XDG Icon Theme**, **UI/Mono Font discovery & User Font Manager**), Desktop, Displays, Audio & EQ, AI & Voice, Plugins, and System (`krystal control [section]`).
- **Compiz-Style Wobbly Windows & Window Effects:** Spring-physics wobbly window dragging (`Wobbly`, `JellyBounce`, `None`) **wired directly into live window + SSD rendering**, with an **interactive intensity slider (`0%`–`100%`) and 5 preset level pills** (`Off`, `Light`, `Classic`, `Jelly`, `Extreme`) in `krystal-control` (**Desktops**) synced immediately via `compositor.effects.set` IPC (`effect`, `preset`, `stiffness`, `friction`, `max_offset_px`). Also supports open/close/minimize animations (`MagicLamp`, `ZoomFade`, `BurnDissolve`, `None`).
- **Pure-Flexbox UI Layout via [`wayflex`](https://github.com/pedryvo/wayflex) (`v0.2.0`):** Layout geometry and automatic hit-testing are decoupled from visual rendering. `wayflex` (built on `taffy` 0.17 with Flexbox-only features — zero CSS Grid) powers **Quick Settings** (single-tree `HitTree`), **Control Center** (2-column shell, wrapping theme cards & Wobbly intensity pills), **Krate** (3-pane Folio layout), and **Kadenza** (3-pane audio deck), while `theme-engine::wayflex_ui` renders Krystal's tactile Aero/Dark Aero/Metro surfaces and `cosmic-text` truncation.
- **Bare-Metal DRM/KMS & GPU-First Pipeline:** Full `OutputDamageTracker` + `GbmBufferedSurface` + `linux-dmabuf` + `PopupManager` + VBlank pacing + `LibinputEventBridge` + `Ctrl+Alt+F1..F12` VT switching + `Ctrl+Alt+Backspace` emergency exit, plus GLES `#version 100` transition/wobbly/SDF shaders, `TextureAtlas`, and Dual Kawase blur scheduling.

### 🎵 Audio Mixer, 10-Band EQ & Kadenza
- **Kadenza (`kadenza` in `app-amarok`):** Classic 3-pane music player with SQLite FTS5 indexing (<20ms search), `lofty` metadata/cover art, `rodio` playback, MPRIS2, and AI context panels.
- **PipeWire Audio Mixer & 10-Band EQ (`krystal-audio`):** Integrated **Input (microphones)** and **Output (sinks)** selector, per-app streams, and a **10-band graphic equalizer** (`31Hz`–`16kHz`, `-12..=+12 dB`, 7 presets) writing native PipeWire `filter-chain` (`99-krystal-eq.conf`).

### 📁 Krate File Manager & 10 Curated Mini-Apps (`krystal-apps`)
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

All compositor and shell shortcuts are **non-hardcoded** and user-customizable via **`~/.config/krystal/bindings.toml`** (auto-generated on first run by `krystal init`) or Hyprland-style **`~/.config/krystal/bindings.conf`** (system defaults are also shipped in `/usr/share/krystal/config/`).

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
| `Print` / `Super+Shift+S` / `Shift+Print` | Area / full-screen screenshot (`krystal shot`) |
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
app_id = "krystal-control"
floating = true
center = true
```

---

## 🤖 AI Hub, Voice & Omarchy CLI

- **Krystal Spotlight (Vitral) & KRunner AI (`Alt+F2` / `Super+Space`):** Incremental SQLite-indexed launcher (<5ms fuzzy search across 2,200+ entries, `.desktop` apps & Control Center deep-links), **always-on frosted vitral glass**, premultiplied HiDPI `cosmic-text` (`1.0x`–`2.0x`), Quick Look preview, `calc-convert` / `quick-notes` / `system-toggle`, and natural language commands via **MCP (Model Context Protocol)**.
- **Superwhisper Voice Dictation (`Super+D`):** Native integration with `superwhisper` (`offline`, `offline_lite`, `cloud`), Kicker live indicator applet, and `krystal dictation <start|stop|toggle|status|read|transcribe>`.
- **13 Sandboxed Declarative Plugins (`plugin.toml`):** Process-isolated JSON-RPC over stdio with env scrubbing & `bwrap` policies (`sysmon-mini`, `weather-glass`, `clipboard-history`, `media-mini-control`, `volume-mixer`, `dictation-superwhisper`, `calc-convert`, `quick-notes`, `system-toggle`, `batch-image-opt`, `ai-summarize-rename`, `lyrics-story`, `auto-playlist-mood`).

```bash
krystal doctor --json                      # Check GPU/DRM, 0600 sockets, PipeWire, Superwhisper, portals & fonts
krystal theme set frutiger-aero            # Hot-reload themes, terminals, GTK/Qt & wallpaper
krystal workspace anim cube                # Choose virtual desktop switch animation
krystal dictation toggle                   # Toggle Superwhisper voice transcription
krystal webapp create "Notion" https://... # Standalone PWA window with SSD borders
krystal shot area                          # grim + slurp + wl-clipboard + notification toast
krystal snapshot && krystal rollback         # Safe config & theme snapshots
```

---

## 📦 Multi-Distro Packages

Automated repository builders are included for the major Linux distributions (and published on `v*` tags via [`.github/workflows/release-repos.yml`](.github/workflows/release-repos.yml)):

- **Arch Linux / Omarchy (`pacman` / AUR):** [`packaging/arch/PKGBUILD`](packaging/arch/PKGBUILD) + [`scripts/build-arch-repo.sh`](scripts/build-arch-repo.sh) (`repo-add`)
- **Debian / Ubuntu (`apt`):** [`packaging/debian/control.in`](packaging/debian/control.in) + [`scripts/build-deb-repo.sh`](scripts/build-deb-repo.sh) (`dpkg-deb` + `apt-ftparchive`)
- **Fedora / RHEL (`dnf`):** [`packaging/rpm/krystal.spec`](packaging/rpm/krystal.spec) + [`scripts/build-rpm-repo.sh`](scripts/build-rpm-repo.sh) (`rpmbuild` + `createrepo_c`)

---

## 🏗 Architecture

```text
krystal/
├── crates/
│   ├── krystal-protocol/ # Shared JSON-RPC 2.0, D-Bus, MCP schemas & SO_PEERCRED socket security
│   ├── theme-engine/   # ThemeManifest, cosmic-text, resvg/tiny-skia, motion, aero_material, WindowHost, i18n
│   ├── plugin-host/    # Declarative plugin.toml loader, env-scrubbing/bwrap sandbox & WidgetBridge
│   ├── compositor/     # Smithay compositor (SSD, HiDPI, Kawase blur, tiling, virtual desktops, HyprMon displays, DRM/KMS)
│   ├── shell-kicker/   # wlr-layer-shell panel, K-Menu, Power User menu, taskbar, SNI tray & Notifications daemon
│   ├── app-files/      # Krate (`krate`) 2-pane file manager + async ops + mandatory AI diff modal
│   ├── app-amarok/     # Kadenza (`kadenza`) 3-pane music player + PipeWire Mixer & 10-Band EQ (`krystal-audio`)
│   ├── app-utils/      # 10 curated mini-apps & classic micro-games (`krystal-apps`)
│   ├── ai-hub/         # MCP daemon, LLM providers, KRunner AI, clipboard daemon & Superwhisper dictation
│   └── krystal-cli/      # `krystal` CLI & `krystal-session` supervisor
├── assets/
│   └── icons/krystal/  # 318+ vendored Crystal SVG icons + Freedesktop XDG index.theme
├── docs/
│   ├── design/         # Frutiger Aero / Aqua / Longhorn research DB, palettes, shaders & chrome specs
│   └── pages/          # GitHub Pages landing page (https://pedryvo.github.io/krystal/)
├── themes/             # plastik.toml, liquid-glass.toml, aqua-fruit-2000.toml, frutiger-aero.toml, dark-aero.toml, metro.toml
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
| **Phase 4 — `ai-hub` + `krystal-cli`** | MCP server, KRunner AI (`Alt+F2`), global selection actions, `webapp`, `shot`/`record`, `init` | ✅ Completed |
| **Phase 5 — Session & Polish** | DRM/KMS + `libinput` + `seatd`, `Xwayland`, portals, pixel-perfect 1:1 HiDPI QA & E2E tests | ✅ Completed |
| **Phase 6 — Live Compositor Wiring** | Protocol handlers (`layer-shell`, `xdg-decoration`, `screencopy`), `CompositorRenderPipeline`, `InputRouter` | ✅ Completed |
| **Phase 7 — Live Shell & Daemons** | `KickerShellController` popups/applets, `org.freedesktop.Notifications` toasts & clipboard daemon | ✅ Completed |
| **Phase 8 — WindowKit & Live Apps** | `WindowHost` Wayland event loop + live `krate` (`app-files`), `kadenza` (`app-amarok`) & `KRunner` | ✅ Completed |
| **Phase 9 — Lock, Sandbox & CI** | `ext-session-lock-v1`, `bwrap`/UID `SO_PEERCRED` sandboxing, `i18n`/`A11y`, CI & `PKGBUILD` | ✅ Completed |
| **Phase 10 — Aero & Flutter UX Polish** | WCAG AA contrast tokens, `motion.rs` springs/scroll, `aero_material.rs`, `Alt+Tab` switcher | ✅ Completed |
| **Phase 11 — Live Runtime & Session** | `LiveCompositorRuntime`, `WindowApp` wiring & `krystal-session` supervisor | ✅ Completed |
| **Phase 12 — Audio EQ, Displays, Voice & Repos** | PipeWire 10-band EQ (`krystal-audio`), HyprMon displays (`krystal-displays`), Superwhisper & Arch/Deb/RPM repos | ✅ Completed |
| **Phase 13 — 10 Mini-Apps & Virtual Desktops** | `krystal-apps` (7 utilities + 3 games) + multi-monitor virtual desktops with 5 selectable animations | ✅ Completed |
| **Phase 14 — Krystal Control Center (`KControl`)** | Unified Krystal-style Settings & System Control Center (`krystal-control`, `krystal control`) | ✅ Completed |
| **Phase 15 — Configurable Keybindings** | Hyprland-style `~/.config/krystal/bindings.toml` & `bindings.conf`, `krystal init` generation, Control Center reference & package config | ✅ Completed |
| **Phase 16 — Events, Scratchpad, Rules & Doctor** | `events.sock` NDJSON broadcast (`EventStreamServer`), `Super+S` Scratchpad, `windowrule` rules, Wayland protocols & `krystal doctor [--json]` | ✅ Completed |
| **Phase 17 — Compiz Wobbly Windows & Effects** | Spring-physics Wobbly Windows (`Wobbly`/`JellyBounce`), `MagicLamp`/`ZoomFade`/`BurnDissolve` open/close/minimize effects, stiffness presets & `krystal-control` UI | ✅ Completed |
| **Phase 18 — 4-Agent Audit & Polish** | Cross-crate visual, IPC, packaging, CI (`rustfmt` + `test-packaging.sh`), `CONTRIBUTING.md`, `CHANGELOG.md` & `SECURITY.md` pass | ✅ Completed |
| **Phase 19 — Security, DRM & Xwayland Polish** | `SO_PEERCRED` socket auth, DPMS/DRM scanout plans, `XwaylandSocketPair`, Krate diff/context overlays, Kadenza auto-advance & live PipeWire EQ persistence | ✅ Completed |
| **Phase 20 — Full Rebrand & XDG Icon Theme** | Complete Krystal / Krate / Kadenza naming, 318+ vendored SVG icons in `assets/icons/krystal/` with XDG `index.theme`, Frutiger Aero GitHub Pages & `social-preview.png` | ✅ Completed |
| **Phase 21 — Krystal Spotlight (Vitral) & Font Manager** | Incremental SQLite Spotlight index, frosted vitral glass, HiDPI `cosmic-text`, Quick Look preview & user font install/uninstall in `krystal-control` | ✅ Completed |
| **Phase 22 — GPU-First Shaders & Design DB** | GLES transition/wobbly/SDF shaders, `TextureAtlas`, `docs/design/` research database & 6 orthogonal `window_button_style` presets | ✅ Completed |
| **Phase 23 — Bare-Metal DRM/KMS, `wayflex` & Wobbly Live** | Full DRM/KMS (`drm-kms`) pipeline, `wayflex v0.2.0` pure-Flexbox layout (`theme-engine::wayflex_ui`, Quick Settings `HitTree`, Control Center `flex-wrap` theme cards, Krate & Kadenza panes), live Wobbly rendering + intensity slider (`0–100%`) + fixed `compositor.effects.set` IPC, high-contrast SSD close buttons, `dark-aero.toml` & `metro.toml` | ✅ Completed |

---

## 🛠 Development & Contributing

Contributions are very welcome — whether you want to polish a Frutiger Aero shader, migrate another screen to `wayflex`, fix a Wayland protocol edge case, or build a plugin!

### 1. Prerequisites
- **Rust stable** (Edition `2024`) with `clippy` and `rustfmt`.
- **System dev libraries** (Arch/Omarchy: run `./scripts/check-arch-deps.sh --install`):
  `pkg-config`, `wayland`, `libxkbcommon`, `pixman`, `mesa`/`libegl`/`libgles`, `libgbm`, `libdrm`, `libseat`, `libinput`, `udev`, `alsa-lib`, `sqlite`, `dbus`, `fontconfig`.

### 2. Contribution Workflow (Fork & Pull Request)
1. **Fork** [`pedryvo/krystal`](https://github.com/pedryvo/krystal) to your own GitHub account (`YOUR_USERNAME/krystal`).
2. **Clone your fork**, add this repository as `upstream`, and create a feature branch:
```bash
git clone https://github.com/YOUR_USERNAME/krystal.git
cd krystal
git remote add upstream https://github.com/pedryvo/krystal.git
git checkout -b feat/my-change
```
3. **Run the live nested dev session (`winit`)** while iterating:
```bash
# Builds compositor (+drm-kms), shell-kicker, ai-hub, krystal-cli & apps, then launches nested Wayland
./scripts/dev-live.sh start

# Live logs (compositor, shell, apps)
tail -f ~/.local/state/krystal/logs/compositor.log
```
To build and test the **bare-metal DRM/KMS** session (launchable from a TTY or SDDM):
```bash
./scripts/dev-live.sh build-drm
./scripts/dev-live.sh install-greeter-dev   # optional: adds "Krystal (Dev Live — DRM)" to SDDM
```
4. **Commit with Conventional Commits, push to your fork, and open a Pull Request** targeting `pedryvo/krystal` → `main`:
```bash
git add -A
git commit -m "feat(scope): describe your change"
git push -u origin feat/my-change
```
Then click **Compare & pull request** on GitHub (`YOUR_USERNAME:feat/my-change` → `pedryvo/krystal:main`).

To keep your fork up to date later:
```bash
git fetch upstream
git checkout main
git merge upstream/main
git push origin main
```

### 3. UI Layout Guidelines (`wayflex` — 100% Pure Flexbox)
- Krystal uses **[`wayflex`](https://github.com/pedryvo/wayflex)** (`v0.2.0`) for **geometry and hit-testing only** (zero CSS Grid — `grid`, `grid-cols-*`, etc. are rejected by design).
- All visual styling (Frutiger Aero glass, Dark Aero, Metro `0px`, shadows, `cosmic-text` measurement & ellipsis truncation, `aero_kit` icons) lives inside **`crates/theme-engine/src/wayflex_ui.rs`**.
- Prefer deriving both rendering and click hitboxes from the same `wayflex` tree (`HitTree`) so HiDPI (`1.0x`–`2.0x`) never drifts.

### 4. Quality Checklist Before Opening a PR
```bash
cargo fmt --all -- --check
cargo clippy --workspace -- -D warnings
cargo clippy -p compositor --features drm-kms -- -D warnings
cargo test -p theme-engine --lib
cargo test -p compositor --features drm-kms --lib
cargo test -p shell-kicker --lib -- --skip live_tray_service
cargo test -p app-utils --lib
cargo test -p app-files --lib
cargo test -p app-amarok --lib
```
- Use **Conventional Commits** (`feat:`, `fix:`, `refactor:`, `docs:`, `chore:`).
- Keep changes focused on a single crate or feature area, and include unit tests for any new layout, IPC, or input behavior.
- See also [`CONTRIBUTING.md`](CONTRIBUTING.md), [`CHANGELOG.md`](CHANGELOG.md), and [`SECURITY.md`](SECURITY.md).

---

## 📜 License

Licensed under the **GNU General Public License v3.0 (GPL-3.0)** — see the [LICENSE](LICENSE) file for details.
