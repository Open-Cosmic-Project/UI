// SPDX-License-Identifier: GPL-3.0-or-later

//! Backend nativo DRM/KMS + libseat + libinput + udev para dispositivos ARM64/RISC-V y QEMU.
//!
//! Cumple `Docs/CosmicOS-spec.md` §5.4, §9.2 y §9.3:
//! - Adquiere control maestro KMS mediante `libseat` (heredando pantalla desde `cosmic-splash`).
//! - Usa únicamente `/dev/dri/card*` dentro del compositor (las apps solo acceden a render nodes).
//!
//! Dos presentadores (se elige al arrancar):
//! - **Vulkan** (por defecto): `VulkanAllocator` de smithay asigna los buffers del swapchain y los exporta
//!   como dmabuf; `smithay-renderer-vulkan` (`NativeRenderer`) dibuja en ellos; un exportador PRIME propio
//!   (`PrimeExporter`) los convierte en framebuffers KMS y `DrmCompositor` hace el resto (planos, damage,
//!   page flips). Es la dirección que funciona con Venus (virtio-gpu): **Vulkan asigna, KMS importa**.
//!   GBM NO asigna: el recurso de virgl no es un blob y Venus no puede importarlo.
//! - **Software** (respaldo): composición por CPU sobre `DumbBuffer`, como antes. Se usa si Vulkan no
//!   arranca o si `PHANTEON_RENDERER=software`.

use std::{
    cell::{Cell, RefCell},
    error::Error,
    fmt,
    os::unix::io::OwnedFd,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use smithay::{
    backend::{
        allocator::{
            Allocator, Buffer as AllocBuffer, Fourcc, Modifier,
            dmabuf::{AsDmabuf, Dmabuf},
            gbm::GbmDevice,
            vulkan::{ImageUsageFlags, VulkanAllocator, VulkanImage},
        },
        drm::{
            DrmDevice, DrmDeviceFd, DrmEvent, DrmNode, DrmSurface, Framebuffer, NodeType, PlaneConfig,
            PlaneState,
            compositor::{DrmCompositor, FrameFlags},
            exporter::{ExportBuffer, ExportFramebuffer},
        },
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::{
            Bind, Color32F, ImportDma,
            element::{
                AsRenderElements, Kind,
                surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
            },
        },
        session::{Event as SessionEvent, Session, libseat::LibSeatSession},
        udev::{UdevBackend, primary_gpu},
        vulkan::{Instance, PhysicalDevice, version::Version},
    },
    desktop::{LayerSurface, Window, layer_map_for_output},
    reexports::{
        calloop::EventLoop,
        drm::{
            buffer::{Buffer as DrmBufferTrait, PlanarBuffer},
            control::{
                Device as ControlDevice, FbCmd2Flags, Mode, connector, crtc, dumbbuffer::DumbBuffer as RawDumbBuffer,
                framebuffer,
            },
        },
        input::Libinput,
        rustix::fs::OFlags,
        wayland_server::{Display, protocol::wl_surface::WlSurface},
    },
    utils::{DeviceFd, Point, Rectangle, Scale, Size, Transform},
    wayland::{
        compositor::{BufferAssignment, SurfaceAttributes, with_states},
        seat::WaylandFocus,
        shell::wlr_layer::Layer,
        shm,
    },
};
use smithay_renderer_vulkan::{NativeRenderer, VulkanRenderer};

use crate::backend::setup_wayland_sources;
use crate::input::handle_input_event;
use crate::state::{CompositorConfig, PhanteonState};

type VkElement = WaylandSurfaceRenderElement<NativeRenderer>;
type VkCompositor = DrmCompositor<ImplicitAsLinear, PrimeExporter, (), DrmDeviceFd>;

/// Envoltorio del asignador de smithay para virtio-gpu.
///
/// Los planos de virtio-gpu no anuncian modificadores, así que `DrmCompositor` pide el modificador
/// implícito (`Invalid`). Vulkan solo acepta modificadores explícitos y descarta `Invalid`, con lo que
/// el asignador devolvía `UnsupportedFormat` y el compositor caía al render por CPU. Aquí traducimos
/// `Invalid` a `Linear`, que sí se puede escanear desde virtio-gpu (el exportador ya lo trata como
/// «sin modificador»).
pub struct ImplicitAsLinear(VulkanAllocator);

impl Allocator for ImplicitAsLinear {
    type Buffer = VulkanImage;
    type Error = <VulkanAllocator as Allocator>::Error;

    fn create_buffer(
        &mut self,
        width: u32,
        height: u32,
        fourcc: Fourcc,
        modifiers: &[Modifier],
    ) -> Result<VulkanImage, Self::Error> {
        if modifiers.contains(&Modifier::Invalid) {
            let mut list: Vec<Modifier> = modifiers.iter().copied().filter(|m| *m != Modifier::Invalid).collect();
            if !list.contains(&Modifier::Linear) {
                list.push(Modifier::Linear);
            }
            let result = self.0.create_buffer(width, height, fourcc, &list);
            if let Err(e) = &result {
                log::warn!("[PhanteonWM/Vulkan] asignador: {fourcc:?} {width}x{height} con {list:?} falló: {e}");
            }
            return result;
        }
        self.0.create_buffer(width, height, fourcc, modifiers)
    }
}

// ---------------------------------------------------------------------------------------------
// Exportador PRIME: VkImage (dmabuf exportado por Vulkan) -> framebuffer KMS
// ---------------------------------------------------------------------------------------------

#[derive(Debug)]
pub struct PrimeError(String);

impl fmt::Display for PrimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "exportador PRIME: {}", self.0)
    }
}
impl Error for PrimeError {}

