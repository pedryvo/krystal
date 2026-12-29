# kde35-rs Performance Benchmark & Architecture Report

## 1. Benchmark Suite (`crates/theme-engine/tests/perf_bench.rs`)

All budgets are measured using `std::time::Instant` with `std::hint::black_box` and asserted in `crates/theme-engine/tests/perf_bench.rs`:

```bash
cargo test -p theme-engine --test perf_bench -- --nocapture
cargo test --release -p theme-engine --test perf_bench -- --nocapture
```

### Measured Timings

| Benchmark | Debug Mode (`cargo test`) | Release Mode (`--release`) | Budget Assertion |
| --- | --- | --- | --- |
| `IconCache` warm-hit (1,000 lookups, 64x64 physical) | `0.601 ms` (`601 ns/lookup`) | `0.084 ms` (`83 ns/lookup`) | `< 5.0 ms` (both) |
| `IconCache` cold SVG rasterization (50 icons, 64x64 physical) | `139.208 ms` (`2.784 ms/icon`, `359.2 icons/s`) | `13.049 ms` (`0.261 ms/icon`, `3831.7 icons/s`) | `< 500.0 ms` (both) |
| `TextEngine` repeated label rasterization (100 iters, 2x HiDPI) | `186.833 ms` (`1.868 ms/label`) | `21.063 ms` (`0.211 ms/label`) | `< 5.0 ms/label` (both) |
| `TextEngine` `measure_text` (200 iters, 2x HiDPI) | `194.179 ms` (`970.9 us/call`) | `8.734 ms` (`43.7 us/call`) | `< 500.0 ms` (both) |
| `VectorThemeRenderer` 4K titlebar (`3840x48`, 20 frames avg) | `53.145 ms/frame` | `2.192 ms/frame` | — |
| `VectorThemeRenderer` 4K panel (`3840x60`, 20 frames avg) | `50.053 ms/frame` | `2.377 ms/frame` | — |
| `VectorThemeRenderer` 4K combined (`titlebar + panel`) | `103.199 ms/frame` | `4.569 ms/frame` | `< 16.6 ms` (release) / `< 250.0 ms` (debug) |

> **Note on Debug vs. Release `tiny-skia` Bounds**: `VectorThemeRenderer` performs CPU pixel-level gradient and anti-aliased bevel rasterization via `tiny-skia`. Without LLVM optimizations (`unoptimized + debuginfo`), 4K pixel loops run ~22x slower than release builds. `perf_bench.rs` therefore enforces the strict 60 FPS frame budget (`< 16.6 ms`) under `#[cfg(not(debug_assertions))]` and a regression-catching `250.0 ms` ceiling under `#[cfg(debug_assertions)]` for debug CI runs.

---

## 2. Architectural Optimization Notes

### A. SVG Texture & Pixmap Caching (`IconCache`)
- **Keying strategy**: `IconCache` (`crates/theme-engine/src/vector.rs`) caches `Arc<Pixmap>` entries by `(icon_id, physical_px)`, where `physical_px = (logical_size.clamp(16, 96) as f32 * scale_factor).round().max(1.0) as u32`.
- **Why it matters**: Cold `usvg::Tree::from_data` XML/path parsing + `resvg::render` rasterization takes `~0.261 ms` (release) / `~2.784 ms` (debug) per icon. Warm `HashMap` lookups clone only an `Arc<Pixmap>` (`83 ns` release / `601 ns` debug), eliminating per-frame SVG parsing and enabling zero-copy GPU texture upload caching keyed by `(icon_id, physical_px)`.

### B. HiDPI Glyph Atlas & Shaping (`TextEngine` + `SwashCache`)
- **Warm glyph atlas**: `TextEngine` (`crates/theme-engine/src/text.rs`) retains a persistent `cosmic_text::FontSystem` and `cosmic_text::SwashCache`. Once glyphs for a font size and `scale_factor` are rasterized into `SwashCache`, subsequent calls reuse cached alpha/subpixel coverage masks (`0.211 ms/label` in release).
- **Layout vs. rasterization**: `measure_text` avoids pixel buffer allocation and glyph blitting (`43.7 us/call` in release), allowing layout passes in `shell-kicker` and `app-files` to size widgets cheaply before rasterizing dirty labels.
- **Optimization opportunity**: For static window titles and panel clocks that only change on state/minute boundaries, retaining the `RasterizedText` buffer (or GPU texture) across frames avoids repeated `Buffer` shaping altogether.

### C. Dual Kawase Ping-Pong FBO Sizing (`DualKawasePipeline`)
- **Progressive mip-chain downscaling**: `compositor::blur::DualKawasePipeline` (`crates/compositor/src/blur.rs`) constructs a half-resolution ping-pong FBO chain from level `0` (physical viewport) down to `effective_passes` (clamped to `1..=6`):
  - Example 4K (`3840x2160`, 4 passes): `3840x2160` → `1920x1080` → `960x540` → `480x270` → `240x135`.
  - Each downsample pass (`KAWASE_DOWNSAMPLE_FRAG`, 5-tap `sum / 8.0`) operates on 1/4 the pixels of the previous level, and each upsample pass (`KAWASE_UPSAMPLE_FRAG`, 8-tap tent `sum / 12.0`) walks back up the chain.
- **Fill-rate savings**: Total fragment shading work across the entire mip chain converges to `~1/3` of a single full-resolution separable pass per direction, keeping Aero/Glass backdrop blur viable at 4K 60 FPS.
- **Passthrough fast-path**: When `BlurConfig.enabled` is `false` (e.g., Plastik 2026), `DualKawasePipeline` enters passthrough mode with zero blur passes and zero intermediate FBO allocations.
