//! `bindPointer` (`engine.js:1941-2044`): the press/drag/click gesture machine, minus the DOM.
//!
//! The host feeds [`PointerEvent`]s in world coordinates; returned [`Gesture`]s are what JS
//! reported through `onGesture(kind, pet)`. `handled` mirrors `preventDefault`/`stopPropagation`
//! (the host should not let the event reach the cards underneath, and should capture the pointer
//! on a handled `Down`).

use crate::engine::{Mode, World};

/// `engine.js:1942` — how far a press may wander before it is a drag.
pub const DRAG_SLOP: f64 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq)]
/// `engine.js:2027-2033` (stage listeners).
pub enum PointerEvent {
    /// `pointerdown`; `button` 0 = primary.
    Down {
        x: f64,
        y: f64,
        button: u8,
    },
    Move {
        x: f64,
        y: f64,
    },
    /// `pointerup` and `pointercancel`.
    Up {
        x: f64,
        y: f64,
    },
    DoubleClick {
        x: f64,
        y: f64,
    },
    ContextMenu {
        x: f64,
        y: f64,
    },
    Wheel {
        x: f64,
        y: f64,
        delta_y: f64,
    },
}

/// `onGesture(kind, pet)`.
#[derive(Clone, Debug, PartialEq, Eq)]
/// `engine.js:1956` (`say(kind, pet)`).
pub enum Gesture {
    Drop(String),
    Poke(String),
    Swap(String),
    Chase(String),
    Hop(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Origin {
    x: f64,
    y: f64,
}

/// One binding per world (the closure state of `bindPointer`).
#[derive(Clone, Debug, Default)]
/// `engine.js:1957-1960` (closure state).
pub struct PointerBinding {
    pressed: Option<String>,
    origin: Option<Origin>,
    moved: bool,
    dragging: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
/// `engine.js:1969-1970` (`preventDefault`/`stopPropagation`).
pub struct PointerResult {
    pub gesture: Option<Gesture>,
    /// `preventDefault` + `stopPropagation` were called.
    pub handled: bool,
}

impl PointerBinding {
    /// `engine.js:1955` (`bindPointer`).
    pub fn new() -> Self {
        Self::default()
    }

    /// Pet id currently being dragged, if any.
    ///
    /// Source: `engine.js:1960` (`let dragging`).
    pub fn dragging(&self) -> Option<&str> {
        self.dragging.as_deref()
    }

    /// `engine.js:1962-2024` (`down`/`move`/`up`/`dbl`/`menu`/`wheel`).
    pub fn handle(&mut self, world: &mut World, ev: PointerEvent) -> PointerResult {
        let mut out = PointerResult::default();
        match ev {
            PointerEvent::Down { x, y, button } => {
                if button != 0 {
                    return out;
                }
                let Some(id) = world.pet_at(x, y).map(|p| p.id.clone()) else {
                    return out;
                };
                self.pressed = Some(id);
                self.origin = Some(Origin { x, y });
                self.moved = false;
                out.handled = true;
            }
            PointerEvent::Move { x, y } => {
                world.set_cursor(x, y, true);
                if let Some(id) = self.dragging.clone() {
                    world.drag_to(&id, x, y);
                    return out;
                }
                let (Some(id), Some(o)) = (self.pressed.clone(), self.origin) else {
                    return out;
                };
                if self.moved || (x - o.x).hypot(y - o.y) <= DRAG_SLOP {
                    return out;
                }
                self.moved = true;
                world.grab(&id, o.x, o.y);
                self.dragging = Some(id);
            }
            PointerEvent::Up { .. } => {
                if let Some(id) = self.dragging.clone() {
                    world.release(&id);
                    out.gesture = Some(Gesture::Drop(id));
                } else if let Some(id) = self.pressed.clone()
                    && !self.moved
                {
                    world.poke(&id);
                    out.gesture = Some(Gesture::Poke(id));
                }
                self.pressed = None;
                self.dragging = None;
                self.moved = false;
            }
            PointerEvent::DoubleClick { x, y } => {
                if let Some(id) = world.pet_at(x, y).map(|p| p.id.clone()) {
                    out.handled = true;
                    out.gesture = Some(Gesture::Swap(id));
                }
            }
            PointerEvent::ContextMenu { x, y } => {
                let Some((id, mode)) = world.pet_at(x, y).map(|p| (p.id.clone(), p.mode)) else {
                    return out;
                };
                out.handled = true;
                if mode == Mode::Free {
                    world.toggle_chase(&id);
                    out.gesture = Some(Gesture::Chase(id));
                } else if world.step(&id, -1) {
                    out.gesture = Some(Gesture::Hop(id));
                }
            }
            PointerEvent::Wheel { x, y, delta_y } => {
                let Some((id, mode)) = world.pet_at(x, y).map(|p| (p.id.clone(), p.mode)) else {
                    return out;
                };
                if mode == Mode::Free {
                    return out;
                }
                out.handled = true;
                world.step(&id, if delta_y > 0.0 { 1 } else { -1 });
            }
        }
        out
    }
}
