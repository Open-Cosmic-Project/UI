// SPDX-License-Identifier: GPL-3.0-or-later

//! Cliente Wayland nativo (SCTK 0.19) para CreationDE sobre `glass-core` + Vulkan.
//!
//! - En **PhanteonWM**: crea una superficie `wlr-layer-shell` (`Layer::Bottom`, anclada a
//!   los 4 bordes) para actuar como escritorio, dock y centro de control debajo de apps.
//! - En otros compositores sin `wlr-layer-shell`: hace fallback automático a `xdg_toplevel`.
//! - Conecta `wgpu::Instance` (`Backends::VULKAN`) a `wl_surface` vía `raw-window-handle` 0.6.
//! - Solo renderiza fotogramas cuando hay entrada, cambios IPC o resortes `Spring` activos.

use std::error::Error;
use std::ptr::NonNull;
use std::time::{Duration, Instant};

use glass_core::GlassRenderer;
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_pointer,
    delegate_registry, delegate_seat, delegate_touch, delegate_xdg_shell, delegate_xdg_window,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
        touch::TouchHandler,
    },
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
        xdg::{
            XdgShell,
            window::{Window, WindowConfigure, WindowDecorations, WindowHandler},
        },
    },
};
use wayland_client::{
    Connection, Proxy, QueueHandle,
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface, wl_touch},
};

use crate::shell_ui::{ShellState, ShellView};
use crate::theme::WallpaperPreset;

enum SurfaceKind {
    Layer(LayerSurface),
    Xdg(Window),
}

impl SurfaceKind {
    fn wl_surface(&self) -> &wl_surface::WlSurface {
        match self {
            Self::Layer(l) => l.wl_surface(),
            Self::Xdg(w) => w.wl_surface(),
        }
    }

    fn commit(&self) {
        self.wl_surface().commit();
    }
}

/// Configuración de lanzamiento de CreationDE.
#[derive(Debug, Clone)]
pub struct AppConfig {
    pub preset: WallpaperPreset,
    pub start_locked: bool,
    pub exit_after: Option<Duration>,
}

struct CreationApp {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,

    surface_kind: SurfaceKind,
    _wgpu_instance: wgpu::Instance,
    renderer: Option<GlassRenderer>,

    width: u32,
    height: u32,
    overlay_buf: Vec<u8>,
    needs_redraw: bool,
    configured: bool,
    exit: bool,

    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    touch: Option<wl_touch::WlTouch>,
    shell: ShellState,
    last_frame: Instant,
    last_sync: Instant,
}

