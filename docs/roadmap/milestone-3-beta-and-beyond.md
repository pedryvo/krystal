# Marco 3 — "Primeira Impressão v0.1 Beta" & Backlog Descongelável

> **Pergunta que define este marco:** *Se um desenvolvedor Linux que nunca ouviu falar do Krystal instalar hoje pelo repositório Arch/Debian/Fedora, ele vai gostar dos primeiros 30 segundos?*

Este marco só abre depois dos **[Marco 1](milestone-1-daily-driver.md)** e **[Marco 2](milestone-2-visual-gpu-polish.md)** estarem validados no uso real.

---

## 1. Critérios para Cortar a Primeira Release Beta
- [ ] Instalação limpa em Arch/Omarchy (`pacman -Sy krystal`), Fedora (`dnf`) e Debian/Ubuntu (`apt`).
- [ ] Tela inicial convidativa: wallpaper Bliss vitrificado, cursor Krystal Aero menor e elegante, barra limpa, menu abrindo com animação suave.
- [ ] Screenshots e vídeo curtos reais no `README.md` e no GitHub Pages (nenhuma imagem desatualizada ou mockup que não bate com o app real).
- [ ] Checklist completo de CI verde (`fmt`, `clippy -D warnings`, `drm-kms`, testes e empacotamento).
- [ ] Notas de release honestas listando o que funciona bem e o que ainda é experimental.

---

## 2. Itens Estacionados (descongelar UM por vez, em Issues separadas)
Tudo abaixo está documentado em **[`../ideas/`](../ideas/README.md)** — só volta para a fila depois da beta:

1. **Kadenza (`app-amarok`) + Mixer PipeWire 10 bandas (`krystal-audio`)** — redesenho interno completo em `wayflex` + waveform seek bar.
2. **Demais estilos de Menu Iniciar / Dock** (`Win95`, `WinXp`, `Win8Start` em tela cheia com *Zoom Tiles*, `MacOsDock` com magnificação).
3. **Efeitos extras de janela** (`MagicLamp`, `BurnDissolve`, `JellyBounce`, `ZoomFade`) ligados em shaders GLES reais.
4. **Coleção completa de cursores históricos** (Win 95/98/XP/Vista/7, macOS clássicos) + toggle vitrificado/opaco refinado.
5. **Temas secundários** (`dark-aero`, `plastik`, `liquid-glass`, `aqua-fruit-2000`) e pré-visualização ao vivo de estilos de botão.
6. **Quick Settings nativo via `zbus`** (substituindo chamadas CLI `nmcli`, `bluetoothctl`, `wpctl`, `brightnessctl`).
7. **Krystal Spotlight (Vitral)** com blur Dual-Kawase GPU real e preview instantâneo.
8. **AI Hub, MCP & Superwhisper** (polimento de UX e segurança de plugins `bwrap`).
9. **GitHub Pages** com micro-animações Lottie e mais demonstrações interativas.

---

## 3. Regra de Saúde do Projeto
Se a qualquer momento um item do backlog começar a quebrar o núcleo (Marco 1 ou 2), **ele volta para a branch/Issue** — o núcleo estável tem prioridade absoluta.
