use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use theme_engine::{
    ExternalSyncGenerator, IconCache, RenderContext, RenderRect, SemanticSurface, SemanticWidget,
    TextEngine, TextHintingMode, ThemeLoader, ThemeManifest, ThemeRenderer, VectorThemeRenderer,
    WindowButtonLayout,
};

const PRESET_FILES: [&str; 4] = [
    "plastik.toml",
    "liquid-glass.toml",
    "aqua-fruit-2000.toml",
    "frutiger-aero.toml",
];

const SCALE_FACTORS: [f32; 4] = [1.0, 1.25, 1.5, 2.0];

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("theme-engine crate lives under <workspace>/crates/theme-engine")
        .to_path_buf()
}

fn load_official_presets() -> Vec<ThemeManifest> {
    let themes_dir = workspace_root().join("themes");
    PRESET_FILES
        .iter()
        .map(|file| {
            let path = themes_dir.join(file);
            let manifest = ThemeLoader::load_from_file(&path)
                .unwrap_or_else(|e| panic!("failed to load preset {}: {e}", path.display()));
            ThemeLoader::validate(&manifest)
                .unwrap_or_else(|e| panic!("preset {} failed validation: {e}", path.display()));
            manifest
        })
        .collect()
}

fn assert_non_empty_non_uniform_rgba(data: &[u8], width: u32, height: u32, label: &str) {
    assert!(width > 0 && height > 0, "{label}: dimensions must be > 0");
    assert_eq!(
        data.len(),
        (width as usize) * (height as usize) * 4,
        "{label}: pixel buffer length mismatch"
    );

    let mut distinct_pixels: HashSet<[u8; 4]> = HashSet::new();
    let mut has_non_zero_alpha = false;
    for &px in data.as_chunks::<4>().0 {
        if px[3] > 0 {
            has_non_zero_alpha = true;
        }
        if distinct_pixels.len() < 8 {
            distinct_pixels.insert(px);
        }
    }

    assert!(
        has_non_zero_alpha,
        "{label}: expected non-zero alpha pixels"
    );
    assert!(
        distinct_pixels.len() > 1,
        "{label}: expected non-uniform pixel buffer, found {} distinct pixel(s)",
        distinct_pixels.len()
    );
}

fn distinct_color_count_in_x_range(
    data: &[u8],
    width: u32,
    height: u32,
    x_start: u32,
    x_end: u32,
) -> usize {
    let mut colors = HashSet::new();
    let x0 = x_start.min(width);
    let x1 = x_end.min(width);
    for y in 0..height {
        for x in x0..x1 {
            let idx = ((y * width + x) * 4) as usize;
            colors.insert([data[idx], data[idx + 1], data[idx + 2], data[idx + 3]]);
        }
    }
    colors.len()
}

fn region_differs(a: &[u8], b: &[u8], width: u32, height: u32, x_start: u32, x_end: u32) -> bool {
    let x0 = x_start.min(width);
    let x1 = x_end.min(width);
    for y in 0..height {
        for x in x0..x1 {
            let idx = ((y * width + x) * 4) as usize;
            if a[idx..idx + 4] != b[idx..idx + 4] {
                return true;
            }
        }
    }
    false
}

