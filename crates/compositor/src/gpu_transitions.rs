//! GPU-first OpenGL ES 2.0/3.0 (`#version 100`) shaders and uniform builders for
//! virtual desktop switch transitions and window open/minimize/close effects.
//!
//! Covers:
//! - Virtual desktop transitions:
//!   - [`DesktopSwitchAnimation::SlideHorizontal`]
//!   - [`DesktopSwitchAnimation::CubeRotate`]
//!   - [`DesktopSwitchAnimation::CrossFade`]
//!   - [`DesktopSwitchAnimation::ZoomOutIn`]
//!   - [`DesktopSwitchAnimation::Instant`]
//! - Window effects:
//!   - [`WindowEffectStyle::MagicLamp`]
//!   - [`WindowEffectStyle::ZoomFade`]
//!   - [`WindowEffectStyle::BurnDissolve`]

use crate::{
    virtual_desktops::DesktopSwitchAnimation, virtual_desktops::DesktopTransitionState,
    wobbly::WindowEffectStyle,
};

/// Shared GLES `#version 100` fullscreen quad vertex shader for virtual desktop transitions.
pub const DESKTOP_TRANSITION_VERT: &str = r#"#version 100
attribute vec2 a_pos;
attribute vec2 a_uv;
varying vec2 v_uv;

void main() {
    v_uv = a_uv;
    gl_Position = vec4(a_pos, 0.0, 1.0);
}
"#;

/// Shared GLES `#version 100` textured quad vertex shader for window effect passes.
pub const WINDOW_EFFECT_VERT: &str = r#"#version 100
attribute vec2 a_pos;
attribute vec2 a_uv;
uniform mat4 u_projection;
varying vec2 v_uv;

void main() {
    v_uv = a_uv;
    gl_Position = u_projection * vec4(a_pos, 0.0, 1.0);
}
"#;

/// Horizontal slide fragment shader blending outgoing and incoming desktop textures.
pub const DESKTOP_SLIDE_HORIZONTAL_FRAG: &str = r#"#version 100
precision mediump float;

uniform sampler2D u_outgoing_tex;
uniform sampler2D u_incoming_tex;
uniform vec2 u_outgoing_offset;
uniform vec2 u_incoming_offset;
uniform float u_outgoing_alpha;
uniform float u_incoming_alpha;
varying vec2 v_uv;

void main() {
    vec2 out_uv = v_uv - u_outgoing_offset;
    vec2 in_uv = v_uv - u_incoming_offset;
    vec4 color = vec4(0.0);
    if (out_uv.x >= 0.0 && out_uv.x <= 1.0 && out_uv.y >= 0.0 && out_uv.y <= 1.0) {
        color += texture2D(u_outgoing_tex, out_uv) * u_outgoing_alpha;
    }
    if (in_uv.x >= 0.0 && in_uv.x <= 1.0 && in_uv.y >= 0.0 && in_uv.y <= 1.0) {
        color += texture2D(u_incoming_tex, in_uv) * u_incoming_alpha;
    }
    gl_FragColor = color;
}
"#;

/// Perspective-foreshortened 3D cube rotation fragment shader for virtual desktop switches.
pub const DESKTOP_CUBE_ROTATE_FRAG: &str = r#"#version 100
precision mediump float;

uniform sampler2D u_outgoing_tex;
uniform sampler2D u_incoming_tex;
uniform float u_eased_progress;
uniform float u_direction;
uniform float u_outgoing_tilt_rad;
uniform float u_incoming_tilt_rad;
uniform float u_outgoing_alpha;
uniform float u_incoming_alpha;
varying vec2 v_uv;

vec4 sample_face(sampler2D tex, vec2 uv, float tilt, float alpha) {
    float c = max(abs(cos(tilt)), 0.05);
    float centered_x = (uv.x - 0.5) / c + 0.5;
    if (centered_x < 0.0 || centered_x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        return vec4(0.0);
    }
    float shade = mix(0.55, 1.0, c);
    vec4 sample_px = texture2D(tex, vec2(centered_x, uv.y));
    return vec4(sample_px.rgb * shade, sample_px.a * alpha);
}

