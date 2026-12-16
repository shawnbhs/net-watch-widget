//! nw-screen-compact: TitleCard (App.jsx:788-849) + Compact mode (App.jsx:2023-2086).
//! Owner: W4-COMPACT (wave 4). Public signatures are CONTROLLER-FROZEN: keep every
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

/// Title card shown above Compact AND Full (drag handle, clock, status).
pub fn title_card(s: &UiState, cx: &Cx, window: &mut Window, app: &mut App) -> AnyElement {
    let _ = (s, cx, window, app);
    placeholder("title_card")
}

/// Compact mode body (between TitleCard and Footer).
pub fn compact(s: &UiState, cx: &Cx, window: &mut Window, app: &mut App) -> AnyElement {
    let _ = (s, cx, window, app);
    placeholder("compact")
}
