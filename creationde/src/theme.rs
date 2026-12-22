// SPDX-License-Identifier: GPL-3.0-or-later

//! Motor de tema dinámico Material You 3 + generación de fondos Liquid Glass.
//!
//! Extrae una paleta armónica real desde los píxeles del fondo de pantalla
//! (luminancia, saturación y tonos primario/secundario/terciario) para teñir
//! tarjetas, cápsulas e iconos al estilo MagicOS 11 / HarmonyOS 7.

use glass_core::Tokens;

/// Presets de fondo cósmico de CosmicOS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallpaperPreset {
    NebulaIndigo,
    HarmonyAurora,
    QuasarCoral,
}

impl WallpaperPreset {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.to_ascii_lowercase().as_str() {
            "nebula" | "indigo" => Ok(Self::NebulaIndigo),
            "aurora" | "harmony" | "teal" => Ok(Self::HarmonyAurora),
            "quasar" | "coral" | "sunset" => Ok(Self::QuasarCoral),
            other => Err(format!(
                "tema desconocido '{other}' (usa: nebula, aurora, quasar)"
            )),
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::NebulaIndigo => Self::HarmonyAurora,
            Self::HarmonyAurora => Self::QuasarCoral,
            Self::QuasarCoral => Self::NebulaIndigo,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::NebulaIndigo => "Nebula Indigo",
            Self::HarmonyAurora => "Harmony Aurora",
            Self::QuasarCoral => "Quasar Coral",
        }
    }
}

/// Paleta cromática Material You 3 derivada dinámicamente del wallpaper.
#[derive(Debug, Clone, Copy)]
pub struct DynamicPalette {
    pub primary_rgba: [u8; 4],
    pub secondary_rgba: [u8; 4],
    pub tertiary_rgba: [u8; 4],
    pub container_rgba: [u8; 4],
    pub text_primary: [u8; 4],
    pub text_secondary: [u8; 4],
    pub text_shadow: [u8; 4],
    pub glass_tint: [f32; 4],
    pub accent_tint: [f32; 4],
    pub dock_tint: [f32; 4],
    pub is_light: bool,
}

