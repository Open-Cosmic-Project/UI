// SPDX-License-Identifier: GPL-3.0-or-later

//! Backend Winit (GLES en ventana anfitriona) para desarrollo y pruebas sobre escritorio.

use std::error::Error;
use std::time::Duration;

use smithay::{
    backend::{
        renderer::gles::GlesRenderer,
        winit::{self, WinitEvent},
    },
    reexports::{
        calloop::EventLoop,
        wayland_server::Display,
        winit::platform::pump_events::PumpStatus,
    },
    utils::{Point, Rectangle, Size, Transform},
};

use crate::backend::{render_gles_scene, setup_wayland_sources};
use crate::input::handle_input_event;
use crate::state::{CompositorConfig, PhanteonState};

/// Ejecuta PhanteonWM dentro de una ventana Winit con renderizado GLES.
pub fn run_winit(config: CompositorConfig) -> Result<(), Box<dyn Error>> {
    let (mut backend, mut winit_loop) = winit::init::<GlesRenderer>()?;
    let initial_size = backend.window_size();

    let mut event_loop: EventLoop<'static, PhanteonState> = EventLoop::try_new()?;
    let mut display: Display<PhanteonState> = Display::new()?;

    let mut state = PhanteonState::new(
        display.handle(),
        event_loop.handle(),
        config.clone(),
        initial_size,
    );

    let socket_name = setup_wayland_sources(
        &event_loop,
        &mut display,
        config.socket_name.as_deref(),
    )?;
    state.wayland_socket_name = Some(socket_name.clone());

    log::info!(
        "[PhanteonWM/Winit] Compositor listo en WAYLAND_DISPLAY={} ({}x{})",
        socket_name,
        initial_size.w,
        initial_size.h
    );
    crate::backend::spawn_autostart(&config.autostart, &socket_name);
    crate::backend::schedule_exit(&event_loop.handle(), config.exit_after);

    let mut pointer_pos: Point<f64, smithay::utils::Logical> = Point::from((
        f64::from(initial_size.w) / 2.0,
        f64::from(initial_size.h) / 2.0,
    ));

    while state.running {
        let status = winit_loop.dispatch_new_events(|event| match event {
            WinitEvent::Resized { size, scale_factor } => {
                state.update_output_mode(size, Some(scale_factor), None);
            }
            WinitEvent::Focus(_) => {}
            WinitEvent::Input(input_event) => {
                handle_input_event(&mut state, input_event, &mut pointer_pos);
            }
            WinitEvent::CloseRequested => {
                state.running = false;
            }
            WinitEvent::Redraw => {}
        });

        match status {
            PumpStatus::Continue => {}
            PumpStatus::Exit(_) => break,
        }

        let size: Size<i32, smithay::utils::Physical> = backend.window_size();
        let damage = Rectangle::from_size(size);

        {
            let (renderer, mut framebuffer) = backend.bind()?;
            render_gles_scene(renderer, &mut framebuffer, &state, size, Transform::Flipped180)?;
        }

        state.send_frame_callbacks();
        display.dispatch_clients(&mut state)?;
        display.flush_clients()?;
        event_loop.dispatch(Some(Duration::from_millis(1)), &mut state)?;

        backend.submit(Some(&[damage]))?;
    }

    Ok(())
}
