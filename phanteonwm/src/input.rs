// SPDX-License-Identifier: GPL-3.0-or-later

//! Procesamiento unificado de entrada (teclado, puntero y pantalla táctil) para PhanteonWM.

use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, InputBackend, InputEvent,
        KeyState, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent, PointerMotionEvent,
        TouchEvent,
    },
    desktop::layer_map_for_output,
    input::{
        keyboard::{FilterResult, Keysym},
        pointer::{AxisFrame, ButtonEvent, MotionEvent},
        touch::{DownEvent, MotionEvent as TouchMotionEvent, UpEvent},
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, SERIAL_COUNTER},
    wayland::{seat::WaylandFocus, shell::wlr_layer::Layer},
};

use crate::gestures::{GestureDecision, TouchGestureAction};
use crate::state::PhanteonState;

/// Acciones globales interceptadas por PhanteonWM antes de pasar a las apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemKeyAction {
    QuitCompositor,
    SwitchVt(i32),
    GoHome,
}

/// Procesa un evento de entrada genérico (de `winit` o `libinput`).
pub fn handle_input_event<B: InputBackend>(
    state: &mut PhanteonState,
    event: InputEvent<B>,
    pointer_pos: &mut Point<f64, Logical>,
) {
    let output_size = state.output_logical_size();
    let time_msec = |ts: u64| ts as u32;

    match event {
        InputEvent::Keyboard { event } => {
            let serial = SERIAL_COUNTER.next_serial();
            let time = Event::time_msec(&event);
            let keyboard = state.keyboard.clone();
            let action = keyboard.input::<SystemKeyAction, _>(
                state,
                event.key_code(),
                event.state(),
                serial,
                time,
                |_state, modifiers, keysym_handle| {
                    if event.state() != KeyState::Pressed {
                        return FilterResult::Forward;
                    }
                    let raw = keysym_handle.modified_sym();
                    if modifiers.ctrl && modifiers.alt && raw == Keysym::BackSpace {
                        return FilterResult::Intercept(SystemKeyAction::QuitCompositor);
                    }
                    if modifiers.ctrl && modifiers.alt {
                        let vt = match raw {
                            Keysym::XF86_Switch_VT_1 | Keysym::F1 => Some(1),
                            Keysym::XF86_Switch_VT_2 | Keysym::F2 => Some(2),
                            Keysym::XF86_Switch_VT_3 | Keysym::F3 => Some(3),
                            Keysym::XF86_Switch_VT_4 | Keysym::F4 => Some(4),
                            Keysym::XF86_Switch_VT_5 | Keysym::F5 => Some(5),
                            _ => None,
                        };
                        if let Some(vt_num) = vt {
                            return FilterResult::Intercept(SystemKeyAction::SwitchVt(vt_num));
                        }
                    }
                    if modifiers.logo && raw == Keysym::Escape {
                        return FilterResult::Intercept(SystemKeyAction::GoHome);
                    }
                    FilterResult::Forward
                },
            );

            match action {
                Some(SystemKeyAction::QuitCompositor) => {
                    log::info!("[PhanteonWM/Input] Atajo Ctrl+Alt+Backspace: cerrando compositor");
                    state.running = false;
                }
                Some(SystemKeyAction::GoHome) => {
                    state.handle_gesture_action(TouchGestureAction::GoHome);
                }
                Some(SystemKeyAction::SwitchVt(vt)) => {
                    log::info!("[PhanteonWM/Input] Cambio de VT solicitado -> VT {}", vt);
                }
                None => {}
            }
        }

        InputEvent::PointerMotion { event } => {
            let delta = event.delta();
            pointer_pos.x = (pointer_pos.x + delta.x).clamp(0.0, f64::from(output_size.w));
            pointer_pos.y = (pointer_pos.y + delta.y).clamp(0.0, f64::from(output_size.h));
            dispatch_pointer_motion(state, *pointer_pos, Event::time_msec(&event));
        }

        InputEvent::PointerMotionAbsolute { event } => {
            let pos = event.position_transformed(output_size);
            *pointer_pos = pos;
            dispatch_pointer_motion(state, *pointer_pos, Event::time_msec(&event));
        }

        InputEvent::PointerButton { event } => {
            let serial = SERIAL_COUNTER.next_serial();
            let button = event.button_code();
            let button_state = event.state();

            if button_state == ButtonState::Pressed {
                if let Some((surf, _)) = surface_under(state, *pointer_pos) {
                    if !state.session_locked {
                        let raised = state
                            .space
                            .elements()
                            .find(|w| w.wl_surface().as_deref() == Some(&surf))
                            .cloned();
                        if let Some(win) = raised {
                            state.space.raise_element(&win, true);
                        }
                    }
                    state.focus_surface(Some(surf));
                }
            }

            let pointer = state.pointer.clone();
            pointer.button(
                state,
                &ButtonEvent {
                    button,
                    state: button_state,
                    serial,
                    time: Event::time_msec(&event),
                },
            );
            pointer.frame(state);
        }

        InputEvent::PointerAxis { event } => {
            let source = event.source();
            let horizontal = event.amount(Axis::Horizontal).unwrap_or(0.0);
            let vertical = event.amount(Axis::Vertical).unwrap_or(0.0);
            let mut frame = AxisFrame::new(Event::time_msec(&event)).source(source);
            if horizontal != 0.0 {
                frame = frame.value(Axis::Horizontal, horizontal);
            }
            if vertical != 0.0 {
                frame = frame.value(Axis::Vertical, vertical);
            }
            if source == AxisSource::Finger {
                if event.amount(Axis::Horizontal) == Some(0.0) {
                    frame = frame.stop(Axis::Horizontal);
                }
                if event.amount(Axis::Vertical) == Some(0.0) {
                    frame = frame.stop(Axis::Vertical);
                }
            }
            let pointer = state.pointer.clone();
            pointer.axis(state, frame);
            pointer.frame(state);
        }

        InputEvent::TouchDown { event } => {
            let slot = i32::from(event.slot());
            let pos = event.position_transformed(output_size);
            match state.gestures.on_touch_down(slot, pos, output_size) {
                GestureDecision::ClaimedByCompositor | GestureDecision::Triggered(_) => {}
                GestureDecision::PassToClient => {
                    let serial = SERIAL_COUNTER.next_serial();
                    let under = surface_under(state, pos);
                    if let Some((ref surf, _)) = under {
                        state.focus_surface(Some(surf.clone()));
                    }
                    let touch = state.touch.clone();
                    touch.down(
                        state,
                        under,
                        &DownEvent {
                            slot: event.slot(),
                            location: pos,
                            serial,
                            time: time_msec(Event::time(&event)),
                        },
                    );
                }
            }
        }

        InputEvent::TouchMotion { event } => {
            let slot = i32::from(event.slot());
            let pos = event.position_transformed(output_size);
            match state.gestures.on_touch_motion(slot, pos) {
                GestureDecision::Triggered(action) => {
                    state.handle_gesture_action(action);
                }
                GestureDecision::ClaimedByCompositor => {}
                GestureDecision::PassToClient => {
                    let touch = state.touch.clone();
                    touch.motion(
                        state,
                        None,
                        &TouchMotionEvent {
                            slot: event.slot(),
                            location: pos,
                            time: time_msec(Event::time(&event)),
                        },
                    );
                }
            }
        }

        InputEvent::TouchUp { event } => {
            let slot = i32::from(event.slot());
            if !state.gestures.on_touch_end(slot) {
                let serial = SERIAL_COUNTER.next_serial();
                let touch = state.touch.clone();
                touch.up(
                    state,
                    &UpEvent {
                        slot: event.slot(),
                        serial,
                        time: time_msec(Event::time(&event)),
                    },
                );
            }
        }

        InputEvent::TouchCancel { event } => {
            let slot = i32::from(event.slot());
            if !state.gestures.on_touch_end(slot) {
                let touch = state.touch.clone();
                touch.cancel(state);
            }
        }

        InputEvent::TouchFrame { .. } => {
            let touch = state.touch.clone();
            touch.frame(state);
        }

        _ => {}
    }
}

