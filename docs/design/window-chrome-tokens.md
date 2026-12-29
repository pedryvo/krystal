# Especificação de Chrome e `window_button_style`

Este documento define a arquitetura visual de botões de barra de título e bordas do **Krystal**, suportada diretamente pelo campo `window_button_style` em `ThemeManifest` (`crates/theme-engine/src/manifest.rs`) e renderizada em `crates/theme-engine/src/vector.rs`.

## Tokens Comuns de Vidro & Luz

- **Borda dupla (Double Border):** aresta externa mais escura (`border`/`shadow`) + fio interno luminoso de `1px` físico (`highlight` ~60–75% alpha).
- **Reflexo especular (Top-Half Gloss):** overlay semitransparente cobrindo os ~45–50% superiores do botão ou da barra de título.
- **HiDPI-first:** todo raio, espessura de traço e glifo é multiplicado pelo `scale_factor` físico informado pelo compositor (mínimo `1px` físico).
- **Estado inativo:** botões perdem saturação/contraste e usam tons derivados de `panel` / `text` sem perder legibilidade.

## Presets de `window_button_style`

| Valor TOML | Enum Rust | Descrição visual | Origem / Referência |
|---|---|---|---|
| `plastik_bevel` | `PlastikBevel` | Botões quadrados com chanfro 3D clássico e glifos nítidos (`_`, `□`, `×`). | Plastik clássico (2005) |
| `aqua_dots` | `AquaDots` | Três esferas semáforo (vermelho / âmbar / verde) com brilho especular superior e aro fino. | macOS Aqua HIG |
| `aero_glass` | `AeroGlass` | Pílulas de vidro translúcidas conectadas/agrupadas com realce interno claro e destaque vermelho luminoso no botão Fechar. | Windows Vista / 7 (`7.css`) |
| `liquid_orb` | `LiquidOrb` | Orbes vítreos translúcidos tingidos pelo `accent` do tema, com cúpula especular dupla. | Mosfet Liquid / Crystal |
| `longhorn_tabs` | `LonghornTabs` | Abas foscas arredondadas encaixadas na moldura superior da janela, com acento discreto no Fechar. | Windows Longhorn (Plex / Slate) |
| `minimal_pill` | `MinimalPill` | Cápsula translúcida minimalista contendo traços geométricos finos para quem prefere o vidro Aero mais limpo. | Aero moderno |

> **Nota sobre posição:** `window_button_style` é independente de `window_button_layout` (`left` ou `right`). Isso permite, por exemplo, usar `aqua_dots` à esquerda ou à direita, ou `aero_glass` no estilo que o usuário preferir via `krystal-control`.
