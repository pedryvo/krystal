//! Krystal tactile Frutiger Aero / Dark Aero / Metro / Plastik UI renderer on top of `wayflex`.
//!
//! `wayflex` stays 100% pure-Flexbox layout + `HitTree` (renderer-agnostic), while this
//! module provides Krystal's own visual tokens, `cosmic-text` [`wayflex::Measurer`],
//! exact ellipsis truncation, `aero_kit` icons, and glass/bevel/Metro painting.

use std::sync::{Mutex, OnceLock};

use cosmic_text::{Attrs, Buffer, Family, FontSystem, Metrics, Shaping, SwashCache, Weight, Wrap};
use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Mask, Paint, Path, PathBuilder, Pixmap,
    Point as SkPoint, Rect, SpreadMode, Stroke, Transform,
};
use wayflex::prelude::*;

use crate::aero_kit::{IconGlyph, draw_frosted_grain, draw_icon_glyph};
use crate::manifest::ThemeManifest;
use crate::renderer::RenderRect;

/// Converts an edge-snapped `wayflex::PhysicalRect` into Krystal's `RenderRect`.
#[must_use]
pub fn physical_to_render_rect(p: PhysicalRect) -> RenderRect {
    RenderRect {
        x: p.x,
        y: p.y,
        width: p.width.max(1),
        height: p.height.max(1),
    }
}

/// Straight-alpha RGBA8 helper for Krystal theme resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba8 {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba8 {
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const WHITE: Self = Self::rgb(255, 255, 255);
    pub const BLACK: Self = Self::rgb(0, 0, 0);
    pub const TRANSPARENT: Self = Self::rgba(0, 0, 0, 0);

    pub fn from_hex(input: &str) -> Option<Self> {
        let hex = input.trim().strip_prefix('#').unwrap_or(input.trim());
        match hex.len() {
            6 => Some(Self::rgb(
                u8::from_str_radix(&hex[0..2], 16).ok()?,
                u8::from_str_radix(&hex[2..4], 16).ok()?,
                u8::from_str_radix(&hex[4..6], 16).ok()?,
            )),
            8 => Some(Self::rgba(
                u8::from_str_radix(&hex[0..2], 16).ok()?,
                u8::from_str_radix(&hex[2..4], 16).ok()?,
                u8::from_str_radix(&hex[4..6], 16).ok()?,
                u8::from_str_radix(&hex[6..8], 16).ok()?,
            )),
            _ => None,
        }
    }

    pub fn with_alpha(self, factor: f32) -> Self {
        let a = (f32::from(self.a) * factor.clamp(0.0, 1.0))
            .round()
            .clamp(0.0, 255.0) as u8;
        Self { a, ..self }
    }

    pub fn blend(self, other: Self, t: f32) -> Self {
        let k = t.clamp(0.0, 1.0);
        let inv = 1.0 - k;
        Self {
            r: (f32::from(self.r) * inv + f32::from(other.r) * k).round() as u8,
            g: (f32::from(self.g) * inv + f32::from(other.g) * k).round() as u8,
            b: (f32::from(self.b) * inv + f32::from(other.b) * k).round() as u8,
            a: (f32::from(self.a) * inv + f32::from(other.a) * k).round() as u8,
        }
    }

    fn to_skia(self) -> Color {
        Color::from_rgba8(self.r, self.g, self.b, self.a)
    }
}

/// Resolved Krystal palette derived from [`ThemeManifest`].
#[derive(Debug, Clone)]
pub struct KrystalPalette {
    pub surface: Rgba8,
    pub panel: Rgba8,
    pub card: Rgba8,
    pub accent: Rgba8,
    pub accent_bright: Rgba8,
    pub text: Rgba8,
    pub text_muted: Rgba8,
    pub text_on_accent: Rgba8,
    pub border: Rgba8,
    pub highlight: Rgba8,
    pub shadow: Rgba8,
    pub glass_top: Rgba8,
    pub glass_bottom: Rgba8,
    pub glass_dark_top: Rgba8,
    pub glass_dark_bottom: Rgba8,
    pub flat_mode: bool,
    pub radius_scale: f32,
    pub font_ui: String,
    pub font_mono: String,
}