void main() {
    float split = mix(1.0 - u_eased_progress, u_eased_progress, step(0.0, u_direction));
    vec2 out_uv = vec2((v_uv.x - split * 0.5) + 0.5, v_uv.y);
    vec2 in_uv = vec2((v_uv.x + (1.0 - split) * 0.5) - 0.5, v_uv.y);
    vec4 out_px = sample_face(u_outgoing_tex, out_uv, u_outgoing_tilt_rad, u_outgoing_alpha);
    vec4 in_px = sample_face(u_incoming_tex, in_uv, u_incoming_tilt_rad, u_incoming_alpha);
    gl_FragColor = mix(out_px, in_px, step(split, v_uv.x));
}
"#;

/// Smooth cross-fade fragment shader between outgoing and incoming virtual desktops.
pub const DESKTOP_CROSS_FADE_FRAG: &str = r#"#version 100
precision mediump float;

uniform sampler2D u_outgoing_tex;
uniform sampler2D u_incoming_tex;
uniform float u_outgoing_alpha;
uniform float u_incoming_alpha;
varying vec2 v_uv;

void main() {
    vec4 out_px = texture2D(u_outgoing_tex, v_uv) * u_outgoing_alpha;
    vec4 in_px = texture2D(u_incoming_tex, v_uv) * u_incoming_alpha;
    gl_FragColor = out_px + in_px;
}
"#;

/// Zoom-out / zoom-in fragment shader for virtual desktop switches.
pub const DESKTOP_ZOOM_OUT_IN_FRAG: &str = r#"#version 100
precision mediump float;

uniform sampler2D u_outgoing_tex;
uniform sampler2D u_incoming_tex;
uniform float u_outgoing_scale;
uniform float u_incoming_scale;
uniform float u_outgoing_alpha;
uniform float u_incoming_alpha;
varying vec2 v_uv;

vec4 sample_scaled(sampler2D tex, vec2 uv, float scale, float alpha) {
    float safe_scale = max(scale, 0.05);
    vec2 mapped = (uv - 0.5) / safe_scale + 0.5;
    if (mapped.x < 0.0 || mapped.x > 1.0 || mapped.y < 0.0 || mapped.y > 1.0) {
        return vec4(0.0);
    }
    return texture2D(tex, mapped) * alpha;
}

void main() {
    vec4 out_px = sample_scaled(u_outgoing_tex, v_uv, u_outgoing_scale, u_outgoing_alpha);
    vec4 in_px = sample_scaled(u_incoming_tex, v_uv, u_incoming_scale, u_incoming_alpha);
    gl_FragColor = clamp(out_px + in_px, 0.0, 1.0);
}
"#;

/// Passthrough fragment shader for [`DesktopSwitchAnimation::Instant`].
pub const DESKTOP_INSTANT_FRAG: &str = r#"#version 100
precision mediump float;

uniform sampler2D u_incoming_tex;
varying vec2 v_uv;

void main() {
    gl_FragColor = texture2D(u_incoming_tex, v_uv);
}
"#;

/// Magic Lamp (Genie) funnel deformation fragment shader for minimize/restore animations.
pub const WINDOW_MAGIC_LAMP_FRAG: &str = r#"#version 100
precision mediump float;

uniform sampler2D u_tex;
uniform float u_progress;
uniform float u_opacity;
uniform vec2 u_dock_uv;
varying vec2 v_uv;

void main() {
    float row_phase = clamp((u_progress * 1.35) - (1.0 - v_uv.y) * 0.35, 0.0, 1.0);
    float s = row_phase * row_phase * (3.0 - 2.0 * row_phase);
    float width_scale = max(1.0 - s, 0.02);
    float x = (v_uv.x - u_dock_uv.x) / width_scale + u_dock_uv.x;
    float y = v_uv.y;
    if (x < 0.0 || x > 1.0 || y < 0.0 || y > 1.0) {
        discard;
    }
    vec4 texel = texture2D(u_tex, vec2(x, y));
    gl_FragColor = vec4(texel.rgb, texel.a * u_opacity);
}
"#;

/// Zoom & Fade window effect fragment shader.
pub const WINDOW_ZOOM_FADE_FRAG: &str = r#"#version 100
precision mediump float;

