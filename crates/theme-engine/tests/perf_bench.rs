use std::hint::black_box;
use std::time::{Duration, Instant};

use theme_engine::{
    IconCache, RenderContext, RenderRect, SemanticSurface, TextEngine, TextHintingMode,
    ThemeManifest, VectorThemeRenderer,
};

const SAMPLE_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0%" stop-color="#6BB0F0"/>
      <stop offset="100%" stop-color="#2B6CB0"/>
    </linearGradient>
  </defs>
  <rect x="6" y="12" width="52" height="42" rx="6" fill="url(#bg)" stroke="#1A365D" stroke-width="2.5"/>
  <path d="M6 18h20l5-6h27" fill="none" stroke="#BEE3F8" stroke-width="2"/>
  <circle cx="32" cy="34" r="9" fill="#FFFFFF" fill-opacity="0.88"/>
</svg>"##;

#[test]
fn icon_cache_warm_hit_latency_and_svg_rasterization_throughput() {
    let mut cache = IconCache::new();
    let icon_ids = ["folder", "close", "document-open", "kde-logo"];

    // Warm the cache at 2x HiDPI (32 logical -> 64x64 physical).
    for id in &icon_ids {
        let pixmap = cache
            .get_or_rasterize_svg(id, SAMPLE_SVG, 32, 2.0)
            .expect("warm up icon cache");
        assert_eq!(pixmap.width(), 64);
        assert_eq!(pixmap.height(), 64);
    }

    // Measure 1,000 warm-cache lookups.
    let warm_iters = 1_000usize;
    let warm_start = Instant::now();
    for i in 0..warm_iters {
        let id = icon_ids[i % icon_ids.len()];
        let pixmap = cache
            .get_or_rasterize_svg(id, SAMPLE_SVG, 32, 2.0)
            .expect("warm cache lookup");
        black_box(pixmap.width());
    }
    let warm_elapsed = warm_start.elapsed();
    let warm_per_lookup_ns = warm_elapsed.as_nanos() / warm_iters as u128;

    eprintln!(
        "[perf_bench] IconCache warm-hit: {warm_iters} lookups in {:.3} ms ({warm_per_lookup_ns} ns/lookup)",
        warm_elapsed.as_secs_f64() * 1_000.0
    );

    assert!(
        warm_elapsed < Duration::from_millis(5),
        "IconCache warm-cache 1,000 lookups took {:?}, exceeding 5ms budget",
        warm_elapsed
    );

    // Measure cold SVG rasterization throughput (50 distinct keys at 64x64 physical).
    let cold_iters = 50usize;
    let cold_start = Instant::now();
    for i in 0..cold_iters {
        let unique_id = format!("cold-svg-{i}");
        let pixmap = cache
            .get_or_rasterize_svg(&unique_id, SAMPLE_SVG, 32, 2.0)
            .expect("cold SVG rasterization");
        black_box(pixmap.data().len());
    }
    let cold_elapsed = cold_start.elapsed();
    let cold_per_icon_ms = (cold_elapsed.as_secs_f64() * 1_000.0) / cold_iters as f64;
    let cold_throughput = cold_iters as f64 / cold_elapsed.as_secs_f64().max(1e-9);

    eprintln!(
        "[perf_bench] IconCache cold SVG rasterization (64x64): {cold_iters} icons in {:.3} ms ({cold_per_icon_ms:.3} ms/icon, {cold_throughput:.1} icons/s)",
        cold_elapsed.as_secs_f64() * 1_000.0
    );

    let cold_budget = if cfg!(debug_assertions) {
        Duration::from_millis(2_000)
    } else {
        Duration::from_millis(500)
    };
    assert!(
        cold_elapsed < cold_budget,
        "Cold SVG rasterization of {cold_iters} icons took {:?}, exceeding {:?} bound",
        cold_elapsed,
        cold_budget
    );
}

