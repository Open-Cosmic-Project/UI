// SPDX-License-Identifier: GPL-3.0-or-later

#![deny(warnings)]

use std::env;
use std::process::exit;
use std::time::Duration;

use creationde::theme::WallpaperPreset;
use creationde::wayland_app::{self, AppConfig};

fn main() {
    let mut preset = WallpaperPreset::NebulaIndigo;
    let mut start_locked = false;
    let mut exit_after = None;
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
                    "CreationDE v{} (product={}, channel={}, renderer=glass-core/vulkan)",
                    env!("CARGO_PKG_VERSION"),
                    option_env!("COSMICOS_PRODUCT").unwrap_or("phone"),
                    option_env!("COSMICOS_CHANNEL").unwrap_or("eventhorizon")
                );
                exit(0);
            }
            "--debug" => debug_log = true,
            "--locked" => start_locked = true,
            "--theme" => {
                let val = args.next().unwrap_or_else(|| {
                    eprintln!("Error: --theme requiere nebula | aurora | quasar");
                    exit(2);
                });
                preset = WallpaperPreset::parse(&val).unwrap_or_else(|e| {
                    eprintln!("Error: {e}");
                    exit(2);
                });
            }
            "--exit-after" => {
                let secs = args
                    .next()
                    .and_then(|v| v.parse::<u64>().ok())
                    .filter(|s| *s > 0)
                    .unwrap_or_else(|| {
                        eprintln!("Error: --exit-after requiere segundos > 0");
                        exit(2);
                    });
                exit_after = Some(Duration::from_secs(secs));
            }
            other => {
                eprintln!("Opción desconocida: {other}");
                print_help();
                exit(2);
            }
        }
    }

    let filter = if debug_log { "debug" } else { "info" };
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(filter)).init();

    log::info!(
        "[CreationDE] Iniciando shell Liquid Glass / Material You 3 (tema={})",
        preset.label()
    );

    if let Err(err) = wayland_app::run_creationde(AppConfig {
        preset,
        start_locked,
        exit_after,
    }) {
        log::error!("[CreationDE] Error ejecutando shell Wayland: {}", err);
        exit(1);
    }
}

fn print_help() {
    println!(
        "\nUso: creationde [opciones]\n\
         Opciones:\n  \
           --help              Muestra esta ayuda\n  \
           --version           Muestra versión y motor gráfico\n  \
           --theme <nombre>    nebula | aurora | quasar\n  \
           --locked            Arranca en la pantalla de bloqueo\n  \
           --exit-after <seg>  Termina solo tras N segundos\n  \
           --debug             Habilita logs detallados\n"
    );
}
