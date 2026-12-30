# Krystal Design System (KDS)

Official design language specification for the **Krystal** Wayland desktop environment (Rust + Smithay). Every surface — panel, Start Menu, Quick Settings, dock, window chrome, Control Center, Krate, Kadenza, Spotlight, and utilities — derives its colors, corners, shadows, typography, and motion from this contract.

---

## 1. Design Principles

1. **Tactile Honesty**: In 2005–2008 glass themes (*Frutiger Aero*, *Dark Aero*, *Aqua*, *Plastik 2026*), surfaces have physical depth — outer dark border, luminous 1px inner bevel, clipped specular dome/sheen, real backdrop blur, and subtle frosted grain (1–2% opacity) to avoid gradient banding.
2. **Sharp Geometric Purity (Metro)**: When `metro` is active, ALL gloss, bevels, shadows, and rounding drop to zero. Surfaces use solid saturated color planes, crisp 1px borders, strong typography hierarchy, and instant geometric contrast.
3. **One Token Contract, Five Eras**: Never hardcode unrelated palette values inside app crates. Apps query `theme-engine` tokens so hot-reload switches the entire desktop seamlessly.
4. **Accessible Craft**: Normal body text must maintain WCAG 2.1 AA contrast (≥ 4.5:1); large headings and active icons ≥ 3:1. Monochrome icons tint dynamically based on surface luminance.
5. **Playful Signature Motion**: `wobbly` spring physics is the **default** window-drag feel for Krystal. Menus carry era-accurate entrance animations while strictly honoring `reduce_motion`.
6. **Zero Double Titlebars**: Native apps running under Krystal SSD **never** paint internal titlebars or fake window buttons; app content begins directly with an integrated toolbar/header.
7. **100% Fluid Responsive Layouts**: Every app adapts its sidebar, main canvas, and optional right inspector to `100%` of the negotiated `xdg_toplevel` viewport — no dead gray margins.
8. **Mandatory Text Truncation & Clipping**: Every grid label, list cell, tab, and button must clamp text to its physical cell width with clean ellipsis (`…`) — zero overlapping text.
9. **Folio-Inspired File Management (`Krate`)**: 3 views (`Grid Ctrl+1`, `List Ctrl+2`, `Columns Ctrl+3`), Favorites/Drives/Trash sidebar, clickable breadcrumb bar, type-to-filter, and `Space` right Quick-Preview pane dressed in KDS materials.
10. **Shared Active Theme Contract**: All apps read `~/.config/krystal/control_center.toml` (default `frutiger-aero`) and react cleanly to all themes including `metro`.

---

## 2. Official Themes & Core Tokens

| Token | `frutiger-aero` | `dark-aero` | `plastik-2026` | `aqua` | `metro` |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `surface` | `#EBF4FC` | `#122032` | `#E8EDF2` | `#EDEDED` | `#1D1D1D` |
| `surface_glass` | `rgba(26,64,102,0.82)` | `rgba(10,20,34,0.86)` | `rgba(232,237,242,0.92)` | `rgba(240,242,246,0.88)` | `#111111` |
| `panel_bg` | `rgba(18,44,72,0.78)` | `rgba(8,18,32,0.86)` | `#D8E2EC` | `rgba(236,238,242,0.86)` | `#000000` |
| `elevated` | `#F8FCFF` | `#1C3048` | `#FFFFFF` | `#FFFFFF` | `#2B2B2B` |
| `accent` | `#1B98E0` | `#38BDF8` | `#2C73B8` | `#007AFF` | `#0078D7` |
| `accent_hover` | `#5BC0F8` | `#7DD3FC` | `#4A90D6` | `#409CFF` | `#2B88D8` |
| `danger` | `#D64545` | `#EF4444` | `#C83E3E` | `#FF3B30` | `#E81123` |
| `success` | `#2FA84F` | `#22C55E` | `#2E9348` | `#34C759` | `#008A00` |
| `warning` | `#E59A24` | `#F59E0B` | `#D98C1E` | `#FF9500` | `#F09609` |
| `text_primary` | `#122438` | `#ECF6FF` | `#182430` | `#1D1D1F` | `#FFFFFF` |
| `text_secondary` | `#526C82` | `#9EC0D8` | `#546474` | `#6E6E73` | `#BFBFBF` |
| `text_on_glass` | `#F4FBFF` | `#F4FBFF` | `#182430` | `#1D1D1F` | `#FFFFFF` |
| `corner_radius` | `10px` | `10px` | `6px` | `10px` | `0px` |
| `glass_blur_radius` | `18px` | `20px` | `0px` | `16px` | `0px` |
| `specular_sheen` | `true` | `true` | `false` | `true` | `false` |
| `grain_opacity` | `0.018` | `0.022` | `0.0` | `0.012` | `0.0` |

