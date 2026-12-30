# Marco 2 — "Núcleo Polido & GPU Real"

> **Pergunta que define este marco:** *O que o usuário vê nos primeiros 30 segundos já parece um desktop pensado, fluido, coeso e desenhado com cuidado?*

Só comece este marco depois que o **[Marco 1](milestone-1-daily-driver.md)** passar no teste de 1 hora real.

---

## 1. Frentes do Marco 2 (apenas 4, em ordem)

### 1.1. Wobbly Windows REAL na GPU (Malha GLES 4×4)
Hoje o `wobbly_manager` já tem a física de mola, o IPC corrigido e o slider de intensidade (`0%–100%`) no Control Center — e aplica o deslocamento translacional `(dx, dy)` na janela. O próximo salto real de qualidade é:
- **Não** tentar clonar o Compiz inteiro.
- Renderizar a textura da janela **deformada pela malha 4×4 de vértices em GLES** (`GlesWobblyRenderer`) no loop de apresentação do compositor (`backend_winit.rs` e `backend_drm.rs`).
- Manter SSD (titlebar + borda) acompanhando a mesma malha ou deformando em conjunto — zero "título separado do corpo".
- Respeitar em tempo real o slider (`0%` = zero overhead, pula o pass GLES de malha; `25%–100%` = deformação elástica visível e suave a 60+ FPS).

### 1.2. Dois Temas Impecáveis (em vez de seis medianos)
- **`frutiger-aero`** *(carro-chefe)*: vidro luminoso, brilho especular sutil, sombras suaves, contraste AA em **todos** os textos e botões.
- **`metro`** *(contraste & validação)*: plano `0px`, alto contraste cobalto `#006EC9` — excelente para provar que nenhum layout depende de borda arredondada ou sombra para ser legível.
- Os outros 4 temas continuam no repositório, mas não bloqueiam nenhuma entrega deste marco.

### 1.3. `krystal-control` 100% em `wayflex` (Fonte Única)
- Completar a migração interna das seções **Appearance** e **Desktops** para `Node<KrystalPaint>` + `HitTree` único:
  - Theme Cards (`flex-wrap` já feito)
  - Menu/Dock Era Pills (`flex-wrap`)
  - Wallpaper Fit Pills (`flex-wrap`)
  - Slider de Wobbly (suportar **arraste contínuo** com ponteiro, não apenas clique em segmento)
  - Linhas de configuração com alinhamento consistente e truncamento `…` sem nunca encavalar texto.
- Zero titlebar duplicada (somente SSD do compositor).

### 1.4. `krate` (Gerenciador de Arquivos) — Estudo Folio/Omarchy
- Estudar com calma a UX e organização do gerenciador de arquivos do **Omarchy (Folio)** antes de escrever código novo.
- Fechar **um ciclo principal perfeito** usando `wayflex` (layout + `HitTree` únicos):
  1. Barra de topo limpa (`Back`, `Forward`, breadcrumbs clicáveis, alternar modo de vista, toggle de Preview).
  2. Sidebar `Favorites` com itens legíveis e truncamento limpo.
  3. 3 modos sólidos: **Grade (`flex-wrap`)**, **Lista** e **Colunas Miller**.
  4. **Quick Preview (`Space`)** sem travar a UI.
  5. Atalhos de teclado rápidos (setas, `Enter`, `Backspace`, `Space`, `F2`, `Delete`).
  6. Operações de copiar/mover/renomear/apagar confiáveis e testadas em pastas reais.

---

## 2. Critério de Saída (Definition of Done)
- [ ] Ao arrastar uma janela com Wobbly em `50%` ou `100%`, **os cantos da janela deformam visivelmente na GPU** a 60 FPS sem rasgar a titlebar.
- [ ] Trocar entre `frutiger-aero` e `metro` no Control Center atualiza **compositor, barra, menu, Quick Settings e Krate** em tempo real.
- [ ] Zero texto sobreposto ou cortado sem `…` em `1.0×` e `1.5×` no Control Center e no Krate.
- [ ] `krate` usado como gerenciador de arquivos real durante 1 semana de uso sem irritar.