uniform sampler2D u_tex;
uniform float u_scale;
uniform float u_opacity;
varying vec2 v_uv;

void main() {
    float safe_scale = max(u_scale, 0.05);
    vec2 mapped = (v_uv - 0.5) / safe_scale + 0.5;
    if (mapped.x < 0.0 || mapped.x > 1.0 || mapped.y < 0.0 || mapped.y > 1.0) {
        discard;
    }
    vec4 texel = texture2D(u_tex, mapped);
    gl_FragColor = vec4(texel.rgb, texel.a * clamp(u_opacity, 0.0, 1.0));
}
"#;

/// Burn Dissolve ember-edge window close fragment shader.
pub const WINDOW_BURN_DISSOLVE_FRAG: &str = r#"#version 100
precision mediump float;

uniform sampler2D u_tex;
uniform float u_burn_progress;
uniform float u_ember_width;
uniform float u_opacity;
varying vec2 v_uv;

float hash21(vec2 p) {
    p = fract(p * vec2(123.34, 456.21));
    p += dot(p, p + 45.32);
    return fract(p.x * p.y);
}

void main() {
    vec4 texel = texture2D(u_tex, v_uv);
    float noise = hash21(floor(v_uv * 48.0)) * 0.12;
    float edge = (1.0 - v_uv.y) + noise;
    float dist = edge - u_burn_progress;
    if (dist < 0.0) {
        discard;
    }
    if (dist < u_ember_width) {
        float glow = 1.0 - (dist / max(u_ember_width, 0.001));
        vec3 ember = mix(vec3(1.0, 0.35, 0.05), vec3(1.0, 0.85, 0.25), glow);
        texel.rgb = mix(texel.rgb, ember, glow * 0.85);
    }
    gl_FragColor = vec4(texel.rgb, texel.a * clamp(u_opacity, 0.0, 1.0));
}
"#;

/// Metadata and GLSL ES `#version 100` source pair for a GPU transition or window effect shader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShaderProgramSpec {
    pub name: &'static str,
    pub vert_src: &'static str,
    pub frag_src: &'static str,
    pub required_attributes: &'static [&'static str],
    pub required_uniforms: &'static [&'static str],
}

impl ShaderProgramSpec {
    /// Validates that both vertex and fragment shaders are syntactically sound
    /// OpenGL ES `#version 100` programs declaring all required attributes and uniforms.
    pub fn validate(&self) -> Result<(), String> {
        validate_gles100_source(
            self.name,
            self.vert_src,
            "gl_Position",
            self.required_attributes,
            false,
        )?;
        validate_gles100_source(
            self.name,
            self.frag_src,
            "gl_FragColor",
            self.required_uniforms,
            true,
        )?;
        Ok(())
    }
}

/// GPU uniform payload derived from [`DesktopTransitionState`] for a single frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DesktopTransitionUniforms {
    pub animation: DesktopSwitchAnimation,
    pub progress: f32,
    pub eased_progress: f32,
    pub outgoing_offset_uv: [f32; 2],
    pub incoming_offset_uv: [f32; 2],
    pub outgoing_scale: f32,
    pub incoming_scale: f32,
    pub outgoing_alpha: f32,
    pub incoming_alpha: f32,
    pub outgoing_tilt_rad: f32,
    pub incoming_tilt_rad: f32,
    pub direction: f32,
    pub viewport_size: [f32; 2],
}

/// Converts a [`DesktopTransitionState`] into normalized GPU uniforms for the given viewport.
#[must_use]
pub fn build_transition_uniforms(
    state: &DesktopTransitionState,
    viewport_width: f32,
    viewport_height: f32,
) -> DesktopTransitionUniforms {
    let vp_w = viewport_width.max(1.0);
    let vp_h = viewport_height.max(1.0);
    let tf = state.frame_transform(vp_w);

    DesktopTransitionUniforms {
        animation: state.animation,
        progress: tf.progress.clamp(0.0, 1.0),
        eased_progress: tf.eased_progress,
        outgoing_offset_uv: [tf.outgoing_x_offset / vp_w, 0.0],
        incoming_offset_uv: [tf.incoming_x_offset / vp_w, 0.0],
        outgoing_scale: tf.outgoing_scale.max(0.05),
        incoming_scale: tf.incoming_scale.max(0.05),
        outgoing_alpha: tf.outgoing_alpha.clamp(0.0, 1.0),
        incoming_alpha: tf.incoming_alpha.clamp(0.0, 1.0),
        outgoing_tilt_rad: tf.outgoing_tilt_deg.to_radians(),
        incoming_tilt_rad: tf.incoming_tilt_deg.to_radians(),
        direction: state.direction(),
        viewport_size: [vp_w, vp_h],
    }
}

