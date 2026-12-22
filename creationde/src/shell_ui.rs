// SPDX-License-Identifier: GPL-3.0-or-later

//! Interfaz de CreationDE estilo MagicOS 11 / HarmonyOS 7 con Liquid Glass y Material You 3.
//!
//! Usa superficies físicas de `glass-core` (`GlassSurface`, `Material`, `Shape`),
//! resortes RK4 (`Spring` + `SpringParams`), tipografía Quicksand e iconos vectoriales
//! de `glass_core::font::UIFont` sobre la textura overlay del shader WGSL.

use glass_core::font::{FontWeight, UIFont};
use glass_core::geometry::{GlassSurface, Shape};
use glass_core::{Material, Spring, SpringParams, Tokens};

use crate::ipc::{PhanteonClient, ShellSnapshot};
use crate::theme::{DynamicPalette, WallpaperPreset, generate_wallpaper};

/// Vistas principales de CreationDE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellView {
    Home,
    ControlCenter,
    Recents,
    LockScreen,
}

/// Iconos vectoriales integrados de CreationDE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppIconKind {
    Terminal,
    Browser,
    Files,
    Settings,
    Music,
    Calendar,
    Lock,
    Store,
}

/// Aplicación mostrada en el lanzador / dock de CreationDE.
#[derive(Debug, Clone)]
pub struct AppEntry {
    pub id: &'static str,
    pub label: &'static str,
    pub exec: &'static str,
    pub icon: AppIconKind,
}

/// Acciones disparadas al pulsar tarjetas, apps, botones rápidos o sliders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiAction {
    ToggleIsland,
    OpenControlCenter,
    OpenRecents,
    GoHome,
    LockDevice,
    UnlockDevice,
    CycleTheme,
    ToggleDarkMode,
    ToggleWifi,
    ToggleBluetooth,
    TogglePowerSave,
    LaunchApp(usize),
    ActivateWindow(String),
    CloseWindow(String),
    DismissNotification(usize),
    SetBrightness,
    SetVolume,
}

#[derive(Debug, Clone)]
struct HitRegion {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    action: UiAction,
}

impl HitRegion {
    fn contains(&self, nx: f32, ny: f32) -> bool {
        nx >= self.x && nx <= self.x + self.w && ny >= self.y && ny <= self.y + self.h
    }
}

/// Estado visual e interactivo completo de CreationDE.
pub struct ShellState {
    pub view: ShellView,
    pub dark_mode: bool,
    pub preset: WallpaperPreset,
    pub palette: DynamicPalette,
    pub wallpaper_rgba: Vec<u8>,
    pub wallpaper_size: (u32, u32),
    pub wallpaper_dirty: bool,
    pub overlay_dirty: bool,

    // Toggles y niveles del sistema
    pub wifi_on: bool,
    pub bt_on: bool,
    pub power_save: bool,
    pub island_expanded: bool,
    pub brightness: f32,
    pub volume: f32,
    pub battery_pct: u8,
    pub clock_text: String,
    pub date_text: String,
    pub status_banner: String,
    pub notifications: Vec<(String, String)>,

    // Puntero / toque normalizado (0.0..=1.0)
    pub pointer_pos: [f32; 2],
    pub active_slider: Option<UiAction>,
    pub hovered_idx: Option<usize>,

    // Resortes físicos RK4 (MagicOS / HarmonyOS feel)
    pub control_spring: Spring,
    pub island_spring: Spring,
    pub lock_spring: Spring,
    pub recents_spring: Spring,
    pub app_springs: Vec<Spring>,

    // Catálogo de apps, IPC con PhanteonWM y hit-regions calculadas
    pub apps: Vec<AppEntry>,
    pub compositor_snapshot: ShellSnapshot,
    pub last_gesture_seq: u64,
    pub ipc: PhanteonClient,
    hit_regions: Vec<HitRegion>,
    font: UIFont,
}

