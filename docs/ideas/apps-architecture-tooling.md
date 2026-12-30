# Ideias — Aplicativos, `wayflex`, Ferramentas & Processo Open Source

Todas as ideias de aplicativos nativos, bibliotecas auxiliares, empacotamento e metodologia de trabalho.

---

## 1. `wayflex` — Biblioteca Pure-Flexbox (Sem CSS Grid) (`✅ v0.2.0 Publicada`)
- **Ideia original:** trazer ergonomia tipo **Tailwind + Flexbox** para Rust & Wayland (Smithay), sem depender de CSS Grid.
- **Decisão arquitetural consolidada (Opção A):**
  - Repositório separado open-source: **[`pedryvo/wayflex`](https://github.com/pedryvo/wayflex)** (`GPL-3.0-only`, Rust 2024, CI + Release + [Playground](https://pedryvo.github.io/wayflex/)).
  - **100% agnóstica de renderizador** (zero `tiny-skia`, zero `cosmic-text`, zero temas Aero/Metro dentro da crate — só `taffy 0.17` com `flexbox` + `thiserror`, e feature opcional `serde`).
  - **Zero CSS Grid** — classes `grid`, `grid-cols-*`, `col-span-*`, etc. são rejeitadas com `WayflexStyleError::GridNotSupported`.
  - Fornece `FlexStyle`, `parse_tw`, `parse_tw_extract`, `Node<T>`, `Measurer<T>`, `content_rect`, `clip_rect`, `scroll_y`, `PhysicalRect` HiDPI e `HitTree`.
- **No Krystal:** toda a camada visual (Frutiger Aero, Dark Aero, Metro `0px`, `cosmic-text`, `truncate`, `IconGlyph`) vive em `crates/theme-engine/src/wayflex_ui.rs`.
- **Regra de foco:** **congelar `wayflex` na `v0.2.x`** e só evoluir quando o Krystal esbarrar em uma necessidade concreta real.

---

## 2. Krate — Gerenciador de Arquivos (`🟡 Parcial`)
- **Referência explícita:** estudar o código e a UX do gerenciador de arquivos do **Omarchy (Folio)** para chegar o mais próximo possível em ergonomia e clareza.
- Recursos desejados:
  - 3 modos de visualização: **Grade (Grid)**, **Lista (List)** e **Colunas Miller (Columns)**.
  - Sidebar **Favorites** limpa + navegação por breadcrumbs + atalhos de teclado rápidos.
  - **Quick Preview** (`Space`) na lateral direita.
  - **Truncamento obrigatório com reticências (`…`)** — zero texto sobrepondo ícones ou bordas.
  - Ações de arquivo rápidas e assíncronas (copiar, mover, renomear, lixeira) + drag-and-drop.
  - Modal obrigatório de confirmação (diff) antes de ações em lote da IA.
- **Próximo passo (`Marco 2`):** migrar **o interior inteiro** do Krate para uma única árvore `wayflex` (layout + `HitTree`), testando o ciclo completo no dia a dia.

---

## 3. Krystal Control Center (`krystal-control`) (`🟡 Parcial`)
- Seções organizadas sem titlebar duplicada (**SSD único do compositor**):
  - **Appearance:** 6 Theme Cards em `wayflex flex-wrap`, 7 estilos de botão de janela, 6 estilos de Menu/Dock, gerenciador de tema de ícones (XDG), gerenciador de **cursores** (vitrificado vs opaco, tamanho, presets), gerenciador de **wallpaper** (+ modos de ajuste Cover/Contain/Stretch/Center/Tile/Zoom) e **gerenciador de fontes** (descoberta de fontes do sistema + instalar/listar/remover fontes do usuário).
  - **Desktops & Displays:** desktops virtuais, animações de troca, **Wobbly Windows + Slider (`0%–100%`) e 5 níveis**, efeitos de abrir/fechar/minimizar, atalho para `krystal-displays`.
  - **Sound:** volume, mute, preset do EQ, atalho para `krystal-audio`.
  - **Voice & AI, Plugins, Input, Session, System.**
- **Próximo passo (`Marco 2`):** migrar os painéis internos restantes (Menu/Dock pills, Wallpaper Fit pills, linhas de configuração) para `wayflex` + `HitTree` único.

---

## 4. Kadenza — Player de Música & Mixer PipeWire (`🧊 Marco 3`)
- Player 3 painéis estilo clássico moderno:
  - Busca SQLite FTS5 rápida (<20ms), capas e tags via `lofty`, playback `rodio`, MPRIS2.
  - Barra de seek com waveform visual.
  - Equalizador gráfico de **10 bandas PipeWire** (`31Hz`–`16kHz`, presets, persistência em `99-krystal-eq.conf`).
  - Zero textos duplicados.
- *Fica estacionado até os Marcos 1 e 2 estarem lisos.*

---

## 5. AI Hub, MCP & Superwhisper (`🧊 Marco 3`)
- Servidor **MCP** nativo, ações globais com texto selecionado, KRunner AI (`Alt+F2`).
- Integração nativa com **Superwhisper** (`Super+D`, modos `offline` / `offline_lite` / `cloud`, indicador no painel).
- Plugins declarativos isolados via `plugin.toml` + sandbox (`bwrap`/env scrub).
- *Fica estacionado em modo manutenção até o núcleo desktop estar redondo.*

---

## 6. Empacotamento Multi-Distro (`✅ Base Real`)
- Repositórios automatizados publicados via GitHub Actions / GitHub Pages:
  - **Arch Linux / Omarchy (`pacman`):** `packaging/arch/PKGBUILD` + `scripts/build-arch-repo.sh`.
  - **Debian / Ubuntu (`apt`):** `packaging/debian/control.in` + `scripts/build-deb-repo.sh`.
  - **Fedora / RHEL (`dnf`):** `packaging/rpm/krystal.spec` + `scripts/build-rpm-repo.sh`.
- **Nota Omarchy:** usuários do Omarchy usam `omarchy update` em vez de `pacman -Syu` direto; instalação pontual via `sudo pacman -Sy krystal`.
- **Princípio de release:** só cortar uma nova tag/release quando o usuário pedir **e** quando a versão entregar uma ótima primeira impressão nos primeiros 30 segundos.

---

## 7. Processo Open Source & Disciplina de Engenharia (`✅ Adotado`)
- **Fluxo padrão GitHub:** **Fork & Pull Request** (`SEU_USUARIO/krystal` → `pedryvo/krystal:main`), documentado no `README.md`.
- **Fatias verticais ("done" = visível e clicável):** nada é marcado como pronto apenas porque um teste headless passou. Deve aparecer certo na tela, responder a clique/teclado e persistir via IPC.
- **Menos largura, mais profundidade:** trocar "Fases enormes" por **Issues pequenas e focadas**, 1 mudança lógica por branch/PR.
- **Referências visuais ricas:** manter `docs/design/` como base viva de estudo (CARI, `frutiger-aero.org`, `7.css`, `Frutiger.js`, Longhorn/Vista, Aqua, Crystal SVG).
