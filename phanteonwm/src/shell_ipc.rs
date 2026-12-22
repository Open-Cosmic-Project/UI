// SPDX-License-Identifier: GPL-3.0-or-later

//! Canal IPC Unix entre PhanteonWM y CreationDE (shell del sistema).
//!
//! Expone en `$XDG_RUNTIME_DIR/phanteon-shell.sock` (modo 0600) un protocolo
//! JSON lineal ligero que permite a CreationDE consultar ventanas abiertas,
//! activar/cerrar apps, lanzar binarios del sistema y reaccionar a gestos de borde.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use smithay::reexports::calloop::{
    Interest, LoopHandle, Mode, PostAction, generic::Generic,
};
use smithay::wayland::seat::WaylandFocus;

use crate::gestures::TouchGestureAction;
use crate::state::PhanteonState;

/// Peticiones que CreationDE puede enviar a PhanteonWM.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum ShellRequest {
    GetState,
    GoHome,
    ToggleNotifications,
    ActivateWindow { app_id: String },
    CloseWindow { app_id: String },
    LaunchApp { program: String, #[serde(default)] args: Vec<String> },
}

/// Información pública de una ventana abierta expuesta a CreationDE.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WindowSummary {
    pub app_id: String,
    pub title: String,
    pub focused: bool,
}

/// Instantánea del estado del compositor devuelta a CreationDE.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShellSnapshot {
    pub ok: bool,
    pub home_mode: bool,
    pub session_locked: bool,
    pub active_app_id: Option<String>,
    pub screen: [i32; 2],
    pub gesture_seq: u64,
    pub last_gesture: Option<String>,
    pub windows: Vec<WindowSummary>,
    pub message: Option<String>,
}

/// Resuelve la ruta del socket de shell para el usuario actual.
pub fn default_shell_socket_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("phanteon-shell.sock");
        }
    }
    PathBuf::from(format!("/tmp/phanteon-shell-{}.sock", std::process::id()))
}

/// Registra el listener del socket IPC de shell dentro de `calloop`.
pub fn register_shell_ipc_source(
    loop_handle: &LoopHandle<'static, PhanteonState>,
    socket_path: &Path,
) -> std::io::Result<PathBuf> {
    if let Some(parent) = socket_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::remove_file(socket_path);

    let listener = UnixListener::bind(socket_path)?;
    listener.set_nonblocking(true)?;
    let _ = fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600));

    let bound_path = socket_path.to_path_buf();
    let source = Generic::new(listener, Interest::READ, Mode::Level);
    loop_handle
        .insert_source(source, |_, listener_ref, state| {
            loop {
                match listener_ref.accept() {
                    Ok((stream, _)) => handle_shell_connection(stream, state),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) => {
                        log::warn!("[PhanteonWM/ShellIPC] Error en accept: {}", e);
                        break;
                    }
                }
            }
            Ok(PostAction::Continue)
        })
        .map_err(|e| std::io::Error::other(e.to_string()))?;

    log::info!(
        "[PhanteonWM/ShellIPC] Escuchando en {}",
        bound_path.display()
    );
    Ok(bound_path)
}

fn handle_shell_connection(mut stream: UnixStream, state: &mut PhanteonState) {
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(200)));
    let Ok(reader_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(reader_stream);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
        return;
    }

    let snapshot = match serde_json::from_str::<ShellRequest>(line.trim()) {
        Ok(req) => process_shell_request(state, req),
        Err(err) => {
            let mut snap = build_snapshot(state);
            snap.ok = false;
            snap.message = Some(format!("petición inválida: {err}"));
            snap
        }
    };

    if let Ok(mut out) = serde_json::to_vec(&snapshot) {
        out.push(b'\n');
        let _ = stream.write_all(&out);
    }
}

/// Procesa una petición IPC y devuelve la instantánea actualizada.
pub fn process_shell_request(state: &mut PhanteonState, req: ShellRequest) -> ShellSnapshot {
    let mut msg = None;
    match req {
        ShellRequest::GetState => {}
        ShellRequest::GoHome => {
            state.handle_gesture_action(TouchGestureAction::GoHome);
        }
        ShellRequest::ToggleNotifications => {
            state.handle_gesture_action(TouchGestureAction::OpenNotifications);
        }
        ShellRequest::ActivateWindow { app_id } => {
            if !state.activate_window_by_id(&app_id) {
                msg = Some(format!("ventana no encontrada: {app_id}"));
            }
        }
        ShellRequest::CloseWindow { app_id } => {
            state.close_window_by_id(&app_id);
        }
        ShellRequest::LaunchApp { program, args } => {
            if let Some(socket) = state.wayland_socket_name.clone() {
                launch_client_process(&program, &args, &socket);
                msg = Some(format!("lanzado {program}"));
            } else {
                msg = Some("socket Wayland no inicializado".to_string());
            }
        }
    }
    let mut snap = build_snapshot(state);
    snap.message = msg;
    snap
}

fn build_snapshot(state: &PhanteonState) -> ShellSnapshot {
    let size = state.output_logical_size();
    let focused_wl = state.keyboard.current_focus();

    let mut windows = Vec::new();
    for win in state.space.elements() {
        let app_id = state
            .window_app_id(win)
            .unwrap_or_else(|| "org.cosmic.app".to_string());
        let title = state.window_title(win).unwrap_or_else(|| app_id.clone());
        let focused = !state.home_mode
            && focused_wl.as_ref().zip(win.wl_surface().as_deref()).is_some_and(|(a, b)| a == b);
        windows.push(WindowSummary {
            app_id,
            title,
            focused,
        });
    }

    ShellSnapshot {
        ok: true,
        home_mode: state.home_mode,
        session_locked: state.session_locked,
        active_app_id: state.active_app_id.clone(),
        screen: [size.w, size.h],
        gesture_seq: state.gesture_seq,
        last_gesture: state.last_gesture.clone(),
        windows,
        message: None,
    }
}

fn launch_client_process(program: &str, args: &[String], wayland_socket: &str) {
    match Command::new(program)
        .args(args)
        .env("WAYLAND_DISPLAY", wayland_socket)
        .env_remove("DISPLAY")
        .spawn()
    {
        Ok(mut child) => {
            let name = program.to_string();
            let pid = child.id();
            log::info!(
                "[PhanteonWM/ShellIPC] Lanzado '{}' (pid {}) en {}",
                name,
                pid,
                wayland_socket
            );
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(err) => {
            log::warn!(
                "[PhanteonWM/ShellIPC] No se pudo lanzar '{}': {}",
                program,
                err
            );
        }
    }
}
