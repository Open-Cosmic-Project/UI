// SPDX-License-Identifier: GPL-3.0-or-later

//! Implementación de los traits `Handler` de Smithay y macros `delegate_*!` para PhanteonWM.

use std::os::unix::io::OwnedFd;

use smithay::{
    backend::{
        allocator::{Buffer as _, dmabuf::Dmabuf},
        renderer::utils::on_commit_buffer_handler,
    },
    delegate_compositor, delegate_data_device, delegate_dmabuf, delegate_fractional_scale,
    delegate_input_method_manager, delegate_layer_shell, delegate_output, delegate_seat,
    delegate_security_context, delegate_session_lock, delegate_shm, delegate_text_input_manager,
    delegate_viewporter, delegate_virtual_keyboard_manager, delegate_xdg_activation,
    delegate_xdg_shell,
    desktop::{PopupKind, Window, WindowSurfaceType, layer_map_for_output},
    input::{Seat, SeatHandler, SeatState, pointer::CursorImageStatus},
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::{
            Client, Resource,
            protocol::{wl_buffer, wl_output::WlOutput, wl_seat, wl_surface::WlSurface},
        },
    },
    utils::{Logical, Rectangle, Serial, Size},
    wayland::{
        buffer::BufferHandler,
        compositor::{CompositorClientState, CompositorHandler, CompositorState},
        dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
        fractional_scale::FractionalScaleHandler,
        input_method::{InputMethodHandler, PopupSurface as ImPopupSurface},
        output::OutputHandler,
        seat::WaylandFocus,
        security_context::{
            SecurityContext, SecurityContextHandler, SecurityContextListenerSource,
        },
        selection::{
            SelectionHandler,
            data_device::{
                ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
            },
        },
        session_lock::{
            LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker,
        },
        shell::{
            wlr_layer::{Layer, LayerSurface, WlrLayerShellHandler, WlrLayerShellState},
            xdg::{
                PopupSurface, PositionerState, ShellClient, ToplevelSurface, XdgShellHandler,
                XdgShellState,
            },
        },
        shm::{ShmHandler, ShmState},
        xdg_activation::{XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData},
    },
};

use crate::security::ClientState;
use crate::state::PhanteonState;

impl BufferHandler for PhanteonState {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {}
}

impl CompositorHandler for PhanteonState {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client
            .get_data::<ClientState>()
            .expect("Cliente Wayland sin ClientState")
            .compositor_state
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);

        // Actualizar geometría en Space si es toplevel
        for window in self.space.elements() {
            if window.wl_surface().as_deref() == Some(surface) {
                window.on_commit();
                break;
            }
        }

        // Confirmar session_lock al primer commit del lock_surface
        if let Some(lock_surf) = &self.lock_surface {
            if lock_surf.wl_surface() == surface {
                if let Some(locker) = self.pending_locker.take() {
                    locker.lock();
                    self.session_locked = true;
                    log::info!("[PhanteonWM/Lock] Sesión bloqueada tras presentar LockSurface");
                }
            }
        }

        // Si cambió una LayerSurface (CreationDE / cboard / cnotifd), recalcular zonas exclusivas
        {
            let mut map = layer_map_for_output(&self.output);
            if map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL).is_some() {
                map.arrange();
            }
        }

        self.popups.commit(surface);
    }
}

impl DmabufHandler for PhanteonState {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(&mut self, _global: &DmabufGlobal, dmabuf: Dmabuf, notifier: ImportNotifier) {
        let valid = self.dmabuf_importer.as_ref().is_some_and(|import| import(&dmabuf));
        if valid {
            if notifier.successful::<Self>().is_err() {
                log::warn!("[PhanteonWM/Dmabuf] el cliente se fue antes de recibir su wl_buffer");
            }
        } else {
            log::debug!(
                "[PhanteonWM/Dmabuf] buffer rechazado: {:?} {}x{}",
                dmabuf.format(),
                dmabuf.width(),
                dmabuf.height()
            );
            notifier.failed();
        }
    }
}

impl ShmHandler for PhanteonState {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl XdgShellHandler for PhanteonState {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_client(&mut self, client: ShellClient) {
        let app_id = format!("unknown-client-{}", self.space.elements().count() + 1);
        self.watchdog.register_client(client, app_id);
    }