impl ShellState {
    pub fn new(preset: WallpaperPreset, start_locked: bool) -> Self {
        let dark_mode = true;
        let wp_size = (512u32, 512u32);
        let wallpaper_rgba = generate_wallpaper(wp_size.0, wp_size.1, preset, dark_mode);
        let palette = DynamicPalette::from_wallpaper_rgba(&wallpaper_rgba, wp_size.0, wp_size.1, dark_mode);

        let apps = vec![
            AppEntry {
                id: "org.cosmic.term",
                label: "Terminal",
                exec: "cosmic-term",
                icon: AppIconKind::Terminal,
            },
            AppEntry {
                id: "org.cosmic.files",
                label: "Archivos",
                exec: "cosmic-files",
                icon: AppIconKind::Files,
            },
            AppEntry {
                id: "org.cosmic.browser",
                label: "Navegador",
                exec: "cosmic-browser",
                icon: AppIconKind::Browser,
            },
            AppEntry {
                id: "org.cosmic.settings",
                label: "Ajustes",
                exec: "cosmic-settings",
                icon: AppIconKind::Settings,
            },
            AppEntry {
                id: "org.cosmic.music",
                label: "Música",
                exec: "cosmic-music",
                icon: AppIconKind::Music,
            },
            AppEntry {
                id: "org.cosmic.calendar",
                label: "Agenda",
                exec: "cosmic-calendar",
                icon: AppIconKind::Calendar,
            },
            AppEntry {
                id: "org.cosmic.sps",
                label: "Tienda SPS",
                exec: "sps",
                icon: AppIconKind::Store,
            },
            AppEntry {
                id: "org.cosmic.lock",
                label: "Bloquear",
                exec: "",
                icon: AppIconKind::Lock,
            },
        ];
        let app_springs = apps
            .iter()
            .map(|_| Spring::with_params(1.0, SpringParams::snappy()))
            .collect();

        let initial_view = if start_locked {
            ShellView::LockScreen
        } else {
            ShellView::Home
        };

        let mut control_spring = Spring::with_params(0.0, SpringParams::snappy());
        control_spring.set_target(0.0);
        let mut island_spring = Spring::with_params(0.0, SpringParams::bouncy());
        island_spring.set_target(0.0);
        let mut lock_spring = Spring::with_params(
            if start_locked { 1.0 } else { 0.0 },
            SpringParams::smooth(),
        );
        lock_spring.set_target(if start_locked { 1.0 } else { 0.0 });
        let mut recents_spring = Spring::with_params(0.0, SpringParams::snappy());
        recents_spring.set_target(0.0);

        let (clock_text, date_text) = current_clock_strings();

        Self {
            view: initial_view,
            dark_mode,
            preset,
            palette,
            wallpaper_rgba,
            wallpaper_size: wp_size,
            wallpaper_dirty: true,
            overlay_dirty: true,
            wifi_on: true,
            bt_on: true,
            power_save: false,
            island_expanded: false,
            brightness: 0.78,
            volume: 0.62,
            battery_pct: read_battery_percent().unwrap_or(88),
            clock_text,
            date_text,
            status_banner: "PhanteonWM · Vulkan Liquid Glass".to_string(),
            notifications: vec![
                (
                    "CosmicOS".to_string(),
                    "Motor Liquid Glass + Material You 3 activo en Vulkan".to_string(),
                ),
                (
                    "Seguridad".to_string(),
                    "wp-security-context-v1 activo · Sistema RO verificado".to_string(),
                ),
            ],
            pointer_pos: [0.5, 0.5],
            active_slider: None,
            hovered_idx: None,
            control_spring,
            island_spring,
            lock_spring,
            recents_spring,
            app_springs,
            apps,
            compositor_snapshot: ShellSnapshot::default(),
            last_gesture_seq: 0,
            ipc: PhanteonClient::default(),
            hit_regions: Vec::new(),
            font: UIFont::new(),
        }
    }

    /// Avanza físicas de resortes y devuelve `true` si hace falta otro fotograma.
    pub fn tick_animations(&mut self, dt: f32) -> bool {
        let mut moving = false;
        for s in [
            &mut self.control_spring,
            &mut self.island_spring,
            &mut self.lock_spring,
            &mut self.recents_spring,
        ] {
            if !s.is_at_rest() {
                s.update(dt);
                moving = true;
            }
        }
        for s in &mut self.app_springs {
            if !s.is_at_rest() {
                s.update(dt);
                moving = true;
            }
        }
        if moving {
            self.overlay_dirty = true;
        }
        moving
    }

    /// Indica si todos los resortes están en reposo (evita gastar GPU cuando la UI está quieta).
    pub fn is_at_rest(&self) -> bool {
        self.control_spring.is_at_rest()
            && self.island_spring.is_at_rest()
            && self.lock_spring.is_at_rest()
            && self.recents_spring.is_at_rest()
            && self.app_springs.iter().all(Spring::is_at_rest)
    }

    /// Refresca reloj, batería y eventos de PhanteonWM por IPC.
    pub fn sync_system_state(&mut self) -> bool {
        let mut changed = false;
        let (clk, dt) = current_clock_strings();
        if clk != self.clock_text || dt != self.date_text {
            self.clock_text = clk;
            self.date_text = dt;
            changed = true;
        }
        if let Some(pct) = read_battery_percent() {
            if pct != self.battery_pct {
                self.battery_pct = pct;
                changed = true;
            }
        }
        if let Some(snap) = self.ipc.query_state() {
            if snap.gesture_seq != self.last_gesture_seq {
                self.last_gesture_seq = snap.gesture_seq;
                match snap.last_gesture.as_deref() {
                    Some("go_home") => self.switch_view(ShellView::Home),
                    Some("open_notifications") => self.switch_view(ShellView::ControlCenter),
                    _ => {}
                }
                changed = true;
            }
            if snap.windows != self.compositor_snapshot.windows
                || snap.active_app_id != self.compositor_snapshot.active_app_id
                || snap.home_mode != self.compositor_snapshot.home_mode
            {
                self.compositor_snapshot = snap;
                changed = true;
            }
        }
        if changed {
            self.overlay_dirty = true;
        }
        changed
    }

    pub fn switch_view(&mut self, next: ShellView) {
        self.view = next;
        self.control_spring
            .set_target(if next == ShellView::ControlCenter { 1.0 } else { 0.0 });
        self.recents_spring
            .set_target(if next == ShellView::Recents { 1.0 } else { 0.0 });
        self.lock_spring
            .set_target(if next == ShellView::LockScreen { 1.0 } else { 0.0 });
        self.overlay_dirty = true;
    }

    pub fn regenerate_theme(&mut self, preset: WallpaperPreset, dark_mode: bool) {
        self.preset = preset;
        self.dark_mode = dark_mode;
        self.wallpaper_rgba =
            generate_wallpaper(self.wallpaper_size.0, self.wallpaper_size.1, preset, dark_mode);
        self.palette = DynamicPalette::from_wallpaper_rgba(
            &self.wallpaper_rgba,
            self.wallpaper_size.0,
            self.wallpaper_size.1,
            dark_mode,
        );
        self.wallpaper_dirty = true;
        self.overlay_dirty = true;
    }

