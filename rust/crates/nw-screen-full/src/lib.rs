//! nw-screen-full: Full mode network cards (App.jsx:933-1010) + Quick checks (App.jsx:1236-1329).
//! Owner: W4-FULL (wave 4). Public signatures are CONTROLLER-FROZEN: keep every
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

/// The three `Pair`s: IP+Runflare, Local/gateway+Ping, Hardware+Timezone.
pub fn net_cards(s: &UiState, cx: &Cx, window: &mut Window, app: &mut App) -> AnyElement {
    let _ = (s, cx, window, app);
    placeholder("net_cards")
}

/// Quick checks card with the 5 lookup pills and Run.
pub fn checks_card(s: &UiState, cx: &Cx, window: &mut Window, app: &mut App) -> AnyElement {
    let _ = (s, cx, window, app);
    placeholder("checks_card")
}
