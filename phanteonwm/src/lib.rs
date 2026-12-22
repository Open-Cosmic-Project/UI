// SPDX-License-Identifier: GPL-3.0-or-later

#![deny(warnings)]

//! PhanteonWM — Compositor Wayland móvil/escritorio de CosmicOS.
//!
//! Módulos principales:
//! - `security`: Aislamiento de clientes vía `wp-security-context-v1` y filtrado de globales.
//! - `watchdog`: Sondeo `xdg_wm_base` ping/pong y control de reinicio/congelación vía `kernel.root`.
//! - `gestures`: Gestos de borde táctiles con prioridad del compositor.
//! - `state` / `handlers` / `input`: Gestión del servidor Wayland y entrada multi-dispositivo.
//! - `backend`: Rutas de renderizado DRM/KMS (Vulkan/GLES/DumbBuffer), Winit y Headless.

pub mod backend;
pub mod gestures;
pub mod handlers;
pub mod input;
pub mod security;
pub mod shell_ipc;
pub mod state;
pub mod watchdog;
