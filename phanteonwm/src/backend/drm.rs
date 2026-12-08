// SPDX-License-Identifier: GPL-3.0-or-later

//! Backend nativo DRM/KMS + libseat + libinput + udev para dispositivos ARM64/RISC-V y QEMU.
//!
//! Cumple `Docs/CosmicOS-spec.md` §5.4, §9.2 y §9.3:
//! - Adquiere control maestro KMS mediante `libseat` (heredando pantalla desde `cosmic-splash`).
//! - Usa únicamente `/dev/dri/card*` dentro del compositor (las apps solo acceden a render nodes).
//! - Ofrece renderizado software directo sobre `DumbBuffer` cuando Mesa/GBM aún no está
//!   presente (como en QEMU o etapas tempranas), dibujando buffers `wl_shm` con alfa.

use std::error::Error;
use std::os::unix::io::OwnedFd;
use std::path::PathBuf;
use std::time::Duration;

use smithay::{
    backend::{
        allocator::Fourcc,
        drm::{
            DrmDevice, DrmDeviceFd, DrmEvent, DrmSurface, PlaneConfig, PlaneState,
        },
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        session::{Event as SessionEvent, Session, libseat::LibSeatSession},
        udev::{UdevBackend, primary_gpu},
    },
    desktop::layer_map_for_output,
    reexports::{
        calloop::EventLoop,
        drm::{
            buffer::Buffer as DrmBufferTrait,
            control::{Device as ControlDevice, Mode, connector, crtc, dumbbuffer::DumbBuffer as RawDumbBuffer, framebuffer},
        },
        input::Libinput,
        rustix::fs::OFlags,
        wayland_server::{Display, protocol::wl_surface::WlSurface},
    },
    utils::{DeviceFd, Point, Rectangle, Size, Transform},
    wayland::{
        compositor::{BufferAssignment, SurfaceAttributes, with_states},
        seat::WaylandFocus,
        shell::wlr_layer::Layer,
        shm,
    },
};

use crate::backend::setup_wayland_sources;
use crate::input::handle_input_event;
use crate::state::{CompositorConfig, PhanteonState};

struct DumbSlot {
    buffer: RawDumbBuffer,
    fb: framebuffer::Handle,
}

struct DrmDisplayTarget {
    _drm_device: DrmDevice,
    surface: DrmSurface,
    drm_fd: DrmDeviceFd,
    mode: Mode,
    slots: [DumbSlot; 2],
    front: usize,
    needs_modeset: bool,
}

impl Drop for DrmDisplayTarget {
    fn drop(&mut self) {
        for slot in &self.slots {
            let _ = self.drm_fd.destroy_framebuffer(slot.fb);
            let _ = self.drm_fd.destroy_dumb_buffer(slot.buffer);
        }
    }
}

fn create_dumb_slot(drm_fd: &DrmDeviceFd, w: u32, h: u32) -> Result<DumbSlot, Box<dyn Error>> {
    let buffer = drm_fd.create_dumb_buffer((w, h), Fourcc::Xrgb8888, 32)?;
    let fb = drm_fd.add_framebuffer(&buffer, 24, 32)?;
    Ok(DumbSlot { buffer, fb })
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

    let surface = drm_device.create_surface(crtc_handle, mode, &connectors)?;
    let slot0 = create_dumb_slot(&drm_fd, phys_size.w as u32, phys_size.h as u32)?;
    let slot1 = create_dumb_slot(&drm_fd, phys_size.w as u32, phys_size.h as u32)?;

    let mut drm_target = DrmDisplayTarget {
        _drm_device: drm_device,
        surface,
        drm_fd,
        mode,
        slots: [slot0, slot1],
        front: 0,
        needs_modeset: true,
    };

    let mut state = PhanteonState::new(
        display.handle(),
        event_loop.handle(),
        config.clone(),
        phys_size,
    );

    let socket_name = setup_wayland_sources(
        &event_loop,
        &mut display,
        config.socket_name.as_deref(),
    )?;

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

    let mut libinput_for_session = libinput_ctx;
    event_loop.handle().insert_source(notifier, move |event, _, _state| match event {
        SessionEvent::PauseSession => {
            libinput_for_session.suspend();
        }
        SessionEvent::ActivateSession => {
            let _ = libinput_for_session.resume();
        }
    })?;

    event_loop.handle().insert_source(drm_notifier, |event, _, _state| match event {
        DrmEvent::VBlank(_) | DrmEvent::Error(_) => {}
    })?;

    log::info!(
        "[PhanteonWM/DRM] Listo ({}x{} @ {}Hz) en WAYLAND_DISPLAY={}",
        phys_size.w,
        phys_size.h,
        mode.vrefresh(),
        socket_name
    );

    while state.running {
        present_software_drm(&mut drm_target, &state)?;
        state.send_frame_callbacks();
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

fn present_software_drm(
    target: &mut DrmDisplayTarget,
    state: &PhanteonState,
) -> Result<(), Box<dyn Error>> {
    let back = 1 - target.front;
    let width = target.mode.size().0 as usize;
    let height = target.mode.size().1 as usize;
    let pitch = target.slots[back].buffer.pitch() as usize;
    let fb_handle = target.slots[back].fb;

    {
        let mut mapping = target
            .drm_fd
            .map_dumb_buffer(&mut target.slots[back].buffer)?;
        let dst = mapping.as_mut();

        let clear_pixel: u32 = if state.session_locked {
            0xFF08_0B12
        } else {
            0xFF0E_1729
        };
        fill_xrgb8888(dst, width, height, pitch, clear_pixel);

        compose_scene_software(dst, width, height, pitch, state);
    }

    let primary_plane = target
        .surface
        .planes()
        .primary
        .first()
        .ok_or("Sin plano primario DRM")?;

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

fn compose_scene_software(
    dst: &mut [u8],
    fb_w: usize,
    fb_h: usize,
    fb_pitch: usize,
    state: &PhanteonState,
) {
    if state.session_locked {
        if let Some(lock_surf) = &state.lock_surface {
            blit_wl_surface_shm(dst, fb_w, fb_h, fb_pitch, lock_surf.wl_surface(), 0, 0);
        }
        return;
    }

    let map = layer_map_for_output(&state.output);
    for layer in map
        .layers_on(Layer::Background)
        .chain(map.layers_on(Layer::Bottom))
    {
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
                            let blended =
                                (src_slice[sp + c] as u16 * a + dst[dp + c] as u16 * inv) / 255;
                            dst[dp + c] = blended as u8;
                        }
                        dst[dp + 3] = 0xFF;
                    }
                }
            }
        });
    });
}
