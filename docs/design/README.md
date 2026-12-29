# Krystal Design Research Database (`docs/design/`)

Esta pasta reúne a base de pesquisa visual, histórica e técnica que guia a evolução estética do **Krystal** — cobrindo *Frutiger Aero*, *Aero Glass*, *Windows Longhorn (Plex / Slate / Aero)*, *macOS Aqua*, *Web 2.0 Gloss* e implementações open-source modernas em CSS/design systems.

> **Nota legal e de escopo:** `reference/` permanece estritamente somente leitura. Nenhum bitmap ou asset proprietário é copiado para o Krystal; esta base documenta apenas **princípios de composição, proporções, física de luz, tokens de cor e especificações vetoriais/SDF** para implementação original 100% em GPU/vetor.

## Índice

| Documento | Conteúdo |
|---|---|
| [sources.md](./sources.md) | Catálogo completo das fontes pesquisadas (arquivos, wikis, frameworks open-source e estudos de SO). |
| [window-chrome-tokens.md](./window-chrome-tokens.md) | Anatomia de barras de título, borda dupla, reflexo especular e especificação dos 6 presets de `window_button_style`. |
| [sub-aesthetics-roadmap.md](./sub-aesthetics-roadmap.md) | Plano de evolução de novos temas inspirados nas subestéticas catalogadas (*Frutiger Eco*, *Helvetica Aqua Aero*, *Dark Aero*, *Longhorn Plex*, *Longhorn Slate*, *DORFic*). |

## Plano de Pesquisa Contínua

1. **Taxonomia & Referência Histórica** *(concluído nesta base)* — Mapear a linhagem visual via CARI, Aesthetics Wiki e arquivos dedicados (`frutigeraeroarchive.org`, `frutiger-aero.org`).
2. **Análise de Chrome & Controles de Janela** *(concluído nesta base)* — Estudar `7.css`, `Frutiger.js`, Uiverse.io, macOS Aqua e Windows Longhorn/Vista para extrair tokens de `window_button_style`.
3. **Implementação no Motor** *(em andamento)* — Expor `window_button_style` em `ThemeManifest`, `vector.rs` e `krystal-control`, seguido por parity em shaders SDF na GPU.
4. **Catálogo de Subestéticas (Próximas Evoluções)** — Validar cada novo tema em `1.0x`, `1.25x`, `1.5x` e `2.0x` garantindo contraste WCAG 2.1 (`contrast_ratio`) para texto sobre painel, barra de título e acento.