/// Returns the [`ShaderProgramSpec`] for a [`DesktopSwitchAnimation`].
#[must_use]
pub const fn desktop_transition_shader_spec(
    animation: DesktopSwitchAnimation,
) -> ShaderProgramSpec {
    match animation {
        DesktopSwitchAnimation::SlideHorizontal => ShaderProgramSpec {
            name: "desktop_slide_horizontal",
            vert_src: DESKTOP_TRANSITION_VERT,
            frag_src: DESKTOP_SLIDE_HORIZONTAL_FRAG,
            required_attributes: &["a_pos", "a_uv"],
            required_uniforms: &[
                "u_outgoing_tex",
                "u_incoming_tex",
                "u_outgoing_offset",
                "u_incoming_offset",
                "u_outgoing_alpha",
                "u_incoming_alpha",
            ],
        },
        DesktopSwitchAnimation::CubeRotate => ShaderProgramSpec {
            name: "desktop_cube_rotate",
            vert_src: DESKTOP_TRANSITION_VERT,
            frag_src: DESKTOP_CUBE_ROTATE_FRAG,
            required_attributes: &["a_pos", "a_uv"],
            required_uniforms: &[
                "u_outgoing_tex",
                "u_incoming_tex",
                "u_eased_progress",
                "u_direction",
                "u_outgoing_tilt_rad",
                "u_incoming_tilt_rad",
                "u_outgoing_alpha",
                "u_incoming_alpha",
            ],
        },
        DesktopSwitchAnimation::CrossFade => ShaderProgramSpec {
            name: "desktop_cross_fade",
            vert_src: DESKTOP_TRANSITION_VERT,
            frag_src: DESKTOP_CROSS_FADE_FRAG,
            required_attributes: &["a_pos", "a_uv"],
            required_uniforms: &[
                "u_outgoing_tex",
                "u_incoming_tex",
                "u_outgoing_alpha",
                "u_incoming_alpha",
            ],
        },
        DesktopSwitchAnimation::ZoomOutIn => ShaderProgramSpec {
            name: "desktop_zoom_out_in",
            vert_src: DESKTOP_TRANSITION_VERT,
            frag_src: DESKTOP_ZOOM_OUT_IN_FRAG,
            required_attributes: &["a_pos", "a_uv"],
            required_uniforms: &[
                "u_outgoing_tex",
                "u_incoming_tex",
                "u_outgoing_scale",
                "u_incoming_scale",
                "u_outgoing_alpha",
                "u_incoming_alpha",
            ],
        },
        DesktopSwitchAnimation::Instant => ShaderProgramSpec {
            name: "desktop_instant",
            vert_src: DESKTOP_TRANSITION_VERT,
            frag_src: DESKTOP_INSTANT_FRAG,
            required_attributes: &["a_pos", "a_uv"],
            required_uniforms: &["u_incoming_tex"],
        },
    }
}