### Metro Accent Palette (Windows 8 Live Tiles)
- Cobalt `#0078D7` (Krate / Productivity)
- Cyan `#00ABA9` (Kadenza / Media)
- Emerald `#008A00` (Success / Network)
- Magenta `#D80073` (Highlights / Creative)
- Indigo `#6A00FF` (Displays / System)
- Slate `#1D1D1D` (Terminal / Shell)
- Crimson `#E81123` (Close / Power / Danger)

---

## 3. Typography & Spacing Scale

Base grid unit: **4px** (`4, 8, 12, 16, 20, 24, 32, 40, 48`). All font sizes scale cleanly by fractional HiDPI factor (`1.0×`, `1.25×`, `1.5×`, `2.0×`).

| Role | Size (logical px) | Weight | Usage |
| :--- | :--- | :--- | :--- |
| `caption` | `11px` | `400` | Status bars, timestamps, metadata |
| `body` | `13px` | `400` | Menus, lists, descriptions, inputs |
| `label` | `13px` | `600` | Active items, button labels, headers |
| `title` | `16px` | `600` | Window titlebars, panel cards |
| `display` | `26px` | `300` | Metro `"Start"`, Control Center banners |
| `tile_metric` | `32px` | `300` | Weather `21°C`, live tile KPIs |

---

## 4. Elevation & Material Layers

| Level | Surfaces | Shadow | Rim / Border |
| :--- | :--- | :--- | :--- |
| `0` | Desktop & Wallpaper | None | None |
| `1` | Bottom Panel / Taskbar / Dock | `0 -2px 12px rgba(0,0,0,0.22)` | Top 1px specular white highlight |
| `2` | Application Windows (`Krate`, `Kadenza`, `Control Center`) | `0 12px 32px rgba(0,0,0,0.34)` | Outer dark 1px + inner white 1px bevel |
| `3` | Start Menu, Quick Settings, Popovers, Toasts | `0 16px 40px rgba(0,0,0,0.42)` | Outer dark 1px + inner white 1px bevel + clipped 54° sheen |
| `4` | Spotlight Vitral, Win8 Fullscreen Overlay, Lockscreen | Full-backdrop dim + blur | Luminous rim or solid Metro plane |

---

## 5. Window Chrome Button Styles

| Style ID | Visual | Era |
| :--- | :--- | :--- |
| `aero_glass` | Beveled translucent glass pills, ruby-red close | Vista / 7 |
| `aqua_dots` | Red / amber / green glossy traffic-light spheres | OS X Aqua |
| `plastik_bevel` | Crisp beveled square controls | KDE 3.5 |
| `liquid_orb` | Luminous cyan/blue spherical controls | Liquid |
| `longhorn_tabs` | Minimal tabbed chrome accents | Longhorn |
| `minimal_pill` | Soft rounded flat pills | Modern |
| `metro_flat` | Sharp `0px` rectangular `— □ ×` with solid `#E81123` close hover | Windows 8 |

---

## 6. Menus, Dock & Quick Settings Contract

### Six Menu / Dock Profiles
| Profile | Anchor / Geometry | Default Animation | Duration |
| :--- | :--- | :--- | :--- |
| `krystal-kicker` | `BOTTOM \| LEFT`, flush (`0px` gap) | `wobbly-spring` | `220ms` |
| `win-vista` | `BOTTOM \| LEFT`, flush (`0px` gap), protruding avatar | `fade-rise` | `180ms` |
| `win-xp` | `BOTTOM \| LEFT`, flush (`0px` gap), Luna 2-col | `slide` | `150ms` |
| `win95` | `BOTTOM \| LEFT`, flush (`0px` gap), beveled gray | `instant` | `0ms` |
| `win8-start` | **Fullscreen** (`TOP\|BOTTOM\|LEFT\|RIGHT`, 100% monitor) | `zoom-tiles` | `260ms` |
| `macos-dock` | `BOTTOM` centered floating glass shelf | `spring-bounce` | continuous |

### Quick Settings (Windows 11-style, right side of panel / dock)
- Always accessible from the right tray cluster (`[Wi-Fi] [Bluetooth] [Volume] [Battery]`) across all 6 menu/dock profiles.
- **2×3 Toggle Grid**: `Wi-Fi` (expandable list), `Bluetooth` (expandable list), `Do Not Disturb`, `Night Light`, `Power Profile` (`Saver`/`Balanced`/`Performance`), `Screenshot` (`shot`).
- **Sliders**: `Volume` (`wpctl` + mute/output selector) & `Brightness` (`brightnessctl` / `/sys/class/backlight`).
- **Footer**: Battery status + `Open Control Center` gear button.