    pub fn on_pointer_move(&mut self, nx: f32, ny: f32) -> bool {
        self.pointer_pos = [nx.clamp(0.0, 1.0), ny.clamp(0.0, 1.0)];

        if let Some(ref slider) = self.active_slider {
            match slider {
                UiAction::SetBrightness => {
                    self.brightness = ((nx - 0.10) / 0.80).clamp(0.08, 1.0);
                    self.overlay_dirty = true;
                    return true;
                }
                UiAction::SetVolume => {
                    self.volume = ((nx - 0.10) / 0.80).clamp(0.0, 1.0);
                    self.overlay_dirty = true;
                    return true;
                }
                _ => {}
            }
        }

        let new_hover = self
            .hit_regions
            .iter()
            .position(|r| r.contains(nx, ny));
        if new_hover != self.hovered_idx {
            self.hovered_idx = new_hover;
            self.overlay_dirty = true;
        }
        true
    }

    pub fn on_pointer_down(&mut self, nx: f32, ny: f32) {
        self.pointer_pos = [nx.clamp(0.0, 1.0), ny.clamp(0.0, 1.0)];
        let matched = self
            .hit_regions
            .iter()
            .rev()
            .find(|r| r.contains(nx, ny))
            .map(|r| r.action.clone());

        if let Some(action) = matched {
            match action {
                UiAction::SetBrightness | UiAction::SetVolume => {
                    self.active_slider = Some(action);
                    self.on_pointer_move(nx, ny);
                }
                UiAction::LaunchApp(idx) => {
                    if let Some(sp) = self.app_springs.get_mut(idx) {
                        sp.set_target(0.91);
                    }
                    self.trigger_action(UiAction::LaunchApp(idx));
                }
                other => self.trigger_action(other),
            }
        } else if self.view == ShellView::ControlCenter && ny > 0.78 {
            self.switch_view(ShellView::Home);
        }
    }

    pub fn on_pointer_up(&mut self) {
        self.active_slider = None;
        for sp in &mut self.app_springs {
            sp.set_target(1.0);
        }
    }

    pub fn trigger_action(&mut self, action: UiAction) {
        match action {
            UiAction::ToggleIsland => {
                self.island_expanded = !self.island_expanded;
                self.island_spring
                    .set_target(if self.island_expanded { 1.0 } else { 0.0 });
            }
            UiAction::OpenControlCenter => {
                let next = if self.view == ShellView::ControlCenter {
                    ShellView::Home
                } else {
                    ShellView::ControlCenter
                };
                self.switch_view(next);
            }
            UiAction::OpenRecents => {
                let _ = self.sync_system_state();
                let next = if self.view == ShellView::Recents {
                    ShellView::Home
                } else {
                    ShellView::Recents
                };
                self.switch_view(next);
            }
            UiAction::GoHome => {
                let _ = self.ipc.go_home();
                self.switch_view(ShellView::Home);
            }
            UiAction::LockDevice => self.switch_view(ShellView::LockScreen),
            UiAction::UnlockDevice => self.switch_view(ShellView::Home),
            UiAction::CycleTheme => {
                let next = self.preset.next();
                self.status_banner = format!("Tema: {}", next.label());
                self.regenerate_theme(next, self.dark_mode);
            }
            UiAction::ToggleDarkMode => {
                let dark = !self.dark_mode;
                self.status_banner = if dark {
                    "Modo Oscuro · Liquid Glass"
                } else {
                    "Modo Claro · Material You 3"
                }
                .to_string();
                self.regenerate_theme(self.preset, dark);
            }
            UiAction::ToggleWifi => self.wifi_on = !self.wifi_on,
            UiAction::ToggleBluetooth => self.bt_on = !self.bt_on,
            UiAction::TogglePowerSave => self.power_save = !self.power_save,
            UiAction::LaunchApp(idx) => {
                if let Some(app) = self.apps.get(idx).cloned() {
                    if app.id == "org.cosmic.lock" {
                        self.switch_view(ShellView::LockScreen);
                    } else {
                        self.status_banner = format!("Abriendo {}…", app.label);
                        if !app.exec.is_empty() {
                            let _ = self.ipc.launch_app(app.exec, &[]);
                        }
                    }
                }
            }
            UiAction::ActivateWindow(app_id) => {
                self.status_banner = format!("Enfocando {app_id}");
                let _ = self.ipc.activate_window(&app_id);
                self.switch_view(ShellView::Home);
            }
            UiAction::CloseWindow(app_id) => {
                let _ = self.ipc.close_window(&app_id);
                self.compositor_snapshot
                    .windows
                    .retain(|w| w.app_id != app_id);
            }
            UiAction::DismissNotification(idx) => {
                if idx < self.notifications.len() {
                    self.notifications.remove(idx);
                }
            }
            UiAction::SetBrightness | UiAction::SetVolume => {}
        }
        self.overlay_dirty = true;
    }

