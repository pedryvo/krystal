//! Nested `winit` development backend for `kde35-rs` compositor.

use std::{path::PathBuf, sync::Arc, time::Instant};

use anyhow::{Context, Result, anyhow};
use smithay::{
    backend::{
        input::{
            AbsolutePositionEvent, Axis, ButtonState, Event as InputEventTrait, InputEvent,
            KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
        },
        renderer::{
            Color32F,
            damage::OutputDamageTracker,
            element::surface::WaylandSurfaceRenderElement,
            gles::GlesRenderer,
        },
        winit::{self, WinitEvent},
    },
    desktop::space::render_output,
    input::{
        keyboard::FilterResult,
        pointer::{AxisFrame, ButtonEvent, MotionEvent},
    },
    output::{Mode as OutputMode, Scale},
    reexports::{
        wayland_server::{Display, ListeningSocket},
        winit::platform::pump_events::PumpStatus,
    },
    utils::{Rectangle, SERIAL_COUNTER, Scale as UtilsScale},
};
use tracing::{info, warn};

use crate::{
    ipc::{IpcServer, parse_hex_color},
    state::{ClientState, CompositorState},
};

/// Runs the compositor using the nested `winit` + `GlesRenderer` backend.
pub fn run_winit(ipc_socket_path: Option<PathBuf>) -> Result<()> {
    let mut display: Display<CompositorState> =
        Display::new().context("create Wayland display")?;
    let dh = display.handle();

    let mut state = CompositorState::new(&dh);

    let (mut backend, mut winit_evt_loop) = winit::init::<GlesRenderer>()
        .map_err(|err| anyhow!("initialize winit GLES backend: {err:?}"))?;

    let initial_size = backend.window_size();
    let initial_scale = backend.scale_factor();
    let output_mode = OutputMode {
        size: initial_size,
        refresh: 60_000,
    };
    let output = state.add_output("WINIT-1", output_mode, initial_scale, (0, 0).into());
    let mut damage_tracker = OutputDamageTracker::from_output(&output);

    let listener = ListeningSocket::bind_auto("wayland", 1..33)
        .context("bind Wayland listening socket")?;
    let socket_name = listener
        .socket_name()
        .and_then(|s| s.to_str())
        .unwrap_or("wayland-0")
        .to_owned();
    info!(wayland_display = %socket_name, "Wayland compositor socket bound");

    let ipc_path = ipc_socket_path.unwrap_or_else(IpcServer::default_socket_path);
    let ipc_server = IpcServer::bind(ipc_path)?;

    let start_time = Instant::now();
    let [r, g, b, a] = parse_hex_color(&state.theme.colors.surface);
    let clear_color = Color32F::new(r, g, b, a);

    while state.running {
        let mut current_size = backend.window_size();
        let mut current_scale = backend.scale_factor();

        let status = winit_evt_loop.dispatch_new_events(|event| match event {
            WinitEvent::Resized { size, scale_factor } => {
                current_size = size;
                current_scale = scale_factor;
                let mode = OutputMode {
                    size,
                    refresh: 60_000,
                };
                output.change_current_state(
                    Some(mode),
                    None,
                    Some(Scale::Fractional(scale_factor)),
                    None,
                );
                output.set_preferred(mode);
            }
            WinitEvent::Input(input_event) => {
                handle_input_event(&mut state, input_event, current_size, current_scale);
            }
            _ => {}
        });

        match status {
            PumpStatus::Continue => {}
            PumpStatus::Exit(_) => {
                state.running = false;
                break;
            }
        }

        while let Some(stream) = listener.accept()? {
            if let Err(err) = display
                .handle()
                .insert_client(stream, Arc::new(ClientState::default()))
            {
                warn!(?err, "failed to insert Wayland client");
            }
        }

        ipc_server.poll(&mut state);
        display.dispatch_clients(&mut state)?;

        backend
            .bind()
            .map_err(|err| anyhow!("bind winit EGL context: {err:?}"))?;

        let render_result = render_output::<
            GlesRenderer,
            WaylandSurfaceRenderElement<GlesRenderer>,
            _,
            _,
        >(
            &output,
            backend.renderer(),
            1.0,
            0,
            [&state.space],
            &[],
            &mut damage_tracker,
            clear_color,
        );

        let damage = match render_result {
            Ok(res) => res.damage.cloned(),
            Err(err) => {
                warn!(?err, "winit render_output failed");
                Some(vec![Rectangle::from_size(current_size)])
            }
        };

        let elapsed_ms = start_time.elapsed().as_millis() as u32;
        state.send_frames(elapsed_ms);
        state.space.refresh();

        display.flush_clients()?;

        if let Err(err) = backend.submit(damage.as_deref()) {
            warn!(?err, "winit backend submit failed");
        }
    }

    Ok(())
}

