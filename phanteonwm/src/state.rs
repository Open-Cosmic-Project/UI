// SPDX-License-Identifier: GPL-3.0-or-later

//! Estado global del compositor Wayland PhanteonWM.

use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use smithay::{
    backend::allocator::{Format, dmabuf::Dmabuf},
    desktop::{PopupManager, Space, Window, layer_map_for_output},
    input::{
        Seat, SeatState,
        keyboard::{KeyboardHandle, XkbConfig},
        pointer::PointerHandle,
        touch::TouchHandle,
    },
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::{
        calloop::LoopHandle,
        wayland_server::{
            DisplayHandle, Resource,
            protocol::wl_surface::WlSurface,
        },
    },
    utils::{Clock, Logical, Monotonic, Rectangle, Size, Transform},
    wayland::{
        compositor::CompositorState,
        dmabuf::{DmabufFeedbackBuilder, DmabufGlobal, DmabufState},
        fractional_scale::FractionalScaleManagerState,
        input_method::InputMethodManagerState,
        output::OutputManagerState,
        seat::WaylandFocus,
        security_context::{SecurityContext, SecurityContextState},
        selection::data_device::DataDeviceState,
        session_lock::{LockSurface, SessionLockManagerState, SessionLocker},
        shell::{
            wlr_layer::{Layer, WlrLayerShellState},
            xdg::XdgShellState,
        },
        shm::ShmState,
        text_input::TextInputManagerState,
        viewporter::ViewporterState,
        virtual_keyboard::VirtualKeyboardManagerState,
        xdg_activation::XdgActivationState,
    },
};

use crate::gestures::{EdgeGestureDetector, TouchGestureAction};
use crate::security::{ClientState, is_client_privileged};
use crate::watchdog::WindowWatchdog;

/// Configuración inicial del compositor PhanteonWM.
#[derive(Debug, Clone)]
pub struct CompositorConfig {
    /// Nombre del socket Wayland principal (para clientes del sistema).
    pub socket_name: Option<String>,
    /// Disposición móvil (ventanas maximizadas por defecto y gestos de borde activos).
    pub mobile_layout: bool,
    /// Factor de escala inicial (p.ej. 2.0 en pantallas HiDPI móviles o 1.0 en escritorio/QEMU).
    pub initial_scale: f64,
    /// Rotación inicial del output.
    pub transform: Transform,
    /// Programa (y argumentos) que se lanza al estar listo el compositor (`--exec`). Vacío = ninguno.
    pub autostart: Vec<String>,
    /// Si es `Some`, el compositor termina solo tras ese tiempo (`--exit-after`): sirve para volver a la consola y leer logs.
    pub exit_after: Option<std::time::Duration>,
}

impl Default for CompositorConfig {
    fn default() -> Self {
        let mobile_layout = cfg!(product = "phone") || !cfg!(product = "desktop");
        Self {
            socket_name: None,
            mobile_layout,
            initial_scale: 1.0,
            transform: Transform::Normal,
            autostart: Vec::new(),
            exit_after: None,
        }
    }
}

/// Estado completo de PhanteonWM compartido con `calloop` y handlers de Smithay.
pub struct PhanteonState {
    pub display_handle: DisplayHandle,
    pub loop_handle: LoopHandle<'static, Self>,
    pub clock: Clock<Monotonic>,
    pub start_time: Instant,
    pub running: bool,
    pub config: CompositorConfig,

    // Protocolos estándar y de escritorio/móvil
    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub layer_shell_state: WlrLayerShellState,
    pub shm_state: ShmState,
    pub output_manager_state: OutputManagerState,
    pub seat_state: SeatState<Self>,
    pub data_device_state: DataDeviceState,
    pub viewporter_state: ViewporterState,
    pub fractional_scale_state: FractionalScaleManagerState,
    pub xdg_activation_state: XdgActivationState,

    // linux-dmabuf: solo se anuncia cuando el backend tiene un renderer GPU que valide los buffers
    pub dmabuf_state: DmabufState,
    pub dmabuf_global: Option<DmabufGlobal>,
    pub dmabuf_importer: Option<Rc<dyn Fn(&Dmabuf) -> bool>>,

    // Protocolos de aislamiento y privilegio (§9.2, §10.1, §10.3)
    pub security_context_state: SecurityContextState,
    pub session_lock_state: SessionLockManagerState,
    pub input_method_state: InputMethodManagerState,
    pub text_input_state: TextInputManagerState,
    pub virtual_keyboard_state: VirtualKeyboardManagerState,

