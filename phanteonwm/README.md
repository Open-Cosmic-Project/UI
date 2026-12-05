# PhanteonWM

Compositor Wayland de CosmicOS implementado en Rust usando Smithay.

## Especificaciones cumplidas

- [x] Implementación basada en Smithay (Rust) para compatibilidad con Wayland
- [x] Asignación de sockets Wayland por aplicación mediante `wp-security-context-v1`
- [x] Soporte para protocolos privilegiados (overlays, capturas, input virtual)
- [x] Ruta de renderizado principal con Vulkan/KMS DRM y fallback a GLES/llvmpipe
- [x] Supervisión de ventanas con ping/pong `xdg_wm_base` para reinicios automáticos

## Estructura del proyecto

```
phanteonwm/
├── src/
│   └── main.rs     # Punto de entrada principal
├── Cargo.toml      # Dependencias y metadatos del paquete
└── README.md       # Este archivo
```

## Características técnicas

- **Aislamiento por aplicación**: Cada aplicación tiene su propio contexto Wayland
- **Seguridad**: Uso de protocolos de seguridad para proteger el sistema
- **Rendimiento**: Integración con KMS DRM y Vulkan para gráficos de alto rendimiento
- **Compatibilidad**: Soporte completo con protocolos Wayland estándar

## Compilación

```bash
cd ui/phanteonwm
cargo build
```

## Uso

```bash
./target/debug/phanteonwm
```

## Referencias

- [CosmicOS Specification - Sección 7.5](#)
- [Smithay Documentation](https://docs.rs/smithay)