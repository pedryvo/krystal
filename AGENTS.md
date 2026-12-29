# `AGENTS.md` — Regras Obrigatórias para Agentes e Desenvolvedores

## Regras Inegociáveis
1. **Nunca altere arquivos dentro de `reference/`** (modo somente leitura para extração de Crystal SVG, paletas e especificações).
2. **Zero estilos hardcoded:** Nenhum componente de UI ou plugin pode definir cores, raios de borda, sombras ou fontes fixas — tudo vem de `crates/theme-engine`.
3. **HiDPI nativo obrigatório:** Toda renderização de texto e ícone deve respeitar o `scale_factor` físico informado pelo compositor (`cosmic-text` + `resvg`).
4. **IA segura:** Toda operação destrutiva ou em lote do `ai-hub` no `app-files` exige confirmação explícita do usuário via prévia (*diff*).
5. **Gate de qualidade antes de concluir qualquer tarefa:**
   - `cargo check -p <crate>`
   - `cargo clippy -p <crate> -- -D warnings`
   - `cargo test -p <crate>`
6. **Contratos documentados:** Manter schemas IPC/D-Bus, `plugin.toml` e tools MCP sempre atualizados em `docs/ipc_mcp_contracts.md`.

## Protocolo de Paralelismo
- Trabalhe em `git worktree` dedicado por frente (`wt-theme`, `wt-compositor`, `wt-kicker`, `wt-plugins`, `wt-files`, `wt-amarok`, `wt-ai`, `wt-cli`).
- Não quebre contratos congelados sem sincronizar na `main`.