/// Framebuffer KMS respaldado por un dmabuf importado con `drmPrimeFDToHandle`.
#[derive(Debug)]
pub struct PrimeFramebuffer {
    fb: framebuffer::Handle,
    format: drm_fourcc_alias::DrmFormat,
    drm: DrmDeviceFd,
}

mod drm_fourcc_alias {
    pub use smithay::backend::allocator::Format as DrmFormat;
}

impl Drop for PrimeFramebuffer {
    fn drop(&mut self) {
        if let Err(err) = self.drm.destroy_framebuffer(self.fb) {
            log::warn!("[PhanteonWM/DRM] no se pudo destruir el framebuffer {:?}: {err}", self.fb);
        }
    }
}

impl AsRef<framebuffer::Handle> for PrimeFramebuffer {
    fn as_ref(&self) -> &framebuffer::Handle {
        &self.fb
    }
}

impl Framebuffer for PrimeFramebuffer {
    fn format(&self) -> drm_fourcc_alias::DrmFormat {
        self.format
    }
}

/// Descripción de un buffer de un solo plano para `drmModeAddFB2`.
struct PrimePlanar {
    size: (u32, u32),
    format: Fourcc,
    modifier: Option<Modifier>,
    pitch: u32,
    offset: u32,
    handle: smithay::reexports::drm::buffer::Handle,
}

impl PlanarBuffer for PrimePlanar {
    fn size(&self) -> (u32, u32) {
        self.size
    }
    fn format(&self) -> Fourcc {
        self.format
    }
    fn modifier(&self) -> Option<Modifier> {
        self.modifier
    }
    fn pitches(&self) -> [u32; 4] {
        [self.pitch, 0, 0, 0]
    }
    fn handles(&self) -> [Option<smithay::reexports::drm::buffer::Handle>; 4] {
        [Some(self.handle), None, None, None]
    }
    fn offsets(&self) -> [u32; 4] {
        [self.offset, 0, 0, 0]
    }
}