fn dispatch_pointer_motion(state: &mut PhanteonState, pos: Point<f64, Logical>, time: u32) {
    let serial = SERIAL_COUNTER.next_serial();
    let under = surface_under(state, pos);
    let pointer = state.pointer.clone();
    pointer.motion(
        state,
        under,
        &MotionEvent {
            location: pos,
            serial,
            time,
        },
    );
    pointer.frame(state);
}

/// Encuentra la superficie Wayland (y su origen lógico) bajo una coordenada respetando el orden Z:
/// 1. `SessionLock` (si la sesión está bloqueada)
/// 2. Capas `Overlay` y `Top` (`wlr-layer-shell`)
/// 3. Ventanas `xdg_toplevel` en `Space`
/// 4. Capas `Bottom` y `Background` (CreationDE wallpaper / launcher)
pub fn surface_under(
    state: &PhanteonState,
    pos: Point<f64, Logical>,
) -> Option<(WlSurface, Point<f64, Logical>)> {
    if state.session_locked {
        if let Some(lock_surf) = &state.lock_surface {
            return Some((lock_surf.wl_surface().clone(), (0.0, 0.0).into()));
        }
        return None;
    }

    let map = layer_map_for_output(&state.output);
    for layer_kind in [Layer::Overlay, Layer::Top] {
        if let Some(ls) = map.layers_on(layer_kind).next() {
            if let Some(geom) = map.layer_geometry(ls) {
                if geom.to_f64().contains(pos) {
                    return Some((ls.wl_surface().clone(), geom.loc.to_f64()));
                }
            }
        }
    }
    drop(map);

    if let Some((window, win_loc)) = state.space.element_under(pos) {
        if let Some(wl) = window.wl_surface() {
            return Some((wl.into_owned(), win_loc.to_f64()));
        }
    }

    let map = layer_map_for_output(&state.output);
    for layer_kind in [Layer::Bottom, Layer::Background] {
        if let Some(ls) = map.layers_on(layer_kind).next() {
            if let Some(geom) = map.layer_geometry(ls) {
                if geom.to_f64().contains(pos) {
                    return Some((ls.wl_surface().clone(), geom.loc.to_f64()));
                }
            }
        }
    }

    None
}
