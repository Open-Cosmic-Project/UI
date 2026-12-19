//! Resolución de colores del parser a RGB.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor};

pub type Rgb = [u8; 3];

pub const DEFAULT_FG: Rgb = [0xc5, 0xc8, 0xc6];
pub const DEFAULT_BG: Rgb = [0x10, 0x15, 0x20];

const ANSI16: [Rgb; 16] = [
    [0x1d, 0x1f, 0x21], [0xcc, 0x66, 0x66], [0xb5, 0xbd, 0x68], [0xf0, 0xc6, 0x74],
    [0x81, 0xa2, 0xbe], [0xb2, 0x94, 0xbb], [0x8a, 0xbe, 0xb7], [0xc5, 0xc8, 0xc6],
    [0x66, 0x66, 0x66], [0xd5, 0x4e, 0x53], [0xb9, 0xca, 0x4a], [0xe7, 0xc5, 0x47],
    [0x7a, 0xa6, 0xda], [0xc3, 0x97, 0xd8], [0x70, 0xc0, 0xb1], [0xea, 0xea, 0xea],
];

/// Color de la paleta xterm de 256 entradas.
pub fn indexed(i: u8) -> Rgb {
    match i {
        0..=15 => ANSI16[i as usize],
        16..=231 => {
            let n = i - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
            [level(n / 36), level((n / 6) % 6), level(n % 6)]
        }
        232..=255 => {
            let g = 8 + 10 * (i - 232);
            [g, g, g]
        }
    }
}

fn dim(c: Rgb) -> Rgb {
    [(c[0] as u16 * 2 / 3) as u8, (c[1] as u16 * 2 / 3) as u8, (c[2] as u16 * 2 / 3) as u8]
}

/// Resuelve un color del parser. `colors` permite que los programas cambien la paleta (OSC 4/10/11).
pub fn resolve(color: Color, colors: &Colors, bold: bool) -> Rgb {
    let over = |idx: usize| colors[idx].map(|c| [c.r, c.g, c.b]);
    match color {
        Color::Spec(c) => [c.r, c.g, c.b],
        Color::Indexed(i) => {
            // La negrita aclara los 8 colores base, como hacen casi todos los terminales.
            let i = if bold && i < 8 { i + 8 } else { i };
            over(i as usize).unwrap_or_else(|| indexed(i))
        }
        Color::Named(n) => {
            let idx = n as usize;
            match n {
                NamedColor::Foreground | NamedColor::BrightForeground => {
                    over(NamedColor::Foreground as usize).unwrap_or(DEFAULT_FG)
                }
                NamedColor::DimForeground => dim(over(NamedColor::Foreground as usize).unwrap_or(DEFAULT_FG)),
                NamedColor::Background => over(NamedColor::Background as usize).unwrap_or(DEFAULT_BG),
                NamedColor::Cursor => over(NamedColor::Cursor as usize).unwrap_or(DEFAULT_FG),
                _ if idx < 16 => {
                    let i = if bold && idx < 8 { idx + 8 } else { idx };
                    over(i).unwrap_or(ANSI16[i])
                }
                // DimBlack..DimWhite
                _ => {
                    let base = idx - NamedColor::DimBlack as usize;
                    dim(over(base).unwrap_or(ANSI16[base.min(7)]))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cube_and_grayscale() {
        assert_eq!(indexed(16), [0, 0, 0]);
        assert_eq!(indexed(231), [255, 255, 255]);
        assert_eq!(indexed(196), [255, 0, 0]);
        assert_eq!(indexed(232), [8, 8, 8]);
        assert_eq!(indexed(255), [238, 238, 238]);
    }
}