#[test]
fn presets_render_surfaces_and_buttons_across_hidpi_scales() {
    let presets = load_official_presets();
    assert!(presets.len() >= 4, "expected at least 4 theme presets");

    for manifest in &presets {
        let renderer = VectorThemeRenderer::new(manifest.clone());

        let mut prev_titlebar_w = 0;
        let mut prev_panel_w = 0;
        let mut prev_btn_w = 0;

        for &scale in &SCALE_FACTORS {
            let ctx = RenderContext::new(
                scale,
                (1280.0 * scale).round() as u32,
                (800.0 * scale).round() as u32,
            );
            let metrics = renderer.scaled_metrics(&ctx);

            let titlebar_w = ctx.scale_px_rounded(480.0);
            let titlebar_h = metrics.titlebar_height.round().max(1.0) as u32;
            let titlebar = renderer
                .render_surface_to_pixmap(
                    &ctx,
                    SemanticSurface::Titlebar { active: true },
                    RenderRect {
                        x: 0,
                        y: 0,
                        width: titlebar_w,
                        height: titlebar_h,
                    },
                )
                .unwrap_or_else(|e| {
                    panic!("titlebar render failed for {} @ {scale}x: {e}", manifest.id)
                });
            assert_eq!(titlebar.width(), titlebar_w);
            assert_eq!(titlebar.height(), titlebar_h);
            assert_non_empty_non_uniform_rgba(
                titlebar.data(),
                titlebar.width(),
                titlebar.height(),
                &format!("titlebar {} @ {scale}x", manifest.id),
            );
            assert!(
                titlebar_w > prev_titlebar_w,
                "titlebar width should increase with scale factor"
            );
            prev_titlebar_w = titlebar_w;

            let panel_w = ctx.scale_px_rounded(640.0);
            let panel_h = metrics.panel_height.round().max(1.0) as u32;
            let panel = renderer
                .render_surface_to_pixmap(
                    &ctx,
                    SemanticSurface::Panel,
                    RenderRect {
                        x: 0,
                        y: 0,
                        width: panel_w,
                        height: panel_h,
                    },
                )
                .unwrap_or_else(|e| {
                    panic!("panel render failed for {} @ {scale}x: {e}", manifest.id)
                });
            assert_eq!(panel.width(), panel_w);
            assert_eq!(panel.height(), panel_h);
            assert_non_empty_non_uniform_rgba(
                panel.data(),
                panel.width(),
                panel.height(),
                &format!("panel {} @ {scale}x", manifest.id),
            );
            assert!(
                panel_w > prev_panel_w,
                "panel width should increase with scale factor"
            );
            prev_panel_w = panel_w;

            let btn_w = ctx.scale_px_rounded(120.0);
            let btn_h = ctx.scale_px_rounded(32.0);
            let button = renderer
                .render_widget_to_pixmap(
                    &ctx,
                    SemanticWidget::Button {
                        label: "Apply".to_string(),
                        pressed: false,
                        hovered: false,
                        focused: true,
                    },
                    RenderRect {
                        x: 0,
                        y: 0,
                        width: btn_w,
                        height: btn_h,
                    },
                )
                .unwrap_or_else(|e| {
                    panic!("button render failed for {} @ {scale}x: {e}", manifest.id)
                });
            assert_eq!(button.width(), btn_w);
            assert_eq!(button.height(), btn_h);
            assert_non_empty_non_uniform_rgba(
                button.data(),
                button.width(),
                button.height(),
                &format!("button {} @ {scale}x", manifest.id),
            );
            assert!(
                btn_w > prev_btn_w,
                "button width should increase with scale factor"
            );
            prev_btn_w = btn_w;
        }
    }
}

#[test]
fn window_button_layout_left_vs_right_pixel_placement() {
    let presets = load_official_presets();
    let aqua = presets
        .iter()
        .find(|m| m.id == "aqua-fruit-2000")
        .expect("aqua-fruit-2000 preset present");
    assert_eq!(aqua.window_button_layout, WindowButtonLayout::Left);

    for right_id in ["plastik", "liquid-glass", "frutiger-aero"] {
        let m = presets
            .iter()
            .find(|p| p.id == right_id)
            .unwrap_or_else(|| panic!("{right_id} preset present"));
        assert_eq!(m.window_button_layout, WindowButtonLayout::Right);
    }

    let mut aqua_right = aqua.clone();
    aqua_right.window_button_layout = WindowButtonLayout::Right;

    let renderer_left = VectorThemeRenderer::new(aqua.clone());
    let renderer_right = VectorThemeRenderer::new(aqua_right);

    for &scale in &[1.0_f32, 2.0_f32] {
        let ctx = RenderContext::new(
            scale,
            (1280.0 * scale).round() as u32,
            (800.0 * scale).round() as u32,
        );
        let w = ctx.scale_px_rounded(480.0);
        let h = ctx.scale_px_rounded(aqua.metrics.titlebar_height);
        let rect = RenderRect {
            x: 0,
            y: 0,
            width: w,
            height: h,
        };

        let pix_left = renderer_left
            .render_surface_to_pixmap(&ctx, SemanticSurface::Titlebar { active: true }, rect)
            .expect("render left-layout titlebar");
        let pix_right = renderer_right
            .render_surface_to_pixmap(&ctx, SemanticSurface::Titlebar { active: true }, rect)
            .expect("render right-layout titlebar");

        let left_third = w / 3;
        let right_third = (w * 2) / 3;

        // Left-third must differ because Left places traffic lights there while Right does not.
        assert!(
            region_differs(pix_left.data(), pix_right.data(), w, h, 0, left_third),
            "left third should differ between Left and Right button layouts @ {scale}x"
        );
        // Right-third must differ because Right places window buttons there while Left does not.
        assert!(
            region_differs(pix_left.data(), pix_right.data(), w, h, right_third, w),
            "right third should differ between Left and Right button layouts @ {scale}x"
        );
        // Center third has only the background gradient, so it must match identically.
        assert!(
            !region_differs(
                pix_left.data(),
                pix_right.data(),
                w,
                h,
                left_third,
                right_third
            ),
            "center third should be identical between Left and Right button layouts @ {scale}x"
        );
    }

    // Also verify Plastik's right-side buttons add color complexity on the right vs center.
    let plastik = presets
        .iter()
        .find(|m| m.id == "plastik")
        .expect("plastik preset present");
    let plastik_renderer = VectorThemeRenderer::new(plastik.clone());
    let ctx = RenderContext::new(2.0, 2560, 1600);
    let w = ctx.scale_px_rounded(480.0);
    let h = ctx.scale_px_rounded(plastik.metrics.titlebar_height);
    let pix_plastik = plastik_renderer
        .render_surface_to_pixmap(
            &ctx,
            SemanticSurface::Titlebar { active: true },
            RenderRect {
                x: 0,
                y: 0,
                width: w,
                height: h,
            },
        )
        .expect("render plastik titlebar");
    let center_colors =
        distinct_color_count_in_x_range(pix_plastik.data(), w, h, w / 3, (w * 2) / 3);
    let right_colors = distinct_color_count_in_x_range(pix_plastik.data(), w, h, (w * 2) / 3, w);
    assert!(
        right_colors > center_colors,
        "Plastik right titlebar region ({right_colors} colors) should have more detail than center ({center_colors} colors)"
    );
}

