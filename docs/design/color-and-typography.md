# Paletas de Cores, Subestéticas e Tipografia

Referência central para criação e ajuste de arquivos `themes/*.toml` no **Krystal**. Toda paleta final aplicada em `themes/` deve passar nos testes de contraste WCAG 2.1 (`contrast_ratio` em `crates/theme-engine/src/manifest.rs`).

## 1. Paletas dos 4 Temas Atuais

| Tema (`themes/*.toml`) | `titlebar_active` | `surface` | `panel` | `accent` | `text_on_titlebar` | `hinting_mode` |
|---|---|---|---|---|---|---|
| **`plastik`** | `#418edc` | `#efefef` | `#dddfe4` | `#678db2` | `#08121e` | `rigid_grid` |
| **`liquid-glass`** | `#1c6bc4` | `#eae9e8` | `#e6f0f9d9` | `#3e91eb` | `#ffffff` | `smooth` |
| **`aqua-fruit-2000`** | `#00728f` | `#f2f4f7` | `#e8edf2d9` | `#ff7a2f` | `#ffffff` | `smooth` |
| **`frutiger-aero`** | `#1673b2cc` | `#eef7fce6` | `#1b3b5acc` | `#38bdf8` | `#ffffff` | `smooth` |

## 2. Paletas-Alvo para Subestéticas Futuras

### Frutiger Eco (*Corporate Eco-Utopianism*)
- Baseada em luz solar, folhas macro, vidro claro e energia limpa.
- Sugestão de tokens:
  - `titlebar_active = "#2e8b57cc"` (verde esmeralda translúcido)
  - `surface = "#f3fbf5e8"`
  - `panel = "#1e4b34cc"`
  - `accent = "#52d17a"`
  - `highlight = "#ffffffd9"`

### Helvetica Aqua Aero (*Frutiger Aqua / Aquacore*)
- Ponte entre Y2K e Frutiger Aero: água, recifes, bolhas e ciano luminoso.
- Sugestão de tokens:
  - `titlebar_active = "#0096c7cc"`
  - `surface = "#ebf9ffe8"`
  - `panel = "#023e58cc"`
  - `accent = "#48cae4"`
  - `highlight = "#ffffffe0"`

### Dark Aero (*Noite & Windows Media Player 11*)
- Vidro fumê de alto contraste com brilho especular branco/azul.
- Sugestão de tokens:
  - `titlebar_active = "#1b2838d9"`
  - `surface = "#141a21e6"`
  - `panel = "#0d1218d9"`
  - `accent = "#38bdf8"`
  - `text = "#edf2f7"`
  - `text_on_panel = "#f1f5f9"`
  - `border = "#ffffff33"`

### Windows Longhorn Plex (Build 3683)
- Gel azul aço leve com reflexo horizontal e bordas limpas.
- Sugestão de tokens:
  - `titlebar_active = "#3d6b99d4"`
  - `surface = "#edf2f8"`
  - `panel = "#d6e2f0e0"`
  - `accent = "#4f86c6"`

### Windows Longhorn Slate (Builds 405x)
- Grafite/carvão fosco profissional com geometria Aero sem excesso de brilho.
- Sugestão de tokens:
  - `titlebar_active = "#2f343c"`
  - `surface = "#23272e"`
  - `panel = "#1b1e24"`
  - `accent = "#5c9ce6"`
  - `text = "#e6e9ef"`

### DORFic (*Daylight, Orange, Reflective, Futuristic*)
- Superfícies brancas ultrabrilhantes com acentos laranja vibrantes.
- Sugestão de tokens:
  - `titlebar_active = "#f26b1d"`
  - `surface = "#fafafa"`
  - `panel = "#e9ecef"`
  - `accent = "#ff7a00"`

## 3. Tipografia: Referências Históricas → Equivalentes Open-Source

| Era / SO | Fonte original | Equivalente open-source no Krystal | Perfil de hinting (`cosmic-text`) |
|---|---|---|---|
| **Frutiger Aero (conceito)** | *Frutiger* | **Noto Sans** / **Liberation Sans** | `smooth` |
| **Windows Vista / 7** | *Segoe UI* | **Noto Sans** / **Inter** | `smooth` |
| **macOS Aqua (2001–2013)** | *Lucida Grande* | **Noto Sans** / **Ubuntu** | `smooth` |
| **Desktop clássico 2005** | *Tahoma / DejaVu Sans* | **Noto Sans** (9.5 pt) | `rigid_grid` |
| **Terminais & código** | *Consolas / Monaco* | **JetBrains Mono** / **Fira Code** / **Hack** | `rigid_grid` ou `smooth` |

## 4. Regras de Contraste (WCAG 2.1)
- **Texto normal (corpo, menus, listas):** mínimo `4.5:1` contra o fundo efetivo.
- **Texto em barra de título e badges:** mínimo `4.5:1` usando `text_on_titlebar` e `text_on_accent`.
- **Texto secundário (`text_muted`):** nunca abaixo de `3.0:1`, mesmo em temas translúcidos.
- **Vidro translúcido:** se `blur.opacity < 0.80`, sempre usar texto com bom contraste e, quando necessário, **text halo** sutil (`draw_text_halo` em `aero_material.rs`).