impl KrystalPalette {
    pub fn from_manifest(manifest: &ThemeManifest) -> Self {
        let preset = manifest.preset.to_ascii_lowercase();
        let flat_mode = preset == "metro";
        let is_dark = preset == "dark-aero" || preset == "metro";

        let surface = Rgba8::from_hex(&manifest.colors.surface).unwrap_or(if is_dark {
            Rgba8::rgb(12, 24, 40)
        } else {
            Rgba8::rgb(240, 248, 255)
        });
        let panel = Rgba8::from_hex(&manifest.colors.panel).unwrap_or(if is_dark {
            Rgba8::rgb(18, 36, 58)
        } else {
            Rgba8::rgb(224, 239, 252)
        });
        let accent = Rgba8::from_hex(&manifest.colors.accent).unwrap_or(Rgba8::rgb(0, 110, 201));
        let accent_bright = accent.blend(Rgba8::rgb(104, 212, 255), 0.42);
        let text = Rgba8::from_hex(&manifest.colors.text).unwrap_or(if is_dark {
            Rgba8::rgb(238, 247, 255)
        } else {
            Rgba8::rgb(14, 34, 56)
        });
        let text_muted = text.blend(surface, 0.34);
        let text_on_accent =
            Rgba8::from_hex(&manifest.colors.text_on_accent).unwrap_or(Rgba8::WHITE);
        let border = Rgba8::from_hex(&manifest.colors.border).unwrap_or(if is_dark {
            Rgba8::rgba(110, 188, 242, 92)
        } else {
            Rgba8::rgba(130, 178, 218, 205)
        });
        let highlight = Rgba8::from_hex(&manifest.colors.highlight).unwrap_or(Rgba8::rgba(
            255,
            255,
            255,
            if flat_mode { 42 } else { 225 },
        ));
        let shadow = Rgba8::from_hex(&manifest.colors.shadow).unwrap_or(if flat_mode {
            Rgba8::TRANSPARENT
        } else {
            Rgba8::rgba(8, 26, 52, 110)
        });

        let card = if flat_mode {
            surface.blend(Rgba8::WHITE, 0.06)
        } else if is_dark {
            panel.blend(Rgba8::WHITE, 0.05).with_alpha(0.92)
        } else {
            Rgba8::rgba(255, 255, 255, 242)
        };

        let (glass_top, glass_bottom, glass_dark_top, glass_dark_bottom) = if flat_mode {
            (
                Rgba8::rgb(34, 34, 34),
                Rgba8::rgb(28, 28, 28),
                Rgba8::rgb(22, 22, 22),
                Rgba8::rgb(17, 17, 17),
            )
        } else if is_dark {
            (
                Rgba8::rgba(26, 62, 102, 232),
                Rgba8::rgba(11, 28, 50, 244),
                Rgba8::rgba(22, 56, 94, 236),
                Rgba8::rgba(10, 24, 44, 246),
            )
        } else {
            (
                Rgba8::rgba(238, 248, 255, 238),
                Rgba8::rgba(210, 234, 252, 236),
                Rgba8::rgba(26, 64, 104, 232),
                Rgba8::rgba(12, 30, 54, 244),
            )
        };

        Self {
            surface,
            panel,
            card,
            accent,
            accent_bright,
            text,
            text_muted,
            text_on_accent,
            border,
            highlight,
            shadow,
            glass_top,
            glass_bottom,
            glass_dark_top,
            glass_dark_bottom,
            flat_mode,
            radius_scale: if flat_mode { 0.0 } else { 1.0 },
            font_ui: if manifest.text.font_family.trim().is_empty() {
                "Noto Sans".to_string()
            } else {
                manifest.text.font_family.clone()
            },
            font_mono: "JetBrains Mono".to_string(),
        }
    }
}