    // Seat e interfaces de entrada
    pub seat: Seat<Self>,
    pub pointer: PointerHandle<Self>,
    pub keyboard: KeyboardHandle<Self>,
    pub touch: TouchHandle<Self>,

    // Gestión espacial, salidas, lock y popups
    pub space: Space<Window>,
    pub popups: PopupManager,
    pub output: Output,
    pub lock_surface: Option<LockSurface>,
    pub pending_locker: Option<SessionLocker>,
    pub session_locked: bool,
    pub active_app_id: Option<String>,
    pub home_mode: bool,
    pub wayland_socket_name: Option<String>,
    pub gesture_seq: u64,
    pub last_gesture: Option<String>,

    // Subcomponentes propios de CosmicOS
    pub watchdog: WindowWatchdog,
    pub gestures: EdgeGestureDetector,
}

impl PhanteonState {
    /// Inicializa el estado Wayland completo registrando todos los globales con filtros de seguridad.
    pub fn new(
        display_handle: DisplayHandle,
        loop_handle: LoopHandle<'static, Self>,
        config: CompositorConfig,
        initial_size: Size<i32, smithay::utils::Physical>,
    ) -> Self {
        let compositor_state = CompositorState::new::<Self>(&display_handle);
        let xdg_shell_state = XdgShellState::new::<Self>(&display_handle);
        let shm_state = ShmState::new::<Self>(&display_handle, Vec::new());
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(&display_handle);
        let data_device_state = DataDeviceState::new::<Self>(&display_handle);
        let viewporter_state = ViewporterState::new::<Self>(&display_handle);
        let fractional_scale_state = FractionalScaleManagerState::new::<Self>(&display_handle);
        let xdg_activation_state = XdgActivationState::new::<Self>(&display_handle);

        // Globales privilegiados: filtrados para que apps en `wp-security-context-v1` no los vean
        let layer_shell_state =
            WlrLayerShellState::new_with_filter::<Self, _>(&display_handle, is_client_privileged);
        let security_context_state =
            SecurityContextState::new::<Self, _>(&display_handle, is_client_privileged);
        let session_lock_state =
            SessionLockManagerState::new::<Self, _>(&display_handle, is_client_privileged);
        let input_method_state =
            InputMethodManagerState::new::<Self, _>(&display_handle, is_client_privileged);
        let text_input_state = TextInputManagerState::new::<Self>(&display_handle);
        let virtual_keyboard_state =
            VirtualKeyboardManagerState::new::<Self, _>(&display_handle, is_client_privileged);

        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(&display_handle, "seat-cosmicos");
        let pointer = seat.add_pointer();
        let keyboard = seat
            .add_keyboard(XkbConfig::default(), 200, 25)
            .expect("error inicializando teclado XKB");
        let touch = seat.add_touch();

        let output = Output::new(
            "COSMIC-DSI-1".to_string(),
            PhysicalProperties {
                size: Size::from((70, 145)),
                subpixel: Subpixel::Unknown,
                make: "OpenCosmicProject".to_string(),
                model: "PhanteonDisplay".to_string(),
            },
        );
        let mode = Mode {
            size: initial_size,
            refresh: 60_000,
        };
        output.change_current_state(
            Some(mode),
            Some(config.transform),
            Some(Scale::Fractional(config.initial_scale)),
            Some((0, 0).into()),
        );
        output.set_preferred(mode);
        output.create_global::<Self>(&display_handle);

        let mut space = Space::default();
        space.map_output(&output, (0, 0));

        Self {
            display_handle,
            loop_handle,
            clock: Clock::new(),
            start_time: Instant::now(),
            running: true,
            config,
            compositor_state,
            xdg_shell_state,
            layer_shell_state,
            shm_state,
            output_manager_state,
            seat_state,
            data_device_state,
            viewporter_state,
            fractional_scale_state,
            xdg_activation_state,
            dmabuf_state: DmabufState::new(),
            dmabuf_global: None,
            dmabuf_importer: None,
            security_context_state,
            session_lock_state,
            input_method_state,
            text_input_state,
            virtual_keyboard_state,
            seat,
            pointer,
            keyboard,
            touch,
            space,
            popups: PopupManager::default(),
            output,
            lock_surface: None,
            pending_locker: None,
            session_locked: false,
            active_app_id: None,
            home_mode: true,
            wayland_socket_name: None,
            gesture_seq: 0,
            last_gesture: None,
            watchdog: WindowWatchdog::default(),
            gestures: EdgeGestureDetector::default(),
        }
    }

