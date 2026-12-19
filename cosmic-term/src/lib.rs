//! Núcleo del emulador de terminal de CosmicOS.
//!
//! - [`session`]: PTY + parser VT (`alacritty_terminal`) con bucle de lectura propio.
//! - [`apc`]: filtro que separa las secuencias APC (gráficos estilo Kitty) del flujo de texto.
//! - [`kitty`]: análisis mínimo de los comandos gráficos (fase 2: decodificar y pintar).
//! - [`keys`]: teclas → bytes para el shell (independiente de la GUI).
//! - [`palette`]: resolución de colores a RGB.

pub mod apc;
pub mod keys;
pub mod kitty;
pub mod palette;
pub mod session;

pub use session::{Session, SessionEvent, SpawnOptions};