impl DynamicPalette {
    /// Calcula una paleta Material You 3 muestreando un buffer RGBA8 del wallpaper.
    pub fn from_wallpaper_rgba(rgba: &[u8], width: u32, height: u32, dark_mode: bool) -> Self {
        let total_px = (width as usize).saturating_mul(height as usize);
        if total_px == 0 || rgba.len() < total_px * 4 {
            return Self::fallback(dark_mode);
        }

        let step = (total_px / 512).max(1);
        let mut sum_r = 0.0f32;
        let mut sum_g = 0.0f32;
        let mut sum_b = 0.0f32;
        let mut weight_sum = 0.0f32;

        let mut best_sat = -1.0f32;
        let mut accent_rgb = [58.0f32, 163.0, 255.0];

        let mut idx = 0usize;
        while idx < total_px {
            let p = idx * 4;
            let r = f32::from(rgba[p]);
            let g = f32::from(rgba[p + 1]);
            let b = f32::from(rgba[p + 2]);

            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            let sat = if max_c > 1.0 { (max_c - min_c) / max_c } else { 0.0 };
            let lum = (0.299 * r + 0.587 * g + 0.114 * b) / 255.0;

            // Ponderamos píxeles con buena saturación y luminosidad media para evitar grises
            let w = 0.25 + sat * 2.5 * (1.0 - (lum - 0.5).abs());
            sum_r += r * w;
            sum_g += g * w;
            sum_b += b * w;
            weight_sum += w;

            let score = sat * (0.4 + lum.min(0.8));
            if score > best_sat && lum > 0.18 && lum < 0.88 {
                best_sat = score;
                accent_rgb = [r, g, b];
            }

            idx += step;
        }

        let avg = if weight_sum > 0.0 {
            [sum_r / weight_sum, sum_g / weight_sum, sum_b / weight_sum]
        } else {
            accent_rgb
        };

        // Impulsar contraste del primario para estilo Material You 3
        let primary = [
            ((accent_rgb[0] * 0.68 + avg[0] * 0.32).clamp(45.0, 255.0)) as u8,
            ((accent_rgb[1] * 0.68 + avg[1] * 0.32).clamp(45.0, 255.0)) as u8,
            ((accent_rgb[2] * 0.68 + avg[2] * 0.32).clamp(45.0, 255.0)) as u8,
            255,
        ];
        let secondary = [
            (primary[0] as f32 * 0.72 + 40.0).min(255.0) as u8,
            (primary[1] as f32 * 0.72 + 48.0).min(255.0) as u8,
            (primary[2] as f32 * 0.72 + 64.0).min(255.0) as u8,
            255,
        ];
        let tertiary = [
            (255u8.saturating_sub(primary[0] / 3)).max(110),
            (primary[1] / 2 + 110).min(255),
            (primary[2] / 2 + 120).min(255),
            255,
        ];

        let (container_rgba, text_primary, text_secondary, text_shadow, glass_tint, dock_tint) =
            if dark_mode {
                (
                    [
                        (primary[0] / 5 + 14),
                        (primary[1] / 5 + 16),
                        (primary[2] / 4 + 24),
                        220,
                    ],
                    Tokens::TEXT_PRIMARY,
                    Tokens::TEXT_SECONDARY,
                    Tokens::TEXT_SHADOW,
                    [
                        f32::from(primary[0]) / 255.0 * 0.24 + 0.06,
                        f32::from(primary[1]) / 255.0 * 0.24 + 0.08,
                        f32::from(primary[2]) / 255.0 * 0.28 + 0.12,
                        0.32,
                    ],
                    [
                        f32::from(primary[0]) / 255.0 * 0.18 + 0.08,
                        f32::from(primary[1]) / 255.0 * 0.18 + 0.09,
                        f32::from(primary[2]) / 255.0 * 0.22 + 0.13,
                        0.42,
                    ],
                )
            } else {
                (
                    [
                        (primary[0] / 3 + 150).min(250),
                        (primary[1] / 3 + 154).min(250),
                        (primary[2] / 3 + 160).min(255),
                        215,
                    ],
                    Tokens::TEXT_PRIMARY_LIGHT,
                    Tokens::TEXT_SECONDARY_LIGHT,
                    Tokens::TEXT_SHADOW_LIGHT,
                    [
                        f32::from(primary[0]) / 255.0 * 0.18 + 0.72,
                        f32::from(primary[1]) / 255.0 * 0.18 + 0.74,
                        f32::from(primary[2]) / 255.0 * 0.22 + 0.76,
                        0.48,
                    ],
                    [0.88, 0.91, 0.96, 0.56],
                )
            };

        let accent_tint = [
            f32::from(primary[0]) / 255.0,
            f32::from(primary[1]) / 255.0,
            f32::from(primary[2]) / 255.0,
            0.55,
        ];

        Self {
            primary_rgba: primary,
            secondary_rgba: secondary,
            tertiary_rgba: tertiary,
            container_rgba,
            text_primary,
            text_secondary,
            text_shadow,
            glass_tint,
            accent_tint,
            dock_tint,
            is_light: !dark_mode,
        }
    }

    pub fn fallback(dark_mode: bool) -> Self {
        Self {
            primary_rgba: Tokens::ACCENT,
            secondary_rgba: [120, 145, 255, 255],
            tertiary_rgba: [185, 130, 255, 255],
            container_rgba: Tokens::OBSIDIAN_BACKDROP,
            text_primary: if dark_mode {
                Tokens::TEXT_PRIMARY
            } else {
                Tokens::TEXT_PRIMARY_LIGHT
            },
            text_secondary: if dark_mode {
                Tokens::TEXT_SECONDARY
            } else {
                Tokens::TEXT_SECONDARY_LIGHT
            },
            text_shadow: if dark_mode {
                Tokens::TEXT_SHADOW
            } else {
                Tokens::TEXT_SHADOW_LIGHT
            },
            glass_tint: if dark_mode {
                [0.10, 0.14, 0.24, 0.34]
            } else {
                [0.86, 0.90, 0.96, 0.50]
            },
            accent_tint: [0.23, 0.64, 1.0, 0.55],
            dock_tint: if dark_mode {
                [0.12, 0.16, 0.26, 0.44]
            } else {
                [0.90, 0.93, 0.98, 0.58]
            },
            is_light: !dark_mode,
        }
    }
}