/// Arranca el bucle gráfico de CreationDE sobre Wayland + Vulkan (`glass-core`).
pub fn run_creationde(cfg: AppConfig) -> Result<(), Box<dyn Error>> {
    let conn = Connection::connect_to_env()?;
    let (globals, mut event_queue) = registry_queue_init::<CreationApp>(&conn)?;
    let qh = event_queue.handle();

    let compositor = CompositorState::bind(&globals, &qh)?;
    let wl_surface = compositor.create_surface(&qh);

    let (surface_kind, initial_w, initial_h) = if let Ok(layer_shell) = LayerShell::bind(&globals, &qh) {
        log::info!("[CreationDE] Conectado por wlr-layer-shell (Layer::Bottom)");
        let layer = layer_shell.create_layer_surface(
            &qh,
            wl_surface,
            Layer::Bottom,
            Some("creationde"),
            None,
        );
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
        layer.set_exclusive_zone(-1);
        layer.set_size(0, 0);
        layer.commit();
        (SurfaceKind::Layer(layer), 720, 1440)
    } else {
        log::info!("[CreationDE] Sin wlr-layer-shell en compositor anfitrión: usando xdg_toplevel");
        let xdg_shell = XdgShell::bind(&globals, &qh)?;
        let win = xdg_shell.create_window(wl_surface, WindowDecorations::RequestClient, &qh);
        win.set_title("CreationDE — CosmicOS");
        win.set_app_id("org.cosmic.creationde");
        win.set_min_size(Some((360, 640)));
        win.commit();
        (SurfaceKind::Xdg(win), 460, 920)
    };

    let wgpu_instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        ..Default::default()
    });

    let display_ptr = NonNull::new(conn.backend().display_ptr().cast())
        .ok_or("display_ptr Wayland nulo")?;
    let window_ptr = NonNull::new(surface_kind.wl_surface().id().as_ptr().cast())
        .ok_or("wl_surface ptr nulo")?;

    let wgpu_surface = unsafe {
        wgpu_instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: RawDisplayHandle::Wayland(WaylandDisplayHandle::new(display_ptr)),
            raw_window_handle: RawWindowHandle::Wayland(WaylandWindowHandle::new(window_ptr)),
        })?
    };

    let adapter = pollster::block_on(wgpu_instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        compatible_surface: Some(&wgpu_surface),
        force_fallback_adapter: false,
    }))
    .ok_or("No se encontró adaptador GPU Vulkan compatible con Wayland")?;

    log::info!(
        "[CreationDE] GPU Vulkan activa: {} ({:?})",
        adapter.get_info().name,
        adapter.get_info().backend
    );

    let (device, queue) = pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor {
            label: Some("CreationDE Liquid Glass Device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
        },
        None,
    ))?;

    let mut renderer = GlassRenderer::new_with_gpu(
        &adapter,
        std::sync::Arc::new(device),
        std::sync::Arc::new(queue),
        wgpu_surface,
        initial_w,
        initial_h,
    )?;

    let mut shell = ShellState::new(cfg.preset, cfg.start_locked);
    renderer.update_background(
        shell.wallpaper_size.0,
        shell.wallpaper_size.1,
        &shell.wallpaper_rgba,
    );
    shell.wallpaper_dirty = false;

    let mut app = CreationApp {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        surface_kind,
        _wgpu_instance: wgpu_instance,
        renderer: Some(renderer),
        width: initial_w,
        height: initial_h,
        overlay_buf: vec![0u8; (initial_w * initial_h * 4) as usize],
        needs_redraw: true,
        configured: false,
        exit: false,
        keyboard: None,
        pointer: None,
        touch: None,
        shell,
        last_frame: Instant::now(),
        last_sync: Instant::now(),
    };

    let started = Instant::now();
    let sync_interval = Duration::from_millis(250);

    while !app.exit {
        if let Some(limit) = cfg.exit_after {
            if started.elapsed() >= limit {
                log::info!("[CreationDE] --exit-after alcanzado, cerrando");
                break;
            }
        }

        event_queue.dispatch_pending(&mut app)?;
        let _ = conn.flush();

        if app.last_sync.elapsed() >= sync_interval {
            app.last_sync = Instant::now();
            if app.shell.sync_system_state() {
                app.needs_redraw = true;
            }
        }

        let dt = app.last_frame.elapsed().as_secs_f32().min(0.05);
        app.last_frame = Instant::now();
        if app.shell.tick_animations(dt) {
            app.needs_redraw = true;
        }

        if app.configured && app.needs_redraw {
            app.render_frame();
            app.needs_redraw = !app.shell.is_at_rest();
        }

        // Si ningún resorte anima, dormimos ligero hasta evento Wayland o próximo tick de reloj/IPC
        if app.shell.is_at_rest() && !app.needs_redraw {
            if let Some(guard) = conn.prepare_read() {
                let fd = guard.connection_fd();
                let mut pollfd = [nix::poll::PollFd::new(fd, nix::poll::PollFlags::POLLIN)];
                let _ = nix::poll::poll(&mut pollfd, 80u16);
                let _ = guard.read();
            }
        } else {
            std::thread::sleep(Duration::from_millis(16));
        }
    }

    drop(app.renderer.take());
    drop(app.surface_kind);
    Ok(())
}

impl CreationApp {
    fn handle_resize(&mut self, w: u32, h: u32) {
        let w = w.max(64);
        let h = h.max(64);
        self.configured = true;
        if self.width == w && self.height == h {
            self.needs_redraw = true;
            return;
        }
        self.width = w;
        self.height = h;
        self.overlay_buf.resize((w * h * 4) as usize, 0);
        if let Some(ref mut renderer) = self.renderer {
            renderer.resize(w, h);
        }
        self.shell.overlay_dirty = true;
        self.needs_redraw = true;
    }

    fn render_frame(&mut self) {
        let Some(ref mut renderer) = self.renderer else {
            return;
        };

        if self.shell.wallpaper_dirty {
            renderer.update_background(
                self.shell.wallpaper_size.0,
                self.shell.wallpaper_size.1,
                &self.shell.wallpaper_rgba,
            );
            self.shell.wallpaper_dirty = false;
        }

        renderer.set_power_save(self.shell.power_save);

        if self.shell.overlay_dirty {
            self.shell
                .paint_overlay(&mut self.overlay_buf, self.width, self.height);
            renderer.update_overlay(self.width, self.height, &self.overlay_buf);
            self.shell.overlay_dirty = false;
        }

        let surfaces = self.shell.build_surfaces(self.width, self.height);
        match renderer.render(&surfaces) {
            Ok(()) => {
                self.surface_kind.commit();
            }
            Err(wgpu::SurfaceError::Lost) => {
                renderer.resize(self.width, self.height);
                self.needs_redraw = true;
            }
            Err(wgpu::SurfaceError::OutOfMemory) => {
                log::error!("[CreationDE] wgpu OutOfMemory");
                self.exit = true;
            }
            Err(err) => {
                log::warn!("[CreationDE] error renderizando frame Vulkan: {:?}", err);
            }
        }
    }
}