    /// Anuncia `zwp_linux_dmabuf_v1` (v4, con feedback) para que los clientes GPU presenten sin copias.
    ///
    /// `main_device` es el `dev_t` del nodo de render que usa el compositor, `formats` los pares
    /// formato/modificador que el renderer sabe muestrear e `importer` valida un buffer concreto
    /// contra el renderer (se llama al crear cada `wl_buffer` dmabuf). Debe llamarse antes de aceptar
    /// clientes. Sin esta llamada el global no existe y los clientes usan `wl_shm`.
    pub fn enable_dmabuf(
        &mut self,
        main_device: nix::libc::dev_t,
        formats: impl IntoIterator<Item = Format>,
        importer: Rc<dyn Fn(&Dmabuf) -> bool>,
    ) -> std::io::Result<()> {
        if self.dmabuf_global.is_some() {
            return Ok(());
        }
        let feedback = DmabufFeedbackBuilder::new(main_device, formats).build()?;
        let global = self
            .dmabuf_state
            .create_global_with_default_feedback::<Self>(&self.display_handle, &feedback);
        self.dmabuf_global = Some(global);
        self.dmabuf_importer = Some(importer);
        Ok(())
    }

    /// Inserta un nuevo cliente Wayland asociado opcionalmente a un `SecurityContext`.
    pub fn accept_client(&mut self, stream: UnixStream, security_context: Option<SecurityContext>) {
        let data = Arc::new(ClientState::new(security_context));
        if let Err(err) = self.display_handle.insert_client(stream, data) {
            log::error!("[PhanteonWM] Error insertando cliente Wayland: {}", err);
        }
    }

    /// Área lógica actual de la salida principal.
    pub fn output_logical_size(&self) -> Size<i32, Logical> {
        self.output
            .current_mode()
            .map(|mode| {
                let scale = self.output.current_scale().fractional_scale();
                let size = mode.size.to_f64().to_logical(scale);
                Size::from((size.w.round() as i32, size.h.round() as i32))
            })
            .unwrap_or_else(|| Size::from((720, 1440)))
    }

    /// Área utilizable descontando las zonas exclusivas de `LayerMap` (barra de estado, teclado, etc.).
    pub fn usable_workarea(&self) -> Rectangle<i32, Logical> {
        let map = layer_map_for_output(&self.output);
        map.non_exclusive_zone()
    }

    /// Actualiza resolución / rotación / escala del output y reconfigura layer-shell y ventanas.
    pub fn update_output_mode(
        &mut self,
        physical_size: Size<i32, smithay::utils::Physical>,
        scale: Option<f64>,
        transform: Option<Transform>,
    ) {
        let new_mode = Mode {
            size: physical_size,
            refresh: 60_000,
        };
        let target_scale = scale.map(Scale::Fractional);
        self.output.change_current_state(
            Some(new_mode),
            transform,
            target_scale,
            None,
        );
        self.output.set_preferred(new_mode);
        self.rearrange_layers_and_windows();
    }

    /// Recalcula `LayerMap` y reajusta ventanas `xdg_toplevel` en modo móvil al área usable.
    pub fn rearrange_layers_and_windows(&mut self) {
        {
            let mut map = layer_map_for_output(&self.output);
            map.arrange();
        }
        let workarea = self.usable_workarea();
        if self.config.mobile_layout {
            let windows: Vec<Window> = self.space.elements().cloned().collect();
            for win in windows {
                if let Some(toplevel) = win.toplevel() {
                    toplevel.with_pending_state(|st| {
                        st.size = Some(workarea.size);
                    });
                    toplevel.send_pending_configure();
                }
                self.space.map_element(win, workarea.loc, false);
            }
        }
    }

