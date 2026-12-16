//! nw-screen-pets: pets card, settings panel, card pets layer, desktop overlay
//! view (app/src/pets/*, app/src/components/Pets.jsx, app/electron/pets.js UI side).
//! Owner: W4-PETS (wave 4). Public signatures are CONTROLLER-FROZEN.

use std::path::Path;

use gpui::{AnyElement, App, IntoElement, ParentElement, Styled, Window, div};
use nw_ui_state::{Cx, UiState};

fn placeholder(name: &str) -> AnyElement {
    div()
        .p(nw_ui_kit::sx(8.))
        .child(format!("[{name}]"))
        .into_any_element()
}

/// Pets runtime: roster store (`netwatch.pets.v1`), the card world, the
/// overlay world, decoded GIF frames. GPUI-free state; render fns read it.
pub struct PetsRuntime {
    _p: (),
}

impl PetsRuntime {
    /// Load roster from `<data_dir>/pets.json` and species from `assets_dir`
    /// (`app/assets/pets` layout). Missing/corrupt files = empty roster.
    pub fn load(data_dir: &Path, assets_dir: &Path) -> Self {
        let _ = (data_dir, assets_dir);
        Self { _p: () }
    }
    /// Apply one `Action::Pets(op)` payload; returns true if state changed
    /// (the runtime persists it itself).
    pub fn apply(&mut self, op: &serde_json::Value) -> bool {
        let _ = op;
        false
    }
    /// Advance both worlds; returns true while anything moves (keep animating).
    pub fn tick(&mut self, now_ms: f64) -> bool {
        let _ = now_ms;
        false
    }
    /// Card rects in window design px (PetLayer platforms).
    pub fn set_cards(&mut self, rects: &[nw_pets_engine::PaneRect]) {
        let _ = rects;
    }
    /// Displays for the overlay world (virtual-desktop coords, design px).
    pub fn set_displays(&mut self, displays: Vec<nw_pets_engine::Display>) {
        let _ = displays;
    }
    /// True when any pet is in desktop (overlay) mode: the app opens the
    /// overlay window.
    pub fn wants_overlay(&self) -> bool {
        false
    }
}

/// The Pets card in Full mode.
pub fn pets_card(
    s: &UiState,
    rt: &PetsRuntime,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
) -> AnyElement {
    let _ = (s, rt, cx, window, app);
    placeholder("pets_card")
}

/// Settings panel (Sheet::Pets).
pub fn pets_settings(
    s: &UiState,
    rt: &PetsRuntime,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
) -> AnyElement {
    let _ = (s, rt, cx, window, app);
    placeholder("pets_settings")
}

/// Pets walking on cards, absolutely positioned over the shell.
pub fn card_pets_layer(
    rt: &PetsRuntime,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
) -> AnyElement {
    let _ = (rt, cx, window, app);
    div().into_any_element()
}

/// Root content of the transparent desktop overlay window.
pub fn overlay_view(rt: &PetsRuntime, cx: &Cx, window: &mut Window, app: &mut App) -> AnyElement {
    let _ = (rt, cx, window, app);
    div().into_any_element()
}
