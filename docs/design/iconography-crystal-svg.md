# Iconografia — Crystal SVG & Paralelo Vista 256×256

Este guia consolida os princípios de perspectiva, iluminação e escalabilidade que orientam o pacote de ícones **Krystal** (`assets/icons/krystal/`, 318+ ícones SVG vendored + `index.theme` no padrão Freedesktop Icon Theme Specification).

## 1. Princípios do Crystal SVG (Everaldo Coelho)

1. **Perspectiva semi-frontal 3/4:**
   - Objetos não ficam nem estritamente chapados (2D puro) nem em isometria rígida.
   - Uma leve elevação de câmera e rotação suave dão presença física e leitura imediata de pastas, dispositivos e documentos.
2. **Fonte de luz consistente (top-left):**
   - Toda superfície superior/esquerda recebe realces claros.
   - Toda base inferior/direita recebe sombra própria mais saturada/escura.
3. **Reflexos especulares curvos:**
   - Formas brancas semitransparentes com bordas suaves na metade superior simulam acrílico, plástico polido ou vidro curvo.
4. **Ambient Occlusion e drop shadow suave:**
   - Sombras difusas descolam o ícone do papel de parede e reforçam a sensação de objeto tangível.
5. **Gradientes com núcleo translúcido:**
   - Transições multi-stop de bordas saturadas para centros mais claros e luminosos evitam aspecto opaco/plano.

## 2. Escala & Fidelidade HiDPI

O `IconCache` em `crates/theme-engine/src/vector.rs` rasteriza SVGs via `resvg` + `tiny-skia` exatamente na resolução física solicitada (`size_logical * scale_factor`):

| Tamanho lógico | Uso típico | Tamanho físico em `1.5x` | Tamanho físico em `2.0x` |
|---|---|---|---|
| `16×16` | Tray, linhas de tabela, árvore do **Krate** | `24×24` | `32×32` |
| `22×22` | Barra de ferramentas, menus do **K-Menu** | `33×33` | `44×44` |
| `32×32` | Botões principais, grade compacta | `48×48` | `64×64` |
| `48×48` | Grade padrão do **Krate**, resultados do **Spotlight** | `72×72` | `96×96` |
| `96×96` | Prévia lateral (Quick Look), diálogos *Sobre* | `144×144` | `192×192` |

## 3. Paralelo com Windows Vista (256×256)
- Assim como o Vista padronizou ícones vetoriais/alta resolução até `256×256` com luz multi-ângulo e transparência alfa rica, o **Krystal** nunca estica PNGs pequenos na UI principal: tudo nasce em SVG vetorial ou em desenho procedural/shader.

## 4. Compatibilidade Open-Source (XDG Icon Theme)
- O tema de ícones é instalado em `/usr/share/icons/Krystal/` com `index.theme` válido, permitindo que tanto o Krystal quanto apps **GTK3/GTK4** e **Qt5/Qt6** compartilhem o mesmo pacote de ícones.
- O usuário pode alternar temas de ícones instalados no sistema em `krystal-control` (`Appearance & Themes → Icon Theme (XDG)`).