/// Visual color reference for Krystal surfaces and typography.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum KrystalColor {
    Transparent,
    Surface,
    Panel,
    Card,
    Accent,
    AccentBright,
    Text,
    TextMuted,
    TextOnAccent,
    Border,
    White,
    Black,
    Exact(Rgba8),
    Alpha(Rgba8, f32),
    SemanticAlpha { base: SemanticBase, alpha: f32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SemanticBase {
    Surface,
    Panel,
    Card,
    Accent,
    Text,
    TextOnAccent,
    Border,
    White,
    Black,
}

impl KrystalColor {
    fn resolve(self, pal: &KrystalPalette) -> Rgba8 {
        match self {
            Self::Transparent => Rgba8::TRANSPARENT,
            Self::Surface => pal.surface,
            Self::Panel => pal.panel,
            Self::Card => pal.card,
            Self::Accent => pal.accent,
            Self::AccentBright => pal.accent_bright,
            Self::Text => pal.text,
            Self::TextMuted => pal.text_muted,
            Self::TextOnAccent => pal.text_on_accent,
            Self::Border => pal.border,
            Self::White => Rgba8::WHITE,
            Self::Black => Rgba8::BLACK,
            Self::Exact(c) => c,
            Self::Alpha(c, a) => c.with_alpha(a),
            Self::SemanticAlpha { base, alpha } => {
                let c = match base {
                    SemanticBase::Surface => pal.surface,
                    SemanticBase::Panel => pal.panel,
                    SemanticBase::Card => pal.card,
                    SemanticBase::Accent => pal.accent,
                    SemanticBase::Text => pal.text,
                    SemanticBase::TextOnAccent => pal.text_on_accent,
                    SemanticBase::Border => pal.border,
                    SemanticBase::White => Rgba8::WHITE,
                    SemanticBase::Black => Rgba8::BLACK,
                };
                c.with_alpha(alpha)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SurfaceMat {
    #[default]
    Solid,
    Glass,
    GlassDark,
    Bevel,
    AeroGradient,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShadowLvl {
    #[default]
    None,
    Sm,
    Md,
    Lg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// Krystal-specific visual tokens stored inside `wayflex::Node<KrystalPaint>`.
#[derive(Debug, Clone, PartialEq)]
pub struct KrystalVisual {
    pub bg: Option<KrystalColor>,
    pub material: SurfaceMat,
    pub border_color: Option<KrystalColor>,
    pub corner_radius: f32,
    pub shadow: ShadowLvl,
    pub opacity: f32,
    pub text_color: Option<KrystalColor>,
    pub font_size: Option<f32>,
    pub font_bold: Option<bool>,
    pub font_mono: Option<bool>,
    pub text_align: Option<TextAlign>,
    pub truncate: bool,
    pub frosted_grain: bool,
}

impl Default for KrystalVisual {
    fn default() -> Self {
        Self {
            bg: None,
            material: SurfaceMat::Solid,
            border_color: None,
            corner_radius: 0.0,
            shadow: ShadowLvl::None,
            opacity: 1.0,
            text_color: None,
            font_size: None,
            font_bold: None,
            font_mono: None,
            text_align: None,
            truncate: false,
            frosted_grain: false,
        }
    }
}

impl KrystalVisual {
    pub fn effective_font_size(&self) -> f32 {
        self.font_size.unwrap_or(13.0)
    }

    pub fn effective_font_bold(&self) -> bool {
        self.font_bold.unwrap_or(false)
    }

    pub fn effective_font_mono(&self) -> bool {
        self.font_mono.unwrap_or(false)
    }

    pub fn effective_text_align(&self) -> TextAlign {
        self.text_align.unwrap_or(TextAlign::Left)
    }

    fn inherit_from(&mut self, parent: &Self) {
        if self.text_color.is_none() {
            self.text_color = parent.text_color;
        }
        if self.font_size.is_none() {
            self.font_size = parent.font_size;
        }
        if self.font_bold.is_none() {
            self.font_bold = parent.font_bold;
        }
        if self.font_mono.is_none() {
            self.font_mono = parent.font_mono;
        }
        if self.text_align.is_none() {
            self.text_align = parent.text_align;
        }
    }

    fn apply_visual_token(&mut self, tok: &str) {
        match tok {
            "glass" => self.material = SurfaceMat::Glass,
            "glass-dark" => self.material = SurfaceMat::GlassDark,
            "bevel" => self.material = SurfaceMat::Bevel,
            "bg-gradient-aero" => self.material = SurfaceMat::AeroGradient,
            "frosted-grain" => self.frosted_grain = true,
            "rounded-none" => self.corner_radius = 0.0,
            "rounded-sm" => self.corner_radius = 4.0,
            "rounded" | "rounded-md" => self.corner_radius = 6.0,
            "rounded-lg" => self.corner_radius = 9.0,
            "rounded-xl" => self.corner_radius = 12.0,
            "rounded-2xl" => self.corner_radius = 16.0,
            "rounded-full" => self.corner_radius = 9999.0,
            "shadow-none" => self.shadow = ShadowLvl::None,
            "shadow-sm" => self.shadow = ShadowLvl::Sm,
            "shadow" | "shadow-md" => self.shadow = ShadowLvl::Md,
            "shadow-lg" => self.shadow = ShadowLvl::Lg,
            "text-xs" => self.font_size = Some(11.0),
            "text-sm" => self.font_size = Some(12.5),
            "text-base" => self.font_size = Some(14.0),
            "text-lg" => self.font_size = Some(16.0),
            "text-xl" => self.font_size = Some(20.0),
            "text-2xl" => self.font_size = Some(24.0),
            "font-normal" => self.font_bold = Some(false),
            "font-medium" | "font-semibold" | "font-bold" => self.font_bold = Some(true),
            "font-mono" => self.font_mono = Some(true),
            "font-sans" => self.font_mono = Some(false),
            "text-left" => self.text_align = Some(TextAlign::Left),
            "text-center" => self.text_align = Some(TextAlign::Center),
            "text-right" => self.text_align = Some(TextAlign::Right),
            "truncate" => self.truncate = true,
            _ => {
                if let Some(rest) = tok.strip_prefix("bg-") {
                    if let Some(c) = parse_color(rest) {
                        self.bg = Some(c);
                    }
                } else if let Some(rest) = tok.strip_prefix("border-") {
                    if let Some(c) = parse_color(rest) {
                        self.border_color = Some(c);
                    }
                } else if let Some(rest) = tok.strip_prefix("text-") {
                    if let Some(c) = parse_color(rest) {
                        self.text_color = Some(c);
                    }
                } else if let Some(rest) = tok.strip_prefix("opacity-")
                    && let Ok(pct) = rest.parse::<f32>()
                {
                    self.opacity = (pct / 100.0).clamp(0.0, 1.0);
                } else if let Some(inner) = tok
                    .strip_prefix("rounded-[")
                    .and_then(|s| s.strip_suffix("px]"))
                    && let Ok(r) = inner.parse::<f32>()
                {
                    self.corner_radius = r.max(0.0);
                }
            }
        }
    }
}

fn parse_color(raw: &str) -> Option<KrystalColor> {
    if raw == "transparent" {
        return Some(KrystalColor::Transparent);
    }
    if let Some(inner) = raw.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return Rgba8::from_hex(inner).map(KrystalColor::Exact);
    }
    let (base_name, alpha_opt) = match raw.split_once('/') {
        Some((b, a)) => (b, Some((a.parse::<f32>().ok()? / 100.0).clamp(0.0, 1.0))),
        None => (raw, None),
    };
    let base = match base_name {
        "surface" => SemanticBase::Surface,
        "panel" => SemanticBase::Panel,
        "card" => SemanticBase::Card,
        "accent" => SemanticBase::Accent,
        "primary" | "text" => SemanticBase::Text,
        "on-accent" => SemanticBase::TextOnAccent,
        "outline" | "border" => SemanticBase::Border,
        "white" => SemanticBase::White,
        "black" => SemanticBase::Black,
        "muted" => {
            return Some(if let Some(a) = alpha_opt {
                KrystalColor::SemanticAlpha {
                    base: SemanticBase::Text,
                    alpha: a * 0.72,
                }
            } else {
                KrystalColor::TextMuted
            });
        }
        _ => return None,
    };
    if let Some(alpha) = alpha_opt {
        return Some(KrystalColor::SemanticAlpha { base, alpha });
    }
    Some(match base {
        SemanticBase::Surface => KrystalColor::Surface,
        SemanticBase::Panel => KrystalColor::Panel,
        SemanticBase::Card => KrystalColor::Card,
        SemanticBase::Accent => KrystalColor::Accent,
        SemanticBase::Text => KrystalColor::Text,
        SemanticBase::TextOnAccent => KrystalColor::TextOnAccent,
        SemanticBase::Border => KrystalColor::Border,
        SemanticBase::White => KrystalColor::White,
        SemanticBase::Black => KrystalColor::Black,
    })
}

/// Content kind carried by a Krystal UI node.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum KrystalKind {
    #[default]
    Box,
    Text(String),
    Glyph {
        glyph: IconGlyph,
        size_px: f32,
    },
    Slider {
        value: f32,
        show_thumb: bool,
    },
    Spacer,
}

/// Application payload stored inside `wayflex::Node<KrystalPaint>`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct KrystalPaint {
    pub kind: KrystalKind,
    pub visual: KrystalVisual,
}

/// Type alias for a Krystal Flexbox UI node.
pub type KNode = Node<KrystalPaint>;

/// Extension methods for styling `KNode` with combined Wayflex Flexbox + Krystal visual tokens.
pub trait KNodeExt {
    /// Applies both pure-Flexbox `wayflex` utilities and Krystal visual tokens (`glass`,
    /// `glass-dark`, `bevel`, `bg-*`, `rounded-*`, `shadow-*`, `text-*`, `truncate`, etc.).
    #[must_use]
    fn ktw(self, classes: &str) -> Self;
}

impl KNodeExt for KNode {
    fn ktw(mut self, classes: &str) -> Self {
        if let Ok((flex_patch, extras)) = parse_tw_extract(classes) {
            // Merge parsed Flexbox properties by applying tokens directly onto `self.style`.
            let _ = flex_patch;
            wayflex::tw::apply_tw(&mut self.style, classes);
            for tok in extras {
                self.data.visual.apply_visual_token(tok);
            }
        } else {
            debug_assert!(
                false,
                "CSS Grid class used in Krystal UI: '{classes}' — wayflex is 100% Flexbox"
            );
        }
        self
    }
}

/// Generic Krystal Flexbox container.
#[must_use]
pub fn kdiv() -> KNode {
    div::<KrystalPaint>()
}

/// Horizontal Krystal Flexbox container (`flex-row`).
#[must_use]
pub fn krow() -> KNode {
    row::<KrystalPaint>()
}

/// Vertical Krystal Flexbox container (`flex-col`).
#[must_use]
pub fn kcol() -> KNode {
    col::<KrystalPaint>()
}

/// Text leaf node with exact `cosmic-text` measurement and optional `truncate` auto-ellipsis.
#[must_use]
pub fn ktext(content: impl Into<String>) -> KNode {
    leaf(KrystalPaint {
        kind: KrystalKind::Text(content.into()),
        visual: KrystalVisual::default(),
    })
}

/// Interactive Krystal bevel button with centered label.
#[must_use]
pub fn kbutton(id: impl Into<String>, label: impl Into<String>) -> KNode {
    krow()
        .id(id)
        .ktw("items-center justify-center px-3 py-1 rounded-md bevel border border-outline")
        .child(ktext(label).ktw("truncate"))
}

/// Krystal vector icon glyph leaf (`aero_kit::IconGlyph`).
#[must_use]
pub fn kglyph(glyph: IconGlyph, size_px: f32) -> KNode {
    let sz = size_px.max(8.0);
    leaf(KrystalPaint {
        kind: KrystalKind::Glyph { glyph, size_px: sz },
        visual: KrystalVisual::default(),
    })
    .w(Dim::Px(sz))
    .h(Dim::Px(sz))
}

/// Krystal interactive slider / progress bar leaf (`value` in `0.0..=1.0`).
#[must_use]
pub fn kslider(id: impl Into<String>, value: f32, show_thumb: bool) -> KNode {
    leaf(KrystalPaint {
        kind: KrystalKind::Slider {
            value: value.clamp(0.0, 1.0),
            show_thumb,
        },
        visual: KrystalVisual::default(),
    })
    .id(id)
    .ktw("h-[18px] flex-1")
}

/// Flexible spacer (`flex-1`).
#[must_use]
pub fn kspacer() -> KNode {
    spacer::<KrystalPaint>()
}

fn shared_font_system() -> &'static Mutex<FontSystem> {
    static FONT_SYS: OnceLock<Mutex<FontSystem>> = OnceLock::new();
    FONT_SYS.get_or_init(|| Mutex::new(FontSystem::new()))
}

struct KrystalTextMeasurer {
    font_ui: String,
    font_mono: String,
}

impl Measurer<KrystalPaint> for KrystalTextMeasurer {
    fn measure(
        &mut self,
        data: &KrystalPaint,
        known_width: Option<f32>,
        known_height: Option<f32>,
        available_width: AvailableSpace,
        _available_height: AvailableSpace,
    ) -> (f32, f32) {
        match &data.kind {
            KrystalKind::Glyph { size_px, .. } => (
                known_width.unwrap_or(*size_px),
                known_height.unwrap_or(*size_px),
            ),
            KrystalKind::Text(content) => {
                let font_size = data.visual.effective_font_size();
                let line_h = (font_size * 1.36).ceil();
                let bold = data.visual.effective_font_bold();
                let family = if data.visual.effective_font_mono() {
                    &self.font_mono
                } else {
                    &self.font_ui
                };
                let natural_w = if content.is_empty() {
                    0.0
                } else if let Ok(mut fs) = shared_font_system().lock() {
                    let metrics = Metrics::new(font_size.max(6.0), line_h.max(8.0));
                    let mut attrs = Attrs::new().family(Family::Name(family));
                    if bold {
                        attrs = attrs.weight(Weight::BOLD);
                    }
                    (measure_single_line(&mut fs, content, metrics, attrs) + 2.0).ceil()
                } else {
                    (content.chars().count() as f32 * font_size * 0.66).ceil() + 2.0
                };
                let w = match known_width {
                    Some(w) => w,
                    None => match available_width {
                        AvailableSpace::Definite(max_w) => natural_w.min(max_w),
                        AvailableSpace::MinContent => {
                            if data.visual.truncate {
                                0.0
                            } else {
                                natural_w
                            }
                        }
                        AvailableSpace::MaxContent => natural_w,
                    },
                };
                (w, known_height.unwrap_or(line_h))
            }
            KrystalKind::Box | KrystalKind::Slider { .. } | KrystalKind::Spacer => {
                (known_width.unwrap_or(0.0), known_height.unwrap_or(0.0))
            }
        }
    }
}

fn cascade_typography(node: &mut KNode, parent: Option<&KrystalVisual>) {
    if let Some(p) = parent {
        node.data.visual.inherit_from(p);
    }
    let current = node.data.visual.clone();
    for child in &mut node.children {
        cascade_typography(child, Some(&current));
    }
}

/// Computes pure-Flexbox layout for a Krystal UI tree using `wayflex` + exact `cosmic-text` measurement.
#[must_use]
pub fn compute_krystal_layout(
    root: &KNode,
    viewport_width: f32,
    viewport_height: f32,
    scale_factor: f32,
    manifest: &ThemeManifest,
) -> ComputedLayout<KrystalPaint> {
    let mut tree = root.clone();
    cascade_typography(&mut tree, None);
    let pal = KrystalPalette::from_manifest(manifest);
    let mut measurer = KrystalTextMeasurer {
        font_ui: pal.font_ui,
        font_mono: pal.font_mono,
    };
    compute_layout_with_measurer(
        &tree,
        viewport_width,
        viewport_height,
        scale_factor,
        &mut measurer,
    )
}

/// Renders a laid-out `wayflex` tree into a HiDPI `tiny_skia::Pixmap` using Krystal's active theme.
pub fn paint_krystal_layout(
    layout: &ComputedLayout<KrystalPaint>,
    manifest: &ThemeManifest,
) -> Option<Pixmap> {
    let (pw, ph) = layout.physical_size();
    let mut dst = Pixmap::new(pw, ph)?;
    let pal = KrystalPalette::from_manifest(manifest);
    let mut swash = SwashCache::new();
    paint_node(
        &mut dst,
        &layout.root,
        &pal,
        layout.scale_factor,
        &mut swash,
    );
    Some(dst)
}

fn paint_node(
    dst: &mut Pixmap,
    node: &ComputedNode<KrystalPaint>,
    pal: &KrystalPalette,
    scale: f32,
    swash: &mut SwashCache,
) {
    let vis = &node.data.visual;
    if node.style.hidden
        || vis.opacity <= 0.001
        || node.rect.width <= 0.0
        || node.rect.height <= 0.0
    {
        return;
    }

    let clip_mask = node
        .clip_rect
        .and_then(|cr| build_clip_mask(dst.width(), dst.height(), cr, scale));

    let x = node.rect.x * scale;
    let y = node.rect.y * scale;
    let w = node.rect.width * scale;
    let h = node.rect.height * scale;
    let r = if pal.flat_mode {
        0.0
    } else {
        (vis.corner_radius * scale * pal.radius_scale)
            .min(w * 0.5)
            .min(h * 0.5)
            .max(0.0)
    };
    let op = vis.opacity.clamp(0.0, 1.0);

    // 1. Elevation shadow
    if !pal.flat_mode && vis.shadow != ShadowLvl::None {
        draw_soft_shadow(
            dst,
            x,
            y,
            w,
            h,
            r,
            vis.shadow,
            pal.shadow.with_alpha(op),
            scale,
            clip_mask.as_ref(),
        );
    }

    // 2. Surface material
    match vis.material {
        SurfaceMat::Solid => {
            if let Some(bg_ref) = vis.bg {
                let bg = bg_ref.resolve(pal).with_alpha(op);
                if bg.a > 0 {
                    fill_rounded(dst, x, y, w, h, r, bg, clip_mask.as_ref());
                }
            }
        }
        SurfaceMat::Glass => {
            let top = vis
                .bg
                .map(|c| c.resolve(pal))
                .unwrap_or(pal.glass_top)
                .with_alpha(op);
            let bot = vis
                .bg
                .map(|c| c.resolve(pal).blend(pal.glass_bottom, 0.35))
                .unwrap_or(pal.glass_bottom)
                .with_alpha(op);
            draw_glass(
                dst,
                x,
                y,
                w,
                h,
                r,
                top,
                bot,
                pal.highlight.with_alpha(op),
                pal.flat_mode,
                scale,
                clip_mask.as_ref(),
            );
        }
        SurfaceMat::GlassDark => {
            let top = pal.glass_dark_top.with_alpha(op);
            let bot = pal.glass_dark_bottom.with_alpha(op);
            draw_glass(
                dst,
                x,
                y,
                w,
                h,
                r,
                top,
                bot,
                pal.highlight.with_alpha(0.55 * op),
                pal.flat_mode,
                scale,
                clip_mask.as_ref(),
            );
        }
        SurfaceMat::Bevel => {
            let base = vis
                .bg
                .map(|c| c.resolve(pal))
                .unwrap_or(pal.panel)
                .with_alpha(op);
            let top = base.blend(Rgba8::WHITE, if pal.flat_mode { 0.0 } else { 0.24 });
            let bot = base.blend(Rgba8::BLACK, if pal.flat_mode { 0.0 } else { 0.10 });
            draw_glass(
                dst,
                x,
                y,
                w,
                h,
                r,
                top,
                bot,
                pal.highlight.with_alpha(0.75 * op),
                pal.flat_mode,
                scale,
                clip_mask.as_ref(),
            );
        }
        SurfaceMat::AeroGradient => {
            let top = pal.accent_bright.with_alpha(op);
            let bot = pal.accent.with_alpha(op);
            draw_glass(
                dst,
                x,
                y,
                w,
                h,
                r,
                top,
                bot,
                pal.highlight.with_alpha(0.70 * op),
                pal.flat_mode,
                scale,
                clip_mask.as_ref(),
            );
        }
    }

    if vis.frosted_grain && !pal.flat_mode {
        draw_frosted_grain(dst, x, y, w, h, r, 0.016);
    }

    // 3. Borders
    let bw = node.style.border;
    if bw.top > 0.0 || bw.right > 0.0 || bw.bottom > 0.0 || bw.left > 0.0 {
        let bcol = vis
            .border_color
            .map(|c| c.resolve(pal))
            .unwrap_or(pal.border)
            .with_alpha(op);
        let uniform = (bw.top - bw.right).abs() < 0.01
            && (bw.top - bw.bottom).abs() < 0.01
            && (bw.top - bw.left).abs() < 0.01;
        if uniform && bw.top > 0.0 {
            stroke_rounded(
                dst,
                x,
                y,
                w,
                h,
                r,
                bcol,
                (bw.top * scale).max(1.0),
                clip_mask.as_ref(),
            );
        } else {
            if bw.top > 0.0 {
                fill_rounded(
                    dst,
                    x,
                    y,
                    w,
                    (bw.top * scale).max(1.0),
                    0.0,
                    bcol,
                    clip_mask.as_ref(),
                );
            }
            if bw.bottom > 0.0 {
                let th = (bw.bottom * scale).max(1.0);
                fill_rounded(dst, x, y + h - th, w, th, 0.0, bcol, clip_mask.as_ref());
            }
            if bw.left > 0.0 {
                fill_rounded(
                    dst,
                    x,
                    y,
                    (bw.left * scale).max(1.0),
                    h,
                    0.0,
                    bcol,
                    clip_mask.as_ref(),
                );
            }
            if bw.right > 0.0 {
                let tw = (bw.right * scale).max(1.0);
                fill_rounded(dst, x + w - tw, y, tw, h, 0.0, bcol, clip_mask.as_ref());
            }
        }
    }

    // 4. Leaf content
    match &node.data.kind {
        KrystalKind::Text(content) => {
            paint_text(dst, content, node, pal, scale, x, y, w, h, op, swash);
        }
        KrystalKind::Glyph { glyph, .. } => {
            let sz = w.min(h).round().max(8.0) as u32;
            let gx = x + (w - sz as f32) * 0.5;
            let gy = y + (h - sz as f32) * 0.5;
            draw_icon_glyph(dst, *glyph, gx, gy, sz);
        }
        KrystalKind::Slider { value, show_thumb } => {
            let track_h = (6.0 * scale).min(h).max(4.0);
            let track_y = y + (h - track_h) * 0.5;
            let track_r = if pal.flat_mode { 0.0 } else { track_h * 0.5 };
            let track_col = Rgba8::rgba(255, 255, 255, if pal.flat_mode { 46 } else { 64 });
            fill_rounded(
                dst,
                x,
                track_y,
                w,
                track_h,
                track_r,
                track_col,
                clip_mask.as_ref(),
            );
            let fill_w = (w * value.clamp(0.0, 1.0)).max(track_h);
            draw_glass(
                dst,
                x,
                track_y,
                fill_w,
                track_h,
                track_r,
                pal.accent_bright.with_alpha(op),
                pal.accent.with_alpha(op),
                pal.highlight.with_alpha(0.55 * op),
                pal.flat_mode,
                scale,
                clip_mask.as_ref(),
            );
            if *show_thumb {
                let thumb_d = (14.0 * scale).min(h);
                let tx = (x + fill_w - thumb_d * 0.5).clamp(x, x + w - thumb_d);
                let ty = y + (h - thumb_d) * 0.5;
                let tr = if pal.flat_mode { 0.0 } else { thumb_d * 0.5 };
                fill_rounded(
                    dst,
                    tx,
                    ty,
                    thumb_d,
                    thumb_d,
                    tr,
                    Rgba8::rgb(244, 251, 255),
                    clip_mask.as_ref(),
                );
                stroke_rounded(
                    dst,
                    tx,
                    ty,
                    thumb_d,
                    thumb_d,
                    tr,
                    pal.accent.with_alpha(0.9),
                    (1.2 * scale).max(1.0),
                    clip_mask.as_ref(),
                );
            }
        }
        KrystalKind::Box | KrystalKind::Spacer => {}
    }

    // 5. Children
    for child in &node.children {
        paint_node(dst, child, pal, scale, swash);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_text(
    dst: &mut Pixmap,
    content: &str,
    node: &ComputedNode<KrystalPaint>,
    pal: &KrystalPalette,
    scale: f32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    opacity: f32,
    swash: &mut SwashCache,
) {
    if content.is_empty() || w <= 1.0 || h <= 1.0 {
        return;
    }
    let vis = &node.data.visual;
    let color = vis
        .text_color
        .map(|c| c.resolve(pal))
        .unwrap_or(pal.text)
        .with_alpha(opacity);
    let font_px = (vis.effective_font_size() * scale).max(6.0);
    let line_h = (font_px * 1.32).ceil();
    let family = if vis.effective_font_mono() {
        Family::Name(&pal.font_mono)
    } else {
        Family::Name(&pal.font_ui)
    };
    let mut attrs = Attrs::new().family(family);
    if vis.effective_font_bold() {
        attrs = attrs.weight(Weight::BOLD);
    }
    let metrics = Metrics::new(font_px, line_h);

    let Ok(mut fs) = shared_font_system().lock() else {
        return;
    };

    let rendered = if vis.truncate {
        fit_ellipsis(&mut fs, content, w, metrics, attrs)
    } else {
        content.to_string()
    };

    let mut buffer = Buffer::new(&mut fs, metrics);
    buffer.set_wrap(&mut fs, Wrap::None);
    buffer.set_size(&mut fs, Some(w + 2.0), Some(h.max(line_h)));
    buffer.set_text(&mut fs, &rendered, attrs, Shaping::Advanced);
    buffer.shape_until_scroll(&mut fs, false);

    let run_w = buffer
        .layout_runs()
        .next()
        .map(|r| r.line_w)
        .unwrap_or(0.0)
        .min(w);
    let offset_x = match vis.effective_text_align() {
        TextAlign::Left => 0.0,
        TextAlign::Center => ((w - run_w) * 0.5).max(0.0),
        TextAlign::Right => (w - run_w).max(0.0),
    };
    let offset_y = ((h - line_h) * 0.5).max(0.0);

    let clip_phys = node.clip_rect.map(|cr| cr.to_physical(scale));
    let box_right = (x + w).ceil() as i32;
    let box_bottom = (y + h).ceil() as i32;
    let dst_w = dst.width() as i32;
    let dst_h = dst.height() as i32;
    let pixels = dst.data_mut();

    for run in buffer.layout_runs() {
        for glyph in run.glyphs.iter() {
            let phys = glyph.physical((x + offset_x, y + offset_y + run.line_y), 1.0);
            let Some(image) = swash.get_image(&mut fs, phys.cache_key) else {
                continue;
            };
            let gx = phys.x + image.placement.left;
            let gy = phys.y - image.placement.top;
            let iw = image.placement.width as i32;
            let ih = image.placement.height as i32;
            for row in 0..ih {
                let py = gy + row;
                if py < 0 || py >= dst_h || py >= box_bottom {
                    continue;
                }
                if let Some(cp) = clip_phys
                    && (py < cp.y || py >= cp.y + cp.height as i32)
                {
                    continue;
                }
                for col in 0..iw {
                    let px = gx + col;
                    if px < 0 || px >= dst_w || px >= box_right {
                        continue;
                    }
                    if let Some(cp) = clip_phys
                        && (px < cp.x || px >= cp.x + cp.width as i32)
                    {
                        continue;
                    }
                    let alpha = match image.content {
                        cosmic_text::SwashContent::Mask => image.data[(row * iw + col) as usize],
                        cosmic_text::SwashContent::SubpixelMask
                        | cosmic_text::SwashContent::Color => {
                            image.data[((row * iw + col) * 4 + 3) as usize]
                        }
                    };
                    if alpha == 0 {
                        continue;
                    }
                    let eff_a = ((u32::from(alpha) * u32::from(color.a)) / 255) as u8;
                    blend_premul(
                        pixels,
                        dst_w as usize,
                        px as usize,
                        py as usize,
                        color.r,
                        color.g,
                        color.b,
                        eff_a,
                    );
                }
            }
        }
    }
}

fn measure_single_line(fs: &mut FontSystem, text: &str, metrics: Metrics, attrs: Attrs<'_>) -> f32 {
    let mut buf = Buffer::new(fs, metrics);
    buf.set_wrap(fs, Wrap::None);
    buf.set_size(fs, Some(100_000.0), Some(metrics.line_height * 2.0));
    buf.set_text(fs, text, attrs, Shaping::Advanced);
    buf.shape_until_scroll(fs, false);
    buf.layout_runs().next().map(|r| r.line_w).unwrap_or(0.0)
}

fn fit_ellipsis(
    fs: &mut FontSystem,
    text: &str,
    max_w_px: f32,
    metrics: Metrics,
    attrs: Attrs<'_>,
) -> String {
    if measure_single_line(fs, text, metrics, attrs) <= max_w_px + 1.5 {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    let mut lo = 0usize;
    let mut hi = chars.len();
    let mut best = "…".to_string();
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let mut candidate: String = chars[..mid].iter().collect();
        candidate.push('…');
        if measure_single_line(fs, &candidate, metrics, attrs) <= max_w_px {
            best = candidate;
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    best
}

fn rounded_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let rad = r.clamp(0.0, w.min(h) * 0.5);
    if rad <= 0.25 {
        return Some(PathBuilder::from_rect(Rect::from_xywh(x, y, w, h)?));
    }
    let mut pb = PathBuilder::new();
    pb.move_to(x + rad, y);
    pb.line_to(x + w - rad, y);
    pb.quad_to(x + w, y, x + w, y + rad);
    pb.line_to(x + w, y + h - rad);
    pb.quad_to(x + w, y + h, x + w - rad, y + h);
    pb.line_to(x + rad, y + h);
    pb.quad_to(x, y + h, x, y + h - rad);
    pb.line_to(x, y + rad);
    pb.quad_to(x, y, x + rad, y);
    pb.close();
    pb.finish()
}

fn build_clip_mask(w: u32, h: u32, clip: LayoutRect, scale: f32) -> Option<Mask> {
    let mut mask = Mask::new(w, h)?;
    let p = clip.to_physical(scale);
    if p.width == 0 || p.height == 0 {
        return Some(mask);
    }
    if let Some(rect) = Rect::from_xywh(p.x as f32, p.y as f32, p.width as f32, p.height as f32) {
        let path = PathBuilder::from_rect(rect);
        mask.fill_path(&path, FillRule::Winding, false, Transform::identity());
    }
    Some(mask)
}

#[allow(clippy::too_many_arguments)]
fn fill_rounded(
    dst: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    color: Rgba8,
    mask: Option<&Mask>,
) {
    let Some(path) = rounded_path(x, y, w, h, r) else {
        return;
    };
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color(color.to_skia());
    dst.fill_path(
        &path,
        &paint,
        FillRule::Winding,
        Transform::identity(),
        mask,
    );
}

#[allow(clippy::too_many_arguments)]
fn stroke_rounded(
    dst: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    color: Rgba8,
    width: f32,
    mask: Option<&Mask>,
) {
    let inset = width * 0.5;
    let Some(path) = rounded_path(
        x + inset,
        y + inset,
        (w - width).max(0.5),
        (h - width).max(0.5),
        (r - inset).max(0.0),
    ) else {
        return;
    };
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color(color.to_skia());
    let stroke = Stroke {
        width,
        ..Stroke::default()
    };
    dst.stroke_path(&path, &paint, &stroke, Transform::identity(), mask);
}

#[allow(clippy::too_many_arguments)]
fn draw_glass(
    dst: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    top: Rgba8,
    bot: Rgba8,
    highlight: Rgba8,
    flat_mode: bool,
    scale: f32,
    mask: Option<&Mask>,
) {
    let Some(path) = rounded_path(x, y, w, h, r) else {
        return;
    };
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    if flat_mode {
        paint.set_color(top.to_skia());
    } else if let Some(grad) = LinearGradient::new(
        SkPoint::from_xy(x, y),
        SkPoint::from_xy(x, y + h),
        vec![
            GradientStop::new(0.0, top.to_skia()),
            GradientStop::new(1.0, bot.to_skia()),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ) {
        paint.shader = grad;
    } else {
        paint.set_color(top.to_skia());
    }
    dst.fill_path(
        &path,
        &paint,
        FillRule::Winding,
        Transform::identity(),
        mask,
    );

    if flat_mode {
        return;
    }

    let sheen_h = (h * 0.46).max(2.0);
    if let Some(sheen_path) = rounded_path(
        x + scale,
        y + scale,
        (w - 2.0 * scale).max(1.0),
        sheen_h,
        (r - scale).max(0.0),
    ) && let Some(grad) = LinearGradient::new(
        SkPoint::from_xy(x, y),
        SkPoint::from_xy(x, y + sheen_h),
        vec![
            GradientStop::new(0.0, highlight.with_alpha(0.36).to_skia()),
            GradientStop::new(1.0, highlight.with_alpha(0.02).to_skia()),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ) {
        let mut sp = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        sp.shader = grad;
        dst.fill_path(
            &sheen_path,
            &sp,
            FillRule::Winding,
            Transform::identity(),
            mask,
        );
    }

    stroke_rounded(
        dst,
        x + 0.5,
        y + 0.5,
        (w - 1.0).max(1.0),
        (h - 1.0).max(1.0),
        (r - 0.5).max(0.0),
        highlight.with_alpha(0.45),
        1.0,
        mask,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_soft_shadow(
    dst: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    level: ShadowLvl,
    shadow_color: Rgba8,
    scale: f32,
    mask: Option<&Mask>,
) {
    let (layers, spread_step, dy) = match level {
        ShadowLvl::None => return,
        ShadowLvl::Sm => (3, 1.5 * scale, 2.0 * scale),
        ShadowLvl::Md => (5, 2.2 * scale, 4.0 * scale),
        ShadowLvl::Lg => (7, 2.6 * scale, 6.0 * scale),
    };
    for i in 1..=layers {
        let expand = i as f32 * spread_step;
        let frac = 1.0 - (i as f32 / (layers as f32 + 1.5));
        fill_rounded(
            dst,
            x - expand * 0.5,
            y + dy - expand * 0.25,
            w + expand,
            h + expand,
            r + expand * 0.5,
            shadow_color.with_alpha(0.24 * frac),
            mask,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn blend_premul(
    buf: &mut [u8],
    stride_px: usize,
    x: usize,
    y: usize,
    sr: u8,
    sg: u8,
    sb: u8,
    sa: u8,
) {
    let idx = (y * stride_px + x) * 4;
    if idx + 3 >= buf.len() {
        return;
    }
    let a = f32::from(sa) / 255.0;
    let inv = 1.0 - a;
    buf[idx] = (f32::from(sr) * a + f32::from(buf[idx]) * inv)
        .round()
        .clamp(0.0, 255.0) as u8;
    buf[idx + 1] = (f32::from(sg) * a + f32::from(buf[idx + 1]) * inv)
        .round()
        .clamp(0.0, 255.0) as u8;
    buf[idx + 2] = (f32::from(sb) * a + f32::from(buf[idx + 2]) * inv)
        .round()
        .clamp(0.0, 255.0) as u8;
    buf[idx + 3] = (f32::from(sa) + f32::from(buf[idx + 3]) * inv)
        .round()
        .clamp(0.0, 255.0) as u8;
}
