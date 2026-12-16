//! Pets overlay window (app/src/pets/overlay.js + electron overlay side).
//! STUB written by the controller (frozen contract); owner W4d-OVERLAY fills it.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::App;
use nw_screen_pets::PetsRuntime;

/// The transparent, click-through desktop window screen-mode pets roam in.
#[derive(Default)]
pub struct Overlay {}

impl Overlay {
    pub fn new() -> Self {
        Self::default()
    }

    /// Call after every pets tick/apply and on display change: opens, moves
    /// or closes the overlay window per `wants_overlay()` / `overlay_bounds()`.
    /// Pointer ops in the overlay are applied straight to `pets` (shared with
    /// AppView, which must hold pets as `Rc<RefCell<PetsRuntime>>`).
    pub fn sync(&mut self, pets: &Rc<RefCell<PetsRuntime>>, cx: &mut App) {
        let _ = (pets, cx);
    }
}