    /// Construye la lista ordenada de `GlassSurface` + registra regiones interactivas para este frame.
    pub fn build_surfaces(&mut self, width: u32, height: u32) -> Vec<GlassSurface> {
        self.hit_regions.clear();
        let mut surfaces = Vec::new();
        let w = width.max(1) as f32;
        let h = height.max(1) as f32;
        let ptr = self.pointer_pos;
        let tint = self.palette.glass_tint;
        let accent = self.palette.accent_tint;
        let is_light = if self.palette.is_light { 1.0 } else { 0.0 };

        // 1. Pantalla de bloqueo (cubre el flujo cuando está activa o cerrándose con resorte)
        if self.view == ShellView::LockScreen || self.lock_spring.value > 0.05 {
            let t = self.lock_spring.value.clamp(0.0, 1.0);
            let y_off = (1.0 - t) * -0.95;

            surfaces.push(
                GlassSurface::new()
                    .shape(Shape::RoundedRectangle { radius: 28.0 })
                    .material(Material::FrostedGlass)
                    .bounds(0.03, 0.03 + y_off, 0.94, 0.94)
                    .blur(if self.power_save { 0.0 } else { 14.0 })
                    .tint(tint[0], tint[1], tint[2], tint[3] + 0.14)
                    .style_mode(is_light)
                    .pointer_pos(ptr[0], ptr[1]),
            );

            // Cápsula inferior de desbloqueo con lensing convexo
            let pill_x = 0.18;
            let pill_y = 0.82 + y_off;
            let pill_w = 0.64;
            let pill_h = 0.085;
            surfaces.push(
                GlassSurface::new()
                    .shape(Shape::Capsule)
                    .material(Material::LiquidGlass)
                    .bounds(pill_x, pill_y, pill_w, pill_h)
                    .blur(0.0)
                    .refraction(18.0)
                    .dispersion(0.14)
                    .bevel(14.0)
                    .tint(accent[0], accent[1], accent[2], 0.36)
                    .style_mode(is_light)
                    .pointer_pos(ptr[0], ptr[1]),
            );
            self.hit_regions.push(HitRegion {
                x: pill_x,
                y: pill_y,
                w: pill_w,
                h: pill_h,
                action: UiAction::UnlockDevice,
            });
            return surfaces;
        }

        // 2. Barra de estado superior + Magic Capsule (estilo MagicOS 11 / HarmonyOS 7)
        let island_t = self.island_spring.value.clamp(0.0, 1.0);
        let island_w = 0.32 + 0.34 * island_t;
        let island_h = 0.044 + 0.046 * island_t;
        let island_x = 0.5 - island_w * 0.5;
        let island_y = 0.018;

        surfaces.push(
            GlassSurface::new()
                .shape(Shape::Capsule)
                .material(Material::LiquidGlass)
                .bounds(island_x, island_y, island_w, island_h)
                .blur(0.0)
                .refraction(16.0)
                .dispersion(0.12)
                .bevel(12.0)
                .tint(0.05, 0.07, 0.12, 0.72)
                .inner_glow(0.35)
                .style_mode(0.0)
                .pointer_pos(ptr[0], ptr[1]),
        );
        self.hit_regions.push(HitRegion {
            x: island_x,
            y: island_y,
            w: island_w,
            h: island_h,
            action: UiAction::ToggleIsland,
        });

        // Zona derecha de barra superior abre Centro de Control
        self.hit_regions.push(HitRegion {
            x: 0.72,
            y: 0.01,
            w: 0.26,
            h: 0.06,
            action: UiAction::OpenControlCenter,
        });

        // 3. Home Screen: Reloj + Service Cards HarmonyOS + Grid Material You 3 + Dock flotante
        let base_y = 0.095 + 0.04 * island_t;

        // Tarjeta hero izquierda: Reloj & Fecha + Tema Material You 3
        surfaces.push(
            GlassSurface::new()
                .shape(Shape::Squircle { radius: 26.0 })
                .material(Material::LiquidGlass)
                .bounds(0.05, base_y, 0.54, 0.185)
                .blur(if self.power_save { 0.0 } else { 12.0 })
                .refraction(14.0)
                .dispersion(0.08)
                .bevel(12.0)
                .tint(tint[0], tint[1], tint[2], tint[3])
                .style_mode(is_light)
                .pointer_pos(ptr[0], ptr[1]),
        );
        self.hit_regions.push(HitRegion {
            x: 0.05,
            y: base_y,
            w: 0.54,
            h: 0.185,
            action: UiAction::CycleTheme,
        });

        // Tarjeta derecha (Service Card Sistema): Vulkan + Modo Claro/Oscuro
        surfaces.push(
            GlassSurface::new()
                .shape(Shape::Squircle { radius: 26.0 })
                .material(Material::Crystal)
                .bounds(0.62, base_y, 0.33, 0.185)
                .blur(0.0)
                .refraction(14.0)
                .bevel(12.0)
                .tint(accent[0], accent[1], accent[2], 0.32)
                .style_mode(is_light)
                .pointer_pos(ptr[0], ptr[1]),
        );
        self.hit_regions.push(HitRegion {
            x: 0.62,
            y: base_y,
            w: 0.33,
            h: 0.185,
            action: UiAction::ToggleDarkMode,
        });

        // Grid de Apps (2 filas x 4 columnas en horizontal o 4x2 según aspecto)
        let cols = if w >= h { 4 } else { 4 };
        let grid_y = base_y + 0.22;
        let cell_w = 0.205;
        let cell_h = 0.135;
        let x_gap = 0.025;
        let y_gap = 0.032;

        for idx in 0..self.apps.len() {
            let col = (idx % cols) as f32;
            let row = (idx / cols) as f32;
            let press = self.app_springs.get(idx).map_or(1.0, |s| s.value);

            let cx = 0.05 + col * (cell_w + x_gap) + cell_w * 0.5;
            let cy = grid_y + row * (cell_h + y_gap) + cell_h * 0.5;
            let sw = (cell_w * 0.72) * press;
            let sh = (cell_h * 0.70) * press;
            let sx = cx - sw * 0.5;
            let sy = cy - sh * 0.5 - 0.012;

            surfaces.push(
                GlassSurface::new()
                    .shape(Shape::Squircle { radius: 22.0 })
                    .material(Material::LiquidGlass)
                    .bounds(sx, sy, sw, sh)
                    .blur(0.0)
                    .refraction(14.0)
                    .dispersion(0.10)
                    .bevel(10.0)
                    .tint(tint[0], tint[1], tint[2], tint[3] + 0.08)
                    .style_mode(is_light)
                    .pointer_pos(ptr[0], ptr[1]),
            );
            self.hit_regions.push(HitRegion {
                x: 0.05 + col * (cell_w + x_gap),
                y: grid_y + row * (cell_h + y_gap),
                w: cell_w,
                h: cell_h,
                action: UiAction::LaunchApp(idx),
            });
        }

        // Dock flotante inferior (estilo MagicOS 11)
        let dock_t = &self.palette.dock_tint;
        surfaces.push(
            GlassSurface::new()
                .shape(Shape::Capsule)
                .material(Material::LiquidGlass)
                .bounds(0.08, 0.845, 0.84, 0.11)
                .blur(if self.power_save { 0.0 } else { 14.0 })
                .refraction(18.0)
                .dispersion(0.12)
                .bevel(14.0)
                .tint(dock_t[0], dock_t[1], dock_t[2], dock_t[3])
                .style_mode(is_light)
                .pointer_pos(ptr[0], ptr[1]),
        );

        let dock_actions = [
            UiAction::LaunchApp(0),       // Terminal
            UiAction::LaunchApp(1),       // Archivos
            UiAction::OpenRecents,        // Multitarea
            UiAction::OpenControlCenter,  // Panel Control
        ];
        for (i, act) in dock_actions.into_iter().enumerate() {
            let bx = 0.11 + (i as f32) * 0.205;
            let by = 0.86;
            surfaces.push(
                GlassSurface::new()
                    .shape(Shape::Circle)
                    .material(Material::ClearGlass)
                    .bounds(bx, by, 0.165, 0.08)
                    .blur(0.0)
                    .refraction(10.0)
                    .bevel(8.0)
                    .tint(accent[0], accent[1], accent[2], 0.24)
                    .style_mode(is_light)
                    .pointer_pos(ptr[0], ptr[1]),
            );
            self.hit_regions.push(HitRegion {
                x: bx,
                y: by,
                w: 0.165,
                h: 0.08,
                action: act,
            });
        }

        // 4. Panel desplegable de Centro de Control & Notificaciones
        if self.view == ShellView::ControlCenter || self.control_spring.value > 0.05 {
            let ct = self.control_spring.value.clamp(0.0, 1.0);
            let panel_y = -0.80 + 0.88 * ct;

            surfaces.push(
                GlassSurface::new()
                    .shape(Shape::RoundedRectangle { radius: 28.0 })
                    .material(Material::Acrylic)
                    .bounds(0.04, panel_y, 0.92, 0.72)
                    .blur(if self.power_save { 0.0 } else { 16.0 })
                    .refraction(12.0)
                    .bevel(12.0)
                    .tint(tint[0], tint[1], tint[2], tint[3] + 0.20)
                    .style_mode(is_light)
                    .pointer_pos(ptr[0], ptr[1]),
            );

            // 4 Quick Toggles Material You 3
            let toggles = [
                (self.wifi_on, UiAction::ToggleWifi),
                (self.bt_on, UiAction::ToggleBluetooth),
                (self.power_save, UiAction::TogglePowerSave),
                (!self.dark_mode, UiAction::ToggleDarkMode),
            ];
            for (i, (active, act)) in toggles.into_iter().enumerate() {
                let col = (i % 2) as f32;
                let row = (i / 2) as f32;
                let tx = 0.08 + col * 0.43;
                let ty = panel_y + 0.07 + row * 0.11;
                let (r, g, b, a) = if active {
                    (accent[0], accent[1], accent[2], 0.62)
                } else {
                    (tint[0], tint[1], tint[2], 0.26)
                };
                surfaces.push(
                    GlassSurface::new()
                        .shape(Shape::Capsule)
                        .material(Material::LiquidGlass)
                        .bounds(tx, ty, 0.40, 0.088)
                        .blur(0.0)
                        .refraction(10.0)
                        .bevel(8.0)
                        .tint(r, g, b, a)
                        .style_mode(is_light)
                        .pointer_pos(ptr[0], ptr[1]),
                );
                self.hit_regions.push(HitRegion {
                    x: tx,
                    y: ty,
                    w: 0.40,
                    h: 0.088,
                    action: act,
                });
            }

            // Sliders táctiles (Brillo y Volumen)
            for (idx, (val, act)) in [
                (self.brightness, UiAction::SetBrightness),
                (self.volume, UiAction::SetVolume),
            ]
            .into_iter()
            .enumerate()
            {
                let sy = panel_y + 0.31 + (idx as f32) * 0.085;
                surfaces.push(
                    GlassSurface::new()
                        .shape(Shape::Capsule)
                        .material(Material::ClearGlass)
                        .bounds(0.08, sy, 0.84, 0.062)
                        .blur(0.0)
                        .bevel(8.0)
                        .tint(tint[0], tint[1], tint[2], 0.28)
                        .style_mode(is_light)
                        .pointer_pos(ptr[0], ptr[1]),
                );
                let fill_w = (0.84 * val).max(0.07);
                surfaces.push(
                    GlassSurface::new()
                        .shape(Shape::Capsule)
                        .material(Material::LiquidGlass)
                        .bounds(0.08, sy, fill_w, 0.062)
                        .blur(0.0)
                        .refraction(16.0)
                        .dispersion(0.10)
                        .bevel(10.0)
                        .tint(accent[0], accent[1], accent[2], 0.65)
                        .style_mode(is_light)
                        .pointer_pos(ptr[0], ptr[1]),
                );
                self.hit_regions.push(HitRegion {
                    x: 0.08,
                    y: sy,
                    w: 0.84,
                    h: 0.062,
                    action: act,
                });
            }

            // Tarjetas de notificaciones
            for i in 0..self.notifications.len().min(2) {
                let ny = panel_y + 0.50 + (i as f32) * 0.095;
                surfaces.push(
                    GlassSurface::new()
                        .shape(Shape::RoundedRectangle { radius: 18.0 })
                        .material(Material::FrostedGlass)
                        .bounds(0.08, ny, 0.84, 0.08)
                        .blur(0.0)
                        .tint(tint[0], tint[1], tint[2], 0.36)
                        .style_mode(is_light)
                        .pointer_pos(ptr[0], ptr[1]),
                );
                self.hit_regions.push(HitRegion {
                    x: 0.08,
                    y: ny,
                    w: 0.84,
                    h: 0.08,
                    action: UiAction::DismissNotification(i),
                });
            }
        }

        // 5. Vista Multitarea / Ventanas activas en PhanteonWM
        if self.view == ShellView::Recents || self.recents_spring.value > 0.05 {
            let rt = self.recents_spring.value.clamp(0.0, 1.0);
            let py = 1.02 - 0.88 * rt;
            surfaces.push(
                GlassSurface::new()
                    .shape(Shape::RoundedRectangle { radius: 28.0 })
                    .material(Material::Acrylic)
                    .bounds(0.05, py, 0.90, 0.66)
                    .blur(if self.power_save { 0.0 } else { 14.0 })
                    .tint(tint[0], tint[1], tint[2], tint[3] + 0.22)
                    .style_mode(is_light)
                    .pointer_pos(ptr[0], ptr[1]),
            );

            let count = self.compositor_snapshot.windows.len().min(4);
            for idx in 0..count {
                let wy = py + 0.11 + (idx as f32) * 0.125;
                let app_id = self.compositor_snapshot.windows[idx].app_id.clone();
                surfaces.push(
                    GlassSurface::new()
                        .shape(Shape::Squircle { radius: 20.0 })
                        .material(Material::LiquidGlass)
                        .bounds(0.09, wy, 0.66, 0.10)
                        .blur(0.0)
                        .refraction(10.0)
                        .tint(accent[0], accent[1], accent[2], 0.34)
                        .style_mode(is_light)
                        .pointer_pos(ptr[0], ptr[1]),
                );
                self.hit_regions.push(HitRegion {
                    x: 0.09,
                    y: wy,
                    w: 0.66,
                    h: 0.10,
                    action: UiAction::ActivateWindow(app_id.clone()),
                });

                // Botón cerrar ventana
                surfaces.push(
                    GlassSurface::new()
                        .shape(Shape::Circle)
                        .material(Material::ClearGlass)
                        .bounds(0.78, wy + 0.015, 0.12, 0.07)
                        .blur(0.0)
                        .tint(0.95, 0.25, 0.25, 0.48)
                        .style_mode(is_light)
                        .pointer_pos(ptr[0], ptr[1]),
                );
                self.hit_regions.push(HitRegion {
                    x: 0.78,
                    y: wy + 0.015,
                    w: 0.12,
                    h: 0.07,
                    action: UiAction::CloseWindow(app_id),
                });
            }

            // Botón volver a Home
            surfaces.push(
                GlassSurface::new()
                    .shape(Shape::Capsule)
                    .material(Material::LiquidGlass)
                    .bounds(0.30, py + 0.57, 0.40, 0.065)
                    .blur(0.0)
                    .tint(accent[0], accent[1], accent[2], 0.45)
                    .style_mode(is_light)
                    .pointer_pos(ptr[0], ptr[1]),
            );
            self.hit_regions.push(HitRegion {
                x: 0.30,
                y: py + 0.57,
                w: 0.40,
                h: 0.065,
                action: UiAction::GoHome,
            });
        }

        surfaces
    }

