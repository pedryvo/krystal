# História, Ecossistema e Designers de Referência (2000–2013)

Para construir um desktop com identidade autêntica — e não apenas "botões azuis brilhantes" — é essencial entender as escolhas de design, física e usabilidade que definiram a era **Aqua / Crystal / Frutiger Aero**.

## 1. Linhagem Visual

```mermaid
flowchart LR
    A["Mac OS X Aqua (2000–2005)"] --> C["Crystal SVG / Plastik (2003–2005)"]
    B["Windows Longhorn: Plex / Slate (2002–2004)"] --> D["Windows Vista Aero Glass (2006–2007)"]
    C --> E["Frutiger Aero (2005–2013)"]
    D --> E
    F["Nintendo Wii / PS3 XMB / WMP 11 (2006)"] --> E
    E --> G["Krystal (Rust + Wayland + GPU)"]
```

## 2. Principais Figuras e Estúdios

| Nome / Grupo | Contribuição | Lição direta para o Krystal |
|---|---|---|
| **Adrian Frutiger** | Tipógrafo suíço cujo trabalho humanista (*Frutiger*) deu nome e espírito à legibilidade aberta da era. | Fontes UI humanistas com excelente abertura de contraformas e renderização suave em HiDPI (`Noto Sans`, `Inter`). |
| **Everaldo Coelho** *(Yellowicon)* | Criador das famílias de ícones **Crystal**, **Crystal Clear** e **Crystal Project** que definiram o desktop Linux nos anos 2000. | Perspectiva 3/4 semi-frontal consistente, luz primária no topo-esquerdo e reflexos vítreos que escalam limpo em SVG. |
| **Scott Forstall** | Associado ao auge do skeumorfismo e clareza tátil no iPhone OS / iOS inicial. | Superfícies que comunicam função pelo material (vidro, metal, acrílico, sombra) antes mesmo da leitura do rótulo. |
| **Jensen Harris** | Liderança de UX na Microsoft na transição para interfaces orientadas à clareza espacial com **Segoe UI**. | Hierarquia clara de barra de ferramentas, respiro espacial e tipografia calibrada para leitura longa. |
| **CARI (Sofi Xian & Froyo Tam)** | Pesquisadores que cunharam e catalogaram oficialmente o termo **Frutiger Aero** no final dos anos 2010. | Rigor taxonômico: distinguir subestéticas (*Eco*, *Aqua*, *Dark Aero*, *DORFic*, *Web 2.0 Gloss*) em vez de misturar tudo. |
| **Asadal & acervos da época** | Estúdios de stock imagery que popularizaram gramados, céus limpos, bolhas, auroras e água macro. | Papéis de parede procedurais e SVGs luminosos que reforçam a síntese *natureza + tecnologia*. |

## 3. Referências de Interfaces de Consumo (2006–2009)

### Nintendo Wii (2006)
- **O que estudar:** sensação de calma, acolhimento e "tecnologia em harmonia com humanos".
- **Padrões:** cartões arredondados com borda luminosa, grade limpa com muito espaço negativo, feedbacks visuais/sonoros suaves e imediatos.
- **Aplicação no Krystal:** **KRunner / Spotlight Vitral**, `krystal-control` e micro-animações com curva `spring` / `ease_out_cubic`.

### Sony PS3 XMB — XrossMediaBar (2006)
- **O que estudar:** navegação ortogonal minimalista (eixo horizontal para categorias, eixo vertical para ações) sobre fundo fluido com aura e partículas sutis.
- **Aplicação no Krystal:** menu de categorias do `krystal-control`, transições de desktop virtual (`CubeRotate`, `SlideHorizontal`, `CrossFade`) e fundos dinâmicos.

### Windows Media Player 11 (2006)
- **O que estudar:** **Dark Aero** de altíssimo nível — grafite profundo, vidro fumê, reflexos brancos discretos e botões de transporte circulares brilhantes.
- **Aplicação no Krystal:** evolução natural do **Kadenza** (`kadenza`) e futuro tema `dark-aero.toml`.

## 4. Apple Aqua vs. Windows Vista/7: Contrastes Técnicos

| Aspecto | Apple Aqua (2001–2005) | Windows Vista / 7 Aero (2006–2012) |
|---|---|---|
| **Material dominante** | Líquido/gel colorido, pinstripes e alumínio escovado (*brushed metal*). | Vidro espesso translúcido com desfoque em tempo real do fundo (DWM). |
| **Fonte do sistema** | *Lucida Grande* (anti-aliasing suave Quartz). | *Segoe UI* (ClearType). |
| **Controles de janela** | Esferas semáforo à esquerda (`#ED6A5F`, `#F6BE50`, `#61C555`). | Pílulas de vidro agrupadas à direita com *glow* vermelho no Fechar. |
| **Assinatura de borda** | Sombra suave difusa + borda fina de janela (`14px` em *brushed metal*). | Moldura padrão de `4px` (`PaddedBorderWidth = -60`) + fio interno branco `1px`. |
| **No Krystal** | `aqua-fruit-2000.toml` (`window_button_style = "aqua_dots"`, `left`). | `frutiger-aero.toml` (`window_button_style = "aero_glass"`, `right`). |
