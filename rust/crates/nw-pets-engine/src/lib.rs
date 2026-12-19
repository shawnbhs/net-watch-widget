//! nw-pets-engine: pure, deterministic port of the desktop/card pets.
//!
//! * [`engine`] - `app/src/pets/engine.js` (`Pet`, `World`, constants, sizing chain).
//! * [`pointer`] - `bindPointer` gesture state machine (`engine.js:1941-2044`).
//! * [`store`] - `app/src/pets/store.jsx` settings model and the `netwatch.pets.v1` shape.
//!
//! No GPUI, no clock, no global RNG: the host passes `now`/`dt`, pointer events, world/display
//! rects and cursor position, and gets back a render list and gesture events. Randomness is a
//! seeded [`fastrand::Rng`] owned by the world, so runs are reproducible.

pub mod engine;
pub mod manifest;
pub mod pointer;
pub mod store;

pub use engine::*;
pub use pointer::{DRAG_SLOP, Gesture, PointerBinding, PointerEvent, PointerResult};
