# Krystal — Banco de Ideias & Visão do Produto

Este diretório preserva **todas as ideias, inspirações e decisões de arquitetura** levantadas durante a construção do **Krystal** — para que nenhuma ideia boa se perca enquanto mantemos foco disciplinado no que entra em cada marco.

> [!IMPORTANT]
> **Regra de foco (pós-revisão de arquitetura):** ideia boa não é tarefa para fazer tudo ao mesmo tempo. Cada item aqui tem um **status real** e um **marco sugerido**. Enquanto o núcleo não passar no teste de *dogfooding* (usar o Krystal por 1 hora real sem dor), itens de `Backlog` ficam estacionados aqui.

---

## Índice

| Documento | Conteúdo |
| :--- | :--- |
| **[visual-themes-shell.md](visual-themes-shell.md)** | Identidade Krystal, Frutiger Aero / Dark Aero / Metro / Plastik / Liquid / Aqua, 7 estilos de botão de janela, cursores vitrificados/opacos, gerenciador de wallpaper, 6 estilos de Menu Iniciar / Dock, Quick Settings (Win 11), Spotlight Vitral, ícones XDG e GitHub Pages. |
| **[compositor-gpu-effects.md](compositor-gpu-effects.md)** | Pipeline GPU-first, DRM/KMS bare-metal multi-GPU, Compiz / Wobbly Windows (e slider de intensidade), efeitos de abrir/fechar/minimizar, logging para debug, HiDPI fracionário e fluxo de dev com *hot reload* ao vivo. |
| **[apps-architecture-tooling.md](apps-architecture-tooling.md)** | `wayflex` (pure-Flexbox, zero CSS Grid, agnóstico de renderer), **Krate** (referência Folio/Omarchy), **Kadenza** (EQ PipeWire), **Control Center** unificado (fontes, temas, cursores, wallpapers, menus, wobbly), IA/Superwhisper, repositórios Arch/Deb/RPM e fluxo open-source (Fork & PR). |

---

## Legenda de Status

| Tag | Significado |
| :--- | :--- |
| `✅ Real` | Implementado, testado e funcionando visivelmente na sessão. |
| `🟡 Parcial` | Código/estrutura existe, mas precisa de polimento real, ligação GPU ou validação em sessão diária. |
| `🧊 Estacionado` | Ideia ótima preservada para depois — fora do escopo imediato para não espalhar energia. |

---

## Estratégia de Foco em 3 Marcos

1. **Marco 1 — "Usável por 1 hora" (Dogfooding + DRM/KMS)**
   - Login real em DRM/KMS, abrir terminal/navegador/arquivos, arrastar/redimensionar/fechar janelas, foco confiável, HiDPI sem borrão ou duplo-scale, zero crash.
   - Critério de pronto: usar de verdade no dia a dia.

2. **Marco 2 — "Núcleo Polido & GPU Real"**
   - **1 tema carro-chefe** (`frutiger-aero`) + **1 contraste** (`metro` 0px) no centro das atenções.
   - **Wobbly com deformação real de malha 4×4 em GLES** (não apenas offset translacional).
   - **Control Center** e **Krate** 100% em `wayflex` (mesma árvore para layout, pintura e `HitTree`).
   - Fluxo de estudo no gerenciador de arquivos do Omarchy/Folio para fechar o ciclo principal do Krate.

3. **Marco 3 — "Primeira Impressão v0.1 Beta"**
   - Só depois dos Marcos 1 e 2 sólidos, reabrir espaço para `kadenza`, os outros estilos de Menu Iniciar/Dock, novos efeitos Compiz, extras de IA e mais pacotes/distros.
