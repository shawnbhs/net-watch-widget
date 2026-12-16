//! nw-screen-accounts: AiAccounts two-pane panel (components/AiAccounts.jsx, 1596 lines).
//! Owner: W4-ACCTUI (wave 4). Public signatures are CONTROLLER-FROZEN: keep every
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

use nw_ui_kit::Dispatch;
use nw_ui_state::Action;

/// Retained pieces the panel needs across frames (text inputs for search and
/// rename, their focus handles). Created once by the app.
pub struct AccountsUi {
    pub dispatch: Dispatch<Action>,
}

impl AccountsUi {
    pub fn new(window: &mut Window, app: &mut App, dispatch: Dispatch<Action>) -> Self {
        let _ = (window, app);
        Self { dispatch }
    }
}

/// The whole AiAccounts body (list + search, detail, sheets inline).
pub fn accounts(
    s: &UiState,
    ui: &AccountsUi,
    cx: &Cx,
    window: &mut Window,
    app: &mut App,
) -> AnyElement {
    let _ = (s, ui, cx, window, app);
    placeholder("accounts")
}