/// Genera un wallpaper RGBA8 fluido con halos de luz orgánicos estilo HarmonyOS 7 / MagicOS 11.
pub fn generate_wallpaper(width: u32, height: u32, preset: WallpaperPreset, dark_mode: bool) -> Vec<u8> {
    let w = width.max(1) as usize;
    let h = height.max(1) as usize;
    let mut out = vec![0u8; w * h * 4];

    let (base_top, base_bot, orb_a, orb_b, orb_c) = match (preset, dark_mode) {
        (WallpaperPreset::NebulaIndigo, true) => (
            [11.0f32, 16.0, 38.0],
            [22.0, 14.0, 52.0],
            [56.0, 162.0, 255.0],
            [148.0, 82.0, 255.0],
            [36.0, 224.0, 212.0],
        ),
        (WallpaperPreset::NebulaIndigo, false) => (
            [205.0f32, 224.0, 250.0],
            [226.0, 214.0, 248.0],
            [96.0, 180.0, 255.0],
            [178.0, 128.0, 255.0],
            [90.0, 228.0, 224.0],
        ),
        (WallpaperPreset::HarmonyAurora, true) => (
            [8.0f32, 26.0, 34.0],
            [14.0, 20.0, 48.0],
            [42.0, 230.0, 178.0],
            [62.0, 150.0, 255.0],
            [168.0, 245.0, 140.0],
        ),
        (WallpaperPreset::HarmonyAurora, false) => (
            [206.0f32, 244.0, 236.0],
            [210.0, 232.0, 252.0],
            [72.0, 220.0, 180.0],
            [102.0, 176.0, 255.0],
            [176.0, 240.0, 162.0],
        ),
        (WallpaperPreset::QuasarCoral, true) => (
            [28.0f32, 12.0, 32.0],
            [18.0, 16.0, 46.0],
            [255.0, 110.0, 128.0],
            [255.0, 178.0, 84.0],
            [156.0, 96.0, 255.0],
        ),
        (WallpaperPreset::QuasarCoral, false) => (
            [252.0f32, 222.0, 226.0],
            [238.0, 222.0, 250.0],
            [255.0, 142.0, 154.0],
            [255.0, 198.0, 116.0],
            [184.0, 134.0, 255.0],
        ),
    };

    let inv_w = 1.0 / (w as f32);
    let inv_h = 1.0 / (h as f32);

    for y in 0..h {
        let ny = y as f32 * inv_h;
        for x in 0..w {
            let nx = x as f32 * inv_w;

            let wave = (nx * 4.2 + ny * 3.1).sin() * 0.5 + 0.5;
            let grad_t = (ny * 0.78 + wave * 0.22).clamp(0.0, 1.0);

            let mut r = base_top[0] * (1.0 - grad_t) + base_bot[0] * grad_t;
            let mut g = base_top[1] * (1.0 - grad_t) + base_bot[1] * grad_t;
            let mut b = base_top[2] * (1.0 - grad_t) + base_bot[2] * grad_t;

            // Tres halos gaussianos para refracción real bajo las cápsulas de vidrio
            let d1 = ((nx - 0.24).powi(2) * 2.2 + (ny - 0.22).powi(2) * 3.2) * 3.8;
            let d2 = ((nx - 0.78).powi(2) * 2.4 + (ny - 0.48).powi(2) * 2.6) * 3.4;
            let d3 = ((nx - 0.44).powi(2) * 2.0 + (ny - 0.84).powi(2) * 3.8) * 3.6;

            let w1 = (-d1).exp() * 0.62;
            let w2 = (-d2).exp() * 0.56;
            let w3 = (-d3).exp() * 0.48;

            r += orb_a[0] * w1 + orb_b[0] * w2 + orb_c[0] * w3;
            g += orb_a[1] * w1 + orb_b[1] * w2 + orb_c[1] * w3;
            b += orb_a[2] * w1 + orb_b[2] * w2 + orb_c[2] * w3;

            let i = (y * w + x) * 4;
            out[i] = r.clamp(0.0, 255.0) as u8;
            out[i + 1] = g.clamp(0.0, 255.0) as u8;
            out[i + 2] = b.clamp(0.0, 255.0) as u8;
            out[i + 3] = 255;
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_wallpaper_and_extracts_dynamic_palette() {
        let wp = generate_wallpaper(64, 64, WallpaperPreset::HarmonyAurora, true);
        assert_eq!(wp.len(), 64 * 64 * 4);
        let pal = DynamicPalette::from_wallpaper_rgba(&wp, 64, 64, true);
        assert!(!pal.is_light);
        assert_eq!(pal.primary_rgba[3], 255);

        let light = DynamicPalette::from_wallpaper_rgba(&wp, 64, 64, false);
        assert!(light.is_light);
    }
}
