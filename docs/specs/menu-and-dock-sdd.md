# Spec-Driven Development (SDD): Krystal Menu Iniciar & Dock Multi-Perfil

> **Status:** Especificação Mestre v1.0 (em implementação incremental a partir da `v0.1.0-alpha.17`)
> **Crates envolvidos:** `theme-engine`, `shell-kicker`, `compositor`, `app-utils` (`krystal-control`), `krystal-protocol`

---

## 1. Visão e Princípios Inegociáveis

1. **Vitrificado & GPU-First:** todas as superfícies de menu, barra, pílulas e dock usam material translúcido (`BlurConfig` / Dual Kawase Blur em OpenGL ES), borda dupla `1px` clara e brilho diagonal/especular vindo exclusivamente de `theme-engine::ThemeManifest` (zero cores *hardcoded*).
2. **Um único contrato de dados, 6 apresentações visuais:** todos os perfis leem o mesmo catálogo `.desktop` (`freedesktop-desktop-entry`), favoritos fixados, busca rápida e ações de sessão (*Lock*, *Logout*, *Reboot*, *Power Off*).
3. **Interação imediata e previsível:** clique no orbe/botão **K** ou atalho de teclado abre/fecha em `< 16ms`, com captura de foco de teclado (`KeyboardInteractivity::Exclusive` / `OnDemand`), `Esc` para fechar, clique fora para fechar, setas para navegar e *type-to-filter*.
4. **Roteamento de input explícito no compositor:** o compositor **sempre** faz hit-test em `wlr-layer-shell` (`Overlay` → `Top`) **antes** de `state.space` (janelas comuns), garantindo que cliques e hover no painel e nos popups sempre cheguem ao `shell-kicker`.

---

## 2. Contratos de Dados (Rust — já congelados em `theme-engine`)

```rust
pub enum MenuShellStyle {
    KrystalKicker, // Classic Krystal / XFCE cascading menu + bottom taskbar
    Win95,         // Windows 95/98 classic compact 2-column Start Menu
    WinXp,         // Windows XP Luna dual-pane Start Menu (Apps | Places)
    WinVista,      // Windows Vista/7 Aero frosted-glass Start Menu + search
    Win8Start,     // Windows 8 animated full-screen Live Tiles Start Screen
    MacOsDock,     // macOS Aqua floating vitrified glass Dock with magnification
}

pub enum MenuAnimationStyle {
    Slide,        // Slide suave vertical/horizontal (200ms ease_out_cubic)
    ZoomTiles,    // Zoom + stagger das tiles (Windows 8, 260ms ease_out_cubic)
    SpringBounce, // Mola parabólica (macOS Dock, SpringSimulation)
    Instant,      // 0ms (respeita reduce_motion automaticamente)
}
```

### Contrato de IPC (Hot-Reload ao vivo)
- Arquivo persistido: `~/.config/krystal/control_center.toml` (`menu_shell_style`, `menu_animation_style`, `theme_preset`, `window_button_style`, `cursor_preset`, `cursor_material`, `wallpaper_path`, `wallpaper_fit`).
- Notificação JSON-RPC sobre `$XDG_RUNTIME_DIR/krystal/compositor.sock`:
  - `theme.reloaded` (atualiza paleta, blur, `window_button_style`, wallpaper e `shell-kicker`).
  - `shell.menu_style.set` `{ "style": "win-vista", "animation": "slide" }` (próxima etapa para troca instantânea sem reiniciar `shell-kicker`).

---

## 3. Especificação Detalhada dos 6 Perfis

### 3.1 `krystal-kicker` (Krystal / XFCE Cascading)
- **Âncora `wlr-layer-shell`:** `Layer::Overlay`, `Anchor::BOTTOM | Anchor::LEFT`.
- **Layout:** barra lateral fina com gradiente de acento + lista vertical de categorias (com submenus em cascata ao passar o mouse) + busca rápida no rodapé + ações de sessão.
- **Material:** painel translúcido com blur + borda dupla `1px` `highlight` (`#ffffff99`).
- **Botão fechar / power:** rodapé com botões vítreos (`Lock`, `Logout`, `Restart`, `Shutdown`).

### 3.2 `win95` (Windows 95/98 Start)
- **Âncora:** `Layer::Overlay`, `Anchor::BOTTOM | Anchor::LEFT`.
- **Layout:** coluna lateral vertical estreita com marca (`KRYSTAL`), lista compacta de 1 coluna com divisórias nítidas e submenus laterais.
- **Material:** herda o tema atual (modo vitrificado suave no `frutiger-aero` ou chanfro rígido `1px` no `plastik`).

### 3.3 `win-xp` (Windows XP Luna Dual-Pane)
- **Âncora:** `Layer::Overlay`, `Anchor::BOTTOM | Anchor::LEFT`.
- **Layout:** cabeçalho superior arredondado com avatar/usuário + corpo dividido em **2 colunas**:
  - **Esquerda:** apps fixados + recentes + botão `All Programs ▸`.
  - **Direita:** atalhos de sistema (`Krate`, `Pictures`, `Kadenza`, `Control Center`, `Terminal`, `Network`).
  - **Rodapé:** `Log Off` / `Turn Off`.