#[test]
fn text_engine_repeated_glyph_and_label_rasterization_latency() {
    let manifest = ThemeManifest::plastik_2026();
    let mut engine = TextEngine::from_manifest(&manifest);
    let label = "Konqueror — /home/krystal/Documents";
    let fg = [255, 255, 255, 255];

    // Warm up cosmic-text FontSystem & SwashCache glyph atlas.
    let warmup = engine.rasterize_text(label, 2.0, TextHintingMode::RigidGrid, fg);
    assert!(warmup.width > 0 && warmup.height > 0);

    // Measure repeated label rasterization with warm SwashCache.
    let iters = 100usize;
    let start = Instant::now();
    for _ in 0..iters {
        let raster = engine.rasterize_text(label, 2.0, TextHintingMode::RigidGrid, fg);
        black_box(raster.pixels.len());
    }
    let elapsed = start.elapsed();
    let avg_ms = (elapsed.as_secs_f64() * 1_000.0) / iters as f64;

    eprintln!(
        "[perf_bench] TextEngine repeated label rasterization (2x HiDPI): {iters} iters in {:.3} ms ({avg_ms:.3} ms/label)",
        elapsed.as_secs_f64() * 1_000.0
    );

    assert!(
        avg_ms < 5.0,
        "TextEngine repeated label rasterization averaged {avg_ms:.3} ms, exceeding 5.0ms debug bound"
    );

    // Measure text layout / measurement latency.
    let measure_iters = 200usize;
    let measure_start = Instant::now();
    for _ in 0..measure_iters {
        let metrics = engine.measure_text(label, 2.0, TextHintingMode::RigidGrid);
        black_box(metrics.width);
    }
    let measure_elapsed = measure_start.elapsed();
    let measure_avg_us = (measure_elapsed.as_secs_f64() * 1_000_000.0) / measure_iters as f64;

    eprintln!(
        "[perf_bench] TextEngine measure_text (2x HiDPI): {measure_iters} iters in {:.3} ms ({measure_avg_us:.1} us/call)",
        measure_elapsed.as_secs_f64() * 1_000.0
    );

    assert!(
        measure_elapsed < Duration::from_millis(500),
        "TextEngine measure_text took {:?}, exceeding 500ms debug bound",
        measure_elapsed
    );
}

#[test]
fn vector_theme_renderer_4k_titlebar_and_panel_throughput() {
    let manifest = ThemeManifest::plastik_2026();
    let renderer = VectorThemeRenderer::new(manifest);
    let ctx = RenderContext::new(2.0, 3840, 2160);

    let titlebar_bounds = RenderRect {
        x: 0,
        y: 0,
        width: 3840,
        height: 48,
    };
    let panel_bounds = RenderRect {
        x: 0,
        y: 0,
        width: 3840,
        height: 60,
    };

    // Warm up once before timing.
    let _ = renderer
        .render_surface_to_pixmap(
            &ctx,
            SemanticSurface::Titlebar { active: true },
            titlebar_bounds,
        )
        .expect("warmup 4K titlebar");
    let _ = renderer
        .render_surface_to_pixmap(&ctx, SemanticSurface::Panel, panel_bounds)
        .expect("warmup 4K panel");

    let frames = 20usize;

    let tb_start = Instant::now();
    for _ in 0..frames {
        let pixmap = renderer
            .render_surface_to_pixmap(
                &ctx,
                SemanticSurface::Titlebar { active: true },
                titlebar_bounds,
            )
            .expect("render 4K titlebar");
        black_box(pixmap.data().len());
    }
    let tb_elapsed = tb_start.elapsed();
    let tb_avg_ms = (tb_elapsed.as_secs_f64() * 1_000.0) / frames as f64;

    let panel_start = Instant::now();
    for _ in 0..frames {
        let pixmap = renderer
            .render_surface_to_pixmap(&ctx, SemanticSurface::Panel, panel_bounds)
            .expect("render 4K panel");
        black_box(pixmap.data().len());
    }
    let panel_elapsed = panel_start.elapsed();
    let panel_avg_ms = (panel_elapsed.as_secs_f64() * 1_000.0) / frames as f64;

    let combined_avg_ms = tb_avg_ms + panel_avg_ms;

    eprintln!(
        "[perf_bench] VectorThemeRenderer 4K (3840x48 titlebar): {frames} frames in {:.3} ms ({tb_avg_ms:.3} ms/frame)",
        tb_elapsed.as_secs_f64() * 1_000.0
    );
    eprintln!(
        "[perf_bench] VectorThemeRenderer 4K (3840x60 panel):    {frames} frames in {:.3} ms ({panel_avg_ms:.3} ms/frame)",
        panel_elapsed.as_secs_f64() * 1_000.0
    );
    eprintln!(
        "[perf_bench] VectorThemeRenderer 4K combined (titlebar + panel): {combined_avg_ms:.3} ms/frame (60 FPS budget = 16.667 ms)"
    );

    let budget_ms = if cfg!(debug_assertions) {
        // Unoptimized tiny-skia software rasterization is ~20x slower in debug builds;
        // release builds are asserted against the strict 16.6 ms (60 FPS) frame budget.
        250.0
    } else {
        16.6
    };

    assert!(
        combined_avg_ms < budget_ms,
        "4K titlebar + panel combined render averaged {combined_avg_ms:.3} ms/frame, exceeding {budget_ms:.1} ms budget"
    );
}
