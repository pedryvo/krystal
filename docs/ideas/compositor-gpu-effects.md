# Ideias — Compositor, GPU, Efeitos Wobbly & Infraestrutura

Todas as ideias de baixo nível do compositor Wayland (`Smithay`), renderização em GPU, efeitos de janela e diagnóstico.

---

## 1. Tudo Visual na GPU (GPU-First) (`🟡 Parcial`)
- Princípio de arquitetura: **deixar a GPU renderizar tudo que é visual** e reservar a CPU para lógica, cálculos, indexação e I/O.
- Componentes já presentes:
  - Shaders GLES `#version 100` para transições de área de trabalho virtual (`gpu_transitions.rs`).
  - `GlesWobblyRenderer` (malha 4×4 de mola).
  - `TextureAtlas` com shelf-packing e SDF para SSD chrome (`gpu_renderer.rs`).
  - Dual Kawase Blur para superfícies vitrais (Spotlight, menus, painéis).
- **Próximo passo crítico (`Marco 2`):** ligar a malha real `GlesWobblyRenderer` no loop de apresentação das janelas para que os **pixels deformem de verdade na GPU**, não apenas via deslocamento translacional `(dx, dy)`.

---

## 2. Efeitos de Janela Estilo Compiz (`🟡 Parcial`)
- **Pergunta registrada:** *"Vale a pena reescrever o Compiz em Rust?"*
  - **Decisão:** **Não** clonar o Compiz inteiro (décadas de C++/X11). Reimplementar **apenas a matemática e os shaders essenciais em GLES** — começando por um **Wobbly Windows impecável na GPU**.
- Efeitos desejados:
  - **Arrastar:** `Wobbly` *(padrão)*, `JellyBounce`, `None`.
  - **Abrir / Fechar / Minimizar:** `MagicLamp`, `ZoomFade`, `BurnDissolve`, `None`.
- **Slider & Níveis de Intensidade do Wobbly no Control Center (`✅ Real`):**
  - Slider clicável `0%–100%` + 5 pílulas (`Off 0%`, `Light 25%`, `Classic 50%`, `Jelly 75%`, `Extreme 100%`).
  - Atualização instantânea no compositor via `compositor.effects.set` IPC (`effect`, `preset`, `stiffness`, `friction`, `max_offset_px`).
  - Persistido em `~/.config/krystal/control_center.toml`.
- **Ideia futura (`🧊 Estacionado`):** arraste contínuo no slider (além de clicar nos segmentos/níveis) e visualização em tempo real com uma mini-janela de teste dentro do Control Center.

---

## 3. DRM/KMS Bare-Metal Multi-GPU (`✅ Base Real` / `🟡 Dogfooding`)
- Pipeline bare-metal real com:
  - `OutputDamageTracker` + `GbmBufferedSurface` + `linux-dmabuf` + `PopupManager` + pacing por VBlank.
  - Alocação única de CRTC por monitor.
  - `LibinputEventBridge` para SSD, cursor e layer-shell.
  - Troca de VT (`Ctrl+Alt+F1..F12`) e saída de emergência (`Ctrl+Alt+Backspace`).
- **Requisito multi-GPU:** funcionar com **qualquer placa de vídeo** suportada pelos drivers do kernel Linux (AMD, Intel, NVIDIA/nouveau, virtio-gpu), sem acoplar a uma GPU específica.
- **Marco 1:** fazer logout no Omarchy, entrar no Krystal bare-metal via greeter/SDDM e validar estabilidade real por 1 hora (incluindo rodar o Antigravity dentro da própria sessão Krystal).

---

## 4. Sistema de Logs & Diagnóstico (`✅ Real`)
- Motivado por falhas iniciais de inicialização onde não havia visibilidade.
- Todos os logs ficam gravados em `~/.local/state/krystal/logs/` (`compositor.log`, `dev-live.log`).
- Comando `krystal doctor --json` para diagnosticar GPU/DRM, sockets, PipeWire, Superwhisper, portais e fontes.
- **Ideia futura (`🧊 Estacionado`):** aba visual de *Diagnostics / Logs* dentro do Control Center com botão "Copiar diagnóstico para issue".

---

## 5. HiDPI Fracionário & Zero Double-Scale (`🟡 Parcial`)
- Suporte nativo a escalas fracionárias (`1.0×`, `1.25×`, `1.5×`, `2.0×`).
- Regra crítica: buffers físicos (`MemoryRenderBuffer` com `scale = 1`) **devem sempre receber `logical_size` explícito** ao montar `MemoryRenderBufferRenderElement`, evitando o bug de duplo-scale em `1.5×`/`2×` que desalinhava o botão `X`.
- Usar `wayflex::PhysicalRect` com snap de bordas (`x0`/`x1`, `y0`/`y1`) para eliminar frestas de 1px entre painéis adjacentes.

---

## 6. Fluxo de Desenvolvimento Live / Hot Reload (`🟡 Parcial`)
- Objetivo: abrir a sessão Krystal e rodar o Antigravity dentro dela para editar, compilar, recarregar e **ver o resultado praticamente em tempo real**.
- Scripts existentes:
  - `scripts/dev-live.sh start` — compila e abre sessão aninhada `--backend winit`.
  - `scripts/dev-live.sh build-drm` — compila suíte completa com DRM/KMS.
  - `scripts/dev-live.sh install-greeter-dev` — adiciona `Krystal (Dev Live — DRM)` ao SDDM.
  - `scripts/dev-live.sh reload <app>` — recompila/reabre app isolado.
- **Ideia futura (`🧊 Estacionado`):** watch automático (`cargo watch` ou script leve) com recarga seletiva de `shell-kicker` / apps sem derrubar a sessão.
