// SPDX-License-Identifier: GPL-3.0-or-later

//! Prueba de integración: compositor PhanteonWM sin pantalla + cliente Wayland real.
//!
//! El servidor corre en el hilo principal (su estado no es `Send`) y el cliente en un hilo
//! aparte, conectados por un `UnixStream::pair()`. No necesita DRM, GPU ni seat.

use std::fs::File;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use phanteonwm::gestures::TouchGestureAction;
use phanteonwm::state::{CompositorConfig, PhanteonState};
use smithay::reexports::{calloop::EventLoop, wayland_server::Display};
use smithay::utils::Size;
use wayland_client::{
    Connection, Dispatch, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_compositor::WlCompositor,
        wl_registry::WlRegistry,
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel},
    xdg_wm_base::{self, XdgWmBase},
};

const OUT_W: i32 = 720;
const OUT_H: i32 = 1440;

/// Lo que el cliente observó, enviado al hilo del servidor para las aserciones.
#[derive(Debug, Default, Clone)]
struct Observed {
    configure_size: (i32, i32),
    maximized: bool,
    activated: bool,
    got_close: bool,
    pings_answered: u32,
}

#[derive(Default)]
struct App {
    obs: Observed,
}

impl Dispatch<WlRegistry, GlobalListContents> for App {
    fn event(_: &mut Self, _: &WlRegistry, _: <WlRegistry as wayland_client::Proxy>::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
macro_rules! noop {
    ($($iface:ty),*) => {$(
        impl Dispatch<$iface, ()> for App {
            fn event(_: &mut Self, _: &$iface, _: <$iface as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
noop!(WlCompositor, WlShm, WlShmPool, WlBuffer, WlSurface);

impl Dispatch<XdgWmBase, ()> for App {
    fn event(app: &mut Self, base: &XdgWmBase, event: xdg_wm_base::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
            app.obs.pings_answered += 1;
        }
    }
}
impl Dispatch<XdgSurface, ()> for App {
    fn event(_: &mut Self, surf: &XdgSurface, event: xdg_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_surface::Event::Configure { serial } = event {
            surf.ack_configure(serial);
        }
    }
}
impl Dispatch<XdgToplevel, ()> for App {
    fn event(app: &mut Self, _: &XdgToplevel, event: xdg_toplevel::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            xdg_toplevel::Event::Configure { width, height, states } => {
                app.obs.configure_size = (width, height);
                let states: Vec<u32> = states
                    .chunks_exact(4)
                    .map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
                    .collect();
                app.obs.maximized = states.contains(&(xdg_toplevel::State::Maximized as u32));
                app.obs.activated = states.contains(&(xdg_toplevel::State::Activated as u32));
            }
            xdg_toplevel::Event::Close => app.obs.got_close = true,
            _ => {}
        }
    }
}

/// Mensajes del hilo cliente al servidor.
enum Msg {
    /// El cliente ya mapeó su ventana (configure recibido + buffer comprometido).
    Mapped(Observed),
    /// Estado tras pedir un ping/espera adicional.
    Final(Observed),
}

fn client_thread(stream: UnixStream, to_server: mpsc::Sender<Msg>, go_on: mpsc::Receiver<()>) {
    let conn = Connection::from_socket(stream).expect("conexión cliente");
    let (globals, mut queue) = registry_queue_init::<App>(&conn).expect("registry");
    let qh = queue.handle();
    let mut app = App::default();

    let compositor: WlCompositor = globals.bind(&qh, 1..=6, ()).expect("wl_compositor");
    let shm: WlShm = globals.bind(&qh, 1..=1, ()).expect("wl_shm");
    let wm_base: XdgWmBase = globals.bind(&qh, 1..=6, ()).expect("xdg_wm_base");

    let surface = compositor.create_surface(&qh, ());
    let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg_surface.get_toplevel(&qh, ());
    toplevel.set_app_id("org.cosmic.test".into());
    surface.commit();
    queue.roundtrip(&mut app).expect("roundtrip 1");
    queue.roundtrip(&mut app).expect("roundtrip 2");

    // Buffer SHM del tamaño que pidió el compositor
    let (w, h) = app.obs.configure_size;
    let (w, h) = (if w > 0 { w } else { OUT_W }, if h > 0 { h } else { OUT_H });
    let stride = w * 4;
    let size = (stride * h) as u64;
    let path = std::env::temp_dir().join(format!("pwm-test-{}.shm", std::process::id()));
    let file = File::options().read(true).write(true).create(true).truncate(true).open(&path).expect("shm file");
    file.set_len(size).expect("set_len");
    let _ = std::fs::remove_file(&path);
    let pool = shm.create_pool(file.as_fd(), size as i32, &qh, ());
    let buffer = pool.create_buffer(0, w, h, stride, wl_shm::Format::Xrgb8888, &qh, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    queue.roundtrip(&mut app).expect("roundtrip 3");

    to_server.send(Msg::Mapped(app.obs.clone())).unwrap();

    // Sigue atendiendo eventos (pings, close) hasta que el servidor diga basta.
    while go_on.recv_timeout(Duration::from_millis(20)).is_err() {
        let _ = queue.roundtrip(&mut app);
    }
    to_server.send(Msg::Final(app.obs.clone())).unwrap();
}

fn pump(display: &mut Display<PhanteonState>, event_loop: &mut EventLoop<'static, PhanteonState>, state: &mut PhanteonState) {
    event_loop.dispatch(Some(Duration::from_millis(2)), state).expect("dispatch");
    display.dispatch_clients(state).expect("dispatch_clients");
    display.flush_clients().expect("flush");
}

fn wait_for<T>(
    rx: &mpsc::Receiver<T>,
    display: &mut Display<PhanteonState>,
    event_loop: &mut EventLoop<'static, PhanteonState>,
    state: &mut PhanteonState,
) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        pump(display, event_loop, state);
        if let Ok(v) = rx.try_recv() {
            return v;
        }
        assert!(Instant::now() < deadline, "timeout esperando al cliente");
    }
}

#[test]
fn mobile_toplevel_is_maximized_focused_and_home_gesture_works() {
    let mut event_loop: EventLoop<'static, PhanteonState> = EventLoop::try_new().unwrap();
    let mut display: Display<PhanteonState> = Display::new().unwrap();
    let mut config = CompositorConfig::default();
    config.mobile_layout = true;
    let mut state = PhanteonState::new(display.handle(), event_loop.handle(), config, Size::from((OUT_W, OUT_H)));

    let (server_end, client_end) = UnixStream::pair().unwrap();
    state.accept_client(server_end, None);

    let (tx, rx) = mpsc::channel();
    let (go_tx, go_rx) = mpsc::channel();
    let handle = std::thread::spawn(move || client_thread(client_end, tx, go_rx));

    // 1. La ventana se mapea
    let Msg::Mapped(obs) = wait_for(&rx, &mut display, &mut event_loop, &mut state) else {
        panic!("se esperaba Mapped");
    };
    assert_eq!(obs.configure_size, (OUT_W, OUT_H), "modo móvil: tamaño = área usable");
    assert!(obs.maximized, "modo móvil: estado Maximized");
    assert!(obs.activated, "el toplevel nuevo debe llegar Activated");

    pump(&mut display, &mut event_loop, &mut state);
    assert_eq!(state.space.elements().count(), 1);
    assert!(!state.home_mode, "con una app en primer plano no estamos en home");
    assert_eq!(state.active_app_id.as_deref(), Some("org.cosmic.test"));

    // 2. Con la app en primer plano, el watchdog la sondea y el cliente contesta
    state.maintenance_tick();
    for _ in 0..20 {
        pump(&mut display, &mut event_loop, &mut state);
    }

    // 3. Gesto Home: vuelve a CreationDE y la app pasa a segundo plano (congelada)
    state.handle_gesture_action(TouchGestureAction::GoHome);
    assert!(state.home_mode);
    assert_eq!(state.active_app_id, None);

    // 4. Gesto Atrás desde home no debe cerrar nada
    state.handle_gesture_action(TouchGestureAction::NavigateBack);

    // 5. Una app congelada no se sondea ni se reinicia, por mucho tiempo que pase
    let far = Instant::now() + Duration::from_secs(600);
    assert!(state.watchdog.tick(far).is_empty(), "app congelada: nunca 'sin respuesta'");
    assert!(state.watchdog.tick(far + Duration::from_secs(600)).is_empty());
    for _ in 0..20 {
        pump(&mut display, &mut event_loop, &mut state);
    }

    go_tx.send(()).unwrap();
    let Msg::Final(obs) = wait_for(&rx, &mut display, &mut event_loop, &mut state) else {
        panic!("se esperaba Final");
    };
    assert_eq!(obs.pings_answered, 1, "un ping en primer plano y ninguno estando congelada");
    assert!(!obs.got_close, "NavigateBack en home no debe cerrar la app");
    handle.join().unwrap();
}

/// Conecta un cliente y devuelve la versión del global `zwp_linux_dmabuf_v1` que ve (si existe).
fn dmabuf_global_version(enable: bool) -> Option<u32> {
    use smithay::backend::allocator::{Format, Fourcc, Modifier};
    use std::rc::Rc;

    let mut event_loop: EventLoop<'static, PhanteonState> = EventLoop::try_new().unwrap();
    let mut display: Display<PhanteonState> = Display::new().unwrap();
    let mut state = PhanteonState::new(
        display.handle(),
        event_loop.handle(),
        CompositorConfig::default(),
        Size::from((OUT_W, OUT_H)),
    );
    if enable {
        let formats = [Format { code: Fourcc::Argb8888, modifier: Modifier::Linear }];
        state
            .enable_dmabuf(0, formats, Rc::new(|_| true))
            .expect("enable_dmabuf");
    }

    let (server_end, client_end) = UnixStream::pair().unwrap();
    state.accept_client(server_end, None);

    let (tx, rx) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        let conn = Connection::from_socket(client_end).expect("conexión cliente");
        let (globals, _queue) = registry_queue_init::<App>(&conn).expect("registry");
        let version = globals.contents().with_list(|list| {
            list.iter()
                .find(|g| g.interface == "zwp_linux_dmabuf_v1")
                .map(|g| g.version)
        });
        tx.send(version).unwrap();
    });
    let version = wait_for(&rx, &mut display, &mut event_loop, &mut state);
    handle.join().unwrap();
    version
}

#[test]
fn dmabuf_global_is_absent_until_a_gpu_renderer_enables_it() {
    assert_eq!(dmabuf_global_version(false), None, "sin renderer GPU no se anuncia linux-dmabuf");
}

#[test]
fn dmabuf_global_is_advertised_with_feedback_when_enabled() {
    let version = dmabuf_global_version(true).expect("linux-dmabuf debe anunciarse");
    assert!(version >= 4, "se necesita v4 (feedback) para que Mesa elija GPU, vimos v{version}");
}
