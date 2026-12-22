// SPDX-License-Identifier: GPL-3.0-or-later

//! Backend headless (sin salida física) para pruebas automatizadas y CI de CosmicOS.

use std::error::Error;
use std::time::Duration;

use smithay::reexports::{calloop::EventLoop, wayland_server::Display};
use smithay::utils::Size;

use crate::backend::setup_wayland_sources;
use crate::state::{CompositorConfig, PhanteonState};

/// Arranca el servidor Wayland completo sin hardware gráfico.
pub fn run_headless(config: CompositorConfig) -> Result<(), Box<dyn Error>> {
    let mut event_loop: EventLoop<'static, PhanteonState> = EventLoop::try_new()?;
    let mut display: Display<PhanteonState> = Display::new()?;

    let mut state = PhanteonState::new(
        display.handle(),
        event_loop.handle(),
        config.clone(),
        Size::from((720, 1440)),
    );

    let socket_name = setup_wayland_sources(
        &event_loop,
        &mut display,
        config.socket_name.as_deref(),
    )?;
    state.wayland_socket_name = Some(socket_name.clone());

    log::info!(
        "[PhanteonWM/Headless] Escuchando Wayland en WAYLAND_DISPLAY={}",
        socket_name
    );
    crate::backend::spawn_autostart(&config.autostart, &socket_name);
    crate::backend::schedule_exit(&event_loop.handle(), config.exit_after);

    while state.running {
        event_loop.dispatch(Some(Duration::from_millis(33)), &mut state)?;
        state.send_frame_callbacks();
        display.dispatch_clients(&mut state)?;
        display.flush_clients()?;
    }

    Ok(())
}