- **Material:** cabeçalho vítreo colorido pelo `accent` + painel translúcido em camadas.

### 3.4 `win-vista` (Windows Vista/7 Aero Glass)
- **Âncora:** `Layer::Overlay`, `Anchor::BOTTOM | Anchor::LEFT`.
- **Layout:** moldura de vidro espesso (borda dupla `1px` + brilho diagonal 54°), avatar flutuante no topo direito, lista esquerda + coluna direita translúcida + **barra de busca instantânea integrada no rodapé esquerdo** + botão **`Shut down ▾`** vítreo no rodapé direito.
- **Material:** Dual Kawase Blur completo (`passes = 3`, `opacity = 0.72`).

### 3.5 `win8-start` (Windows 8 Live Tiles)
- **Âncora:** `Layer::Overlay`, `Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT` (fullscreen overlay).
- **Layout:** fundo vitrificado borrado sobre o wallpaper + cabeçalho `Start` + avatar no topo direito + grade de **Live Tiles** coloridas/vitrificadas (1×1, 2×1, 2×2) para apps, clima (`21°C`), CPU (`sysmon`), música (`Kadenza`) e arquivos (`Krate`).
- **Animação obrigatória (`ZoomTiles`):**
  - Entrada: scale `0.94 → 1.0`, opacity `0 → 1`, *stagger* horizontal por coluna (`18ms` por tile).
  - Hover: inclinação/glow sutil (`draw_cursor_tracking_glow`).
  - Clique: *press tilt* (0.97) antes de lançar o app.

### 3.6 `macos-dock` (macOS Aqua Floating Glass Dock)
- **Âncora:** `Layer::Top`, `Anchor::BOTTOM`, margem inferior `8px` (pílula flutuante centralizada).
- **Layout:** plataforma de vidro translúcido com reflexo especular inferior + ícones **Crystal SVG** (`Krate`, `Kadenza`, `Terminal`, `krystal-control`, separador de vidro, apps abertos com ponto indicador luminoso, lixeira).
- **Animação obrigatória (`SpringBounce`):**
  - Magnificação parabólica no hover: escala `1.0 → 1.45` conforme distância do ponteiro (`exp(-d² / 2σ²)`).
  - Ao abrir app: pequeno *bounce* vertical amortecido (`SpringSimulation`).

---

## 4. Máquina de Estados & Interação

```mermaid
stateDiagram-v2
    [*] --> Closed
    Closed --> Opening: Clique no K / Super / Alt+F1
    Opening --> Open: Animação concluída (MenuAnimationStyle)
    Open --> Filtering: Usuário digita texto
    Filtering --> Open: Campo limpo
    Open --> Launching: Enter / Clique em app
    Filtering --> Launching: Enter / Clique em resultado
    Launching --> Closing: Dispara .desktop exec
    Open --> Closing: Esc / Clique fora / Clique no K
    Closing --> Closed: Animação reversa concluída
```

### Garantias de Qualidade (Invariantes)
1. **Hit-test determinístico:** `layer_under(Overlay | Top | Bottom, pos)` sempre tem prioridade sobre `state.space.element_under(pos)` no compositor.
2. **Focus & Dismissal:** clicar fora do popup fecha o menu sem bloquear o clique no app alvo quando apropriado.
3. **Respeito a `reduce_motion`:** se `manifest.motion.reduce_motion == true`, toda animação cai automaticamente para `Instant`.
4. **Contraste WCAG 2.1:** todos os rótulos usam `text_on_panel` / `text_on_titlebar` / `text_on_accent` validados por `contrast_ratio >= 4.5`.

---

## 5. Plano de Implementação em Fases

| Fase | Escopo | Status |
|---|---|---|
| **M0 — Contratos & KControl** | `MenuShellStyle`, `MenuAnimationStyle`, persistência e seletores em `krystal-control` | ✅ Concluído (`alpha.13`) |
| **M1 — Input Routing Layer-Shell** | Hit-test `layer_map.layer_under(Overlay \| Top \| Bottom)` antes de `state.space` em `backend_winit.rs` (destrava abertura real do menu ao clicar no orbe **K**) | ✅ Concluído (`alpha.17`) |
| **M2 — Renderers `win95` / `win-xp` / `win-vista`** | Renderização vitrificada específica para cada perfil no `shell-kicker/src/menu.rs` + botão fechar/power temático | 🔜 Próximo |
| **M3 — `win8-start` Live Tiles + GPU Stagger** | Grid fullscreen vitrificado + animação `ZoomTiles` em GLES | 🔜 Próximo |
| **M4 — `macos-dock` Flutuante + Magnificação** | Dock centralizada com ícones Crystal SVG e `SpringBounce` | 🔜 Próximo |
| **M5 — IPC `shell.menu_style.set` ao vivo** | Hot-reload instantâneo ao trocar perfil no `krystal-control` | 🔜 Próximo |
