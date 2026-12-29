# Deep Dive: `omarchy-frutiger-aero` & `7.css` (`_window.scss`)

Especificações técnicas extraídas diretamente dos repositórios via **Tavily** para inspirar a próxima evolução dos temas, botões de janela e reflexos de vidro do **Krystal**.

---

## 1. `VECTORG99/omarchy-frutiger-aero` (Light & Dark para Omarchy)

- **Repositório:** `https://github.com/VECTORG99/omarchy-frutiger-aero`
- **Arquitetura:** dois temas alternáveis (`frutiger-aero` light e `frutiger-aero-dark` dark) com glassmorphism, janelas translúcidas com blur, barra estilo Vista/7, 7 widgets EWW e terminal Alacritty translúcido.

### Matriz Light vs. Dark Extraída

| Elemento | Light (`frutiger-aero`) | Dark (`frutiger-aero-dark`) | Ideia aplicável ao Krystal |
|---|---|---|---|
| **Glassmorphism** | Teal `#5AACA0` bg @ **40%** opacidade, texto `#1A3344` | Navy `#0A1A2E` bg @ **85%** opacidade, texto `#C8F0F0` | Criar variante `dark-aero.toml` oficial com essa relação Navy + ciano claro |
| **Barra / Taskbar** | Pílula Vista/7 com gradiente Frutiger Aero | Mesmo formato + *glow* no hover | Adicionar *glow* suave ao hover dos itens da taskbar no `shell-kicker` |
| **Borda de janela** | Acento teal Frutiger Aero | Acento navy + **72%** opacidade em janelas inativas | Usar opacidade inativa sutil (`~0.80–0.85`) em `frutiger-aero` / `dark-aero` |
| **Lockscreen** | Input arredondado, *teal glow*, relógio ao vivo | Mesmo | Alinhar o estilo do `session_lock.rs` |
| **Terminal** | Alacritty **85%** opacidade, `JetBrains Mono` | Mesmo | Propagar `opacity = 0.85` no `ExternalSyncGenerator` quando `blur.enabled` |
| **Widgets** | 7 widgets desktop (clima, relógio, música…) | Mesmo | Espelhar nos plugins nativos (`weather-glass`, `media-mini-control`, `sysmon-mini`) |

---

## 2. `khang-nd/7.css` — Tokens Reais de `gui/_window.scss`

- **Arquivo-fonte:** `https://raw.githubusercontent.com/khang-nd/7.css/main/gui/_window.scss`

### Moldura & Vidro Diagonal (54°)
```scss
--w7-w-bd: #000000b3;   /* Borda externa escura (70% alpha) */
--w7-w-bdr: 6px;        /* Raio de canto clássico Vista/7 */
--w7-w-bg: #4580c4;     /* Azul Aero base */
/* Sombra externa + fio branco interno de 1px */
box-shadow: 2px 2px 10px 1px #000000b3, inset 0 0 0 1px #fffa;
```
- **Destaque do `7.css`:** o reflexo vítreo combina:
  1. Dois brilhos angulares nos cantos superiores (`135deg` e `225deg`, `#fff5 → transparent`).
  2. Uma sequência de **faixas diagonais a `54deg`** alternando tons sutis de branco/preto (`#0002`, `#bbb2`, `#aaa1`) para simular o vidro real do Windows 7.

### Estados dos Botões de Controle de Janela (`window_button_style = "aero_glass"`)
| Estado | Receita CSS extraída |
|---|---|
| **Idle** | `linear-gradient(#ffffff80, #ffffff4d 45%, #0000001a 50%, #0000001a 75%, #ffffff80)` |
| **Hover (Min/Max)** | `radial-gradient(circle at bottom, #2aceda, transparent 65%), linear-gradient(#b6d9ee 50%, #1a6ca1 50%)` |
| **Active (Min/Max)** | `radial-gradient(circle at bottom, #0bfdfa, transparent 65%), linear-gradient(#86a7bc 50%, #092747 50%)` |
| **Close (Red)** | `linear-gradient(#e0a197e5, #cf796a 25% 50%, #d54f36 50%)` + vinheta lateral suave |

Esses tokens já podem ser transportados diretamente para:
1. O próximo refinement do estilo `AeroGlass` em `crates/theme-engine/src/vector.rs` e no shader SDF em `gpu_renderer.rs`.
2. A criação do tema **`themes/dark-aero.toml`** baseado na variante Navy `#0A1A2E` / `#C8F0F0`.