    /// Renderiza tipografía Quicksand e iconos vectoriales en la textura overlay RGBA8.
    pub fn paint_overlay(&self, buf: &mut [u8], width: u32, height: u32) {
        buf.fill(0);
        let w = width as f32;
        let h = height as f32;
        let tp = self.palette.text_primary;
        let ts = self.palette.text_secondary;
        let sh = self.palette.text_shadow;

        // 1. Pantalla de bloqueo
        if self.view == ShellView::LockScreen || self.lock_spring.value > 0.05 {
            let t = self.lock_spring.value.clamp(0.0, 1.0);
            let y_off = (1.0 - t) * -0.95 * h;

            self.font.draw_text_centered(
                buf,
                width,
                height,
                &self.clock_text,
                w * 0.5,
                h * 0.24 + y_off,
                Tokens::TYPE_CLOCK * 1.4,
                tp,
                sh,
                FontWeight::Bold,
            );
            self.font.draw_text_centered(
                buf,
                width,
                height,
                &self.date_text,
                w * 0.5,
                h * 0.33 + y_off,
                Tokens::TYPE_TITLE,
                ts,
                sh,
                FontWeight::Medium,
            );
            self.font.draw_text_centered(
                buf,
                width,
                height,
                "UKI Verificada · SELinux Activo",
                w * 0.5,
                h * 0.42 + y_off,
                Tokens::TYPE_BODY_SM,
                self.palette.primary_rgba,
                sh,
                FontWeight::SemiBold,
            );
            UIFont::draw_lock_icon(
                buf,
                width,
                height,
                w * 0.27,
                h * 0.862 + y_off,
                tp,
            );
            self.font.draw_text_centered(
                buf,
                width,
                height,
                "Tocar para desbloquear",
                w * 0.54,
                h * 0.862 + y_off,
                Tokens::TYPE_BODY,
                tp,
                sh,
                FontWeight::SemiBold,
            );
            return;
        }

        // 2. Barra de estado + Magic Capsule
        self.font.draw_text_centered_y(
            buf,
            width,
            height,
            &self.clock_text,
            w * 0.055,
            h * 0.04,
            Tokens::TYPE_BODY,
            tp,
            sh,
            FontWeight::Bold,
        );

        let island_t = self.island_spring.value.clamp(0.0, 1.0);
        let island_cy = h * (0.04 + 0.022 * island_t);
        let island_label = if self.island_expanded {
            &self.status_banner
        } else if let Some(ref active) = self.compositor_snapshot.active_app_id {
            active.as_str()
        } else {
            "CosmicOS"
        };
        self.font.draw_text_centered(
            buf,
            width,
            height,
            island_label,
            w * 0.5,
            island_cy,
            if self.island_expanded {
                Tokens::TYPE_BODY_SM
            } else {
                Tokens::TYPE_CAPTION
            },
            Tokens::TEXT_PRIMARY,
            Tokens::TEXT_SHADOW,
            FontWeight::SemiBold,
        );

        let bat_label = format!("{}%", self.battery_pct);
        self.font.draw_text_centered_y(
            buf,
            width,
            height,
            &bat_label,
            w * 0.83,
            h * 0.04,
            Tokens::TYPE_CAPTION,
            tp,
            sh,
            FontWeight::SemiBold,
        );
        UIFont::draw_battery_capsule(
            buf,
            width,
            height,
            w * 0.92,
            h * 0.04,
            f32::from(self.battery_pct) / 100.0,
            tp,
        );

        // 3. Tarjetas Hero (Reloj + Sistema)
        let base_y = 0.095 + 0.04 * island_t;
        self.font.draw_text_centered_y(
            buf,
            width,
            height,
            &self.clock_text,
            w * 0.09,
            h * (base_y + 0.07),
            Tokens::TYPE_CLOCK,
            tp,
            sh,
            FontWeight::Bold,
        );
        self.font.draw_text_centered_y(
            buf,
            width,
            height,
            &self.date_text,
            w * 0.09,
            h * (base_y + 0.135),
            Tokens::TYPE_BODY_SM,
            ts,
            sh,
            FontWeight::Medium,
        );

        UIFont::draw_cpu_icon(
            buf,
            width,
            height,
            w * 0.70,
            h * (base_y + 0.065),
            self.palette.primary_rgba,
        );
        self.font.draw_text_centered(
            buf,
            width,
            height,
            "Vulkan",
            w * 0.785,
            h * (base_y + 0.12),
            Tokens::TYPE_BODY_SM,
            tp,
            sh,
            FontWeight::Bold,
        );
        self.font.draw_text_centered(
            buf,
            width,
            height,
            self.preset.label(),
            w * 0.785,
            h * (base_y + 0.155),
            Tokens::TYPE_CAPTION,
            ts,
            sh,
            FontWeight::Regular,
        );

        // 4. Grid de Apps
        let cols = 4;
        let grid_y = base_y + 0.22;
        let cell_w = 0.205;
        let cell_h = 0.135;
        let x_gap = 0.025;
        let y_gap = 0.032;

        for (idx, app) in self.apps.iter().enumerate() {
            let col = (idx % cols) as f32;
            let row = (idx / cols) as f32;
            let cx = (0.05 + col * (cell_w + x_gap) + cell_w * 0.5) * w;
            let cy = (grid_y + row * (cell_h + y_gap) + cell_h * 0.5) * h;

            draw_app_icon(&self.font, buf, width, height, app.icon, cx, cy - h * 0.012, 26.0, tp);
            self.font.draw_text_centered(
                buf,
                width,
                height,
                app.label,
                cx,
                cy + h * 0.048,
                Tokens::TYPE_CAPTION,
                tp,
                sh,
                FontWeight::SemiBold,
            );
        }

        // 5. Iconos del Dock flotante
        UIFont::draw_terminal_icon(buf, width, height, w * 0.192, h * 0.90, tp);
        UIFont::draw_folder_icon(buf, width, height, w * 0.397, h * 0.90, tp);
        UIFont::draw_ram_icon(buf, width, height, w * 0.602, h * 0.90, tp);
        UIFont::draw_settings_icon(buf, width, height, w * 0.807, h * 0.90, tp);

        // 6. Texto del Centro de Control
        if self.view == ShellView::ControlCenter || self.control_spring.value > 0.05 {
            let ct = self.control_spring.value.clamp(0.0, 1.0);
            let panel_y = -0.80 + 0.88 * ct;

            self.font.draw_text_centered_y(
                buf,
                width,
                height,
                "Centro de Control",
                w * 0.09,
                h * (panel_y + 0.035),
                Tokens::TYPE_TITLE,
                tp,
                sh,
                FontWeight::Bold,
            );

            let labels = [
                if self.wifi_on { "Wi-Fi · Activo" } else { "Wi-Fi · Apagado" },
                if self.bt_on { "Bluetooth · Listo" } else { "Bluetooth · Off" },
                if self.power_save { "Eco GPU · Activo" } else { "Eco GPU · Normal" },
                if self.dark_mode { "Tema · Oscuro" } else { "Tema · Claro" },
            ];
            for (i, txt) in labels.into_iter().enumerate() {
                let col = (i % 2) as f32;
                let row = (i / 2) as f32;
                let cx = (0.08 + col * 0.43 + 0.20) * w;
                let cy = (panel_y + 0.07 + row * 0.11 + 0.044) * h;
                self.font.draw_text_centered(
                    buf,
                    width,
                    height,
                    txt,
                    cx,
                    cy,
                    Tokens::TYPE_BODY_SM,
                    tp,
                    sh,
                    FontWeight::SemiBold,
                );
            }

            let b_txt = format!("Brillo  {}%", (self.brightness * 100.0).round() as u32);
            self.font.draw_text_centered_y(
                buf,
                width,
                height,
                &b_txt,
                w * 0.12,
                h * (panel_y + 0.341),
                Tokens::TYPE_BODY_SM,
                tp,
                sh,
                FontWeight::SemiBold,
            );
            let v_txt = format!("Volumen {}%", (self.volume * 100.0).round() as u32);
            self.font.draw_text_centered_y(
                buf,
                width,
                height,
                &v_txt,
                w * 0.12,
                h * (panel_y + 0.426),
                Tokens::TYPE_BODY_SM,
                tp,
                sh,
                FontWeight::SemiBold,
            );

            for (i, (title, body)) in self.notifications.iter().take(2).enumerate() {
                let ny = panel_y + 0.50 + (i as f32) * 0.095;
                UIFont::draw_bell_icon(buf, width, height, w * 0.13, h * (ny + 0.04), 18.0, self.palette.primary_rgba);
                self.font.draw_text_centered_y(
                    buf,
                    width,
                    height,
                    title,
                    w * 0.18,
                    h * (ny + 0.025),
                    Tokens::TYPE_BODY_SM,
                    tp,
                    sh,
                    FontWeight::Bold,
                );
                self.font.draw_text_centered_y(
                    buf,
                    width,
                    height,
                    body,
                    w * 0.18,
                    h * (ny + 0.055),
                    Tokens::TYPE_CAPTION,
                    ts,
                    sh,
                    FontWeight::Regular,
                );
            }
        }

        // 7. Texto de Multitarea / Recents
        if self.view == ShellView::Recents || self.recents_spring.value > 0.05 {
            let rt = self.recents_spring.value.clamp(0.0, 1.0);
            let py = 1.02 - 0.88 * rt;
            self.font.draw_text_centered_y(
                buf,
                width,
                height,
                "Apps en Segundo Plano",
                w * 0.10,
                h * (py + 0.05),
                Tokens::TYPE_TITLE,
                tp,
                sh,
                FontWeight::Bold,
            );
            if self.compositor_snapshot.windows.is_empty() {
                self.font.draw_text_centered(
                    buf,
                    width,
                    height,
                    "No hay ventanas abiertas todavía",
                    w * 0.50,
                    h * (py + 0.30),
                    Tokens::TYPE_BODY,
                    ts,
                    sh,
                    FontWeight::Medium,
                );
            } else {
                for (idx, win) in self.compositor_snapshot.windows.iter().take(4).enumerate() {
                    let wy = py + 0.11 + (idx as f32) * 0.125;
                    self.font.draw_text_centered_y(
                        buf,
                        width,
                        height,
                        &win.title,
                        w * 0.13,
                        h * (wy + 0.036),
                        Tokens::TYPE_BODY,
                        tp,
                        sh,
                        FontWeight::Bold,
                    );
                    self.font.draw_text_centered_y(
                        buf,
                        width,
                        height,
                        &win.app_id,
                        w * 0.13,
                        h * (wy + 0.068),
                        Tokens::TYPE_CAPTION,
                        ts,
                        sh,
                        FontWeight::Regular,
                    );
                    UIFont::draw_close_icon(
                        buf,
                        width,
                        height,
                        w * 0.84,
                        h * (wy + 0.05),
                        18.0,
                        tp,
                    );
                }
            }
            self.font.draw_text_centered(
                buf,
                width,
                height,
                "Volver al Inicio",
                w * 0.50,
                h * (py + 0.602),
                Tokens::TYPE_BODY,
                tp,
                sh,
                FontWeight::Bold,
            );
        }
    }
}

