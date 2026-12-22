// SPDX-License-Identifier: GPL-3.0-or-later

//! Backends de salida e entrada para PhanteonWM.
//!
//! Rutas disponibles según `Docs/CosmicOS-spec.md` §9.2 y §9.3:
//! - `drm`: DRM/KMS + libseat + udev + libinput, detectando capacidades Vulkan/GLES
//!   y con fallback a compositor software sobre DRM DumbBuffer cuando no hay Mesa/GBM.
//! - `winit`: Ventana anidada GLES para desarrollo/sesión en escritorio (feature `dev-winit`).
//! - `headless`: Servidor Wayland sin salida física para pruebas automatizadas y CI.

pub mod drm;
pub mod headless;
#[cfg(feature = "dev-winit")]
pub mod winit;

use std::error::Error;

use smithay::{
    backend::renderer::{
        Color32F, Frame, Renderer,
        element::{
            Kind,
            surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
        },
        gles::{GlesRenderer, GlesTarget},
        utils::draw_render_elements,
    },
    desktop::layer_map_for_output,
    reexports::{
        calloop::{
            EventLoop, Interest, Mode, PostAction,
            generic::Generic,
            timer::{TimeoutAction, Timer},
        },
        rustix,
        wayland_server::Display,
    },
    utils::{Physical, Rectangle, Size, Transform},
    wayland::{
        seat::WaylandFocus,
        shell::wlr_layer::Layer,
        socket::ListeningSocketSource,
    },
};

use crate::state::{CompositorConfig, PhanteonState};
use crate::watchdog::PING_INTERVAL;

/// Backend seleccionado para ejecutar PhanteonWM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    Auto,
    Drm,
    Winit,
    Headless,
}

impl BackendKind {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "drm" | "kms" => Ok(Self::Drm),
            "winit" => Ok(Self::Winit),
            "headless" => Ok(Self::Headless),
            other => Err(format!(
                "backend desconocido '{other}' (usa: auto, drm, winit, headless)"
            )),
        }
    }
}

/// Detecta dispositivos Vulkan disponibles en el sistema (spec §9.2/§9.3).
pub fn probe_vulkan_devices() -> Vec<String> {
    use smithay::backend::vulkan::{Instance, PhysicalDevice, version::Version};
    let Ok(instance) = Instance::new(Version::VERSION_1_2, None) else {
        return Vec::new();
    };
    let Ok(devices) = PhysicalDevice::enumerate(&instance) else {
        return Vec::new();
    };
    devices
        .map(|phy| format!("{} ({:?})", phy.name(), phy.driver()))
        .collect()
}

/// Ejecuta el compositor en el backend elegido o autodetección.
pub fn run(config: CompositorConfig, requested: BackendKind) -> Result<(), Box<dyn Error>> {
    let resolved = match requested {
        BackendKind::Auto => auto_select_backend(),
        other => other,
    };

    let vulkan_devs = probe_vulkan_devices();
    if vulkan_devs.is_empty() {
        log::info!("[PhanteonWM] Vulkan no disponible aún; usando ruta GLES/software fallback");
    } else {
        log::info!(
            "[PhanteonWM] GPUs Vulkan detectadas: {}",
            vulkan_devs.join(", ")
        );
    }

    match resolved {
        BackendKind::Drm => drm::run_drm(config),
        BackendKind::Headless => headless::run_headless(config),
        BackendKind::Winit => {
            #[cfg(feature = "dev-winit")]
            {
                winit::run_winit(config)
            }
            #[cfg(not(feature = "dev-winit"))]
            {
                Err("backend 'winit' deshabilitado en compilación (habilita feature 'dev-winit')".into())
            }
        }
        BackendKind::Auto => unreachable!(),
    }
}

fn auto_select_backend() -> BackendKind {
    #[cfg(feature = "dev-winit")]
    if std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some() {
        log::info!("[PhanteonWM] Sesión gráfica anfitriona detectada: usando backend Winit");
        return BackendKind::Winit;
    }

    log::info!("[PhanteonWM] Iniciando con backend nativo DRM/KMS");
    BackendKind::Drm
}

/// Crea el `ListeningSocketSource`, registra el wake-up del `Display` Wayland y el timer de watchdog.
pub fn setup_wayland_sources(
    event_loop: &EventLoop<'static, PhanteonState>,
    display: &mut Display<PhanteonState>,
    socket_name: Option<&str>,
) -> Result<String, Box<dyn Error>> {
    let handle = event_loop.handle();

    let source = match socket_name {
        Some(name) => ListeningSocketSource::with_name(name)?,
        None => ListeningSocketSource::new_auto()?,
    };
    let bound_name = source.socket_name().to_string_lossy().into_owned();

    handle.insert_source(source, |client_stream, _, state| {
        state.accept_client(client_stream, None);
    })?;

    let dup_fd = rustix::io::dup(display.backend().poll_fd())?;
    handle.insert_source(
        Generic::new(dup_fd, Interest::READ, Mode::Level),
        |_, _, _| Ok(PostAction::Continue),
    )?;

    handle.insert_source(Timer::from_duration(PING_INTERVAL), |_, _, state| {
        state.maintenance_tick();
        TimeoutAction::ToDuration(PING_INTERVAL)
    })?;

    let shell_sock = crate::shell_ipc::default_shell_socket_path();
    if let Err(err) = crate::shell_ipc::register_shell_ipc_source(&handle, &shell_sock) {
        log::warn!(
            "[PhanteonWM/ShellIPC] No se pudo crear socket de shell ({}): {}",
            shell_sock.display(),
            err
        );
    }

    Ok(bound_name)
}