    /// Mueve el foco de teclado/entrada a una superficie concreta.
    pub fn focus_surface(&mut self, surface: Option<WlSurface>) {
        let serial = smithay::utils::SERIAL_COUNTER.next_serial();
        let keyboard = self.keyboard.clone();
        keyboard.set_focus(self, surface.clone(), serial);

        if let Some(ref wl) = surface {
            let mut switched_app = None;
            let matched: Vec<Window> = self
                .space
                .elements()
                .filter(|win| win.wl_surface().as_deref() == Some(wl))
                .cloned()
                .collect();
            let is_app_window = !matched.is_empty();
            for win in matched {
                if let Some(toplevel) = win.toplevel() {
                    toplevel.with_pending_state(|st| {
                        st.states.set(
                            smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State::Activated,
                        );
                    });
                    toplevel.send_pending_configure();
                }
                if switched_app.is_none() {
                    switched_app = self.window_app_id(&win);
                }
            }
            if let Some(app_id) = switched_app {
                if self.active_app_id.as_deref() != Some(app_id.as_str()) {
                    if let Some(prev) = self.active_app_id.take() {
                        self.watchdog.set_app_frozen(&prev, true);
                    }
                    self.watchdog.set_app_frozen(&app_id, false);
                    self.active_app_id = Some(app_id);
                }
            }
            // Toda ventana de app en primer plano saca al sistema de home, aunque su `app_id`
            // aún no se conozca: el cliente lo declara DESPUÉS de crear el toplevel.
            if is_app_window {
                self.home_mode = false;
            }
        }
    }

    /// Recoge el `app_id` cuando el cliente lo declara (o lo cambia) tras crear el toplevel.
    pub fn refresh_app_id(&mut self, surface: &WlSurface) {
        let Some(win) = self
            .space
            .elements()
            .find(|w| w.wl_surface().as_deref() == Some(surface))
            .cloned()
        else {
            return;
        };
        let Some(app_id) = self.window_app_id(&win) else {
            return;
        };
        if let Some(toplevel) = win.toplevel() {
            self.watchdog.update_app_id(&toplevel.client(), &app_id);
        }
        let focused = self.keyboard.current_focus().as_ref() == Some(surface);
        if focused && !self.home_mode && self.active_app_id.as_deref() != Some(app_id.as_str()) {
            if let Some(prev) = self.active_app_id.take() {
                self.watchdog.set_app_frozen(&prev, true);
            }
            self.watchdog.set_app_frozen(&app_id, false);
            self.active_app_id = Some(app_id);
        }
    }

    /// Ejecuta una acción de gesto de borde del sistema (§9.2).
    pub fn handle_gesture_action(&mut self, action: TouchGestureAction) {
        self.gesture_seq = self.gesture_seq.saturating_add(1);
        self.last_gesture = Some(match action {
            TouchGestureAction::GoHome => "go_home".to_string(),
            TouchGestureAction::OpenNotifications => "open_notifications".to_string(),
            TouchGestureAction::NavigateBack => "navigate_back".to_string(),
        });
        match action {
            TouchGestureAction::GoHome => {
                log::info!("[PhanteonWM/Gesture] Gesto Home: volviendo a CreationDE");
                if let Some(prev) = self.active_app_id.take() {
                    self.watchdog.set_app_frozen(&prev, true);
                }
                self.home_mode = true;
                let shell_surface = self.find_layer_surface(Layer::Bottom)
                    .or_else(|| self.find_layer_surface(Layer::Background));
                self.focus_surface(shell_surface);
            }
            TouchGestureAction::OpenNotifications => {
                log::info!("[PhanteonWM/Gesture] Gesto Superior: enfocando panel de notificaciones");
                let top_surface = self.find_layer_surface(Layer::Overlay)
                    .or_else(|| self.find_layer_surface(Layer::Top));
                if let Some(surf) = top_surface {
                    self.focus_surface(Some(surf));
                }
            }
            TouchGestureAction::NavigateBack => {
                log::info!("[PhanteonWM/Gesture] Gesto Atrás");
                if !self.home_mode {
                    if let Some(top) = self.space.elements().last().cloned() {
                        if let Some(toplevel) = top.toplevel() {
                            toplevel.send_close();
                        }
                    }
                }
            }
        }
    }

    /// Activa y enfoca una ventana abierta por su `app_id`, saliendo de `home_mode`.
    pub fn activate_window_by_id(&mut self, target_app_id: &str) -> bool {
        let found = self
            .space
            .elements()
            .find(|w| self.window_app_id(w).as_deref() == Some(target_app_id))
            .cloned();
        let Some(win) = found else {
            return false;
        };
        let Some(wl) = win.wl_surface().map(|s| s.into_owned()) else {
            return false;
        };
        self.space.raise_element(&win, true);
        self.focus_surface(Some(wl));
        true
    }

