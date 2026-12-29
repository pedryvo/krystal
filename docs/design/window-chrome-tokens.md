# Especificação de Chrome e `window_button_style`

Este documento detalha as métricas de janela históricas (Windows Vista/7, Windows Longhorn e macOS Aqua) e os **6 presets de `window_button_style`** implementados em `crates/theme-engine/src/manifest.rs` e `crates/theme-engine/src/vector.rs`.

## 1. Métricas Históricas de Moldura

| Sistema | Métrica oficial / de referência | Detalhe técnico |
|---|---|---|
| **Windows Vista / 7 Aero** | Moldura padrão de **`4px`** | Controlada por `PaddedBorderWidth` (`-60`, fórmula `-15 × px = 4px`), podendo ir até `1px` mínimo; `4px` equilibra estética e hit-testing de redimensionamento. |
| **Windows Longhorn Plex / Slate** | Transição de blocos para orbes/abas | Introduziu molduras translúcidas (`Plex`, build 3683), variante grafite fosca (`Slate`, builds 405x) e o *glow* vermelho de hover no Fechar. |
| **macOS Aqua (pinstripe)** | Barra `~26px` + textura listrada vertical | Textura sutil branca/cinza dando profundidade sob controles translúcidos. |
| **macOS Aqua (brushed metal)** | Borda lateral de **`14px`** | Reservada no HIG (2004–2005) para apps de mídia (ex.: iTunes/QuickTime), nunca para diálogos padrão. |

## 2. Presets Implementados (`window_button_style`)

| Valor TOML | Enum Rust | Descrição visual | Origem |
|---|---|---|---|
| `plastik_bevel` | `PlastikBevel` | Quadrados chanfrados 3D com glifos nítidos (`_`, `□`, `×`). | Plastik clássico (2005) |
| `aqua_dots` | `AquaDots` | Esferas semáforo (`#ED6A5F→#D33F31`, `#F6BE50→#D99B26`, `#61C555→#359B2E`; inativo `#D1D0D2`) com cúpula especular. | macOS Aqua HIG |
| `aero_glass` | `AeroGlass` | Pílulas translúcidas agrupadas com borda interna clara de `1px` e destaque vermelho luminoso no Fechar. | Windows Vista / 7 (`7.css`) |
| `liquid_orb` | `LiquidOrb` | Orbes vítreos translúcidos tingidos pelo `accent` do tema com brilho especular superior. | Mosfet Liquid |
| `longhorn_tabs` | `LonghornTabs` | Abas arredondadas foscas encaixadas rentes ao topo da barra de título. | Windows Longhorn (Plex / Slate) |
| `minimal_pill` | `MinimalPill` | Cápsula única translúcida com traços geométricos finos. | Aero moderno |

> **Ortogonalidade:** `window_button_style` é independente de `window_button_layout` (`left` / `right`) — qualquer estilo funciona de ambos os lados e pode ser alternado ao vivo em `krystal-control` (`Appearance & Themes → Window Button Style`).

## 3. Camadas de Borda Dupla (Double-Rim)
1. **Aresta externa escura** (`border` ou `shadow` ~65% alpha) para separar a janela do wallpaper.
2. **Fio interno luminoso** (`highlight` ~60–75% alpha, `1px` físico) simulando refração na aresta polida do vidro.
3. **Faixa especular superior** (`highlight` ~40–45% alpha nos primeiros ~48% verticais) dando volume imediato sem poluir os glifos.
