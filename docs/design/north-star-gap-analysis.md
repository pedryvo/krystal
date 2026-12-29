# Krystal Visual North Star & Gap Analysis

![Krystal North Star Mockup](./krystal-north-star-mockup.jpg)

Conceito gerado com **Nano Banana (`image-generator`)** sintetizando toda a base de pesquisa em `docs/design/` (`CARI`, `7.css`, `omarchy-frutiger-aero`, `macOS Aqua HIG`, `Crystal SVG` e `Dual Kawase Blur`).

## Comparativo: Estado Atual (`alpha.13`) vs. North Star

| Camada | Estado Atual (`alpha.13` no print) | Alvo North Star | Próxima Ação Cirúrgica |
|---|---|---|---|
| **Wallpaper** | SVG azul chapado (PNG entrou na `alpha.14`, ainda não instalada) | **Bliss XP × Frutiger Aero** (`krystal-bliss-aero.png` / `krystal-dark-aero.png`) | Atualizar para **`v0.1.0-alpha.14`** (`sudo pacman -Sy krystal`). |
| **Cursor** | ✅ **`krystal-aero` vitrificado ao vivo!** | Seta azul/ciano cristal com halo suave | Já atingido! Integrar troca ao vivo via IPC a partir do `krystal-control`. |
| **Barra inferior (`shell-kicker`)** | ✅ Ancorada na base, certa e com relógio nítido (`19:01`), **mas** ainda opaca cinza com rótulos texto `K` / `Dock` / `Tray` | Barra **translúcida azul-teal escura vitrificada** com fio branco `1px` no topo, **orbe `K` esférico safira**, **ícones 3D/Crystal SVG** (Krate, Kadenza, Terminal, Config), **pílulas de janela**, widget clima/CPU e **relógio branco** | 1) Trocar fundo do `shell-kicker` para o preset padrão **`frutiger-aero`** (em vez de `plastik-2026`).<br>2) Desenhar **orbe `K` esférico** + ícones fixados via `IconCache` (`assets/icons/krystal/`).<br>3) Trocar `"Dock"` / `"Tray"` por ícones SVG limpos e widget compacto (`CPU` / `Clima`). |
| **Janelas & SSD (`Krate`)** | Ainda sem janela aberta no startup | Frame **Aero Glass com borda dupla** + brilho diagonal 54° + botões **`aero_glass`** com Fechar vermelho luminoso | Aplicar tokens do `7.css` (`docs/design/omarchy-and-7css-deep-dive.md`) em `vector.rs` + `ssd.rs`. |
| **Krystal Spotlight (Vitral)** | Implementado offscreen, sem atalho live na sessão | Modal central em **vidro fosco translúcido** com borda branca `1px`, sombra profunda e ícones Crystal SVG | Ligar atalho `Super+Space` / `Alt+F2` para abrir/fechar o overlay Spotlight ao vivo no compositor. |
| **Ícones no Desktop** | Nenhum | Atalhos limpos à esquerda (`Krate`, `Trash`, `Kadenza`, `Network`) com rótulo branco e *text halo* suave | Adicionar camada `DesktopIcons` opcional no compositor/`shell-kicker`. |

## Ordem Recomendada de Execução (Foco em Impacto Visual Imediato)

1. **`v0.1.0-alpha.14` (já publicada):** wallpaper Bliss Aero & Dark Aero reais no fundo.
2. **Sprint Visual A — `shell-kicker` Vitral:** iniciar em `frutiger-aero` por padrão, orbe `K` esférico azul safira, ícones Crystal SVG reais (`Krate`, `Kadenza`, `Terminal`, `krystal-control`), separador de vidro e relógio branco com contraste WCAG AA.
3. **Sprint Visual B — `7.css` Aero Glass Chrome:** aplicar borda dupla + faixa diagonal 54° + *glow* vermelho de hover no botão Fechar em `vector.rs` e `gpu_renderer.rs`.
4. **Sprint Visual C — Spotlight Vitral & Perfis de Menu Iniciar:** ligar `Super+Space` ao vivo e renderizar os 6 layouts de `MenuShellStyle` (`krystal-kicker`, `win95`, `win-xp`, `win-vista`, `win8-start`, `macos-dock`).