    /// Solicita cerrar la ventana abierta identificada por `app_id`.
    pub fn close_window_by_id(&self, target_app_id: &str) -> bool {
        for win in self.space.elements() {
            if self.window_app_id(win).as_deref() == Some(target_app_id) {
                if let Some(toplevel) = win.toplevel() {
                    toplevel.send_close();
                    return true;
                }
            }
        }
        false
    }

    /// Devuelve el título actual de una ventana toplevel si fue declarado.
    pub fn window_title(&self, window: &Window) -> Option<String> {
        window.toplevel().and_then(|t| {
            smithay::wayland::compositor::with_states(t.wl_surface(), |states| {
                states
                    .data_map
                    .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
                    .and_then(|d| d.lock().ok().and_then(|g| g.title.clone()))
            })
        })
    }

    fn find_layer_surface(&self, target_layer: Layer) -> Option<WlSurface> {
        let map = layer_map_for_output(&self.output);
        map.layers_on(target_layer)
            .next()
            .map(|ls| ls.wl_surface().clone())
    }

    /// Resuelve un identificador legible de app (por `SecurityContext` o `xdg_toplevel` `app_id`).
    pub fn window_app_id(&self, window: &Window) -> Option<String> {
        let wl = window.wl_surface()?;
        if let Some(client) = self.display_handle.get_client(wl.as_ref().id()).ok() {
            if let Some(sec_id) = client
                .get_data::<ClientState>()
                .and_then(|d| d.sandboxed_app_id().map(str::to_string))
            {
                return Some(sec_id);
            }
        }
        window.toplevel().and_then(|t| {
            smithay::wayland::compositor::with_states(t.wl_surface(), |states| {
                states
                    .data_map
                    .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
                    .and_then(|d| d.lock().ok().and_then(|g| g.app_id.clone()))
            })
        })
    }

    /// Envía notificaciones de frame a todas las superficies activas y actualiza `OutputDamage` / `Space`.
    pub fn send_frame_callbacks(&self) {
        let time_ms = self.start_time.elapsed().as_millis() as u32;
        let output = &self.output;

        for window in self.space.elements() {
            window.send_frame(output, std::time::Duration::from_millis(u64::from(time_ms)), None, |_, _| {
                Some(output.clone())
            });
        }

        let map = layer_map_for_output(output);
        for layer in map.layers() {
            layer.send_frame(output, std::time::Duration::from_millis(u64::from(time_ms)), None, |_, _| {
                Some(output.clone())
            });
        }

        if let Some(lock_surf) = &self.lock_surface {
            use smithay::wayland::compositor::{
                SurfaceAttributes, TraversalAction, with_surface_tree_downward,
            };
            with_surface_tree_downward(
                lock_surf.wl_surface(),
                (),
                |_, _, &()| TraversalAction::DoChildren(()),
                |_, states, &()| {
                    for cb in states
                        .cached_state
                        .get::<SurfaceAttributes>()
                        .current()
                        .frame_callbacks
                        .drain(..)
                    {
                        cb.done(time_ms);
                    }
                },
                |_, _, &()| true,
            );
        }
    }

    /// Ejecuta un ciclo del watchdog `xdg_wm_base` + limpieza de popups.
    pub fn maintenance_tick(&mut self) {
        self.space.refresh();
        self.popups.cleanup();
        let unresponsive = self.watchdog.tick(Instant::now());
        if !unresponsive.is_empty() {
            log::warn!(
                "[PhanteonWM] Apps sin respuesta detectadas en watchdog: {:?}",
                unresponsive
            );
        }
    }

    /// Activa `wl_display` / `Space` y registra un `ListeningSocketSource` adicional en `calloop`.
    pub fn register_security_listener(
        &self,
        source: smithay::wayland::security_context::SecurityContextListenerSource,
        context: SecurityContext,
    ) {
        let ctx_clone = context.clone();
        if let Err(err) = self.loop_handle.insert_source(source, move |stream, _, state| {
            state.accept_client(stream, Some(ctx_clone.clone()));
        }) {
            log::error!(
                "[PhanteonWM/Security] Error registrando listener de security-context ({:?}): {}",
                context.app_id,
                err
            );
        }
    }
}