/// Variante opaca de un formato con alfa (el compositor lo pide cuando el buffer no tiene transparencia).
fn opaque_variant(code: Fourcc) -> Fourcc {
    match code {
        Fourcc::Argb8888 => Fourcc::Xrgb8888,
        Fourcc::Abgr8888 => Fourcc::Xbgr8888,
        Fourcc::Argb2101010 => Fourcc::Xrgb2101010,
        Fourcc::Abgr2101010 => Fourcc::Xbgr2101010,
        other => other,
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PrimeExporter;

impl ExportFramebuffer<VulkanImage> for PrimeExporter {
    type Framebuffer = PrimeFramebuffer;
    type Error = PrimeError;

    fn add_framebuffer(
        &self,
        drm: &DrmDeviceFd,
        buffer: ExportBuffer<'_, VulkanImage>,
        use_opaque: bool,
    ) -> Result<Option<Self::Framebuffer>, Self::Error> {
        #[allow(irrefutable_let_patterns)]
        let ExportBuffer::Allocator(image) = buffer
        else {
            // buffers de clientes (scanout directo): todavía no
            return Ok(None);
        };

        let dmabuf = image.export().map_err(|e| PrimeError(format!("export dmabuf: {e}")))?;
        if dmabuf.num_planes() != 1 {
            return Ok(None);
        }
        let fd = dmabuf.handles().next().ok_or_else(|| PrimeError("dmabuf sin fd".into()))?;
        let pitch = dmabuf.strides().next().unwrap_or(0);
        let offset = dmabuf.offsets().next().unwrap_or(0);
        let fmt = AllocBuffer::format(&dmabuf);

        let handle = drm
            .prime_fd_to_buffer(fd)
            .map_err(|e| PrimeError(format!("drmPrimeFDToHandle: {e}")))?;

        // Lineal/implícito: sin bandera MODIFIERS (virtio-gpu no anuncia modificadores en sus planos)
        let explicit = Some(fmt.modifier).filter(|m| *m != Modifier::Linear && *m != Modifier::Invalid);
        let code = if use_opaque { opaque_variant(fmt.code) } else { fmt.code };
        let planar = PrimePlanar {
            size: (dmabuf.width() as u32, dmabuf.height() as u32),
            format: code,
            modifier: explicit,
            pitch,
            offset,
            handle,
        };
        let flags = if explicit.is_some() { FbCmd2Flags::MODIFIERS } else { FbCmd2Flags::empty() };
        let result = drm.add_planar_framebuffer(&planar, flags);
        // el framebuffer conserva su propia referencia al objeto GEM
        let _ = drm.close_buffer(handle);
        let fb = result.map_err(|e| PrimeError(format!("drmModeAddFB2: {e}")))?;

        Ok(Some(PrimeFramebuffer {
            fb,
            format: drm_fourcc_alias::DrmFormat { code, modifier: fmt.modifier },
            drm: drm.clone(),
        }))
    }

    fn can_add_framebuffer(&self, buffer: &ExportBuffer<'_, VulkanImage>) -> bool {
        matches!(buffer, ExportBuffer::Allocator(_))
    }
}

// ---------------------------------------------------------------------------------------------
// Presentador Vulkan
// ---------------------------------------------------------------------------------------------

struct VulkanPresenter {
    /// Compartido con el importador de linux-dmabuf (mismo hilo; los préstamos nunca se solapan)
    renderer: Rc<RefCell<NativeRenderer>>,
    /// `dev_t` del nodo de render: dispositivo principal que se anuncia en el feedback de dmabuf
    main_device: nix::libc::dev_t,
    compositor: VkCompositor,
    /// hay un frame en cola esperando el vblank
    frame_pending: bool,
    /// fotogramas enviados a KMS (solo para el diagnóstico)
    frames_queued: u64,
}

fn init_vulkan_renderer(
    drm_fd: &DrmDeviceFd,
) -> Result<(NativeRenderer, ImplicitAsLinear, nix::libc::dev_t), Box<dyn Error>> {
    let node = DrmNode::from_file(drm_fd).ok();
    let render_node = node
        .as_ref()
        .and_then(|n| n.node_with_type(NodeType::Render))
        .and_then(Result::ok);

    let main_device = render_node
        .as_ref()
        .or(node.as_ref())
        .map(DrmNode::dev_id)
        .ok_or("no se pudo resolver el dispositivo DRM principal")?;

    let t0 = std::time::Instant::now();
    let stage = |what: &str| log::info!("[PhanteonWM/Vulkan] +{} ms: {what}", t0.elapsed().as_millis());
    stage("creando VulkanRenderer");
    let mut vr = VulkanRenderer::new();
    vr.init_from_drm_node(render_node.as_ref().or(node.as_ref()))
        .map_err(|e| format!("VulkanRenderer: {e:?}"))?;
    stage("VulkanRenderer listo, creando NativeRenderer");
    let renderer = NativeRenderer::new(vr).map_err(|e| format!("NativeRenderer: {e:?}"))?;
    stage("NativeRenderer listo, creando VkInstance del asignador");

    // Asignador de smithay (su propio VkDevice sobre la misma GPU): crea y exporta los buffers del swapchain
    let instance = Instance::new(Version::VERSION_1_3, None).map_err(|e| format!("VkInstance: {e:?}"))?;
    stage("VkInstance del asignador creada, enumerando GPUs");
    let mut phds: Vec<PhysicalDevice> = PhysicalDevice::enumerate(&instance)
        .map_err(|e| format!("enumerar GPUs: {e:?}"))?
        .collect();
    if phds.is_empty() {
        return Err("Vulkan no ve ninguna GPU".into());
    }
    let idx = phds
        .iter()
        .position(|p| matches!((p.render_node(), render_node.as_ref()), (Ok(Some(a)), Some(b)) if a == *b))
        .unwrap_or(0);
    let phd = phds.swap_remove(idx);
    log::info!("[PhanteonWM/Vulkan] GPU del asignador: {}", phd.name());
    stage("creando VulkanAllocator (segundo VkDevice)");
    let allocator = VulkanAllocator::new(&phd, ImageUsageFlags::COLOR_ATTACHMENT | ImageUsageFlags::SAMPLED)
        .map_err(|e| format!("VulkanAllocator: {e:?}"))?;
    stage("VulkanAllocator listo");
    Ok((renderer, ImplicitAsLinear(allocator), main_device))
}

fn try_vulkan_presenter(
    drm_device: &mut DrmDevice,
    drm_fd: &DrmDeviceFd,
    state: &PhanteonState,
    crtc_handle: crtc::Handle,
    mode: Mode,
    connectors: &[connector::Handle],
) -> Result<VulkanPresenter, Box<dyn Error>> {
    let (renderer, allocator, main_device) = init_vulkan_renderer(drm_fd)?;
    log::info!("[PhanteonWM/Vulkan] creando superficie DRM");
    let surface = drm_device.create_surface(crtc_handle, mode, connectors)?;

    let renderer_formats: Vec<_> = Bind::<smithay::backend::allocator::dmabuf::Dmabuf>::supported_formats(&renderer)
        .map(|set| set.iter().copied().collect())
        .unwrap_or_default();
    log::info!("[PhanteonWM/Vulkan] formatos de render: {} (dmabuf)", renderer_formats.len());

    log::info!("[PhanteonWM/Vulkan] creando DrmCompositor");
    let compositor = VkCompositor::new(
        &state.output,
        surface,
        None,
        allocator,
        PrimeExporter,
        [Fourcc::Xrgb8888, Fourcc::Argb8888],
        renderer_formats,
        drm_device.cursor_size(),
        None::<GbmDevice<DrmDeviceFd>>,
    )
    .map_err(|e| format!("DrmCompositor: {e:?}"))?;

    Ok(VulkanPresenter {
        renderer: Rc::new(RefCell::new(renderer)),
        main_device,
        compositor,
        frame_pending: false,
        frames_queued: 0,
    })
}

/// Elementos de la escena en orden delantero -> trasero (mismo criterio que el compositor software).
fn scene_elements(renderer: &mut NativeRenderer, state: &PhanteonState) -> Vec<VkElement> {
    let scale = Scale::from(state.output.current_scale().fractional_scale());
    let mut out: Vec<VkElement> = Vec::new();

    if state.session_locked {
        if let Some(lock) = &state.lock_surface {
            out.extend(render_elements_from_surface_tree(
                renderer,
                lock.wl_surface(),
                (0, 0),
                scale,
                1.0,
                Kind::Unspecified,
            ));
        }
        return out;
    }

    let map = layer_map_for_output(&state.output);
    let layer_elems = |renderer: &mut NativeRenderer, layer: &LayerSurface, out: &mut Vec<VkElement>| {
        if let Some(geom) = map.layer_geometry(layer) {
            let loc = geom.loc.to_physical_precise_round(scale);
            out.extend(layer.render_elements::<VkElement>(renderer, loc, scale, 1.0));
        }
    };

    for layer in map.layers_on(Layer::Overlay).chain(map.layers_on(Layer::Top)) {
        layer_elems(renderer, layer, &mut out);
    }

    if !state.home_mode {
        // el último elemento del espacio es el de más arriba
        let windows: Vec<&Window> = state.space.elements().collect();
        for win in windows.into_iter().rev() {
            let loc = state.space.element_location(win).unwrap_or_default() - win.geometry().loc;
            let loc = loc.to_physical_precise_round(scale);
            out.extend(win.render_elements::<VkElement>(renderer, loc, scale, 1.0));
        }
    }

    for layer in map.layers_on(Layer::Bottom).chain(map.layers_on(Layer::Background)) {
        layer_elems(renderer, layer, &mut out);
    }
    out
}

fn clear_color(state: &PhanteonState) -> Color32F {
    // 0xFF0E1729 (normal) / 0xFF080B12 (bloqueada)
    let (r, g, b): (u8, u8, u8) = if state.session_locked { (0x08, 0x0B, 0x12) } else { (0x0E, 0x17, 0x29) };
    Color32F::new(f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0, 1.0)
}

impl VulkanPresenter {
    fn present(&mut self, state: &PhanteonState) -> Result<(), Box<dyn Error>> {
        if self.frame_pending {
            return Ok(());
        }
        let mut renderer = self.renderer.borrow_mut();
        let elements = scene_elements(&mut renderer, state);
        let result = self
            .compositor
            .render_frame(&mut *renderer, &elements, clear_color(state), FrameFlags::DEFAULT)
            .map_err(|e| format!("render_frame: {e:?}"))?;
        if !result.is_empty {
            self.compositor.queue_frame(()).map_err(|e| format!("queue_frame: {e:?}"))?;
            self.frame_pending = true;
            self.frames_queued += 1;
            if self.frames_queued <= 3 || self.frames_queued % 600 == 0 {
                log::info!(
                    "[PhanteonWM/Vulkan] fotograma {} enviado a la pantalla ({} elementos)",
                    self.frames_queued,
                    elements.len()
                );
            }
        }
        Ok(())
    }

    fn vblank(&mut self) {
        match self.compositor.frame_submitted() {
            Ok(_) => self.frame_pending = false,
            Err(err) => {
                log::warn!("[PhanteonWM/Vulkan] frame_submitted: {err:?}");
                self.frame_pending = false;
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Presentador software (respaldo)
// ---------------------------------------------------------------------------------------------

struct DumbSlot {
    buffer: RawDumbBuffer,
    fb: framebuffer::Handle,
}

struct SoftPresenter {
    surface: DrmSurface,
    drm_fd: DrmDeviceFd,
    mode: Mode,
    slots: [DumbSlot; 2],
    front: usize,
    needs_modeset: bool,
}

impl Drop for SoftPresenter {
    fn drop(&mut self) {
        for slot in &self.slots {
            let _ = self.drm_fd.destroy_framebuffer(slot.fb);
            let _ = self.drm_fd.destroy_dumb_buffer(slot.buffer);
        }
    }
}

fn create_dumb_slot(drm_fd: &DrmDeviceFd, w: u32, h: u32) -> Result<DumbSlot, Box<dyn Error>> {
    let buffer = drm_fd.create_dumb_buffer((w, h), Fourcc::Xrgb8888, 32)?;
    let fb = ControlDevice::add_framebuffer(drm_fd, &buffer, 24, 32)?;
    Ok(DumbSlot { buffer, fb })
}

fn make_soft_presenter(
    drm_device: &mut DrmDevice,
    drm_fd: &DrmDeviceFd,
    crtc_handle: crtc::Handle,
    mode: Mode,
    connectors: &[connector::Handle],
) -> Result<SoftPresenter, Box<dyn Error>> {
    let (w, h) = (u32::from(mode.size().0), u32::from(mode.size().1));
    let surface = drm_device.create_surface(crtc_handle, mode, connectors)?;
    let slot0 = create_dumb_slot(drm_fd, w, h)?;
    let slot1 = create_dumb_slot(drm_fd, w, h)?;
    Ok(SoftPresenter { surface, drm_fd: drm_fd.clone(), mode, slots: [slot0, slot1], front: 0, needs_modeset: true })
}

// ---------------------------------------------------------------------------------------------
// Arranque
// ---------------------------------------------------------------------------------------------

enum Presenter {
    Vulkan(Box<VulkanPresenter>),
    Software(Box<SoftPresenter>),
}

/// Ejecuta PhanteonWM directamente sobre DRM/KMS con `libseat` y `libinput`.
pub fn run_drm(config: CompositorConfig) -> Result<(), Box<dyn Error>> {
    let (mut session, notifier) = LibSeatSession::new()?;
    let seat_name = session.seat();

    let mut event_loop: EventLoop<'static, PhanteonState> = EventLoop::try_new()?;
    let mut display: Display<PhanteonState> = Display::new()?;

    let gpu_path = discover_drm_card(&seat_name)?;
    log::info!("[PhanteonWM/DRM] Abriendo dispositivo KMS: {}", gpu_path.display());

    let raw_fd: OwnedFd = session.open(
        &gpu_path,
        OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
    )?;
    let drm_fd = DrmDeviceFd::new(DeviceFd::from(raw_fd));
    let (mut drm_device, drm_notifier) = DrmDevice::new(drm_fd.clone(), false)?;

    let (crtc_handle, mode, connectors) = select_connected_output(&drm_device)?;
    let phys_size = Size::from((i32::from(mode.size().0), i32::from(mode.size().1)));

    let mut state = PhanteonState::new(display.handle(), event_loop.handle(), config.clone(), phys_size);

    // Elegir presentador: Vulkan salvo que se fuerce software o falle el arranque
    let forced_soft = std::env::var("PHANTEON_RENDERER").is_ok_and(|v| v.eq_ignore_ascii_case("software"));
    let mut presenter = if forced_soft {
        log::info!("[PhanteonWM/DRM] PHANTEON_RENDERER=software: render por CPU");
        Presenter::Software(Box::new(make_soft_presenter(
            &mut drm_device,
            &drm_fd,
            crtc_handle,
            mode,
            &connectors,
        )?))
    } else {
        match try_vulkan_presenter(&mut drm_device, &drm_fd, &state, crtc_handle, mode, &connectors) {
            Ok(vk) => {
                log::info!("[PhanteonWM/DRM] Render: Vulkan (smithay-renderer-vulkan + DrmCompositor)");
                Presenter::Vulkan(Box::new(vk))
            }
            Err(err) => {
                log::error!("[PhanteonWM/DRM] Vulkan no disponible ({err}); uso render por CPU");
                Presenter::Software(Box::new(make_soft_presenter(
                    &mut drm_device,
                    &drm_fd,
                    crtc_handle,
                    mode,
                    &connectors,
                )?))
            }
        }
    };

    // linux-dmabuf solo si hay renderer GPU; con el respaldo por CPU los clientes usan wl_shm
    if let Presenter::Vulkan(vk) = &presenter {
        let formats: Vec<_> = vk.renderer.borrow().dmabuf_formats().iter().copied().collect();
        let renderer = vk.renderer.clone();
        let importer: Rc<dyn Fn(&Dmabuf) -> bool> =
            Rc::new(move |dmabuf| renderer.borrow_mut().import_dmabuf(dmabuf, None).is_ok());
        match state.enable_dmabuf(vk.main_device, formats, importer) {
            Ok(()) => log::info!("[PhanteonWM/DRM] linux-dmabuf anunciado (v4, render node {})", vk.main_device),
            Err(err) => log::warn!("[PhanteonWM/DRM] sin linux-dmabuf: {err}"),
        }
    }

    let socket_name = setup_wayland_sources(&event_loop, &mut display, config.socket_name.as_deref())?;
    state.wayland_socket_name = Some(socket_name.clone());

    // Configurar libinput sobre la sesión libseat
    let mut libinput_ctx = Libinput::new_with_udev(LibinputSessionInterface::from(session.clone()));
    libinput_ctx
        .udev_assign_seat(&seat_name)
        .map_err(|()| "Error asignando seat a libinput")?;
    let libinput_backend = LibinputInputBackend::new(libinput_ctx.clone());

    let mut pointer_pos = Point::from((f64::from(phys_size.w) / 2.0, f64::from(phys_size.h) / 2.0));
    event_loop.handle().insert_source(libinput_backend, move |event, _, state| {
        handle_input_event(state, event, &mut pointer_pos);
    })?;

    // Eventos de sesión y de vblank llegan por callbacks; el bucle principal los consume por banderas
    let session_active = Rc::new(Cell::new(true));
    let session_changed = Rc::new(Cell::new(false));
    let vblank = Rc::new(Cell::new(false));

    let mut libinput_for_session = libinput_ctx;
    {
        let (active, changed) = (session_active.clone(), session_changed.clone());
        event_loop.handle().insert_source(notifier, move |event, _, _state| match event {
            SessionEvent::PauseSession => {
                libinput_for_session.suspend();
                active.set(false);
                changed.set(true);
            }
            SessionEvent::ActivateSession => {
                let _ = libinput_for_session.resume();
                active.set(true);
                changed.set(true);
            }
        })?;
    }

    {
        let vblank = vblank.clone();
        event_loop.handle().insert_source(drm_notifier, move |event, _, _state| match event {
            DrmEvent::VBlank(_) => vblank.set(true),
            DrmEvent::Error(err) => log::warn!("[PhanteonWM/DRM] error de DRM: {err}"),
        })?;
    }

    log::info!(
        "[PhanteonWM/DRM] Listo ({}x{} @ {}Hz) en WAYLAND_DISPLAY={}",
        phys_size.w,
        phys_size.h,
        mode.vrefresh(),
        socket_name
    );
    crate::backend::spawn_autostart(&config.autostart, &socket_name);
    crate::backend::schedule_exit(&event_loop.handle(), config.exit_after);

    while state.running {
        if session_changed.replace(false) {
            if session_active.get() {
                if let Err(err) = drm_device.activate(false) {
                    log::warn!("[PhanteonWM/DRM] no se pudo reactivar el dispositivo: {err}");
                }
                match &mut presenter {
                    Presenter::Vulkan(vk) => {
                        vk.compositor.reset_buffers();
                        vk.frame_pending = false;
                    }
                    Presenter::Software(sw) => sw.needs_modeset = true,
                }
            } else {
                drm_device.pause();
            }
        }

        if session_active.get() {
            match &mut presenter {
                Presenter::Vulkan(vk) => {
                    if vblank.replace(false) {
                        vk.vblank();
                    }
                    if let Err(err) = vk.present(&state) {
                        log::error!("[PhanteonWM/Vulkan] {err}");
                        vk.compositor.reset_buffers();
                        vk.frame_pending = false;
                    }
                }
                Presenter::Software(sw) => {
                    vblank.set(false);
                    present_software_drm(sw, &state)?;
                }
            }
            state.send_frame_callbacks();
        }

        display.dispatch_clients(&mut state)?;
        display.flush_clients()?;
        event_loop.dispatch(Some(Duration::from_millis(16)), &mut state)?;
    }

    Ok(())
}

fn discover_drm_card(seat_name: &str) -> Result<PathBuf, Box<dyn Error>> {
    if let Ok(Some(path)) = primary_gpu(seat_name) {
        return Ok(path);
    }
    if let Ok(udev) = UdevBackend::new(seat_name) {
        if let Some((_, path)) = udev.device_list().next() {
            return Ok(path.to_path_buf());
        }
    }
    let fallback = PathBuf::from("/dev/dri/card0");
    if fallback.exists() {
        return Ok(fallback);
    }
    Err("No se encontró ningún dispositivo DRM (/dev/dri/card*)".into())
}

fn select_connected_output(
    drm: &DrmDevice,
) -> Result<(crtc::Handle, Mode, Vec<connector::Handle>), Box<dyn Error>> {
    let res = drm.resource_handles()?;
    for &conn_handle in res.connectors() {
        let info = drm.get_connector(conn_handle, false)?;
        if info.state() != connector::State::Connected || info.modes().is_empty() {
            continue;
        }
        let mode = info
            .modes()
            .iter()
            .find(|m| {
                m.mode_type()
                    .contains(smithay::reexports::drm::control::ModeTypeFlags::PREFERRED)
            })
            .copied()
            .unwrap_or(info.modes()[0]);

        for &enc_handle in info.encoders() {
            if let Ok(enc) = drm.get_encoder(enc_handle) {
                let possible = res.filter_crtcs(enc.possible_crtcs());
                if let Some(&crtc_handle) = possible.first() {
                    return Ok((crtc_handle, mode, vec![conn_handle]));
                }
            }
        }
    }
    Err("No se encontró ningún conector DRM conectado con modo válido".into())
}

// ---------------------------------------------------------------------------------------------
// Composición por CPU (respaldo)
// ---------------------------------------------------------------------------------------------

fn present_software_drm(target: &mut SoftPresenter, state: &PhanteonState) -> Result<(), Box<dyn Error>> {
    let back = 1 - target.front;
    let width = target.mode.size().0 as usize;
    let height = target.mode.size().1 as usize;
    let pitch = target.slots[back].buffer.pitch() as usize;
    let fb_handle = target.slots[back].fb;

    {
        let mut mapping = target.drm_fd.map_dumb_buffer(&mut target.slots[back].buffer)?;
        let dst = mapping.as_mut();

        let clear_pixel: u32 = if state.session_locked { 0xFF08_0B12 } else { 0xFF0E_1729 };
        fill_xrgb8888(dst, width, height, pitch, clear_pixel);

        compose_scene_software(dst, width, height, pitch, state);
    }

    let primary_plane = target.surface.planes().primary.first().ok_or("Sin plano primario DRM")?;

    let src_rect = Rectangle::from_size(Size::from((width as f64, height as f64)));
    let dst_rect = Rectangle::from_size(Size::from((width as i32, height as i32)));

    let planes = [PlaneState {
        handle: primary_plane.handle,
        config: Some(PlaneConfig {
            src: src_rect,
            dst: dst_rect,
            transform: Transform::Normal,
            alpha: 1.0,
            damage_clips: None,
            fb: fb_handle,
            fence: None,
        }),
    }];

    if target.needs_modeset {
        target.surface.commit(planes, false)?;
        target.needs_modeset = false;
    } else {
        target.surface.page_flip(planes, false)?;
    }

    target.front = back;
    Ok(())
}

fn fill_xrgb8888(dst: &mut [u8], width: usize, height: usize, pitch: usize, argb: u32) {
    let bytes = argb.to_le_bytes();
    for y in 0..height {
        let row_off = y * pitch;
        if row_off + width * 4 > dst.len() {
            break;
        }
        for x in 0..width {
            let p = row_off + x * 4;
            dst[p..p + 4].copy_from_slice(&bytes);
        }
    }
}

fn compose_scene_software(dst: &mut [u8], fb_w: usize, fb_h: usize, fb_pitch: usize, state: &PhanteonState) {
    if state.session_locked {
        if let Some(lock_surf) = &state.lock_surface {
            blit_wl_surface_shm(dst, fb_w, fb_h, fb_pitch, lock_surf.wl_surface(), 0, 0);
        }
        return;
    }

    let map = layer_map_for_output(&state.output);
    for layer in map.layers_on(Layer::Background).chain(map.layers_on(Layer::Bottom)) {
        if let Some(geom) = map.layer_geometry(layer) {
            blit_wl_surface_shm(dst, fb_w, fb_h, fb_pitch, layer.wl_surface(), geom.loc.x, geom.loc.y);
        }
    }

    if !state.home_mode {
        for win in state.space.elements() {
            let loc = state.space.element_location(win).unwrap_or_default();
            if let Some(wl) = win.wl_surface() {
                blit_wl_surface_shm(dst, fb_w, fb_h, fb_pitch, wl.as_ref(), loc.x, loc.y);
            }
        }
    }

    for layer in map.layers_on(Layer::Top).chain(map.layers_on(Layer::Overlay)) {
        if let Some(geom) = map.layer_geometry(layer) {
            blit_wl_surface_shm(dst, fb_w, fb_h, fb_pitch, layer.wl_surface(), geom.loc.x, geom.loc.y);
        }
    }
}

fn blit_wl_surface_shm(
    dst: &mut [u8],
    fb_w: usize,
    fb_h: usize,
    fb_pitch: usize,
    surface: &WlSurface,
    dst_x: i32,
    dst_y: i32,
) {
    with_states(surface, |states| {
        let mut attrs = states.cached_state.get::<SurfaceAttributes>();
        let Some(BufferAssignment::NewBuffer(ref wl_buf)) = attrs.current().buffer else {
            return;
        };

        let _ = shm::with_buffer_contents(wl_buf, |ptr, len, data| {
            let src_slice = unsafe { std::slice::from_raw_parts(ptr, len) };
            let src_w = data.width.max(0) as usize;
            let src_h = data.height.max(0) as usize;
            let src_stride = data.stride.max(0) as usize;
            let src_off = data.offset.max(0) as usize;

            for sy in 0..src_h {
                let dy = dst_y + sy as i32;
                if dy < 0 || dy as usize >= fb_h {
                    continue;
                }
                let s_row = src_off + sy * src_stride;
                let d_row = (dy as usize) * fb_pitch;
                for sx in 0..src_w {
                    let dx = dst_x + sx as i32;
                    if dx < 0 || dx as usize >= fb_w {
                        continue;
                    }
                    let sp = s_row + sx * 4;
                    let dp = d_row + (dx as usize) * 4;
                    if sp + 4 > src_slice.len() || dp + 4 > dst.len() {
                        break;
                    }
                    let a = src_slice[sp + 3] as u16;
                    if a == 0 {
                        continue;
                    }
                    if a == 255 {
                        dst[dp..dp + 4].copy_from_slice(&src_slice[sp..sp + 4]);
                    } else {
                        let inv = 255 - a;
                        for c in 0..3 {
                            let blended = (src_slice[sp + c] as u16 * a + dst[dp + c] as u16 * inv) / 255;
                            dst[dp + c] = blended as u8;
                        }
                        dst[dp + 3] = 0xFF;
                    }
                }
            }
        });
    });
}
