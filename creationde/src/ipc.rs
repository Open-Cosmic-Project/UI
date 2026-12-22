// SPDX-License-Identifier: GPL-3.0-or-later

//! Cliente IPC hacia PhanteonWM (`$XDG_RUNTIME_DIR/phanteon-shell.sock`).

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Resumen de una ventana gestionada por PhanteonWM.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct WindowSummary {
    pub app_id: String,
    pub title: String,
    pub focused: bool,
}

/// Estado instantáneo devuelto por PhanteonWM.
#[derive(Debug, Clone, Deserialize, Default)]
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

#[derive(Debug, Serialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum ShellCommand<'a> {
    GetState,
    GoHome,
    ToggleNotifications,
    ActivateWindow { app_id: &'a str },
    CloseWindow { app_id: &'a str },
    LaunchApp { program: &'a str, args: &'a [&'a str] },
}

/// Cliente síncrono de baja latencia (timeout corto) para consultar o controlar PhanteonWM.
#[derive(Debug, Clone)]
pub struct PhanteonClient {
    socket_path: PathBuf,
}

impl Default for PhanteonClient {
    fn default() -> Self {
        Self::new(default_socket_path())
    }
}

impl PhanteonClient {
    pub fn new(socket_path: PathBuf) -> Self {
        Self { socket_path }
    }

    pub fn query_state(&self) -> Option<ShellSnapshot> {
        self.send(&ShellCommand::GetState)
    }

    pub fn go_home(&self) -> Option<ShellSnapshot> {
        self.send(&ShellCommand::GoHome)
    }

    pub fn toggle_notifications(&self) -> Option<ShellSnapshot> {
        self.send(&ShellCommand::ToggleNotifications)
    }

    pub fn activate_window(&self, app_id: &str) -> Option<ShellSnapshot> {
        self.send(&ShellCommand::ActivateWindow { app_id })
    }

    pub fn close_window(&self, app_id: &str) -> Option<ShellSnapshot> {
        self.send(&ShellCommand::CloseWindow { app_id })
    }

    pub fn launch_app(&self, program: &str, args: &[&str]) -> Option<ShellSnapshot> {
        self.send(&ShellCommand::LaunchApp { program, args })
    }

    fn send(&self, cmd: &ShellCommand<'_>) -> Option<ShellSnapshot> {
        if !self.socket_path.exists() {
            return None;
        }
        let mut stream = UnixStream::connect(&self.socket_path).ok()?;
        let _ = stream.set_read_timeout(Some(Duration::from_millis(80)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(80)));

        let mut payload = serde_json::to_vec(cmd).ok()?;
        payload.push(b'\n');
        stream.write_all(&payload).ok()?;

        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        serde_json::from_str::<ShellSnapshot>(line.trim()).ok()
    }
}

fn default_socket_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("phanteon-shell.sock");
        }
    }
    PathBuf::from("/tmp/phanteon-shell.sock")
}
