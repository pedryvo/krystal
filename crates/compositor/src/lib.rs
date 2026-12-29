//! `krystal` Wayland compositor library crate.

pub mod backend_drm;
pub mod backend_winit;
pub mod blur;
pub mod compat;
pub mod displays;
pub mod events;
pub mod gpu_transitions;
pub mod input_router;
pub mod ipc;
pub mod keybinds;
pub mod protocols;
pub mod render_pipeline;
pub mod rules;
pub mod session_lock;
pub mod ssd;
pub mod state;
pub mod switcher;
pub mod tiling;
pub mod virtual_desktops;
pub mod window_anim;
pub mod wobbly;