    fn client_pong(&mut self, client: ShellClient) {
        self.watchdog.record_pong(&client);
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let workarea = self.usable_workarea();
        let mobile = self.config.mobile_layout;

        surface.with_pending_state(|state| {
            state.states.set(xdg_toplevel::State::Activated);
            if mobile {
                state.states.set(xdg_toplevel::State::Maximized);
                state.size = Some(workarea.size);
            }
        });
        surface.send_configure();
        log::info!(
            "[PhanteonWM] ventana nueva (xdg_toplevel) -> configure {}",
            if mobile { format!("{}x{} maximizada", workarea.size.w, workarea.size.h) } else { "libre".to_string() }
        );

        let wl_surf = surface.wl_surface().clone();
        let window = Window::new_wayland_window(surface);

        if let Some(app_id) = self.window_app_id(&window) {
            if let Some(toplevel) = window.toplevel() {
                self.watchdog.update_app_id(&toplevel.client(), &app_id);
            }
        }

        let pos = if mobile {
            workarea.loc
        } else {
            let offset = (self.space.elements().count() as i32) * 28;
            (workarea.loc.x + 40 + offset, workarea.loc.y + 40 + offset).into()
        };

        self.space.map_element(window, pos, true);
        self.focus_surface(Some(wl_surf));
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        let wl = surface.wl_surface().clone();
        self.refresh_app_id(&wl);
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let target_wl = surface.wl_surface().clone();
        let to_remove: Option<Window> = self
            .space
            .elements()
            .find(|w| w.wl_surface().as_deref() == Some(&target_wl))
            .cloned();

        if let Some(win) = to_remove {
            self.space.unmap_elem(&win);
        }

        // Devolver foco a la siguiente ventana o a CreationDE
        let next_focus = self
            .space
            .elements()
            .last()
            .and_then(|w| w.wl_surface().map(|s| s.into_owned()));
        if next_focus.is_some() {
            self.focus_surface(next_focus);
        } else {
            self.active_app_id = None;
            self.home_mode = true;
            let map = layer_map_for_output(&self.output);
            let shell = map
                .layers_on(Layer::Bottom)
                .next()
                .or_else(|| map.layers_on(Layer::Background).next())
                .map(|l| l.wl_surface().clone());
            drop(map);
            self.focus_surface(shell);
        }
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        if let Err(err) = self.popups.track_popup(PopupKind::Xdg(surface.clone())) {
            log::warn!("[PhanteonWM] Error rastreando popup XDG: {}", err);
        }
        let _ = surface.send_configure();
    }

    fn grab(&mut self, _surface: PopupSurface, _seat: wl_seat::WlSeat, _serial: Serial) {}

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        surface.send_repositioned(token);
    }
}

impl WlrLayerShellHandler for PhanteonState {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: LayerSurface,
        _output: Option<WlOutput>,
        layer: Layer,
        namespace: String,
    ) {
        log::info!(
            "[PhanteonWM/LayerShell] Nueva superficie de sistema: namespace='{}' layer={:?}",
            namespace,
            layer
        );
        let wl = surface.wl_surface().clone();
        {
            let mut map = layer_map_for_output(&self.output);
            let smithay_layer = smithay::desktop::LayerSurface::new(surface, namespace);
            if let Err(err) = map.map_layer(&smithay_layer) {
                log::warn!("[PhanteonWM/LayerShell] Error mapeando capa: {:?}", err);
            }
        }
        self.rearrange_layers_and_windows();

        if matches!(layer, Layer::Top | Layer::Overlay | Layer::Bottom) {
            self.focus_surface(Some(wl));
        }
    }

    fn new_popup(&mut self, _parent: LayerSurface, popup: smithay::wayland::shell::xdg::PopupSurface) {
        let _ = self.popups.track_popup(PopupKind::Xdg(popup.clone()));
        let _ = popup.send_configure();
    }

    fn layer_destroyed(&mut self, surface: LayerSurface) {
        {
            let mut map = layer_map_for_output(&self.output);
            let wl = surface.wl_surface();
            let found = map.layers().find(|l| l.wl_surface() == wl).cloned();
            if let Some(layer) = found {
                map.unmap_layer(&layer);
            }
        }
        self.rearrange_layers_and_windows();
    }
}