#[test]
fn text_engine_rasterizes_all_scales_and_hinting_modes() {
    let presets = load_official_presets();
    let sample = "Krystal Desktop — HiDPI 123";
    let text_color = [16, 20, 24, 255];

    for manifest in &presets {
        let mut engine = TextEngine::from_manifest(manifest);

        for hinting in [TextHintingMode::RigidGrid, TextHintingMode::Smooth] {
            let mut prev_w = 0;
            let mut prev_h = 0;

            for &scale in &SCALE_FACTORS {
                let raster = engine.rasterize_text(sample, scale, hinting, text_color);
                assert!(
                    raster.width > 0 && raster.height > 0,
                    "text rasterization must be non-empty for {} ({hinting:?}) @ {scale}x",
                    manifest.id
                );
                assert_eq!(
                    raster.pixels.len(),
                    (raster.width as usize) * (raster.height as usize) * 4,
                    "text pixel buffer length mismatch"
                );
                assert!(
                    raster.pixels.as_chunks::<4>().0.iter().any(|px| px[3] > 0),
                    "text buffer must contain inked pixels for {} ({hinting:?}) @ {scale}x",
                    manifest.id
                );
                assert!(
                    raster.width > prev_w && raster.height > prev_h,
                    "text dimensions should grow monotonically with scale: {}x{} vs prev {}x{}",
                    raster.width,
                    raster.height,
                    prev_w,
                    prev_h
                );
                prev_w = raster.width;
                prev_h = raster.height;
            }
        }
    }
}

#[test]
fn icon_cache_rasterizes_svg_across_sizes_and_scales() {
    let mut cache = IconCache::from_workspace_root(workspace_root())
        .expect("IconCache::from_workspace_root should succeed");

    let logical_sizes = [16_u32, 22, 32, 48, 64, 96];
    let icons = ["folder", "file", "close", "kmenu"];

    for &icon_id in &icons {
        for &logical_size in &logical_sizes {
            for &scale in &SCALE_FACTORS {
                let expected_px = IconCache::physical_icon_size(logical_size, scale);
                let pixmap = cache
                    .get_or_load_icon(icon_id, logical_size, scale)
                    .unwrap_or_else(|e| {
                        panic!("failed to load icon '{icon_id}' @ {logical_size}px * {scale}x: {e}")
                    });
                assert_eq!(pixmap.width(), expected_px);
                assert_eq!(pixmap.height(), expected_px);
                assert_non_empty_non_uniform_rgba(
                    pixmap.data(),
                    pixmap.width(),
                    pixmap.height(),
                    &format!("icon {icon_id} {logical_size}px@{scale}x"),
                );
            }
        }
    }

    // Verify explicit SVG rasterization + cache hit behavior at 16px..=96px and 1.0x..=2.0x.
    let custom_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
        <rect x="6" y="6" width="52" height="52" rx="12" fill="#418edc" stroke="#1e3f66" stroke-width="4"/>
        <circle cx="32" cy="32" r="14" fill="#ffffff"/>
    </svg>"##;

    let count_before = cache.len();
    let p1 = cache
        .get_or_rasterize_svg("visual-polish-custom", custom_svg, 48, 1.5)
        .expect("rasterize custom svg 48@1.5x");
    assert_eq!(p1.width(), 72);
    assert_eq!(p1.height(), 72);
    assert_eq!(cache.len(), count_before + 1);

    // Repeating the same (icon_id, physical_px) must hit the cache without adding an entry.
    let p1_cached = cache
        .get_or_rasterize_svg("visual-polish-custom", custom_svg, 48, 1.5)
        .expect("cache hit for custom svg 48@1.5x");
    assert_eq!(cache.len(), count_before + 1);
    assert_eq!(p1.data(), p1_cached.data());
}

