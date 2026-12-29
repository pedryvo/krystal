# Catálogo de Fontes de Referência — Aero, Aqua & Frutiger Aero

Registro consolidado das referências pesquisadas para orientar o design vetorial, os shaders de vidro e os temas do **Krystal**.

---

## 1. Arquivos Visuais & Taxonomia

### 1.1 CARI — Consumer Aesthetics Research Institute
- **URL:** `https://cari.institute`
- **Papel no projeto:** Fonte primária de rigor taxonômico. Documenta **Frutiger Aero** (termo cunhado por Sofi Xian e Froyo Tam no contexto do CARI, unindo *Windows Aero* + fonte humanista *Frutiger* de Adrian Frutiger), cobrindo o período ~2005–2013.
- **Pilares catalogados:**
  - **Skeuomorphism:** elementos digitais que imitam vidro, acrílico, água, metal escovado e plástico polido.
  - **Glossy & Glassy Design:** superfícies de alto brilho, botões gel translúcidos e gradientes especulares.
  - **Nature-Tech Synthesis:** azuis celestes, verdes orgânicos, auroras, bokeh, gotas d'água e sensação de tecnologia otimista.

### 1.2 Frutiger Aero Archive / `frutiger-aero.org`
- **URLs:** `https://frutiger-aero.org/resources/icons` e `https://frutiger-aero.org/resources/wallpapers`
- **Papel no projeto:** Principal repositório comunitário de referência para proporções de ícones skeumórficos e paletas de wallpaper.
- **Acervos catalogados para estudo:**
  - Coleções de ícones de sistema (Windows Vista ~1.565 ícones, Windows 7 ~535 ícones, iOS 6 ~49 ícones, MSN Messenger, Wii).
  - 800+ wallpapers em alta resolução / 4K com texturas vítreas, greens naturais, céus azul-aquamarina e reflexos diagonais.

### 1.3 Aesthetics Wiki (Subestéticas)
- **URL:** `https://aesthetics.fandom.com/wiki/Frutiger_Aero`
- **Papel no projeto:** Mapeamento de variações irmãs para expandir o catálogo de temas do Krystal:
  - **Helvetica Aqua Aero** (*Frutiger Aqua* / *Aquacore*): transição entre Y2K e Frutiger Aero; foco em água, bolhas, recifes e ambientes aquáticos 3D.
  - **Frutiger Eco:** utopia eco-tecnológica, verdes vibrantes, energia limpa, macro de folhas e vidro claro.
  - **Dark Aero:** variação noturna/alto contraste mantendo brilho especular, vidro fumê e realces luminosos.
  - **Frutiger Aurora / Technozen / DORFic:** ramificações úteis para temas sazonais ou experimentais.

---

## 2. Bibliotecas Open-Source & Referências de CSS/UI

### 2.1 `7.css` (`khang-nd/7.css`)
- **Repositório:** `https://github.com/khang-nd/7.css`
- **O que estudar:** Reconstrução pura em CSS (sem JavaScript) da UI do Windows 7 Aero Glass.
- **Arquivos-chave:** `gui/_window.scss` (borda dupla, sombra externa, brilho interno de 1px e moldura translúcida).
- **Aprendizados aplicados ao Krystal:**
  - Uso de **múltiplos `box-shadow` em camadas** (borda escura externa + realce claro interno + sombra de elevação).
  - Botões de janela conectados com **hover luminoso** (branco/azul para minimizar/maximizar; vermelho intenso para fechar).

### 2.2 `Frutiger.js` (`biagio-scaglia/frutiger-js`)
- **Repositório:** `https://github.com/biagio-scaglia/frutiger-js`
- **Arquitetura:** `@frutiger.js/core` (CSS com `@layer fj.*` e custom properties) + `@frutiger.js/react` (componentes sem CSS-in-JS em runtime).
- **O que estudar:** Adaptação moderna de *gel buttons*, *specular dome highlights*, cards acrílicos e `WindowFrame` com acessibilidade e boa legibilidade.

### 2.3 Uiverse.io — Aero Elements
- **URL:** `https://uiverse.io` (busca por *Frutiger Aero / glossy button*)
- **Anatomia típica observada em botões Aero:**
  1. **Container externo** com `padding: 2–3px` e sombra externa profunda (`0 4px 6px rgba(0,0,0,0.4)`).
  2. **Camada interna** com gradiente vertical saturado (ex.: `#00c3ff → #0078d7 → #005a9e`) e borda `1px rgba(255,255,255,0.4)`.
  3. **Overlay superior (`top-white`)** cobrindo ~50% da altura com branco translúcido (`0.6 → 0.1`) simulando reflexo de vidro curvo.
  4. **Estado ativo/hover** elevando o brilho interno superior (`inset 0 1px 1px rgba(255,255,255,0.8)`) e escurecendo o gradiente ao pressionar.

---

## 3. Estudos Históricos de Sistemas Operacionais

### 3.1 Windows Longhorn (Plex / Slate / Aero)
- **Builds marcantes:** 3683 (**Plex**), 4015/4039/4074 (evolução DCE/Aero), 405x (**Slate**).
- **Lições para o Krystal:**
  - **Plex:** bordas translúcidas com aparência gel/glossy e reflexo horizontal suave no topo da barra de título.
  - **Slate:** alternativa profissional em grafite/carvão fosco para quem quer a geometria Aero sem brilho excessivo.
  - **Botões de título:** transição dos blocos quadrados para cápsulas/orbes luminosos com *bloom* no hover — origem direta do destaque vermelho no botão Fechar.

### 3.2 Windows Vista / 7 Aero Glass (DWM)
- **Camadas do frame:**
  1. Desfoque em tempo real do fundo (no Krystal: Dual Kawase Blur em OpenGL ES).
  2. *Colorization tint* semitransparente que deixa o wallpaper influenciar a percepção da moldura.
  3. Borda interna branca nítida de `1px` (`#FFFFFF` ~70% alpha) simulando refração na aresta polida do vidro.
  4. Faixa diagonal especular (*sheen*) cruzando a barra de título.

### 3.3 macOS Aqua (Traffic Lights HIG)
- **Paleta de referência (aproximação clássica/moderna para os semáforos):**
  - 🔴 **Close:** fill `#ED6A5F → #D33F31`, borda `#E24B41` (topo) / `#A14239` (base).
  - 🟡 **Minimize:** fill `#F6BE50 → #D99B26`, borda `#E1A73E` (topo) / `#A67F36` (base).
  - 🟢 **Zoom/Maximize:** fill `#61C555 → #359B2E`, borda `#2DAC2F` (topo) / `#428234` (base).
  - **Inativo:** cinza/prata dessaturado `#D1D0D2`.
- **Anatomia especular:** cúpula branca semitransparente na metade superior + tom mais saturado/escuro na metade inferior + contorno fino + glifos (`×`, `−`, `+`) sutis ou revelados no hover.