fn draw_app_icon(
    _font: &UIFont,
    buf: &mut [u8],
    w: u32,
    h: u32,
    icon: AppIconKind,
    cx: f32,
    cy: f32,
    _size: f32,
    color: [u8; 4],
) {
    match icon {
        AppIconKind::Terminal => {
            UIFont::draw_terminal_icon(buf, w, h, cx, cy, color);
        }
        AppIconKind::Browser => {
            UIFont::draw_browser_icon(buf, w, h, cx, cy, color);
        }
        AppIconKind::Files => {
            UIFont::draw_folder_icon(buf, w, h, cx, cy, color);
        }
        AppIconKind::Settings => {
            UIFont::draw_settings_icon(buf, w, h, cx, cy, color);
        }
        AppIconKind::Music => {
            UIFont::draw_music_icon(buf, w, h, cx, cy, color);
        }
        AppIconKind::Calendar => {
            UIFont::draw_calendar_icon(buf, w, h, cx, cy, color);
        }
        AppIconKind::Lock => {
            UIFont::draw_lock_icon(buf, w, h, cx, cy, color);
        }
        AppIconKind::Store => {
            UIFont::draw_ram_icon(buf, w, h, cx, cy, color);
        }
    }
}

fn current_clock_strings() -> (String, String) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let total_mins = (secs / 60) % (24 * 60);
    let hour = total_mins / 60;
    let min = total_mins % 60;
    (format!("{hour:02}:{min:02}"), "CosmicOS · Event Horizon".to_string())
}

