// SPDX-License-Identifier: GPL-3.0-or-later

//! Supervisión de ventanas mediante `xdg_wm_base` ping/pong y comunicación IPC
//! con `kernel.root` (`Docs/CosmicOS-spec.md` §3.1 y §9.2).
//!
//! - PhanteonWM envía periódicamente `xdg_wm_base::ping` a las apps mapeadas.
//! - Si una app no responde con `pong` dentro del umbral configurado, se solicita
//!   a `kernel.root` su reinicio mediante `IpcMessage::ServiceControl`.
//! - También permite congelar/descongelar apps en segundo plano (cgroup freezer).

use std::collections::HashMap;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cosmic_core::ipc::{IpcMessage, ServiceOperation};
use smithay::{
    utils::{SERIAL_COUNTER, Serial},
    wayland::shell::xdg::ShellClient,
};

/// Ruta estándar del socket de control de `kernel.root` (`core/kernel.root`).
pub const DEFAULT_KERNEL_ROOT_SOCK: &str = "/run/cosmic/kernel.root.sock";

/// Intervalo entre sondeos `ping` a clientes gráficos activos.
pub const PING_INTERVAL: Duration = Duration::from_secs(3);

/// Tiempo máximo sin respuesta `pong` antes de declarar bloqueada una ventana.
pub const UNRESPONSIVE_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug)]
struct WatchedClient {
    shell: ShellClient,
    app_id: String,
    pending_since: Option<Instant>,
    pending_serial: Option<Serial>,
    restart_requested: bool,
    /// App congelada (segundo plano): no puede contestar `pong`, así que no se supervisa.
    frozen: bool,
}

/// Supervisor de capacidad de respuesta de clientes Wayland y ciclo de vida en segundo plano.
#[derive(Debug)]
pub struct WindowWatchdog {
    clients: Vec<WatchedClient>,
    serial_to_idx: HashMap<u32, usize>,
    kernel_root_socket: PathBuf,
    timeout: Duration,
}

impl Default for WindowWatchdog {
    fn default() -> Self {
        Self::new(PathBuf::from(DEFAULT_KERNEL_ROOT_SOCK), UNRESPONSIVE_TIMEOUT)
    }
}

impl WindowWatchdog {
    pub fn new(kernel_root_socket: PathBuf, timeout: Duration) -> Self {
        Self {
            clients: Vec::new(),
            serial_to_idx: HashMap::new(),
            kernel_root_socket,
            timeout,
        }
    }

    /// Registra un nuevo cliente `xdg_wm_base` para supervisión ping/pong.
    pub fn register_client(&mut self, shell: ShellClient, app_id: String) {
        self.clients.push(WatchedClient {
            shell,
            app_id,
            pending_since: None,
            pending_serial: None,
            restart_requested: false,
            frozen: false,
        });
    }

    /// Actualiza el `app_id` conocido de un cliente si estaba pendiente de resolverse.
    pub fn update_app_id(&mut self, shell: &ShellClient, app_id: &str) {
        if app_id.is_empty() {
            return;
        }
        for entry in &mut self.clients {
            if entry.shell == *shell && entry.app_id.starts_with("unknown-") {
                entry.app_id = app_id.to_string();
            }
        }
    }

    /// Registra el `pong` recibido desde `XdgShellHandler::client_pong`.
    pub fn record_pong(&mut self, shell: &ShellClient) {
        for entry in &mut self.clients {
            if entry.shell == *shell {
                if let Some(serial) = entry.pending_serial.take() {
                    self.serial_to_idx.remove(&u32::from(serial));
                }
                entry.pending_since = None;
                entry.restart_requested = false;
            }
        }
    }

