//! nw-screen-mini: MiniBar docked tab (App.jsx:1717-1901).
//! Owner: W4-MINI (wave 4). Public signatures are CONTROLLER-FROZEN: keep every
//! `pub fn` name/params/return type; replace the placeholder bodies.
//! Read wave4/BRIEF.md "Screen rules".

use gpui::{AnyElement, App, IntoElement, ParentElement, Styled, Window, div};
use nw_ui_state::{Cx, UiState};

fn placeholder(name: &str) -> AnyElement {
    div()
        .p(nw_ui_kit::sx(8.))
        .child(format!("[{name}]"))
        .into_any_element()
}

/// The whole docked tab for `s.edge` (row on top/bottom, column on left/right).
pub fn mini_bar(s: &UiState, cx: &Cx, window: &mut Window, app: &mut App) -> AnyElement {
    let _ = (s, cx, window, app);
    placeholder("mini_bar")
}