fn read_battery_percent() -> Option<u8> {
    let entries = std::fs::read_dir("/sys/class/power_supply").ok()?;
    for entry in entries.flatten() {
        let cap_path = entry.path().join("capacity");
        if let Ok(raw) = std::fs::read_to_string(cap_path) {
            if let Ok(val) = raw.trim().parse::<u8>() {
                return Some(val.min(100));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_ui_builds_surfaces_and_handles_touch_interactions() {
        let mut shell = ShellState::new(WallpaperPreset::NebulaIndigo, false);
        let surfaces = shell.build_surfaces(720, 1440);
        assert!(surfaces.len() >= 10);

        // Pulsar Magic Capsule
        shell.trigger_action(UiAction::ToggleIsland);
        assert!(shell.island_expanded);

        // Abrir y cerrar Centro de Control
        shell.trigger_action(UiAction::OpenControlCenter);
        assert_eq!(shell.view, ShellView::ControlCenter);
        let ctrl_surfaces = shell.build_surfaces(720, 1440);
        assert!(ctrl_surfaces.len() > surfaces.len());

        // Avanzar resortes hasta reposo
        for _ in 0..180 {
            shell.tick_animations(0.016);
        }
        assert!(shell.is_at_rest());

        // Pintar overlay RGBA8 sin panics
        let mut overlay = vec![0u8; 720 * 1440 * 4];
        shell.paint_overlay(&mut overlay, 720, 1440);
        assert!(overlay.iter().any(|&b| b != 0));
    }
}
