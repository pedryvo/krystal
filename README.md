<div align="center">

<img src="assets/logo.svg" alt="kde35-rs logo" width="160" height="160">

# `kde35-rs`

**The classic KDE 3.5 desktop experience — reimagined from scratch in Rust + Wayland.**  
*1:1 nostalgic soul • Native 4K/HiDPI vector rendering • Declarative plugins • Omarchy-inspired CLI & MCP AI Hub*

<p>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-2024_Edition-dea584?style=for-the-badge&logo=rust&logoColor=white" alt="Rust"></a>
  <a href="https://wayland.freedesktop.org/"><img src="https://img.shields.io/badge/Wayland-Smithay_0.4-ffbc00?style=for-the-badge&logo=wayland&logoColor=black" alt="Wayland"></a>
  <a href="https://www.gnu.org/licenses/gpl-3.0"><img src="https://img.shields.io/badge/License-GPLv3-blue?style=for-the-badge&logo=gnu&logoColor=white" alt="License: GPL v3"></a>
  <img src="https://img.shields.io/badge/HiDPI-Native_Vector_%2B_cosmic--text-00a8e8?style=for-the-badge" alt="HiDPI Native">
  <img src="https://img.shields.io/badge/AI-MCP_%2B_KRunner-7c3aed?style=for-the-badge" alt="AI Native MCP">
  <a href="https://github.com/pedryvo/kde35-rs/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/pedryvo/kde35-rs/ci.yml?branch=main&style=for-the-badge&logo=githubactions&logoColor=white&label=CI" alt="CI"></a>
  <img src="https://img.shields.io/badge/Status-Phases_0--9-2ea44f?style=for-the-badge" alt="Status">
</p>

<p>
  <a href="#-architecture">Architecture</a> •
  <a href="#-themes--aesthetics">Themes</a> •
  <a href="#-plugin-system">Plugins</a> •
  <a href="#-ai-hub--omarchy-cli">AI & CLI</a> •
  <a href="#-getting-started">Getting Started</a> •
  <a href="#-roadmap">Roadmap</a>
</p>

</div>

---

## ✨ Why `kde35-rs`?

**`kde35-rs`** is a clean-room, high-performance desktop environment written in **Rust** on top of **Wayland (`Smithay`)**. Instead of forking legacy C++ (`tqt3`/`tdelibs`) or stretching low-resolution bitmaps on modern 4K displays, `kde35-rs` rebuilds the crisp, productive ergonomics of **KDE 3.5** with a modern graphics pipeline:

- **100% Vector & Procedural UI:** Crystal SVG icons rasterized on demand at exact physical pixel sizes (`resvg` + `tiny-skia`) combined with procedural 3D bevels, specular pills, and OpenGL ES **Dual Kawase Blur** shaders.
- **Razor-Sharp HiDPI & Fractional Scaling:** Native `wp-fractional-scale-v1` + `wp-viewporter` wired directly into **`cosmic-text`** (`rustybuzz` + `swash`) so `1.0x`, `1.25x`, `1.5x`, and `2.0x` displays never look blurry.
- **Universal Linux App Compatibility:** Runs Qt5/Qt6, GTK3/GTK4, Electron, SDL, Iced, egui, and legacy X11 apps (`Xwayland` on demand) wrapped in themed **Server-Side Decorations (SSD)**, plus `xdg-desktop-portal` support.
- **Opinionated & AI-Native (Omarchy Spirit):** Keyboard-first `KRunner AI` (`Alt+F2` / `Super+Space`), unified `kde35` CLI, one-click web apps, zero-config screenshots/recording, and a built-in **MCP (Model Context Protocol)** daemon.

> [!NOTE]
> **Zero Legacy C++ in Runtime:** Upstream TDE/KDE 3.5 repositories (`tdebase`, `tdeartwork`) are kept in `reference/` strictly as **read-only** references for Crystal SVG assets, color palettes, and classic proportions.

---

## 🎨 Themes & Aesthetics

