use theme_engine::{
    RenderContext, RenderRect, ThemeLoader, ThemeManifest, WindowButtonLayout, WindowButtonStyle,
    draw_window_buttons,
};
use tiny_skia::Pixmap;

#[test]
fn window_button_style_roundtrip_toml_and_presets() {
    for style in WindowButtonStyle::all() {
        let mut manifest = ThemeManifest::plastik_2026();
        manifest.window_button_style = *style;
        let toml_str = manifest.to_toml_string().expect("serialize manifest");
        assert!(
            toml_str.contains(&format!("window_button_style = \"{}\"", style.as_str())),
            "missing serialized style {} in:\n{toml_str}",
            style.as_str()
        );
        let parsed = ThemeManifest::from_toml_str(&toml_str).expect("parse manifest");
        assert_eq!(parsed.window_button_style, *style);
    }

    let plastik = ThemeLoader::load_from_file("../../themes/plastik.toml").expect("plastik");
    assert_eq!(plastik.window_button_style, WindowButtonStyle::PlastikBevel);

    let aqua =
        ThemeLoader::load_from_file("../../themes/aqua-fruit-2000.toml").expect("aqua-fruit-2000");
    assert_eq!(aqua.window_button_style, WindowButtonStyle::AquaDots);

    let aero =
        ThemeLoader::load_from_file("../../themes/frutiger-aero.toml").expect("frutiger-aero");
    assert_eq!(aero.window_button_style, WindowButtonStyle::AeroGlass);

    let liquid =
        ThemeLoader::load_from_file("../../themes/liquid-glass.toml").expect("liquid-glass");
    assert_eq!(liquid.window_button_style, WindowButtonStyle::LiquidOrb);

    let dark_aero = ThemeLoader::load_from_file("../../themes/dark-aero.toml").expect("dark-aero");
    assert_eq!(dark_aero.window_button_style, WindowButtonStyle::AeroGlass);
    assert_eq!(dark_aero.window_button_layout, WindowButtonLayout::Right);
    assert!(theme_engine::contrast_ratio(&dark_aero.colors.text, &dark_aero.colors.surface) >= 4.5);
    assert!(
        theme_engine::contrast_ratio(&dark_aero.colors.text_on_panel, &dark_aero.colors.panel)
            >= 4.5
    );
    assert!(
        theme_engine::contrast_ratio(
            &dark_aero.colors.text_on_titlebar,
            &dark_aero.colors.titlebar_active
        ) >= 4.5
    );
    assert!(
        theme_engine::contrast_ratio(&dark_aero.colors.text_on_accent, &dark_aero.colors.accent)
            >= 4.5
    );
}

#[test]
fn draw_window_buttons_renders_all_styles_both_sides() {
    let rect = RenderRect {
        x: 0,
        y: 0,
        width: 320,
        height: 28,
    };
    let ctx = RenderContext {
        scale_factor: 1.5,
        physical_width: 320,
        physical_height: 28,
    };

    for layout in [WindowButtonLayout::Left, WindowButtonLayout::Right] {
        for style in WindowButtonStyle::all() {
            let mut manifest = ThemeManifest::plastik_2026();
            manifest.window_button_layout = layout;
            manifest.window_button_style = *style;

            for active in [true, false] {
                let mut pixmap = Pixmap::new(320, 28).expect("pixmap");
                draw_window_buttons(&mut pixmap, rect, &manifest, &ctx, active)
                    .expect("draw buttons");
                let non_zero = pixmap.data().iter().any(|&b| b != 0);
                assert!(
                    non_zero,
                    "expected painted pixels for style={style:?} layout={layout:?} active={active}"
                );
            }
        }
    }
}
