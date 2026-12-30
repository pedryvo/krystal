# Marco 1 — "Usável por 1 Hora" (Estabilidade & DRM/KMS)

> **Pergunta que define este marco:** *Consigo fazer logout do Omarchy, entrar no Krystal e trabalhar por 60 minutos reais sem precisar fugir para outro DE?*

---

## 1. Objetivo
Tornar o núcleo do **compositor (`Smithay`) + sessão DRM/KMS + barra/menu** estável, responsivo e previsível em hardware real. Zero foco em "novidades bonitas" até este marco fechar.

---

## 2. Especificações & Invariantes

### 2.1. Sessão DRM/KMS & Multi-GPU
- Inicialização limpa via greeter/SDDM (`krystal-session --backend drm`) ou TTY.
- Alocação de um CRTC único por monitor conectado, sem travar caso haja saídas desconectadas ou múltiplos monitores.
- Funcionar sobre drivers padrão do kernel Linux (`amdgpu`, `i915`/`xe`, `nouveau`, `virtio-gpu`) via GBM/EGL/`linux-dmabuf` — zero código específico de uma única placa.
- Saída de emergência garantida: **`Ctrl+Alt+Backspace`** encerra a sessão de forma limpa; **`Ctrl+Alt+F1..F12`** troca de VT sem travar o input.

### 2.2. Janelas, Foco, Input & Popups
- Abrir, focar, mover, redimensionar, minimizar, maximizar e fechar janelas nativas Wayland (terminal, navegador, Antigravity, apps Krystal) sem travar.
- Popups (`xdg_popup`) — menus de contexto, dropdowns e menus do Electron — aparecem **sempre acima** da janela pai e respondem a cliques corretamente.
- Botões da titlebar SSD (`×`, `−`, `□`) **visíveis com contraste real** e alinhados exatamente ao seu hitbox em `1.0×`, `1.25×`, `1.5×` e `2.0×`.

### 2.3. HiDPI & Escala Fracionária
- Nenhum buffer físico (`MemoryRenderBuffer` com `scale = 1`) pode ser renderizado sem `logical_size` explícito.
- Cursor nítido, proporcional e alinhado ao hotspot real (sem salto de posição ao clicar).

### 2.4. Logs & Recuperação
- Todo erro relevante de compositor, shell ou app é gravado em `~/.local/state/krystal/logs/`.
- Se um app do shell morrer, o compositor **não** cai junto.
- `krystal doctor --json` continua reportando status real de GPU, sockets, áudio e fontes.

---

## 3. Lista de Tarefas Focadas (Backlog do Marco 1)
- [ ] Rodar uma sessão real DRM/KMS de 1 hora (anotar **todos** os bugs concretos em Issues separadas).
- [ ] Corrigir qualquer travamento, engasgo ou tela branca com apps pesados (navegador / Electron / Antigravity).
- [ ] Validar `Ctrl+Alt+F2` (troca de VT) e retorno à sessão sem perder foco ou input.
- [ ] Validar cliques e atalhos de teclado básicos (`Super+Return`, `Super+E`, `Super+C`, `Super+Q`, `Alt+Tab`, `Super+1..4`).
- [ ] Confirmar persistência das configs em `~/.config/krystal/` após logout e login.

---

## 4. Critério de Saída (Definition of Done)
- [ ] **60 minutos contínuos** de uso real em DRM/KMS sem crash nem tela congelada.
- [ ] Todos os botões SSD (`−`, `□`, `×`) perfeitamente visíveis e clicáveis em `1.0×` e `1.5×`.
- [ ] Zero erro `ERROR` inesperado em `~/.local/state/krystal/logs/compositor.log`.
- [ ] Todos os comandos do portão obrigatório em [`engineering-manifesto.md`](engineering-manifesto.md) verdes.
