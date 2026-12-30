# Ideias — Visual, Temas, Shell, Menus, Cursores & Landing Page

Todas as ideias estéticas e de experiência do usuário (UX) do **Krystal**.

> Veja também a base técnica de pesquisa em [`../design/README.md`](../design/README.md).

---

## 1. Identidade & Rebranding Total (`✅ Real`)
- Nome oficial único: **Krystal** (zero referências legadas a nomes antigos no código, CLI, pacotes, README, assets ou `reference/`).
- Nomes próprios dos apps principais:
  - **Krate** — gerenciador de arquivos.
  - **Kadenza** — player de música & mixer PipeWire.
  - **Krystal Control Center** (`krystal-control`) — central de configurações.
  - **Krystal Spotlight** — lançador central estilo macOS com fundo vitral.

---

## 2. Sistema de Temas & Design System (`🟡 Parcial`)
- **Design System formal (KDS) criado com Google Stitch** (`docs/design/DESIGN.md`) — para o gerenciador de janelas ter tokens consistentes de cor, raio, elevação, bordas e tipografia.
- **Temas planejados/criados:**
  - `frutiger-aero` *(carro-chefe)* — vidro luminoso anos 2006–2008, brilho especular superior, borda dupla e sombras suaves.
  - `dark-aero` — safira meia-noite translúcido.
  - `metro` — tema Windows 8 plano (`0px`), alto contraste WCAG 2.1 AA azul cobalto (`#006EC9`).
  - `plastik` — clássico 2005 com bevels 3D de 1px.
  - `liquid-glass` — gel brilhante estilo Mosfet Liquid.
  - `aqua-fruit-2000` — estilo iMac G3 / OS X Jaguar–Panther.
- **Hot Reload completo** de temas, ícones, fontes e cursores no compositor, shell, apps e sincronização externa (terminais, GTK, Qt).
- **Pacote de ícones em formato padrão da comunidade open-source:** Freedesktop XDG (`assets/icons/krystal/` + `index.theme`) para funcionar em qualquer DE e aceitar temas XDG externos (`Papirus`, `Breeze`, `Adwaita`, etc.).

---

## 3. Botões de Janela (SSD Chrome) (`🟡 Parcial`)
- **Múltiplas opções ortogonais** ao lado (`left` / `right`) — ideia inspirada na comparação entre os quadrados clássicos e as bolinhas do macOS:
  1. `plastik_bevel` *(com botão `×` vermelho de alto contraste corrigido)*
  2. `aqua_dots` *(traffic lights macOS)*
  3. `aero_glass` *(pílulas conectadas Vista/7)*
  4. `liquid_orb` *(esferas translúcidas com duplo gloss)*
  5. `longhorn_tabs` *(abas foscas)*
  6. `minimal_pill` *(cápsula minimalista)*
  7. `metro_flat` *(retângulo `0px` Windows 8)*
- **Ideia futura (`🧊 Estacionado`):** permitir pré-visualização interativa de cada estilo de botão diretamente no Control Center e customização de hover/press glow.

---

## 4. Menus Iniciar & Dock (`🟡 Parcial`)
- Poder escolher no **Control Center** o estilo de menu do shell, sempre com estética vitrificada (ou Metro flat) e aceleração GPU:
  - **Krystal / XFCE-style** cascading menu.
  - **Windows 95/98** clássico compacto (abertura instantânea).
  - **Windows XP** Luna dual-pane.
  - **Windows Vista / 7** Aero glass com busca embutida.
  - **Windows 8 Start Screen** em **tela cheia** com Live Tiles e animação *Zoom Tiles*.
  - **macOS Aqua Dock** flutuante vitrificada com magnificação por mola.
- **Animação padrão ao abrir menus/janelas:** **Wobbly** como identidade visual do Krystal (com opção *Instant* para Win 95 e *Zoom Tiles* para Win 8).
- **Ideia de polimento (`🟡 Parcial`):** cada variante de menu deve ser desenhada com `wayflex` (layout + `HitTree` únicos) e inspecionada ao vivo — antes de adicionar novas variantes.

---

## 5. Quick Settings / Central Rápida Estilo Windows 11 (`✅ Real`)
- Popover no canto direito da barra/dock em todos os estilos de menu:
  - Toggle de **Wi-Fi** (+ seleção de rede).
  - Toggle de **Bluetooth** (+ seleção de dispositivo).
  - **DND / Focus Mode**, **Night Light**, **Perfil de Energia** (`Saver` / `Balanced` / `Perf`), **Screenshot**.
  - Sliders de **Volume** (PipeWire/`wpctl`) e **Brilho** (`brightnessctl`).
  - Indicador de bateria + atalho para o Control Center.
- Backends reais via CLI agora (`nmcli`, `bluetoothctl`, `wpctl`, `brightnessctl`, `powerprofilesctl`); migração futura para **`zbus`** nativo (`🧊 Estacionado`).
- Já migrado 100% para uma única árvore **`wayflex`** (`paint` + `HitTree`).

---

## 6. Krystal Spotlight (Vitral) (`🟡 Parcial`)
- Lançador central no meio da tela inspirado no **Spotlight do macOS** (`Super+Space` / `Alt+F2`).
- **Fundo sempre vitral** (frosted glass translúcido com blur GPU rápido e responsivo).
- **Tipografia HiDPI** bem nítida e bonita (`cosmic-text` premultiplicado).
- Busca unificada: aplicativos, arquivos (índice SQLite incremental), cálculos rápidos, notas e deep-links do Control Center.
- Preview rápido estilo Quick Look.

---

## 7. Cursores (Temas, Transparência & Tamanho) (`🟡 Parcial`)
- Gerenciador de **tema de cursor** dentro do Control Center.
- **Específico do Krystal:** cursor **vitrificado, transparente, menor e elegante** (cores Frutiger Aero azul/branco), renderizado pela GPU.
- Opção de alternar entre cursores **vitrificados/transparentes** e **opacos**.
- Coleção histórica planejada (`🧊 Estacionado` para polimento individual):
  - Windows 95, 98, XP, Vista, Windows 7
  - macOS clássicos & Aqua
  - Krystal Aero Glass

---

## 8. Wallpaper & Gerenciador de Wallpaper (`🟡 Parcial`)
- Wallpaper conceito misturando o **clássico campo/horizonte do Windows XP (Bliss)** com **elementos vitrificados, cores vivas e estética Frutiger Aero** (gerado em altíssima qualidade via modelo de imagem).
- Gerenciador completo no **Control Center → Appearance**:
  - Escolha de arquivo/imagem.
  - Todos os modos clássicos de ajuste: **Fill / Crop (Cover)**, **Fit (Contain)**, **Stretch**, **Center (1:1)**, **Tile**, **Zoom (1.15×)**.

---

## 9. Página do Projeto (GitHub Pages) (`✅ Real` / `🧊 Evoluções`)
- Visual **Frutiger Aero / anos 2000** com rigor de UX e diagramação (não genérico/pobre).
- **Logo animada modernizada** (octaedro Ramiel + anéis orbitais contra-rotativos — sincronizada também com o Stitch).
- **Miniatura social (Open Graph / Twitter card)** sem texto vazando de retângulos.
- **Mobile responsivo** (footer em fluxo estático, nunca suspenso sobre o conteúdo).
- **Tradução automática por idioma do navegador** em JS embutido (`PT` / `EN` / `ES`).
- **Ideias futuras (`🧊 Estacionado`):** mais exemplos visuais interativos do Spotlight e micro-animações Lottie.