/// Returns the fragment-shader [`ShaderProgramSpec`] for GPU window effects
/// (`MagicLamp`, `ZoomFade`, `BurnDissolve`).
#[must_use]
pub const fn window_effect_shader_spec(style: WindowEffectStyle) -> Option<ShaderProgramSpec> {
    match style {
        WindowEffectStyle::MagicLamp => Some(ShaderProgramSpec {
            name: "window_magic_lamp",
            vert_src: WINDOW_EFFECT_VERT,
            frag_src: WINDOW_MAGIC_LAMP_FRAG,
            required_attributes: &["a_pos", "a_uv"],
            required_uniforms: &["u_tex", "u_progress", "u_opacity", "u_dock_uv"],
        }),
        WindowEffectStyle::ZoomFade => Some(ShaderProgramSpec {
            name: "window_zoom_fade",
            vert_src: WINDOW_EFFECT_VERT,
            frag_src: WINDOW_ZOOM_FADE_FRAG,
            required_attributes: &["a_pos", "a_uv"],
            required_uniforms: &["u_tex", "u_scale", "u_opacity"],
        }),
        WindowEffectStyle::BurnDissolve => Some(ShaderProgramSpec {
            name: "window_burn_dissolve",
            vert_src: WINDOW_EFFECT_VERT,
            frag_src: WINDOW_BURN_DISSOLVE_FRAG,
            required_attributes: &["a_pos", "a_uv"],
            required_uniforms: &["u_tex", "u_burn_progress", "u_ember_width", "u_opacity"],
        }),
        WindowEffectStyle::None | WindowEffectStyle::Wobbly | WindowEffectStyle::JellyBounce => {
            None
        }
    }
}

fn validate_gles100_source(
    name: &str,
    src: &str,
    required_output: &str,
    required_symbols: &[&str],
    is_fragment: bool,
) -> Result<(), String> {
    if !src.starts_with("#version 100") {
        return Err(format!("{name}: missing leading `#version 100`"));
    }
    if is_fragment && !src.contains("precision mediump float;") {
        return Err(format!(
            "{name}: fragment shader missing `precision mediump float;`"
        ));
    }
    if !src.contains("void main()") {
        return Err(format!("{name}: missing `void main()`"));
    }
    if !src.contains(required_output) {
        return Err(format!("{name}: missing `{required_output}`"));
    }
    let open = src.chars().filter(|&c| c == '{').count();
    let close = src.chars().filter(|&c| c == '}').count();
    if open != close {
        return Err(format!("{name}: unbalanced braces ({open} vs {close})"));
    }
    for sym in required_symbols {
        if !src.contains(sym) {
            return Err(format!("{name}: missing required symbol `{sym}`"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_desktop_transition_shaders_validate_as_gles100() {
        for &anim in DesktopSwitchAnimation::all() {
            let spec = desktop_transition_shader_spec(anim);
            spec.validate()
                .unwrap_or_else(|err| panic!("desktop shader failed validation: {err}"));
        }
    }

    #[test]
    fn window_effect_shaders_validate_as_gles100() {
        for style in [
            WindowEffectStyle::MagicLamp,
            WindowEffectStyle::ZoomFade,
            WindowEffectStyle::BurnDissolve,
        ] {
            let spec = window_effect_shader_spec(style)
                .unwrap_or_else(|| panic!("expected shader spec for {style:?}"));
            spec.validate()
                .unwrap_or_else(|err| panic!("window effect shader failed validation: {err}"));
        }
        assert!(window_effect_shader_spec(WindowEffectStyle::None).is_none());
    }

    #[test]
    fn build_transition_uniforms_matches_desktop_transition_variants() {
        for &anim in DesktopSwitchAnimation::all() {
            let mut state = DesktopTransitionState::new(1, 3, anim, 280.0);
            if anim != DesktopSwitchAnimation::Instant {
                state.set_progress(0.5);
            }
            let u = build_transition_uniforms(&state, 1920.0, 1080.0);
            assert_eq!(u.animation, anim);
            assert_eq!(u.viewport_size, [1920.0, 1080.0]);
            assert_eq!(u.direction, 1.0);
            assert!(u.outgoing_scale >= 0.05 && u.incoming_scale >= 0.05);
            assert!((0.0..=1.0).contains(&u.outgoing_alpha));
            assert!((0.0..=1.0).contains(&u.incoming_alpha));
        }

        let mut slide =
            DesktopTransitionState::new(2, 1, DesktopSwitchAnimation::SlideHorizontal, 280.0);
        slide.set_progress(0.5);
        let u = build_transition_uniforms(&slide, 1000.0, 500.0);
        assert_eq!(u.direction, -1.0);
        assert!(u.outgoing_offset_uv[0] > 0.0);
        assert!(u.incoming_offset_uv[0] < 0.0);
    }
}
