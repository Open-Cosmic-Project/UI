// SPDX-License-Identifier: GPL-3.0-or-later

//! Seguridad por contexto de cliente Wayland (`wp-security-context-v1`).
//!
//! Según `Docs/CosmicOS-spec.md` §9.2:
//! - Cada app sandboxed recibe su propio socket creado vía `wp-security-context-v1`.
//! - Los protocolos privilegiados (overlays `wlr_layer_shell`, bloqueo de sesión
//!   `ext_session_lock_v1`, teclado/IME `input-method-v2` / `virtual-keyboard-v1` y
//!   el propio `wp_security_context_manager_v1`) solo se exponen a componentes del
//!   sistema sin sandbox (CreationDE, cboard, cnotifd, clauncher).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use smithay::{
    reexports::wayland_server::{
        Client,
        backend::{ClientData, ClientId, DisconnectReason},
    },
    wayland::{
        compositor::CompositorClientState,
        security_context::SecurityContext,
    },
};

/// Datos por cliente conectados al servidor Wayland de PhanteonWM.
#[derive(Debug)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
    /// `Some(...)` cuando el cliente entró mediante un socket de `wp-security-context-v1`.
    pub security_context: Option<SecurityContext>,
    pub connected_at: Instant,
    disconnected: AtomicBool,
    last_ping_serial: Mutex<Option<u32>>,
}

impl Default for ClientState {
    fn default() -> Self {
        Self::new(None)
    }
}

impl ClientState {
    /// Crea datos de cliente sin sandbox (privilegiado / sistema) o sandboxed (`Some`).
    pub fn new(security_context: Option<SecurityContext>) -> Self {
        Self {
            compositor_state: CompositorClientState::default(),
            security_context,
            connected_at: Instant::now(),
            disconnected: AtomicBool::new(false),
            last_ping_serial: Mutex::new(None),
        }
    }

    /// Indica si el cliente es privilegiado (no nació de un `SecurityContext`).
    pub fn is_privileged(&self) -> bool {
        self.security_context.is_none()
    }

    /// Identificador de aplicación declarado en el contexto de seguridad, si existe.
    pub fn sandboxed_app_id(&self) -> Option<&str> {
        self.security_context
            .as_ref()
            .and_then(|ctx| ctx.app_id.as_deref())
    }

    pub fn is_disconnected(&self) -> bool {
        self.disconnected.load(Ordering::Relaxed)
    }

    pub fn set_last_ping_serial(&self, serial: Option<u32>) {
        if let Ok(mut guard) = self.last_ping_serial.lock() {
            *guard = serial;
        }
    }

    pub fn last_ping_serial(&self) -> Option<u32> {
        self.last_ping_serial.lock().ok().and_then(|g| *g)
    }
}

impl ClientData for ClientState {
    fn initialized(&self, client_id: ClientId) {
        if let Some(ctx) = &self.security_context {
            log::info!(
                "[PhanteonWM/Security] Cliente sandboxed conectado: id={:?} engine={:?} app_id={:?} instance={:?}",
                client_id,
                ctx.sandbox_engine,
                ctx.app_id,
                ctx.instance_id
            );
        } else {
            log::info!(
                "[PhanteonWM/Security] Cliente de sistema conectado: id={:?}",
                client_id
            );
        }
    }

    fn disconnected(&self, client_id: ClientId, reason: DisconnectReason) {
        self.disconnected.store(true, Ordering::Relaxed);
        log::info!(
            "[PhanteonWM/Security] Cliente desconectado: id={:?} razón={:?}",
            client_id,
            reason
        );
    }
}

/// Filtro para globales privilegiados de Wayland (`can_view`).
///
/// Devuelve `true` únicamente para clientes del sistema que no fueron creados a través
/// de un `wp-security-context-v1`.
pub fn is_client_privileged(client: &Client) -> bool {
    client
        .get_data::<ClientState>()
        .map(ClientState::is_privileged)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;
    use smithay::reexports::wayland_server::Display;

    #[test]
    fn client_state_distinguishes_privileged_from_sandboxed() {
        let mut display: Display<()> = Display::new().expect("display");
        let mut dh = display.handle();

        // 1. Cliente de sistema (sin SecurityContext)
        let (priv_server, _priv_client) = UnixStream::pair().expect("unix pair");
        let priv_handle = dh
            .insert_client(priv_server, Arc::new(ClientState::new(None)))
            .expect("insert privileged");
        assert!(is_client_privileged(&priv_handle));

        // 2. Cliente sandboxed (con SecurityContext simulado)
        let ctx = SecurityContext {
            sandbox_engine: Some("clauncher".to_string()),
            app_id: Some("org.cosmic.browser".to_string()),
            instance_id: Some("1".to_string()),
            creator_client_id: priv_handle.id(),
        };
        let (sand_server, _sand_client) = UnixStream::pair().expect("unix pair");
        let sand_handle = dh
            .insert_client(sand_server, Arc::new(ClientState::new(Some(ctx))))
            .expect("insert sandboxed");
        assert!(!is_client_privileged(&sand_handle));
        assert_eq!(
            sand_handle
                .get_data::<ClientState>()
                .and_then(|s| s.sandboxed_app_id().map(str::to_string)),
            Some("org.cosmic.browser".to_string())
        );

        let _ = &mut display;
    }
}
