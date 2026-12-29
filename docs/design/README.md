# Krystal Design Research Database (`docs/design/`)

Esta é a base central de pesquisa visual, histórica, tipográfica, iconográfica e de física de shaders do **Krystal**. Ela existe para que qualquer nova evolução de tema, janela, componente ou shader seja guiada por **especificações concretas e referências verificadas** — nunca por improviso.

> [!NOTE]
> `reference/` permanece estritamente **somente leitura**. Nenhum asset proprietário ou bitmap é copiado para o Krystal. Tudo em `docs/design/` documenta princípios de composição, proporções, física de luz, paletas e receitas vetoriais/GLSL para implementação original 100% em GPU/vetor.

## Índice da Base de Conhecimento

| Documento | Foco | Quando consultar |
|---|---|---|
| [sources.md](./sources.md) | Diretório anotado de arquivos (CARI, `frutiger-aero.org`, Aesthetics Wiki), frameworks CSS (`7.css`, `Frutiger.js`, Uiverse.io) e HIGs históricos. | Ao pesquisar novas referências ou comparar padrões da comunidade. |
| [communities-and-palettes-tavily.md](./communities-and-palettes-tavily.md) | Extração ao vivo via **Tavily**: Are.na do CARI, `omarchy-frutiger-aero`, `Skeuomorphism Discussion Group`, paleta verificada de 14 cores e gradiente céu→prado. | Ao buscar novas coleções da comunidade ou expandir os papéis de parede e paletas. |
| [omarchy-and-7css-deep-dive.md](./omarchy-and-7css-deep-dive.md) | Deep dive técnico em `VECTORG99/omarchy-frutiger-aero` (Light/Dark) e `khang-nd/7.css` (`_window.scss`: faixas diagonais a 54° e estados de hover/active dos botões Aero). | Ao evoluir `AeroGlass`, criar `dark-aero.toml` ou ajustar o `ExternalSyncGenerator`. |
| [north-star-gap-analysis.md](./north-star-gap-analysis.md) | **Mockup North Star oficial** (`krystal-north-star-mockup.jpg`) gerado com Nano Banana + comparativo ponto a ponto com o estado atual e sprints visuais. | Antes de qualquer sprint de polimento visual do `shell-kicker`, Spotlight ou SSD. |
| [history-and-designers.md](./history-and-designers.md) | Linha do tempo (2000–2013), designers e marcos (**Everaldo Coelho**, **Adrian Frutiger**, **Scott Forstall**, **Jensen Harris**, **CARI**, **Nintendo Wii**, **PS3 XMB**, **WMP 11**). | Ao definir direção de arte e identidade de novos recursos ou presets. |
| [window-chrome-tokens.md](./window-chrome-tokens.md) | Métricas de borda (regra dos `4px` / `PaddedBorderWidth` do Vista, `14px` brushed metal do Aqua), anatomia de borda dupla e os 6 presets de `window_button_style`. | Ao evoluir `ssd.rs`, `vector.rs`, `theme-engine` ou `krystal-control`. |
| [color-and-typography.md](./color-and-typography.md) | Tabelas de paletas hex para os 4 temas atuais + 6 subestéticas, pares tipográficos humanistas open-source e regras de contraste WCAG 2.1. | Ao criar ou ajustar arquivos `themes/*.toml` e sincronização `ExternalSyncGenerator`. |
| [iconography-crystal-svg.md](./iconography-crystal-svg.md) | Linguagem **Crystal SVG** (Everaldo Coelho) e paralelo com ícones Vista 256×256: perspectiva 3/4, luz top-left, reflexos especulares, sombras e especificação XDG. | Ao expandir `assets/icons/krystal/` ou adicionar novos ícones vetoriais. |
| [glass-physics-and-shaders.md](./glass-physics-and-shaders.md) | Arquitetura **Dual Kawase Blur**, **SDF rounded box**, refração/menisco líquido, **Fresnel rim lighting**, dispersão cromática opcional e shader GLSL ES de referência. | Ao evoluir `blur.rs`, `gpu_renderer.rs`, `gpu_transitions.rs` e o **Spotlight Vitral**. |
| [sub-aesthetics-roadmap.md](./sub-aesthetics-roadmap.md) | Blueprint pronto para os próximos 6 temas (`frutiger-eco`, `helvetica-aqua`, `dark-aero`, `longhorn-plex`, `longhorn-slate`, `dorfic`) com critérios de aceitação. | Ao planejar novas releases visuais. |

## Ciclo de Trabalho para Novas Evoluções Visuais

1. **Referenciar** a estética ou padrão no índice acima antes de codificar.
2. **Traduzir em tokens** no `ThemeManifest` (`colors`, `metrics`, `text`, `blur`, `elevation`, `motion`, `window_button_layout`, `window_button_style`).
3. **Renderizar em vetor/GPU** respeitando o `scale_factor` físico (`1.0x`, `1.25x`, `1.5x`, `2.0x`).
4. **Validar contraste e legibilidade** via `contrast_ratio` (WCAG 2.1 AA) e testes headless.
5. **Documentar a decisão** no documento correspondente desta pasta.