impl CompositorHandler for CreationApp {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
        if !self.shell.is_at_rest() {
            self.needs_redraw = true;
        }
    }
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for CreationApp {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for CreationApp {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.exit = true;
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        let w = if configure.new_size.0 == 0 {
            self.width
        } else {
            configure.new_size.0
        };
        let h = if configure.new_size.1 == 0 {
            self.height
        } else {
            configure.new_size.1
        };
        self.handle_resize(w, h);
    }
}

impl WindowHandler for CreationApp {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        self.exit = true;
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &Window,
        configure: WindowConfigure,
        _: u32,
    ) {
        let (nw, nh) = configure.new_size;
        let w = nw.map_or(self.width, std::num::NonZeroU32::get);
        let h = nh.map_or(self.height, std::num::NonZeroU32::get);
        self.handle_resize(w, h);
    }
}

impl SeatHandler for CreationApp {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            if let Ok(kb) = self.seat_state.get_keyboard(qh, &seat, None) {
                self.keyboard = Some(kb);
            }
        }
        if capability == Capability::Pointer && self.pointer.is_none() {
            if let Ok(ptr) = self.seat_state.get_pointer(qh, &seat) {
                self.pointer = Some(ptr);
            }
        }
        if capability == Capability::Touch && self.touch.is_none() {
            if let Ok(t) = self.seat_state.get_touch(qh, &seat) {
                self.touch = Some(t);
            }
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard {
            if let Some(kb) = self.keyboard.take() {
                kb.release();
            }
        }
        if capability == Capability::Pointer {
            if let Some(ptr) = self.pointer.take() {
                ptr.release();
            }
        }
        if capability == Capability::Touch {
            if let Some(t) = self.touch.take() {
                t.release();
            }
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl KeyboardHandler for CreationApp {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
    }
    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
    }

    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        match event.keysym {
            Keysym::Escape => {
                if self.shell.view != ShellView::Home && self.shell.view != ShellView::LockScreen {
                    self.shell.switch_view(ShellView::Home);
                    self.needs_redraw = true;
                }
            }
            Keysym::Return | Keysym::space if self.shell.view == ShellView::LockScreen => {
                self.shell.switch_view(ShellView::Home);
                self.needs_redraw = true;
            }
            _ => {}
        }
    }

    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: KeyEvent,
    ) {
    }

    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: Modifiers,
        _: u32,
    ) {
    }
}

impl PointerHandler for CreationApp {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        let w = self.width.max(1) as f32;
        let h = self.height.max(1) as f32;
        for ev in events {
            let nx = (ev.position.0 as f32 / w).clamp(0.0, 1.0);
            let ny = (ev.position.1 as f32 / h).clamp(0.0, 1.0);
            match ev.kind {
                PointerEventKind::Motion { .. } => {
                    if self.shell.on_pointer_move(nx, ny) {
                        self.needs_redraw = true;
                    }
                }
                PointerEventKind::Press { button: 0x110, .. } => {
                    self.shell.on_pointer_down(nx, ny);
                    self.needs_redraw = true;
                }
                PointerEventKind::Release { button: 0x110, .. } => {
                    self.shell.on_pointer_up();
                    self.needs_redraw = true;
                }
                _ => {}
            }
        }
    }
}

impl TouchHandler for CreationApp {
    fn down(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_touch::WlTouch,
        _: u32,
        _: u32,
        _: wl_surface::WlSurface,
        _: i32,
        position: (f64, f64),
    ) {
        let nx = (position.0 as f32 / self.width.max(1) as f32).clamp(0.0, 1.0);
        let ny = (position.1 as f32 / self.height.max(1) as f32).clamp(0.0, 1.0);
        self.shell.on_pointer_down(nx, ny);
        self.needs_redraw = true;
    }

    fn up(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_touch::WlTouch,
        _: u32,
        _: u32,
        _: i32,
    ) {
        self.shell.on_pointer_up();
        self.needs_redraw = true;
    }

    fn motion(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_touch::WlTouch,
        _: u32,
        _: i32,
        position: (f64, f64),
    ) {
        let nx = (position.0 as f32 / self.width.max(1) as f32).clamp(0.0, 1.0);
        let ny = (position.1 as f32 / self.height.max(1) as f32).clamp(0.0, 1.0);
        if self.shell.on_pointer_move(nx, ny) {
            self.needs_redraw = true;
        }
    }

    fn shape(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_touch::WlTouch,
        _: i32,
        _: f64,
        _: f64,
    ) {
    }

    fn orientation(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_touch::WlTouch,
        _: i32,
        _: f64,
    ) {
    }

    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        self.shell.on_pointer_up();
    }
}

delegate_compositor!(CreationApp);
delegate_output!(CreationApp);
delegate_seat!(CreationApp);
delegate_keyboard!(CreationApp);
delegate_pointer!(CreationApp);
delegate_touch!(CreationApp);
delegate_layer!(CreationApp);
delegate_xdg_shell!(CreationApp);
delegate_xdg_window!(CreationApp);
delegate_registry!(CreationApp);

impl ProvidesRegistryState for CreationApp {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}
