// SPDX-License-Identifier: GPL-3.0-or-later

//! Gestos de borde móviles con prioridad del compositor (`Docs/CosmicOS-spec.md` §9.2).
//!
//! - Los gestos que comienzan en los bordes de la pantalla pertenecen a PhanteonWM
//!   y nunca se reenvían a las aplicaciones si completan el deslizamiento.
//! - Borde inferior -> Ir a Home / CreationDE (o selector de apps).
//! - Borde superior -> Abrir panel rápido / centro de notificaciones.
//! - Borde lateral (izq/der) -> Navegación "Atrás".

use std::collections::HashMap;

use smithay::utils::{Logical, Point, Size};

/// Zona de borde donde inició un toque.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeZone {
    Bottom,
    Top,
    Left,
    Right,
}

/// Acción de sistema resultante de un gesto de borde.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchGestureAction {
    /// Deslizar desde abajo hacia arriba: volver a CreationDE (Home / tareas).
    GoHome,
    /// Deslizar desde arriba hacia abajo: panel de notificaciones / control.
    OpenNotifications,
    /// Deslizar desde el borde izquierdo o derecho hacia el centro: volver atrás.
    NavigateBack,
}

#[derive(Debug, Clone, Copy)]
struct ActiveEdgeTouch {
    zone: EdgeZone,
    start: Point<f64, Logical>,
    triggered: bool,
}

/// Resultado al procesar un evento táctil en el detector de bordes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GestureDecision {
    /// El toque no es un gesto de borde: pasarlo normalmente a la superficie enfocada.
    PassToClient,
    /// El compositor ha reclamado este dedo para un gesto de borde (retener eventos).
    ClaimedByCompositor,
    /// Se completó un gesto de sistema que el compositor debe ejecutar.
    Triggered(TouchGestureAction),
}

/// Detector de gestos táctiles de borde multi-slot.
#[derive(Debug)]
pub struct EdgeGestureDetector {
    edge_margin_px: f64,
    trigger_distance_px: f64,
    active_slots: HashMap<i32, ActiveEdgeTouch>,
}

impl Default for EdgeGestureDetector {
    fn default() -> Self {
        Self::new(28.0, 56.0)
    }
}

impl EdgeGestureDetector {
    pub fn new(edge_margin_px: f64, trigger_distance_px: f64) -> Self {
        Self {
            edge_margin_px,
            trigger_distance_px,
            active_slots: HashMap::new(),
        }
    }

    /// Evalúa un `TouchDown`. Si cae en un borde, PhanteonWM lo reclama de inmediato.
    pub fn on_touch_down(
        &mut self,
        slot_id: i32,
        pos: Point<f64, Logical>,
        output_size: Size<i32, Logical>,
    ) -> GestureDecision {
        let w = f64::from(output_size.w);
        let h = f64::from(output_size.h);

        let zone = if pos.y >= (h - self.edge_margin_px).max(0.0) {
            Some(EdgeZone::Bottom)
        } else if pos.y <= self.edge_margin_px {
            Some(EdgeZone::Top)
        } else if pos.x <= self.edge_margin_px {
            Some(EdgeZone::Left)
        } else if pos.x >= (w - self.edge_margin_px).max(0.0) {
            Some(EdgeZone::Right)
        } else {
            None
        };

        if let Some(zone) = zone {
            self.active_slots.insert(
                slot_id,
                ActiveEdgeTouch {
                    zone,
                    start: pos,
                    triggered: false,
                },
            );
            GestureDecision::ClaimedByCompositor
        } else {
            GestureDecision::PassToClient
        }
    }

    /// Evalúa desplazamiento del toque en un slot previamente reclamado.
    pub fn on_touch_motion(&mut self, slot_id: i32, pos: Point<f64, Logical>) -> GestureDecision {
        let Some(entry) = self.active_slots.get_mut(&slot_id) else {
            return GestureDecision::PassToClient;
        };

        if entry.triggered {
            return GestureDecision::ClaimedByCompositor;
        }

        let dx = pos.x - entry.start.x;
        let dy = pos.y - entry.start.y;
        let thresh = self.trigger_distance_px;

        let action = match entry.zone {
            EdgeZone::Bottom if dy <= -thresh => Some(TouchGestureAction::GoHome),
            EdgeZone::Top if dy >= thresh => Some(TouchGestureAction::OpenNotifications),
            EdgeZone::Left if dx >= thresh => Some(TouchGestureAction::NavigateBack),
            EdgeZone::Right if dx <= -thresh => Some(TouchGestureAction::NavigateBack),
            _ => None,
        };

        if let Some(act) = action {
            entry.triggered = true;
            GestureDecision::Triggered(act)
        } else {
            GestureDecision::ClaimedByCompositor
        }
    }

    /// Libera el estado de un slot cuando el usuario levanta el dedo o se cancela el toque.
    pub fn on_touch_end(&mut self, slot_id: i32) -> bool {
        self.active_slots.remove(&slot_id).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_bottom_home_swipe_and_passes_center_touches() {
        let mut detector = EdgeGestureDetector::default();
        let screen = Size::from((720, 1440));

        // Toque en el centro de la pantalla pasa al cliente
        assert_eq!(
            detector.on_touch_down(0, Point::from((360.0, 720.0)), screen),
            GestureDecision::PassToClient
        );

        // Toque en borde inferior queda reclamado por el compositor
        assert_eq!(
            detector.on_touch_down(1, Point::from((360.0, 1430.0)), screen),
            GestureDecision::ClaimedByCompositor
        );
        assert_eq!(
            detector.on_touch_motion(1, Point::from((360.0, 1340.0))),
            GestureDecision::Triggered(TouchGestureAction::GoHome)
        );
        assert!(detector.on_touch_end(1));
    }

    #[test]
    fn detects_top_notifications_and_side_back_swipes() {
        let mut detector = EdgeGestureDetector::default();
        let screen = Size::from((1080, 2400));

        assert_eq!(
            detector.on_touch_down(0, Point::from((500.0, 10.0)), screen),
            GestureDecision::ClaimedByCompositor
        );
        assert_eq!(
            detector.on_touch_motion(0, Point::from((500.0, 120.0))),
            GestureDecision::Triggered(TouchGestureAction::OpenNotifications)
        );
        assert!(detector.on_touch_end(0));

        assert_eq!(
            detector.on_touch_down(2, Point::from((1070.0, 1200.0)), screen),
            GestureDecision::ClaimedByCompositor
        );
        assert_eq!(
            detector.on_touch_motion(2, Point::from((980.0, 1200.0))),
            GestureDecision::Triggered(TouchGestureAction::NavigateBack)
        );
        assert!(detector.on_touch_end(2));
    }
}
