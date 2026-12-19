# cosmic-term (prototipo)

Emulador de terminal de CosmicOS: núcleo `alacritty_terminal` (Apache-2.0) + frontend iced.

- Núcleo sin GUI y sus tests: `cargo test -p cosmic-term --no-default-features`
- GUI en el escritorio (desarrollo): `cargo run -p cosmic-term`
- Las APC de gráficos Kitty se separan del texto (`apc.rs`) y llegan como `SessionEvent::Graphics`;
  decodificar/pintar es la fase 2. La transmisión por archivo/shm debe limitarse (ver `kitty.rs`).
- Pendiente: medir la fuente (hoy se asume 0.6 em), selección/copiado, text-input para teclado en pantalla,
  incluir una fuente monoespaciada en la imagen.

## Fuentes
La terminal mide la fuente al arrancar y usa la primera monoespaciada de: Google Sans Code, DejaVu Sans Mono,
monospace del sistema (una fuente proporcional se rechaza). Los iconos y emoji salen por respaldo del sistema.
Para la imagen: una carpeta por familia en `toolchain/fonts/<Familia>/` con los .ttf/.otf y su OFL.txt;
`package_image.sh` omite las familias sin licencia. Sugeridas: Google Sans Code, Google Sans Flex (interfaz),
Symbols Nerd Font Mono, Noto Color Emoji.
