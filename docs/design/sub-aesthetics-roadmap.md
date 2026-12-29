# Roadmap de Subestéticas e Novos Temas

Com base na pesquisa documentada em [sources.md](./sources.md), abaixo estão os candidatos naturais para futuras evoluções de `themes/*.toml` no **Krystal**:

| Tema proposto | Subestética base | `window_button_layout` | `window_button_style` | Paleta-chave |
|---|---|---|---|---|
| `frutiger-eco.toml` | Frutiger Eco | `right` | `aero_glass` | Verde folha, azul céu limpo, branco vítreo |
| `helvetica-aqua.toml` | Helvetica Aqua Aero | `left` | `liquid_orb` | Ciano aquático, turquesa profundo, bolhas especulares |
| `dark-aero.toml` ✅ | Dark Aero *(implementado em `themes/dark-aero.toml`)* | `right` | `aero_glass` | Deep navy `#0A1A2E`, texto `#C8F0F0`, acento `#38BDF8`, vidro fumê |
| `longhorn-plex.toml` | Windows Longhorn Plex | `right` | `longhorn_tabs` | Azul aço gel, branco fosco, brilho horizontal suave |
| `longhorn-slate.toml` | Windows Longhorn Slate | `right` | `longhorn_tabs` | Carvão fosco, prata neutra, contraste profissional |
| `dorfic.toml` | DORFic | `right` | `minimal_pill` | Branco brilhante, laranja vibrante, superfícies plásticas |

## Critérios de Aceitação para Novos Temas
1. Passar nos testes de contraste WCAG 2.1 (`contrast_ratio`) para texto sobre painel, barra de título e acento.
2. Renderizar sem artefatos em `1.0x`, `1.25x`, `1.5x` e `2.0x`.
3. Declarar explicitamente `window_button_layout` e `window_button_style`.
4. Sincronizar corretamente com `ExternalSyncGenerator` (terminal, GTK 3/4, Qt/Kvantum).