impl SecurityContextHandler for PhanteonState {
    fn context_created(
        &mut self,
        source: SecurityContextListenerSource,
        context: SecurityContext,
    ) {
        log::info!(
            "[PhanteonWM/Security] Nuevo socket wp-security-context-v1 creado: app_id={:?} engine={:?}",
            context.app_id,
            context.sandbox_engine
        );
        self.register_security_listener(source, context);
    }
}

impl SessionLockHandler for PhanteonState {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.session_lock_state
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        log::info!("[PhanteonWM/Lock] Solicitado bloqueo de sesión ext-session-lock-v1");
        self.pending_locker = Some(confirmation);
        self.session_locked = true;
    }

    fn unlock(&mut self) {
        log::info!("[PhanteonWM/Lock] Sesión desbloqueada");
        self.session_locked = false;
        self.lock_surface = None;
        self.pending_locker = None;
    }

    fn new_surface(&mut self, surface: LockSurface, _output: WlOutput) {
        let size = self.output_logical_size();
        surface.with_pending_state(|state| {
            state.size = Some(Size::from((size.w.max(1) as u32, size.h.max(1) as u32)));
        });
        surface.send_configure();
        let wl = surface.wl_surface().clone();
        self.lock_surface = Some(surface);
        self.focus_surface(Some(wl));
    }
}

impl InputMethodHandler for PhanteonState {
    fn new_popup(&mut self, surface: ImPopupSurface) {
        let _ = self.popups.track_popup(PopupKind::InputMethod(surface));
    }

    fn dismiss_popup(&mut self, _surface: ImPopupSurface) {
        self.popups.cleanup();
    }

    fn popup_repositioned(&mut self, _surface: ImPopupSurface) {}

    fn parent_geometry(&self, parent: &WlSurface) -> Rectangle<i32, Logical> {
        for window in self.space.elements() {
            if window.wl_surface().as_deref() == Some(parent) {
                return self.space.element_geometry(window).unwrap_or_default();
            }
        }
        Rectangle::default()
    }
}

impl SeatHandler for PhanteonState {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let dh = &self.display_handle;
        let client = focused.and_then(|s| dh.get_client(s.id()).ok());
        smithay::wayland::selection::data_device::set_data_device_focus(dh, seat, client);
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, _image: CursorImageStatus) {}
}

impl SelectionHandler for PhanteonState {
    type SelectionUserData = ();
}

impl DataDeviceHandler for PhanteonState {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

impl ClientDndGrabHandler for PhanteonState {}

impl ServerDndGrabHandler for PhanteonState {
    fn send(&mut self, _mime_type: String, _fd: OwnedFd, _seat: Seat<Self>) {}
}

impl OutputHandler for PhanteonState {}

impl FractionalScaleHandler for PhanteonState {}

impl XdgActivationHandler for PhanteonState {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.xdg_activation_state
    }

    fn request_activation(
        &mut self,
        _token: XdgActivationToken,
        _token_data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        if self.session_locked {
            return;
        }
        let target = self
            .space
            .elements()
            .find(|w| w.wl_surface().as_deref() == Some(&surface))
            .cloned();
        if let Some(win) = target {
            self.space.raise_element(&win, true);
            self.focus_surface(Some(surface));
        }
    }
}

delegate_compositor!(PhanteonState);
delegate_shm!(PhanteonState);
delegate_dmabuf!(PhanteonState);
delegate_xdg_shell!(PhanteonState);
delegate_layer_shell!(PhanteonState);
delegate_seat!(PhanteonState);
delegate_data_device!(PhanteonState);
delegate_output!(PhanteonState);
delegate_security_context!(PhanteonState);
delegate_session_lock!(PhanteonState);
delegate_input_method_manager!(PhanteonState);
delegate_text_input_manager!(PhanteonState);
delegate_virtual_keyboard_manager!(PhanteonState);
delegate_viewporter!(PhanteonState);
delegate_fractional_scale!(PhanteonState);
delegate_xdg_activation!(PhanteonState);