fn handle_input_event(
    state: &mut CompositorState,
    event: InputEvent<smithay::backend::winit::WinitInput>,
    output_size: smithay::utils::Size<i32, smithay::utils::Physical>,
    scale_factor: f64,
) {
    match event {
        InputEvent::Keyboard { event } => {
            if let Some(keyboard) = state.keyboard.clone() {
                let serial = SERIAL_COUNTER.next_serial();
                let time = InputEventTrait::time_msec(&event);
                keyboard.input::<(), _>(
                    state,
                    event.key_code(),
                    event.state(),
                    serial,
                    time,
                    |_, _, _| FilterResult::Forward,
                );
            }
        }
        InputEvent::PointerMotionAbsolute { event } => {
            let logical_size = output_size.to_f64().to_logical(UtilsScale::from(scale_factor));
            let pos = event.position_transformed(logical_size.to_i32_round());
            let surface_under = state
                .space
                .element_under(pos)
                .and_then(|(window, loc)| {
                    window
                        .surface_under(pos - loc.to_f64(), smithay::desktop::WindowSurfaceType::ALL)
                        .map(|(s, s_loc)| (s, (s_loc + loc).to_f64()))
                });

            if let Some(pointer) = state.pointer.clone() {
                let serial = SERIAL_COUNTER.next_serial();
                let time = InputEventTrait::time_msec(&event);
                pointer.motion(
                    state,
                    surface_under,
                    &MotionEvent {
                        location: pos,
                        serial,
                        time,
                    },
                );
                pointer.frame(state);
            }
        }
        InputEvent::PointerButton { event } => {
            let serial = SERIAL_COUNTER.next_serial();
            let time = InputEventTrait::time_msec(&event);
            let button = event.button_code();
            let button_state = event.state();

            if button_state == ButtonState::Pressed
                && let Some(pointer) = state.pointer.as_ref()
            {
                let loc = pointer.current_location();
                if let Some((win, _)) = state.space.element_under(loc) {
                    let win_clone = win.clone();
                    if let Some(id) = state
                        .windows
                        .iter()
                        .find(|m| m.window.as_ref() == Some(&win_clone))
                        .map(|m| m.id)
                    {
                        state.focus_window(id);
                    }
                }
            }

            if let Some(pointer) = state.pointer.clone() {
                pointer.button(
                    state,
                    &ButtonEvent {
                        serial,
                        time,
                        button,
                        state: button_state,
                    },
                );
                pointer.frame(state);
            }
        }
        InputEvent::PointerAxis { event } => {
            if let Some(pointer) = state.pointer.clone() {
                let time = InputEventTrait::time_msec(&event);
                let mut frame = AxisFrame::new(time).source(event.source());
                if let Some(horizontal) = event.amount(Axis::Horizontal) {
                    frame = frame.value(Axis::Horizontal, horizontal);
                }
                if let Some(vertical) = event.amount(Axis::Vertical) {
                    frame = frame.value(Axis::Vertical, vertical);
                }
                pointer.axis(state, frame);
                pointer.frame(state);
            }
        }
        _ => {}
    }
}
