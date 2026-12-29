# Física do Vidro & Shaders GPU (Dual Kawase, SDF & Fresnel)

Guia técnico para evoluir o pipeline 100% GPU do **Krystal** (`crates/compositor/src/blur.rs`, `crates/compositor/src/render_pipeline.rs`, `crates/theme-engine/src/gpu_renderer.rs` e o **Spotlight Vitral**).

## 1. Pipeline de Renderização do Vidro Aero / Liquid Glass

```mermaid
flowchart LR
    A["Cena / Wallpaper atrás da janela"] --> B["Dual Kawase Downsample (2–4 passes)"]
    B --> C["Dual Kawase Upsample (2–4 passes)"]
    C --> D["UV Warp / Menisco (SDF borda arredondada)"]
    D --> E["Tint + Fresnel Rim 1px + Specular Sheen"]
    E --> F["Composição Final (60+ FPS na GPU)"]
```

1. **Dual Kawase Blur:** muito mais leve que blur Gaussiano largo — usa poucos *texture taps* distribuídos em cadeia downsample/upsample, gerando desfoque suave e sem *banding* mesmo em 4K.
2. **Distância com Sinal (SDF) para bordas arredondadas:**
   - Permite anti-aliasing analítico perfeito em qualquer `scale_factor` (`1.0x`, `1.25x`, `1.5x`, `2.0x`) sem precisar rasterizar bitmaps de moldura na CPU.
3. **Refração / Menisco nas bordas:**
   - Perto da borda (`dist` entre `-u_borderWidth` e `0.0`), os UVs da textura desfocada são levemente deslocados na direção da normal interna, simulando luz dobrando através de vidro espesso/curvo.
4. **Fresnel Rim Lighting (`1px` físico):**
   - Intensifica a borda onde o ângulo de visão é rasante, produzindo o característico brilho branco interno das janelas Vista/7 Aero.
5. **Reflexo Especular Superior / Diagonal (`sheen`):**
   - Uma máscara suave no topo (ou diagonal a ~30–45°) reforça o aspecto de acrílico polido.
6. **Dispersão Cromática (opcional):**
   - Pequeno deslocamento separado para os canais `R` e `B` em superfícies hero (ex.: **Krystal Spotlight Vitral**).

## 2. Shader GLSL ES de Referência

```glsl
precision mediump float;

uniform sampler2D u_backgroundTexture; // Textura pré-desfocada via Dual Kawase
uniform vec2 u_resolution;
uniform float u_cornerRadius;
uniform float u_borderWidth;
uniform float u_glassTint;
uniform vec3 u_tintColor;

float sdRoundedBox(vec2 p, vec2 b, float r) {
    vec2 q = abs(p) - b + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

void main() {
    vec2 st = gl_FragCoord.xy / u_resolution.xy;
    float minDim = min(u_resolution.x, u_resolution.y);
    vec2 p = (gl_FragCoord.xy - 0.5 * u_resolution.xy) / minDim;
    vec2 halfSize = (u_resolution.xy * 0.5) / minDim;

    float dist = sdRoundedBox(p, halfSize, u_cornerRadius / minDim);
    if (dist > 0.0) discard;

    // Menisco líquido / refração de borda
    float edgeFactor = smoothstep(0.0, -u_borderWidth, dist);
    vec2 normal = length(p) > 0.0001 ? normalize(p) : vec2(0.0, -1.0);
    vec2 warpedUV = clamp(st + normal * edgeFactor * 0.025, 0.0, 1.0);
    vec4 bg = texture2D(u_backgroundTexture, warpedUV);

    // Fresnel rim lighting (aresta refrativa clara)
    float rim = smoothstep(-u_borderWidth, 0.0, dist) * (1.0 - smoothstep(-0.018, 0.0, dist));
    vec3 rimLight = vec3(1.0) * rim * 0.72;

    // Specular sheen superior (Aero Glass)
    float topSheen = smoothstep(0.32, -0.40, p.y) * 0.16;

    vec3 tinted = mix(bg.rgb, u_tintColor, u_glassTint);
    gl_FragColor = vec4(tinted + rimLight + vec3(topSheen), 0.86);
}
```

## 3. Metas de Performance no Krystal
- **Zero CPU pixel pushing** para bordas, blur, transições ou wobbly windows em runtime GPU.
- **Cache LRU limitado** (`MAX_SSD_CACHE_ENTRIES = 256` em `render_pipeline.rs`) para fallbacks/atlas.
- **Headless-safe:** todo módulo GPU mantém caminho determinístico sem exigir display físico nos testes unitários.
