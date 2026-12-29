# Pesquisa Aprofundada (Tavily) — Comunidades, Acervos & Paleta Verificada

Complemento de pesquisa ao vivo extraído via **Tavily** a partir de fontes primárias verificadas em `cari.institute`, `frutiger-aero.neocities.org`, `chrislemke.github.io` e GitHub.

## 1. Links Primários & Comunidades Verificadas

| Fonte / Comunidade | URL | Destaque |
|---|---|---|
| **CARI — Frutiger Aero** | `https://cari.institute/aesthetics/frutiger-aero` | Definição canônica, lista oficial de motivos e entrevista com **Chang N. Suh** (CEO da *Asadal Design Mall*). |
| **CARI Are.na Collection** | `https://www.are.na/consumer-aesthetics-research-institute/frutiger-aero-ptg8tgmzbig` | Banco visual curado diretamente pelo instituto. |
| **Frutiger Aero Archive** | `https://frutigeraeroarchive.org` / `/site_info` | Museu digital mantido por Daniele, com seção "old web" (fóruns, chat, IRC) e acervos de imagens/recursos. |
| **Neocities Communities Hub** | `https://frutiger-aero.neocities.org/communities` | Diretório de comunidades: `r/frutigeraero`, Discord oficial, **Skeuomorphism Discussion Group** e galerias. |
| **Frutiger Aero Hub** | `https://www.frutiger-aero.online/about` | Referência de mini-apps, clima, MSN e páginas nostálgicas. |
| **Omarchy Frutiger Aero** | `https://github.com/VECTORG99/omarchy-frutiger-aero` | Conjunto de temas Light & Dark para **Omarchy/Hyprland** com glassmorphism, blur e wallpapers autênticos. |
| **7.css** | `https://github.com/khang-nd/7.css` | Implementação fiel em CSS puro da UI do Windows 7 Aero (baseada em `XP.css`/`98.CSS`). |
| **win-7 Portfolio** | `https://github.com/osama2kabdullah/win-7` | Demo interativa de desktop Windows 7 Aero (janelas arrastáveis, barra de tarefas e ícones). |
| **Frutiger.js** | `https://github.com/biagio-scaglia/frutiger-js` | Framework CSS modular (`@frutiger.js/core` + `@frutiger.js/react`) com superfícies acrílicas e frames Vista/7. |
| **Frutiger Aero Design Ref** | `https://chrislemke.github.io/website_designs/designs/Frutiger_Aero.html` | Referência estruturada de gradientes céu-campo e paleta de 14 cores. |
| **Academic Frutiger Aero** | `https://github.com/luost26/academic-homepage-frutiger-aero` | Template moderno GitHub Pages inspirado em Frutiger Aero. |

## 2. Paleta Verificada de 14 Cores (Extraída de `Frutiger_Aero.html`)

| Cor | Hex(es) | Uso recomendado no Krystal |
|---|---|---|
| **Sky Blue** | `#4FC3F7`, `#29B6F6` | Fundos hero, gradientes de céu e wallpapers procedurais |
| **Cerulean** | `#0288D1`, `#0277BD` | Botões, links, elementos interativos de destaque |
| **Aero Blue** | `#039BE5`, `#0091EA` | Assinatura Windows Aero, `accent` principal |
| **Fresh Green** | `#66BB6A`, `#4CAF50` | Seções *eco*, indicadores de sucesso / *Frutiger Eco* |
| **Leaf Green** | `#43A047`, `#388E3C` | Folhagem, acentos orgânicos secundários |
| **Lime Bright** | `#8BC34A`, `#9CCC65` | Realces energéticos estilo era Vista |
| **Cloud White** | `#FFFFFF`, `#F5F7FA` | Brilhos especulares, bordas internas de `1px`, texto sobre vidro escuro |
| **Soft Gray** | `#ECEFF1`, `#CFD8DC` | Superfícies de cartão, divisórias e fundos neutros |
| **Water Cyan** | `#00BCD4`, `#00ACC1` | Efeitos aquáticos, links secundários |
| **Teal Deep** | `#00897B`, `#00796B` | Tons profundos de água e painéis *Helvetica Aqua* |
| **Bubble Aqua** | `#80DEEA`, `#B2EBF2` | Bolhas, reflexos de água e realces luminosos |
| **Sunlit Yellow** | `#FFD54F`, `#FFCA28` | Luz solar, alertas suaves e otimismo visual |
| **Warm Orange** | `#FFA726`, `#FF9800` | Energia, CTAs e acentos *DORFic* / *Aqua Tangerine* |
| **Tropical Pink** | `#EC407A`, `#F06292` | Uso moderado em destaques florais/tropicais |

## 3. Gradiente Céu → Prado (Receita de Referência)

```css
/* Sky-to-meadow gradient for procedural wallpapers and hero panels */
.frutiger-nature-bg {
  background: linear-gradient(
    180deg,
    #4fc3f7 0%,
    #81d4fa 30%,
    #c8e6c9 65%,
    #66bb6a 100%
  );
}
```