/// Compone todas las capas y ventanas en `GlesRenderer` respetando `SessionLock` y orden Z.
pub fn render_gles_scene(
    renderer: &mut GlesRenderer,
    framebuffer: &mut GlesTarget<'_>,
    state: &PhanteonState,
    physical_size: Size<i32, Physical>,
    transform: Transform,
) -> Result<(), Box<dyn Error>> {
    let damage = Rectangle::from_size(physical_size);
    let scale = state.output.current_scale().fractional_scale();
    let mut elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> = Vec::new();

    if state.session_locked {
        if let Some(lock_surf) = &state.lock_surface {
            elements.extend(render_elements_from_surface_tree(
                renderer,
                lock_surf.wl_surface(),
                (0, 0),
                scale,
                1.0,
                Kind::Unspecified,
            ));
        }
    } else {
        let map = layer_map_for_output(&state.output);

        for layer in map
            .layers_on(Layer::Background)
            .chain(map.layers_on(Layer::Bottom))
        {
            if let Some(geom) = map.layer_geometry(layer) {
                let loc = geom.loc.to_physical_precise_round(scale);
                elements.extend(render_elements_from_surface_tree(
                    renderer,
                    layer.wl_surface(),
                    loc,
                    scale,
                    1.0,
                    Kind::Unspecified,
                ));
            }
        }

        if !state.home_mode {
            for win in state.space.elements() {
                let loc = state
                    .space
                    .element_location(win)
                    .unwrap_or_default()
                    .to_physical_precise_round(scale);
                if let Some(wl) = win.wl_surface() {
                    elements.extend(render_elements_from_surface_tree(
                        renderer,
                        wl.as_ref(),
                        loc,
                        scale,
                        1.0,
                        Kind::Unspecified,
                    ));
                }
            }
        }

        for layer in map.layers_on(Layer::Top).chain(map.layers_on(Layer::Overlay)) {
            if let Some(geom) = map.layer_geometry(layer) {
                let loc = geom.loc.to_physical_precise_round(scale);
                elements.extend(render_elements_from_surface_tree(
                    renderer,
                    layer.wl_surface(),
                    loc,
                    scale,
                    1.0,
                    Kind::Unspecified,
                ));
            }
        }
    }

    // `draw_render_elements` espera orden de arriba hacia abajo (frente -> fondo)
    elements.reverse();

    let mut frame = renderer.render(framebuffer, physical_size, transform)?;
    let bg_color = if state.session_locked {
        Color32F::new(0.03, 0.04, 0.07, 1.0)
    } else {
        Color32F::new(0.06, 0.09, 0.16, 1.0)
    };
    frame.clear(bg_color, &[damage])?;
    draw_render_elements(&mut frame, 1.0, &elements, &[damage])?;
    let _ = frame.finish()?;
    Ok(())
}

/// Programa el cierre del compositor (`--exit-after`).
pub fn schedule_exit(handle: &smithay::reexports::calloop::LoopHandle<'static, PhanteonState>, after: Option<std::time::Duration>) {
    let Some(d) = after else { return };
    let r = handle.insert_source(Timer::from_duration(d), |_, _, state| {
        log::info!("[PhanteonWM] --exit-after: tiempo cumplido, cerrando");
        state.running = false;
        TimeoutAction::Drop
    });
    if let Err(err) = r {
        log::warn!("[PhanteonWM] --exit-after: no se pudo programar: {err}");
    }
}

/// Lanza el cliente pedido con `--exec` apuntando al socket recién creado. Pensado para imágenes de
/// desarrollo (p.ej. abrir una terminal al arrancar). El proceso hijo hereda el entorno salvo `DISPLAY`.
pub fn spawn_autostart(cmd: &[String], socket_name: &str) {
    let Some((prog, args)) = cmd.split_first() else { return };
    match std::process::Command::new(prog)
        .args(args)
        .env("WAYLAND_DISPLAY", socket_name)
        .env_remove("DISPLAY")
        .spawn()
    {
        Ok(mut child) => {
            let (prog, pid) = (prog.clone(), child.id());
            log::info!("[PhanteonWM] --exec: lanzado {prog} (pid {pid}) en WAYLAND_DISPLAY={socket_name}");
            // Un hilo recoge el estado de salida (evita zombis) y lo deja en el log.
            std::thread::spawn(move || match child.wait() {
                Ok(status) => log::info!("[PhanteonWM] --exec: {prog} terminó ({status})"),
                Err(err) => log::warn!("[PhanteonWM] --exec: no se pudo esperar a {prog}: {err}"),
            });
        }
        Err(err) => log::error!("[PhanteonWM] --exec: no se pudo lanzar {prog}: {err}"),
    }
}

#[cfg(test)]
mod autostart_tests {
    use super::spawn_autostart;

    #[test]
    fn autostart_runs_the_client_with_the_socket_in_its_environment() {
        let out = std::env::temp_dir().join(format!("pwm-autostart-{}", std::process::id()));
        let script = format!("printf '%s|%s' \"$WAYLAND_DISPLAY\" \"${{DISPLAY-sin}}\" > {}", out.display());
        spawn_autostart(&["/bin/sh".into(), "-c".into(), script], "pwm-test-sock");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut got = String::new();
        while std::time::Instant::now() < deadline {
            if let Ok(s) = std::fs::read_to_string(&out) {
                if !s.is_empty() {
                    got = s;
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _ = std::fs::remove_file(&out);
        assert_eq!(got, "pwm-test-sock|sin");
    }

    #[test]
    fn empty_command_does_nothing() {
        spawn_autostart(&[], "x");
    }
}
