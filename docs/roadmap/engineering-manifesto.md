# Manifesto de Engenharia — Como o Krystal é Desenvolvido

Este documento define a disciplina técnica do **Krystal**. Não é burocracia — é o antídoto contra o erro mais comum em projetos grandes: **ter 20 subsistemas "quase prontos" e nenhum que dê gosto de usar.**

---

## 1. Os 6 Princípios Inegociáveis

### 1.1. "Done" significa que um humano viu, clicou e usou
Um teste unitário que aloca um `Pixmap` ou valida uma string GLSL **não prova que a feature funciona**. Uma tarefa só é marcada como concluída quando passa nos 3 critérios abaixo:
1. **Visual:** aparece corretamente na tela em `1.0×` e `1.5×` HiDPI, sem texto cortado, sem sobreposição e sem duplo-scale.
2. **Interativo:** responde imediatamente a mouse (clique/arrasto/scroll) e teclado dentro da sessão real.
3. **Persistente:** qualquer configuração salva no Control Center / IPC é aplicada ao vivo **e** sobrevive ao reiniciar a sessão.

### 1.2. Dogfooding ou não entra feature nova
Se existe um bug que incomoda ao abrir uma janela, fechar com `×`, arrastar, dar foco ou navegar em pastas, **ele vence qualquer feature nova**. A meta é sempre conseguir trabalhar dentro do Krystal.

### 1.3. Fatias verticais, nunca "camadas horizontais"
Não escreva um shader, um módulo de física, um IPC e um botão no painel em commits separados sem ligá-los de ponta a ponta. O bug clássico que já tivemos — `wobbly_manager` rodando sem deformar a janela e `send_effects_ipc` enviando chaves erradas — só acontece quando se trabalha em camadas desconectadas.

**Forma certa:** uma mudança pequena que liga **UI → IPC → compositor → pixels na tela** de uma vez.

### 1.4. Uma única fonte de verdade para UI (`wayflex`)
Retângulos de pintura e retângulos de clique **nunca** podem ser calculados em dois lugares diferentes. Toda tela nova ou refatorada deve:
- Construir **uma única árvore `wayflex`** (`Node<KrystalPaint>`).
- Calcular layout **uma vez** (`compute_krystal_layout`).
- Pintar a partir dessa árvore (`paint_krystal_layout`) **e** rotear cliques/scroll a partir do mesmo `HitTree`.

### 1.5. Nunca conserte o sintoma — conserte a causa raiz
- Não aumente margens no chute para esconder duplo-scale: passe o `logical_size` correto.
- Não force `unwrap()` silencioso em IPC: registre o erro e valide o schema dos dois lados.
- Não adicione mais um efeito de janela antes do primeiro rodar liso na GPU.

### 1.6. O usuário não liga para o seu número de "Fases"
Fases gigantes viram listas de desejos infinitas. A partir de agora, o trabalho acontece em **Issues pequenas e verificáveis** (uma tarefa = um objetivo claro).

---

## 2. Fluxo Git & Revisão

Mesmo trabalhando sozinho ou em equipe, o fluxo segue o padrão open-source:

- **Contribuidores externos:** **Fork** → branch a partir de `upstream/main` → **Pull Request** para `pedryvo/krystal:main`.
- **Manutenção:** uma mudança lógica por branch/commit usando Conventional Commits (`feat:`, `fix:`, `refactor:`, `docs:`, `test:`, `chore:`).
- **Nunca misturar** refactor estrutural grande com correção de bug no mesmo commit.
- **Releases/tags:** raras e intencionais. Nunca cortar tag para "testar CI" ou com regressão visual conhecida.

---

## 3. Portão Obrigatório Antes de Merge / Push

```bash
cargo fmt --all -- --check
cargo clippy --workspace -- -D warnings
cargo clippy -p compositor --features drm-kms -- -D warnings
cargo test -p theme-engine --lib
cargo test -p compositor --features drm-kms --lib
cargo test -p shell-kicker --lib -- --skip live_tray_service
cargo test -p app-utils --lib
cargo test -p app-files --lib
```

E, para qualquer mudança visual ou de input: **abrir no `./scripts/dev-live.sh start` (ou sessão DRM) e confirmar com os próprios olhos.**
