// SPDX-License-Identifier: GPL-3.0-or-later

#![deny(warnings)]

use std::env;
use std::process::exit;

use phanteonwm::backend::{self, BackendKind};
use phanteonwm::state::CompositorConfig;
use smithay::utils::Transform;

fn main() {
    let mut config = CompositorConfig::default();
    let mut backend = BackendKind::Auto;
    let mut debug_log = false;

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                print_help();
                exit(0);
            }
            "--version" | "-v" => {
                println!(
                    "PhanteonWM v{} (product={}, channel={})",
                    env!("CARGO_PKG_VERSION"),
                    option_env!("COSMICOS_PRODUCT").unwrap_or("phone"),
                    option_env!("COSMICOS_CHANNEL").unwrap_or("eventhorizon")
                );
                exit(0);
            }
            "--debug" => debug_log = true,
            "--mobile" => config.mobile_layout = true,
            "--desktop" => config.mobile_layout = false,
            "--backend" => {
                let val = args.next().unwrap_or_else(|| {
                    eprintln!("Error: --backend requiere un valor (auto|drm|winit|headless)");
                    exit(2);
                });
                backend = BackendKind::parse(&val).unwrap_or_else(|e| {
                    eprintln!("Error: {e}");
                    exit(2);
                });
            }
            "--socket" => {
                let val = args.next().unwrap_or_else(|| {
                    eprintln!("Error: --socket requiere un nombre de socket");
                    exit(2);
                });
                config.socket_name = Some(val);
            }
            "--scale" => {
                let val = args.next().unwrap_or_else(|| {
                    eprintln!("Error: --scale requiere un número decimal");
                    exit(2);
                });
                config.initial_scale = val.parse::<f64>().unwrap_or_else(|_| {
                    eprintln!("Error: escala inválida '{val}'");
                    exit(2);
                });
            }
            "--rotate" => {
                let val = args.next().unwrap_or_else(|| {
                    eprintln!("Error: --rotate requiere 0|90|180|270");
                    exit(2);
                });
                config.transform = match val.as_str() {
                    "0" => Transform::Normal,
                    "90" => Transform::_90,
                    "180" => Transform::_180,
                    "270" => Transform::_270,
                    _ => {
                        eprintln!("Error: rotación inválida '{val}' (usa 0, 90, 180 o 270)");
                        exit(2);
                    }
                };
            }
            "--exit-after" => {
                let secs = args.next().and_then(|v| v.parse::<u64>().ok()).filter(|s| *s > 0).unwrap_or_else(|| {
                    eprintln!("Error: --exit-after requiere un número de segundos mayor que 0");
                    exit(2);
                });
                config.exit_after = Some(std::time::Duration::from_secs(secs));
            }
            "--exec" => {
                // Todo lo que sigue es el programa y sus argumentos.
                config.autostart = args.by_ref().collect();
                if config.autostart.is_empty() {
                    eprintln!("Error: --exec requiere un programa (y sus argumentos)");
                    exit(2);
                }
            }
            other => {
                eprintln!("Opción desconocida: {other}");
                print_help();
                exit(2);
            }
        }
    }

    let default_level = if debug_log { "debug" } else { "info" };
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(default_level)).init();

    log::info!(
        "[PhanteonWM] Iniciando compositor Wayland de CosmicOS (modo={})",
        if config.mobile_layout { "móvil" } else { "escritorio" }
    );

    if let Err(err) = backend::run(config, backend) {
        log::error!("[PhanteonWM] Error fatal en compositor: {}", err);
        exit(1);
    }
}

fn print_help() {
    println!(
        "\nUso: phanteonwm [opciones]\n\
         Opciones:\n  \
           --help              Muestra esta ayuda\n  \
           --version           Muestra versión y canal\n  \
           --backend <tipo>    auto | drm | winit | headless\n  \
           --socket <nombre>   Nombre del socket Wayland principal\n  \
           --mobile / --desktop Modo de disposición de ventanas\n  \
           --scale <factor>    Factor de escala fraccional inicial\n  \
           --rotate <grados>   Rotación inicial (0, 90, 180, 270)\n  \
           --debug             Habilita logs detallados\n  \
           --exit-after <seg>  Termina solo tras N segundos (para volver a la consola)\n  \
           --exec <prog> [args] Lanza un cliente al estar listo (debe ir al final)\n"
    );
}