    /// Ejecuta un ciclo de supervisión: purga clientes muertos, detecta timeouts y envía nuevos pings.
    ///
    /// Devuelve la lista de `app_id` que superaron el umbral sin responder.
    pub fn tick(&mut self, now: Instant) -> Vec<String> {
        self.clients.retain(|c| c.shell.alive());
        self.serial_to_idx.clear();
        for (idx, c) in self.clients.iter().enumerate() {
            if let Some(serial) = c.pending_serial {
                self.serial_to_idx.insert(u32::from(serial), idx);
            }
        }

        let mut unresponsive = Vec::new();

        for idx in 0..self.clients.len() {
            // Una app congelada no responde por diseño: ni se sondea ni se reinicia.
            if self.clients[idx].frozen {
                continue;
            }
            let timed_out = {
                let entry = &self.clients[idx];
                matches!(entry.pending_since, Some(since) if now.duration_since(since) >= self.timeout)
                    && !entry.restart_requested
            };

            if timed_out {
                let app_id = self.clients[idx].app_id.clone();
                self.clients[idx].restart_requested = true;
                log::warn!(
                    "[PhanteonWM/Watchdog] Cliente '{}' sin respuesta > {:?}; solicitando reinicio a kernel.root",
                    app_id,
                    self.timeout
                );
                let _ = self.clients[idx].shell.unresponsive();
                Self::send_kernel_root_ipc(
                    &self.kernel_root_socket,
                    &IpcMessage::ServiceControl {
                        service_id: app_id.clone(),
                        operation: ServiceOperation::Restart,
                    },
                );
                unresponsive.push(app_id);
                continue;
            }

            if self.clients[idx].pending_since.is_none() {
                let serial = SERIAL_COUNTER.next_serial();
                if self.clients[idx].shell.send_ping(serial).is_ok() {
                    self.clients[idx].pending_since = Some(now);
                    self.clients[idx].pending_serial = Some(serial);
                    self.serial_to_idx.insert(u32::from(serial), idx);
                }
            }
        }

        unresponsive
    }

    /// Solicita congelar (`Freeze`) o descongelar (`Thaw`) una app al pasar a segundo plano (§9.2).
    pub fn set_app_frozen(&mut self, app_id: &str, frozen: bool) {
        if app_id.is_empty() {
            return;
        }
        for entry in self.clients.iter_mut().filter(|c| c.app_id == app_id) {
            entry.frozen = frozen;
            // Al congelar o descongelar se descarta cualquier ping en vuelo: el plazo empieza de cero.
            entry.pending_since = None;
            if let Some(serial) = entry.pending_serial.take() {
                self.serial_to_idx.remove(&u32::from(serial));
            }
            entry.restart_requested = false;
        }
        let op = if frozen {
            ServiceOperation::Freeze
        } else {
            ServiceOperation::Thaw
        };
        Self::send_kernel_root_ipc(
            &self.kernel_root_socket,
            &IpcMessage::ServiceControl {
                service_id: app_id.to_string(),
                operation: op,
            },
        );
    }

    /// Envía un mensaje JSON lineal a `kernel.root` sin bloquear si el demonio no está activo.
    pub fn send_kernel_root_ipc(socket_path: &Path, msg: &IpcMessage) -> bool {
        if !socket_path.exists() {
            log::debug!(
                "[PhanteonWM/Watchdog] Socket de kernel.root no presente ({}); IPC omitido: {:?}",
                socket_path.display(),
                msg
            );
            return false;
        }

        match UnixStream::connect(socket_path) {
            Ok(mut stream) => {
                let _ = stream.set_write_timeout(Some(Duration::from_millis(150)));
                match serde_json::to_vec(msg) {
                    Ok(mut payload) => {
                        payload.push(b'\n');
                        if let Err(err) = stream.write_all(&payload) {
                            log::warn!("[PhanteonWM/Watchdog] Error escribiendo IPC a kernel.root: {}", err);
                            false
                        } else {
                            true
                        }
                    }
                    Err(err) => {
                        log::error!("[PhanteonWM/Watchdog] Error serializando IpcMessage: {}", err);
                        false
                    }
                }
            }
            Err(err) => {
                log::debug!(
                    "[PhanteonWM/Watchdog] No se pudo conectar a {}: {}",
                    socket_path.display(),
                    err
                );
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::unix::net::UnixListener;

    #[test]
    fn sends_ipc_message_over_unix_socket() {
        let sock_path = std::env::temp_dir().join(format!(
            "phanteon-watchdog-test-{}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&sock_path);

        let listener = UnixListener::bind(&sock_path).expect("bind unix sock");
        let msg = IpcMessage::ServiceControl {
            service_id: "org.cosmic.notes".to_string(),
            operation: ServiceOperation::Freeze,
        };

        let sent = WindowWatchdog::send_kernel_root_ipc(&sock_path, &msg);
        assert!(sent);

        let (mut conn, _) = listener.accept().expect("accept");
        let mut buf = String::new();
        conn.read_to_string(&mut buf).expect("read");
        let decoded: IpcMessage = serde_json::from_str(buf.trim()).expect("deserialize");
        match decoded {
            IpcMessage::ServiceControl {
                service_id,
                operation,
            } => {
                assert_eq!(service_id, "org.cosmic.notes");
                assert_eq!(operation, ServiceOperation::Freeze);
            }
            other => panic!("mensaje inesperado: {:?}", other),
        }

        let _ = std::fs::remove_file(&sock_path);
    }
}