fn body_contains_hex_color(body: &str, hex_token: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    let rgb_hex = hex_token[1..7].to_ascii_lowercase();
    if lower.contains(&rgb_hex) {
        return true;
    }
    let r = u8::from_str_radix(&hex_token[1..3], 16).expect("valid hex red");
    let g = u8::from_str_radix(&hex_token[3..5], 16).expect("valid hex green");
    let b = u8::from_str_radix(&hex_token[5..7], 16).expect("valid hex blue");
    let rgb_tuple = format!("rgba({r}, {g}, {b},");
    lower.contains(&rgb_tuple)
}

#[test]
fn external_sync_generator_produces_consistent_palettes_for_all_presets() {
    let presets = load_official_presets();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after epoch")
        .as_nanos();
    let temp_root = std::env::temp_dir().join(format!("krystal_visual_polish_sync_{nonce}"));
    fs::create_dir_all(&temp_root).expect("create temp sync dir");

    for manifest in &presets {
        let preset_dir = temp_root.join(&manifest.id);
        let generator = ExternalSyncGenerator::new(manifest, &preset_dir);
        let report = generator
            .sync_all()
            .unwrap_or_else(|e| panic!("sync_all failed for {}: {e}", manifest.id));

        assert_eq!(report.theme_id, manifest.id);
        assert_eq!(report.files.len(), 12, "expected 12 synced config files");

        for file in &report.files {
            assert!(file.exists(), "missing synced file {}", file.display());
            let content = fs::read_to_string(file)
                .unwrap_or_else(|e| panic!("failed to read {}: {e}", file.display()));
            assert!(
                !content.trim().is_empty(),
                "empty synced file {}",
                file.display()
            );
        }

        let gtk3 = fs::read_to_string(preset_dir.join("gtk-3.0/gtk.css")).expect("read gtk3");
        let gtk4 = fs::read_to_string(preset_dir.join("gtk-4.0/gtk.css")).expect("read gtk4");
        let qt6 =
            fs::read_to_string(preset_dir.join("qt6ct/colors/krystal.conf")).expect("read qt6");
        let kvantum = fs::read_to_string(preset_dir.join("Kvantum/krystal/krystal.kvconfig"))
            .expect("read kvantum");
        let wallpaper =
            fs::read_to_string(preset_dir.join("krystal/wallpaper.toml")).expect("read wallpaper");

        for (name, body) in [
            ("gtk3", &gtk3),
            ("gtk4", &gtk4),
            ("qt6ct", &qt6),
            ("kvantum", &kvantum),
        ] {
            assert!(
                body_contains_hex_color(body, &manifest.colors.surface),
                "{} {name} missing surface color {}",
                manifest.id,
                manifest.colors.surface
            );
            assert!(
                body_contains_hex_color(body, &manifest.colors.accent),
                "{} {name} missing accent color {}",
                manifest.id,
                manifest.colors.accent
            );
            assert!(
                body_contains_hex_color(body, &manifest.colors.text),
                "{} {name} missing text color {}",
                manifest.id,
                manifest.colors.text
            );
        }

        assert!(
            body_contains_hex_color(&wallpaper, &manifest.colors.titlebar_active),
            "{} wallpaper.toml missing titlebar_active {}",
            manifest.id,
            manifest.colors.titlebar_active
        );
    }

    let _ = fs::remove_dir_all(&temp_root);
}