Every UI surface, window border, panel, and plugin consumes semantic tokens from **`theme-engine`** (`themes/*.toml`) with live **hot-reload** and automatic external sync for terminals (Alacritty/Ghostty/Foot), GTK 3/4, Qt/Kvantum, and wallpapers.

| Preset | Inspiration | Signature Visuals | Palette Swatches |
| :--- | :--- | :--- | :--- |
| **`plastik`** *(Default)* | KDE 3.5 (2005) | Crisp `1px` physical 3D bevels, subtle gradients, `2–3px` corners, right-aligned buttons, rigid pixel-grid font hinting | ![Steel Blue](https://img.shields.io/badge/-%235C87B2-5C87B2?style=flat-square) ![Classic Silver](https://img.shields.io/badge/-%23D6D9DF-D6D9DF?style=flat-square) ![Active Slate](https://img.shields.io/badge/-%233E648E-3E648E?style=flat-square) |
| **`liquid-glass`** | Mosfet Liquid (KDE 3) | Glossy gel buttons, translucent Kicker & menus, soft white top-edge specular highlight, optional light blur | ![Liquid Cyan](https://img.shields.io/badge/-%234FA3D1-4FA3D1?style=flat-square) ![Gel White](https://img.shields.io/badge/-%23EEF5FA-EEF5FA?style=flat-square) ![Deep Glass](https://img.shields.io/badge/-%231F4E78-1F4E78?style=flat-square) |
| **`aqua-fruit-2000`** | iMac G3 / OS X Jaguar–Panther | Translucent *Bondi Blue*, *Tangerine*, *Strawberry* & *Graphite* accents, specular pill buttons, subtle pinstripes, left traffic-light buttons | ![Bondi Blue](https://img.shields.io/badge/-%230095B6-0095B6?style=flat-square) ![Tangerine](https://img.shields.io/badge/-%23F28500-F28500?style=flat-square) ![Strawberry](https://img.shields.io/badge/-%23E63946-E63946?style=flat-square) ![Graphite](https://img.shields.io/badge/-%236C757D-6C757D?style=flat-square) |
| **`frutiger-aero`** | Aero Era (2006–2009) | High-translucency glass panels & titlebars powered by **Dual Kawase Blur** (GLSL), procedural diagonal glass reflections, deep shadows | ![Aero Sky](https://img.shields.io/badge/-%2329B6F6-29B6F6?style=flat-square) ![Aurora Mint](https://img.shields.io/badge/-%2366BB6A-66BB6A?style=flat-square) ![Glass Mist](https://img.shields.io/badge/-%23E1F5FE-E1F5FE?style=flat-square) |

---

## 🏗 Architecture

The repository is organized as a Cargo workspace (`edition = "2024"`, `resolver = "2"`) with strict separation of concerns:

```text
kde35-rs/
├── crates/
│   ├── theme-engine/   # ThemeManifest (.toml), cosmic-text, resvg/tiny-skia, hot-reload & GTK/Qt/terminal sync
│   ├── plugin-host/    # Declarative plugin.toml loader, sandboxed JSON-RPC stdio/WASM/D-Bus runtime
│   ├── compositor/     # Smithay Wayland compositor (SSD, fractional HiDPI, hybrid tiling, blur, Xwayland, DRM/KMS)
│   ├── shell-kicker/   # wlr-layer-shell bottom panel (K-Menu, Power User menu, taskbar, clock, SNI systray)
│   ├── app-files/      # Konqueror File Manager mode (no KHTML): 2-pane tree/grid, tabs, async ops, trash, AI diff
│   ├── app-amarok/     # Amarok 1.4 music player: 3-pane layout, SQLite + lofty tags, rodio audio, MPRIS
│   ├── app-utils/      # 10 classic KDE 3.5 mini-utilities & micro-games (`kde35-apps` launcher)
│   ├── ai-hub/         # Unified AI & MCP daemon, KRunner AI (Alt+F2), global selection actions
│   └── kde35-cli/      # Opinionated `kde35` CLI (themes, plugins, webapps, screenshots, snapshots, init)
├── themes/             # plastik.toml, liquid-glass.toml, aqua-fruit-2000.toml, frutiger-aero.toml
├── plugins/            # 11 built-in V1 declarative plugins
├── docs/               # IPC, D-Bus & MCP tool contracts
└── reference/          # Read-only upstream references (tdebase, tdeartwork, wayland-protocols)
```

---

## 🔌 Plugin System

Plugins follow a **crash-isolated, theme-agnostic** model inspired by classic Kicker applets and modern declarative tooling:

- **Process-isolated by default:** Plugins run out-of-process over **JSON-RPC on stdio** (Bash, Python, Rust, JS), with optional **WASM** or **D-Bus** runtimes. A crashed plugin (`kill -9`) never takes down the compositor or panel.
- **Zero hardcoded styling:** Plugins emit semantic `WidgetNode` trees (`button`, `label`, `progress`, `crystal_icon`), and `theme-engine` renders them in the active theme.

<details>
<summary><strong>📦 Built-in V1 Plugins (11 included)</strong></summary>

| Slot | Plugin | Description |
| :--- | :--- | :--- |
| `kicker-applet` | `sysmon-mini` | Compact CPU, RAM & temperature bars with detailed tooltip |
| `kicker-applet` | `weather-glass` | Classic weather icon with current temp & click forecast |
| `kicker-applet` | `clipboard-history` | Searchable clipboard history directly from the panel |
| `kicker-applet` | `media-mini-control` | Play/Pause/Next controls synced with `app-amarok` & MPRIS |
| `krunner-provider` | `calc-convert` | Instant math & currency/unit conversions (`250 usd em brl`) |
| `krunner-provider` | `quick-notes` | Save quick Markdown notes directly from `Alt+F2` |
| `krunner-provider` | `system-toggle` | Fast toggles for Wi-Fi, Bluetooth, brightness, night light & themes |
| `files-action` | `batch-image-opt` | Resize/convert image folders to WebP/JPG with preview |
| `files-action` | `ai-summarize-rename` | Summarize PDFs or suggest batch renames with mandatory diff modal |
| `amarok-panel` | `lyrics-story` | Fetch lyrics & track trivia in the classic Context pane |
| `amarok-panel` | `auto-playlist-mood` | Generate mood-based playback queues via `ai-hub` |

</details>

---

## 🤖 AI Hub & Omarchy-Inspired CLI

`kde35-rs` treats AI and keyboard workflows as first-class desktop primitives:

- **KRunner AI (`Alt+F2` / `Super+Space`):** Instant launcher (<50ms) handling app launch, `calc-convert` providers, and multi-step natural language commands via **MCP**.
- **Global Selection Actions:** Floating KDE 3.5-style menu on selected text (*Explain*, *Translate*, *Summarize*, *Refactor*, *Save Note*) across GTK, Qt, and terminals.
- **Safety First:** Any destructive or batch filesystem action proposed by `ai-hub` in `app-files` **requires explicit confirmation via a visual diff modal**.
- **Unified `kde35` CLI:**

```bash
kde35 theme set frutiger-aero            # Hot-reload compositor, shell, apps, GTK/Qt & terminal
kde35 plugin install <repo-or-path>      # Install & validate declarative plugin.toml
kde35 webapp create "Notion" https://... # Create standalone PWA window with SSD borders
kde35 shot area                          # grim + slurp + wl-clipboard + desktop notification
kde35 ai ask "tile my terminals"         # Execute desktop action via ai-hub MCP server
kde35 snapshot && kde35 rollback         # Safe config & theme snapshots
kde35 init                               # First-run GPU, 4K DPI, ABNT2 & Xwayland setup
```

---

## 🚀 Getting Started

### 📦 Multi-Distro Installation

Pre-built repository bundles (`arch-repo.tar.gz`, `apt-repo.tar.gz`, `rpm-repo.tar.gz`) are published on each GitHub Release via [`.github/workflows/release-repos.yml`](.github/workflows/release-repos.yml), or can be built locally with `scripts/build-{arch,deb,rpm}-repo.sh`.

#### Arch Linux / Omarchy

```bash
# Install via AUR / local PKGBUILD
makepkg -si -p packaging/arch/PKGBUILD

# Or build a local pacman repository with repo-add
./scripts/build-arch-repo.sh --binaries-dir target/release
```

#### Debian / Ubuntu

```bash
# Install system runtime deps & build local APT repository
./scripts/build-deb-repo.sh --binaries-dir target/release --output-dir ./apt-repo
sudo apt update && sudo apt install ./apt-repo/kde35-rs_*.deb
```

#### Fedora

```bash
# Build RPM & DNF repository metadata (createrepo_c)
./scripts/build-rpm-repo.sh --binaries-dir target/release --output-dir ./rpm-repo
sudo dnf install ./rpm-repo/Packages/kde35-rs-*.rpm
```

### 🎛 Quick-Start: Audio, Displays & Dictation

- **`kde35-audio` (10-Band EQ + PipeWire Mixer):** Launch `kde35-audio` or use the `volume-mixer` Kicker applet to control per-app PipeWire streams, output sinks, and the 10-band parametric/graphic equalizer.
- **`kde35-displays` (HyprMonFG-Style Monitor Arrangement):** Run `kde35-displays` to visually arrange monitors, set fractional scaling (`1.0x`–`2.0x`), refresh rates, and primary display layout.
- **`kde35 dictation` / `Super+D` (Superwhisper):** Press `Super+D` or run `kde35 dictation` to toggle Superwhisper voice-to-text dictation directly into the focused Wayland/Xwayland window.

### 🧰 Mini-Utilities & Micro-Games (`kde35-apps`)

Run `kde35-apps <name>` (or launch directly from K-Menu under **Utilities** and **Games**):

| CLI Name | Title | Category | Crystal Icon | Description |
| :--- | :--- | :--- | :--- | :--- |
| `calc` | **KCalc** | Utilities | `app/accessories-calculator` | Scientific and desktop calculator |
| `notes` | **KNotes** | Utilities | `app/kwrite` | Sticky notes and quick Markdown scratchpad |
| `timer` | **KTimer** | Utilities | `app/clock` | Countdown timer, stopwatch, and Pomodoro |
| `shot` | **KSnapshot** | Utilities | `app/camera` | Screenshot and region capture utility |
| `view` | **KView** | Utilities | `mime/image` | Lightweight Crystal image viewer |
| `sysmon` | **KSysGuard** | Utilities | `app/ksysguard` | System CPU, memory, and process monitor |
| `colors` | **KColorChooser** | Utilities | `app/colors` | Color picker, palette, and hex/RGB inspector |
| `mines` | **KMines** | Games | `app/clanbomber` | Classic KDE 3.5 Minesweeper |
| `blocks` | **KBlocks** | Games | `app/package_games_arcade` | Classic falling-blocks puzzle game |
| `memory` | **KMemory** | Games | `app/package_games_card` | Crystal card-matching memory game |

### 1. System Dependencies (Arch Linux / Omarchy)

```bash
sudo pacman -S clang mold wayland wayland-protocols libxkbcommon pixman mesa \
  libinput libseat sqlite dbus xorg-xwayland xdg-desktop-portal \
  xdg-desktop-portal-wlr grim slurp wl-clipboard wf-recorder fontconfig
```

### 2. Clone & Toolchain Setup

```bash
git clone https://github.com/pedryvo/kde35-rs.git
cd kde35-rs

# Activate Rust stable via mise (or use rustup)
mise install

# Verify workspace compilation
cargo check --workspace
```

### 3. Launch a Session (`kde35-session`)

`kde35-session` supervises the full Wayland session (`compositor`, `ai-hub`, and `shell-kicker`) with universal toolkit Wayland environment variables (`QT_QPA_PLATFORM`, `GDK_BACKEND`, `MOZ_ENABLE_WAYLAND`, `ELECTRON_OZONE_PLATFORM_HINT`, `SDL_VIDEODRIVER`):

```bash
# Nested window mode (inside an existing X11/Wayland session)
cargo run -p kde35-cli --bin kde35-session -- --backend winit

# Native TTY / KMS mode (or via SDDM using packaging/kde35-rs.desktop)
kde35-session --backend drm

# Inspect the exact startup plan & environment without launching
kde35-session --backend drm --theme plastik --dry-run
```

---

## 🗺 Roadmap

| Phase | Scope | Status |
| :--- | :--- | :--- |
| **Phase 0 — Foundation** | Cargo workspace (8 crates), `clang + mold`, `AGENTS.md`, read-only `reference/` clones, frozen UI & IPC/MCP contracts | ✅ Completed |
| **Phase 1 — `theme-engine` + `compositor`** | 4 theme presets, `cosmic-text`, `resvg`, `Smithay` (`winit`), SSD, fractional HiDPI, hybrid tiling, Dual Kawase Blur | ✅ Completed |
| **Phase 2 — `shell-kicker` + `plugin-host`** | `wlr-layer-shell` panel, K-Menu, Power User menu, taskbar, SNI tray, isolated `plugin.toml` runtime & 11 V1 plugins | ✅ Completed |
| **Phase 3 — `app-files` + `app-amarok`** | Konqueror File Manager mode + Amarok 1.4 music player with SQLite, `lofty`, `rodio`, MPRIS & AI/plugin hooks | ✅ Completed |
| **Phase 4 — `ai-hub` + `kde35-cli`** | MCP server, KRunner AI (`Alt+F2`), global selection actions, `webapp`, `shot`/`record`, `snapshot`/`rollback`, `init` | ✅ Completed |
| **Phase 5 — Session & Polish** | DRM/KMS + `libinput` + `seatd` SDDM session, `Xwayland` on demand, portals, pixel-perfect 1:1 QA | ✅ Completed |
| **Phase 6 — Live Compositor (V2)** | DRM/KMS & `libinput`/`seatd` loop, GLES2 + Dual Kawase Blur renderer, live SSD/tiling & global keybindings | ✅ Completed |
| **Phase 7 — Live Shell & Daemons (V2)** | Live `shell-kicker` popups & applets, SNI tray + taskbar bridge, `org.freedesktop.Notifications` toast daemon, Wayland clipboard watcher | ✅ Completed |
| **Phase 8 — Live Apps & WindowKit (V2)** | `theme-engine` Wayland `WindowKit`, live `app-files`, live `app-amarok` + IPC, live `KRunner AI` controller | ✅ Completed |
| **Phase 9 — Hardening & Packaging (V2)** | Wayland session lock, plugin/IPC sandboxing, i18n & accessibility, GitHub Actions CI & Arch/Omarchy `PKGBUILD` | 🚧 In Progress |
| **Phase 11 — Session Runner (`kde35-session`)** | `kde35-session` supervisor (`--backend winit\|drm`, `--theme`, `--dry-run`, `--wayland-display`), universal toolkit env, SDDM `.desktop` & `PKGBUILD` integration | ✅ Completed |
| **Phase 12 — Multi-Distro Packaging & Repos** | Arch (`PKGBUILD` + `repo-add`), Debian/Ubuntu (`dpkg-deb` + `apt-ftparchive`), Fedora (`rpmbuild` + `createrepo_c`), GitHub Actions `release-repos.yml` | ✅ Completed |
| **Phase 13 — Mini-Utilities & Games (`kde35-apps`)** | 10 KDE 3.5-inspired mini-apps (`calc`, `notes`, `timer`, `shot`, `view`, `sysmon`, `colors`, `mines`, `blocks`, `memory`), `kde35-apps` CLI launcher, `.desktop` entries & packaging | ✅ Completed |

---

## 📜 License

This project is licensed under the **GNU General Public License v3.0 (GPL-3.0)** — see the [LICENSE](LICENSE) file for details.
