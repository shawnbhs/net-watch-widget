//! Render fns. PLACEHOLDER written by the controller at the wave-4 barrier so
//! the crate compiles; the W4b-PETS owner replaces every body.

use gpui::{AnyElement, App, IntoElement, ParentElement, Styled, Window, div};
use nw_ui_state::{Cx, UiState};

use crate::PetsRuntime;

fn placeholder(name: &str) -> AnyElement {
    div()
        .p(nw_ui_kit::sx(8.))
        .child(format!("[{name}]"))
        .into_any_element()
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
