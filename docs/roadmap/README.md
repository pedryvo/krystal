# Krystal — Novo Roadmap de Engenharia (v0.1 Real)

> *"Talk is cheap. Show me the pixels that actually work when you click them."*

Este roadmap marca a transição do **Krystal** de uma fase de prototipagem rápida (*"fazer caber tudo"*) para uma fase de **engenharia consciente, lenta e profunda** (*"fazer o essencial funcionar de forma impecável todos os dias"*).

Todas as ideias antigas e futuras continuam preservadas em **[`../ideas/`](../ideas/README.md)**. Aqui entra **apenas o que precisa ser verdade para o Krystal ser um desktop confiável**.

---

## Estrutura do Roadmap

| Documento | Objetivo |
| :--- | :--- |
| **[engineering-manifesto.md](engineering-manifesto.md)** | As regras de trabalho do projeto: definição real de *done*, política de branches/PRs, foco, testes reais e quando congelar ou cortar escopo. |
| **[milestone-1-daily-driver.md](milestone-1-daily-driver.md)** | **Marco 1 — "Usável por 1 hora":** estabilidade bare-metal DRM/KMS, foco, input, SSD, HiDPI e ciclo básico sem crashes. |
| **[milestone-2-visual-gpu-polish.md](milestone-2-visual-gpu-polish.md)** | **Marco 2 — "Núcleo Polido & GPU Real":** Wobbly real em malha GLES 4×4, `frutiger-aero` + `metro`, `wayflex` como fonte única no Control Center e no Krate (inspirado no Folio/Omarchy). |
| **[milestone-3-beta-and-beyond.md](milestone-3-beta-and-beyond.md)** | **Marco 3 — "Primeira Impressão v0.1 Beta":** critérios para descongelar `kadenza`, outros menus/docks, cursores históricos, IA/Superwhisper e cortar a primeira release beta de verdade. |

---

## Escopo Congelado vs. Núcleo Ativo

| Área | Status durante Marcos 1 e 2 | Regra |
| :--- | :--- | :--- |
| `compositor` (DRM/KMS + winit + SSD + input + focus) | **🟢 Ativo (prioridade máxima)** | Tudo que atrapalha usar por 1 hora vem antes de qualquer coisa. |
| `wayflex` (`v0.2.x`) | **🔒 Congelado** | Só altera se o Krystal bater em uma limitação real comprovada. |
| `theme-engine` (`frutiger-aero` + `metro`) | **🟢 Ativo** | Só 2 temas no foco principal: 1 vidro (`frutiger-aero`) + 1 plano 0px (`metro`). |
| `shell-kicker` (barra + 1 menu + Quick Settings) | **🟢 Ativo** | 1 menu funcional e bonito antes de polir as outras 5 eras. |
| `krystal-control` (`app-utils`) | **🟢 Ativo** | Terminar migração `wayflex` (layout + `HitTree` único) + controles reais via IPC. |
| `krate` (`app-files`) | **🟢 Ativo** | Ciclo principal de arquivos impecável, estudando UX do Folio/Omarchy. |
| `kadenza` (`app-amarok`) & `krystal-audio` | **🧊 Estacionado** | Modo manutenção apenas (não quebrar build/testes). |
| `ai-hub`, Spotlight avançado, Superwhisper | **🧊 Estacionado** | Reabre no Marco 3. |
| Outros temas, botões, cursores, menus extras | **🧊 Estacionado** | Não deletar — apenas parar de gastar energia até o núcleo brilhar. |
| Novas releases/tags no GitHub | **🔒 Bloqueadas até critério** | Só cortar tag quando um estranho tiver boa impressão nos primeiros 30 segundos. |
